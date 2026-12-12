import { createHash, randomUUID } from 'node:crypto';
import { AsyncLocalStorage } from 'node:async_hooks';
import { once } from 'node:events';
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { mountAttachments } from './attachments.mjs';
export { HistoryBatch } from './journal.mjs';
import { mountJournal } from './journal.mjs';
import { mountJobs } from './jobs.mjs';
import { hasMcpServers, mountMcp } from './mcp.mjs';
import { mountReferences } from './references.mjs';
import { mountSchedule, mountScheduleCatalog, mountScheduleValidation, observeScheduledWork } from './schedule.mjs';
import { mountSessionExport } from './session-export.mjs';
import { mountTerminal } from './terminal.mjs';
import { mountWorkspace } from './workspace.mjs';
import { mountWorkspaceChanges, waitForWorkspaceChange } from './workspace-changes.mjs';

export const inject = ['commands', 'connection', 'sessionController'];

const permissionCommandId = '@deepseek-ai/dsh-permission-presets';
const goalCommandId = '@deepseek-ai/dsh-command-goal';
const compactCommandId = '@deepseek-ai/dsh-command-compact';
const exportCommandId = '@deepseek-ai/dsh-session-log-export';
const feedbackCommandId = '@deepseek-ai/dsh-command-feedback';
const planCommandId = '@deepseek-ai/dsh-plan-mode';

function goalCommand(ctx, key) {
  return ctx.get('commands')?.list(key).find(({ name, definitionId }) => name === 'goal' && definitionId === goalCommandId);
}

function compactCommand(ctx, key) {
  return ctx.get('commands')?.list(key).find(({ name, definitionId }) => name === 'compact' && definitionId === compactCommandId);
}

function planCommand(ctx, key) {
  return ctx.get('commands')?.list(key).find(({ name, definitionId }) => name === 'plan' && definitionId === planCommandId);
}

function planSection(ctx, global, scoped, key) {
  if (!planCommand(ctx, key)) return null;
  const config = [...scoped, ...global].find(row => row.id === 'plan-mode' && row.name === planCommandId)?.config;
  return typeof config?.section === 'string' && config.section.trim() ? config.section : null;
}

function compactPolicy(ctx, global, scoped, key) {
  if (!compactCommand(ctx, key)) return null;
  const active = (id, name) => [...scoped, ...global].find(row => row.id === id && row.name === name);
  const builtin = active('compaction-basic', '@deepseek-ai/dsh-compaction-basic');
  if (!builtin) return null;
  const pruner = active('tool-result-pruner', '@deepseek-ai/dsh-compaction-tool-result-pruner');
  return { config: builtin.config ?? null,
    ...(pruner ? { toolPruner: pruner.config ?? null } : {}),
    imageOffload: active('image-offload', '@deepseek-ai/dsh-compaction-image-offload') !== undefined };
}

export function apply(ctx, config, history) {
  const pending = new Map();
  const projections = new Map();
  const projectionListeners = new Set();
  const pluginLifetime = new AbortController();
  const sessionId = config.sessionId || undefined;
  const receive = (message) => {
    const request = pending.get(message?.id);
    if (request && request.reply === message.type) request.complete(message.result);
  };
  ctx.effect(() => {
    process.on('message', receive);
    return () => {
      process.off('message', receive);
      pluginLifetime.abort();
      for (const { complete } of pending.values()) complete(undefined);
    };
  }, 'DSHR permission bridge IPC');

  if (config.selectedWindow === true && !config.sessionOnly) {
    const scheduleRequest = (targetSessionId, request) => mutate('dshr:turn', {
      operation: 'schedule', targetSessionId, request,
    }, pluginLifetime.signal, null);
    ctx.inject(['sessions', 'sessionController'], scope => {
      scope.effect(() => mountSchedule(scope, scheduleRequest, pluginLifetime.signal), 'DSHR scheduled reminder delivery');
    });
    if (config.page === 'schedules') {
      ctx.inject(['remoteAccess', 'workspaceController'], scope => {
        scope.effect(() => mountScheduleCatalog(scope, scheduleRequest), 'DSHR Schedule target catalog');
      });
    }
    ctx.inject(['schedule', 'sessionPersistence', 'remoteAccess'], scope => {
      scope.effect(() => mountScheduleValidation(scope, scheduleRequest), 'DSHR Schedule target validation');
    });
    ctx.inject(['schedule'], scope => {
      scope.effect(() => observeScheduledWork(scope, pluginLifetime.signal), 'DSHR active scheduled work');
    });
    ctx.inject(['tools', 'sessions'], scope => {
      scope.effect(() => mountMcp(scope, pluginLifetime.signal, sessionId), 'DSHR private MCP dispatch');
    });
    if (config.delegationPath) {
      ctx.inject(['tools', 'profileContext'], (scope) => mountDelegation(scope, config.delegationPath));
    }
    ctx.on('settings/document-updated', (namespace) => {
      if (['ui-theme', 'permission', 'ui-conversation', 'ui-chat'].includes(namespace) && process.connected) {
        process.send({ type: 'dshr:ui-settings-changed' }, () => {});
      }
    });
    if (!config.shared) ctx.on('webserver/index-inject', (table) => {
      table.push({ kind: 'global', name: '__DSHR_SELECTED_SESSION__', value: sessionId ?? null });
      table.push({ kind: 'global', name: '__DSHR_COMPAT_PAGE__', value: config.page });
    });
    // The selected-session window routes authoritative mutations through the desktop.
    if (!config.shared) ctx.inject(['agents'], (agentCtx) => {
      const agents = agentCtx.agents;
      agentCtx.effect(() => {
        const { create, resume } = agents;
        const reject = () => Promise.reject(new Error('请在 DSHR 主窗口启动或续接会话'));
        agents.create = reject;
        agents.resume = reject;
        return () => {
          agents.create = create;
          agents.resume = resume;
        };
      }, 'DSHR selected-session ownership');
    });
  }
  if (config.shared) {
    ctx.on('plugin-manager/changed', () => {
      if (process.connected) process.send({ type: 'dshr:ui-settings-changed' }, () => {});
    });
    return;
  }

  function mutate(type, input, signal, timeout = 6000) {
    return new Promise((resolve) => {
      if (signal.aborted || !process.connected) {
        resolve(undefined);
        return;
      }
      const id = randomUUID();
      const cancel = () => complete(undefined);
      const timer = timeout === null ? undefined : setTimeout(cancel, timeout);
      function complete(result) {
        pending.delete(id);
        clearTimeout(timer);
        signal.removeEventListener('abort', cancel);
        resolve(result);
      }
      pending.set(id, { complete, reply: `${type}-result` });
      signal.addEventListener('abort', cancel, { once: true });
      process.send({ type, id, sessionId, dshrScope: config.sharedScope, ...input }, (error) => {
        if (error) cancel();
      });
    });
  }

  function publish(key, seq, val) {
    if (!Number.isSafeInteger(seq) || (projections.get(key)?.seq ?? -1) >= seq) return;
    projections.set(key, { key, seq, val });
    for (const wake of projectionListeners) wake();
  }

  // Adapt the locked Session Remote while leaving its other streams and projections in place.
  const controller = ctx.sessionController;
  let journal;
  let attachments;
  let running = false;
  if (config.selectedWindow === true && sessionId !== undefined) {
    const runningChildren = new Set();
    ctx.inject(['typertGateway'], scope => {
      mountReferences(scope, sessionId, () => {
        if (!journal) throw new Error('当前会话的历史尚未载入。');
        return journal.workingDirectories();
      }, (query, limit, signal) => mutate('dshr:reference-candidates', { query, limit },
        AbortSignal.any([signal, pluginLifetime.signal])));
    });
    ctx.inject(['messageFeedback', 'sessionPersistence', 'sessionQuery', 'sessionProjections'], scope => {
      scope.effect(() => mountMessageFeedback(scope.messageFeedback, () => journal,
        (targetSessionId, write) => mutate('dshr:message-feedback', { targetSessionId, write }, pluginLifetime.signal, null),
        pluginLifetime.signal), 'DSHR message feedback storage');
    });
    ctx.inject(['sessionFeedback'], scope => {
      scope.effect(() => registerUnaryRoute(scope, 'sessionFeedback/record', async ({ request }, signal, failure) => {
        const id = request?.sessionId;
        if (typeof id !== 'string' || (request.text !== undefined && typeof request.text !== 'string')
            || Object.keys(request).some(key => !['sessionId', 'text', 'category'].includes(key))
            || Buffer.byteLength(request.text ?? '') > 512 * 1024) {
          return failure('gateway/arguments-invalid', 'Invalid session feedback.', {});
        }
        const { recordFeedback, FEEDBACK_CATEGORIES } = await import(process.env.DSHR_COMPAT_FEEDBACK_MODULE);
        if (request.category !== undefined && !FEEDBACK_CATEGORIES.includes(request.category)) {
          return failure('gateway/arguments-invalid', 'Invalid session feedback category.', {});
        }
        let event;
        recordFeedback({ append(type, data) { event = { type, data }; } }, request);
        const result = await mutate('dshr:message-feedback', { targetSessionId: id, write: { kind: 'session', event } }, signal, null);
        if (result?.feedback === 'committed') return { ok: true, value: { ok: true, value: { recorded: true } } };
        if (result === 'unavailable' && !journal?.forId(id)) {
          return { ok: true, value: { ok: false, error: { code: 'session-not-found', sessionId: id } } };
        }
        return failure('gateway/service-unavailable', 'Rust could not record session feedback.');
      }), 'DSHR session feedback recording');
    });
    ctx.inject(['agentTeams'], (scope) => {
      scope.effect(() => registerUnaryRoute(scope, 'agentTeams/setEnabled', async ({ agentId, enabled }, signal, failure) => {
        if (agentId !== sessionId || typeof enabled !== 'boolean') {
          return failure('gateway/arguments-invalid', '请在当前父会话更改团队模式。');
        }
        const result = await mutate('dshr:team-mode', { enabled }, signal);
        if (result === 'accepted') return { ok: true };
        if (result === 'busy') return failure('session/agent-busy', '请在当前回合结束后更改团队模式。', { sessionId });
        return failure('session/not-found', '当前父会话不可用。', { sessionId });
      }), 'DSHR selected session Team mode');
    });
    ctx.inject(['jobController', 'remoteAccess'], (scope) => {
      scope.effect(() => mountJobs(scope, sessionId,
        (command, signal) => mutate('dshr:job', { command }, signal), pluginLifetime.signal),
      'DSHR selected session background jobs');
    });
    ctx.inject(['goals'], (scope) => {
      scope.effect(() => mountGoals(scope, sessionId, () => journal,
        (action, signal) => mutate('dshr:turn', { operation: 'goal', action }, signal, null)),
      'DSHR goal controls for the selected session');
    });
    ctx.inject(['workspaceController'], (scope) => {
      scope.effect(() => mountWorkspace(scope.workspaceController, sessionId, config.workspaceFlags,
        (action, stopActivity, signal) => mutate('dshr:turn', { operation: 'workspaceAction', action, stopActivity }, signal),
        (endpoint, handle) => registerUnaryRoute(scope, endpoint, handle), pluginLifetime.signal), 'DSHR selected workspace session state');
    });
    ctx.inject(['attachments', 'fileUploads'], (scope) => {
      scope.effect(() => {
        const mounted = mountAttachments(scope, (id) => id === sessionId || journal?.forId(id) !== undefined);
        attachments = mounted;
        return () => {
          attachments = undefined;
          mounted.dispose();
        };
      }, 'DSHR selected session attachment uploads');
    });
    ctx.inject(['typertGateway'], (scope) => {
      scope.effect(() => mountApprovals(scope, sessionId, (approvalId, decision) =>
        mutate('dshr:turn', { operation: 'decideApproval', approvalId, decision }, pluginLifetime.signal)),
      'DSHR tool approval bridge');
      scope.effect(() => mountPlanReview(scope, sessionId, (callId, decision) =>
        mutate('dshr:turn', { operation: 'decidePlan', callId, decision }, pluginLifetime.signal)),
      'DSHR plan review bridge');
      scope.inject(['userQuestions'], (questions) => {
        questions.effect(() => mountQuestions(questions, sessionId,
          (callId, decision) => mutate('dshr:turn', { operation: 'decideQuestion', callId, decision }, pluginLifetime.signal),
          (callId, claimId, hold, signal) => mutate('dshr:turn', { operation: 'questionClaim', callId, claimId, hold },
            hold ? signal : pluginLifetime.signal)),
        'DSHR question bridge');
      });
      scope.effect(() => registerUnaryRoute(scope, 'userQuestions/answer', async ({ agentId, callId, answer }, signal, failure) => {
        if (agentId !== sessionId || typeof callId !== 'string' || !Array.isArray(answer?.answers)) {
          return failure('gateway/arguments-invalid', 'Invalid question answer.', {});
        }
        if (Buffer.byteLength(JSON.stringify(answer)) > 768 * 1024) {
          return failure('gateway/bad-request', 'Question reply exceeds the limit.', {});
        }
        const result = await mutate('dshr:turn', { operation: 'answerQuestion', callId, answers: answer.answers }, signal, null);
        return { ok: true, value: result === 'accepted' };
      }), 'DSHR continued question answer');
    });
    ctx.inject(['sessionPersistence', 'sessionQuery', 'sessionProjections'], (scope) => {
      scope.effect(() => {
        const catalogs = config.subagentCatalogsPath
          ? new Map(Object.entries(JSON.parse(readFileSync(config.subagentCatalogsPath, 'utf8'))))
          : new Map(Object.entries(config.subagentCatalogs ?? {}));
        const mounted = mountJournal(scope, sessionId, pluginLifetime.signal, catalogs, history);
        journal = mounted;
        const disposeExport = mountSessionExport(scope, sessionId, mounted,
          (id, signal) => mutate('dshr:export-sync', { sessionId: id }, signal), pluginLifetime.signal);
        return () => {
          journal = undefined;
          disposeExport();
          mounted.dispose();
        };
      }, 'DSHR selected session journal');
    });
    ctx.inject(['workspaceChanges'], (scope) => {
      scope.effect(() => mountWorkspaceChanges(scope.workspaceChanges, config.workspaceChangesRoot,
        (id, seq) => journal?.forId(id)?.workspaceChange(seq)), 'DSHR archived workspace reviews');
      scope.on('connection/request', async (request, response, next) => {
        await waitForWorkspaceChange(request.url, (id, seq) => journal?.forId(id)?.waitForCommit(seq));
        return next();
      });
    });
    if (!config.sessionOnly) ctx.inject(['typertGateway', 'terminalController', 'subprocess', 'sandboxPolicy', 'fs'], (scope) => {
      scope.effect(() => mountTerminal(scope, sessionId, () => {
        if (journal === undefined) throw new Error('当前会话的历史尚未载入。');
        return journal.workingDirectories();
      }), 'DSHR selected session terminal owner');
    });
    const accept = { ok: true, value: { accepted: true } };
    const accepted = new Set();
    const pendingPrompts = new Map();
    const receiveActivity = (message) => {
      if (message?.type !== 'dshr:turn-activity') return;
      const id = message.sessionId;
      if (id !== sessionId) {
        if (!journal?.forId(id) || journal.isFork(id) || typeof message.running !== 'boolean'
          || runningChildren.has(id) === message.running) return;
        if (message.running) runningChildren.add(id);
        else runningChildren.delete(id);
        ctx.emit('api-session/status', id, message.running);
        return;
      }
      if (typeof message.running === 'boolean' && running !== message.running) {
        running = message.running;
        ctx.emit('api-session/status', sessionId, running);
      }
      if (message.failed === true) ctx.emit('api-session/error', sessionId, 'Rust Core 未能完成当前回合。');
    };
    ctx.effect(() => {
      const { list } = controller;
      controller.list = async function (request, signal) {
        const result = await list.call(this, request, signal);
        return { ...result, items: result.items.map((item) => item.sessionId === sessionId
          ? { ...item, agentAvailable: true, running } : runningChildren.has(item.sessionId)
            ? { ...item, agentAvailable: true, running: true } : item) };
      };
      process.on('message', receiveActivity);
      return () => {
        controller.list = list;
        process.off('message', receiveActivity);
      };
    }, 'DSHR selected session turn status');

    registerUnaryRoute(ctx, 'session/prompt', async ({ request }, signal, failure) => {
      if (request?.sessionId !== sessionId) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      const { requestId, mode, content } = request;
      if (typeof requestId !== 'string' || !requestId.trim() || requestId.length > 128
        || !['queue', 'steer'].includes(mode) || !Array.isArray(content)) {
        return failure('gateway/arguments-invalid', '消息参数无效。');
      }
      if (!content.every(validPromptPart)) {
        return failure('session/attachment-invalid', '附件或文本格式无效。', { sessionId });
      }
      const hasAttachment = content.some(({ type }) => type !== 'text');
      if (content.length > 0 && !hasAttachment && !content.some(({ text }) => text.trim())) {
        return failure('gateway/bad-request', '消息必须包含非空白文本。', {});
      }
      const clientTimeZone = normalizeClientTimeZone(request.clientTimeZone);
      if (request.clientTimeZone !== undefined && clientTimeZone === undefined) {
        return failure('session/invalid-time-zone', '客户端时区须为 UTC 或有效的 IANA 时区。', { value: request.clientTimeZone });
      }
      if (signal.aborted) return failure('gateway/service-unavailable', '消息请求已取消。');
      let operation = pendingPrompts.get(requestId);
      if (!operation) {
        operation = (async () => {
          if (accepted.has(requestId) || await journal?.hasPromptRequest(requestId, pluginLifetime.signal)) {
            return 'accepted';
          }
          const deliver = (admitted) => {
            const submitted = { requestId, clientTimeZone, content: admitted };
            if (Buffer.byteLength(JSON.stringify(submitted)) > 768 * 1024) return 'oversize';
            return mutate('dshr:turn', { operation: 'prompt', submitted, placement: mode }, pluginLifetime.signal, 15000);
          };
          const result = hasAttachment
            ? attachments === undefined ? 'attachmentsUnavailable' : await attachments.submit(sessionId, requestId, content, deliver)
            : await deliver(content.map(({ text }) => ({ type: 'text', text })));
          if (result === 'accepted') accepted.add(requestId);
          return result;
        })().catch((error) => error?.isDSHRemoteError === true ? error : undefined)
          .finally(() => pendingPrompts.delete(requestId));
        pendingPrompts.set(requestId, operation);
      }
      const result = await operation;
      if (result === 'accepted') return accept;
      if (result === 'busy' && content.length === 0) {
        return failure('session/agent-busy', '当前无法继续生成。', { reason: 'NO_CONTINUABLE_FAILURE_OR_PENDING_INPUT' });
      }
      if (result === 'busy') return failure('session/agent-busy', '会话暂时无法接收消息。', { sessionId });
      if (result === 'oversize') return failure('gateway/arguments-invalid', '消息超过兼容窗口的长度限制。');
      if (result === 'unsupportedImageModel') return failure('session/attachment-invalid', '当前模型不支持图片输入。',
        { reason: 'MODEL_DOES_NOT_SUPPORT_IMAGES' });
      if (result === 'workspaceArchived') return failure('gateway/bad-request', '请先取消归档。', {});
      if (result === 'attachmentsUnavailable') return failure('gateway/service-unavailable', '当前配置未启用附件服务。');
      if (result?.isDSHRemoteError === true) return failure(result.code, result.message, result.details);
      return failure('gateway/service-unavailable', 'Rust Core 无法接收此消息。');
    });
    registerUnaryRoute(ctx, 'session/updateQueue', async ({ request }, signal, failure) => {
      if (request?.sessionId !== sessionId) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      const { itemId, action } = request;
      const kind = action?.kind;
      if (typeof itemId !== 'string' || !itemId.trim() || itemId.length > 128
        || !['edit', 'remove', 'steer'].includes(kind)) {
        return failure('gateway/arguments-invalid', '队列操作参数无效。');
      }
      const mutation = { kind };
      if (kind === 'edit') {
        const { content } = action;
        if (!Array.isArray(content)) return failure('gateway/arguments-invalid', '队列编辑内容无效。');
        if (content.some((block) => block?.type !== 'text' || typeof block.text !== 'string')) {
          return failure('session/attachment-invalid', '队列编辑只接受文本。', { reason: 'QUEUE_EDIT_NON_TEXT' });
        }
        if (!content.some(({ text }) => text.trim())) {
          return failure('gateway/bad-request', '队列编辑必须包含非空白文本。', {});
        }
        mutation.texts = content.map(({ text }) => text);
        if (Buffer.byteLength(JSON.stringify(mutation)) > 768 * 1024) {
          return failure('gateway/arguments-invalid', '编辑内容超过兼容窗口的长度限制。');
        }
      }
      // A running turn owns the writer until its next execution checkpoint.
      const result = await mutate('dshr:turn', { operation: 'updateQueue', item: itemId, action: mutation }, signal, null);
      switch (result) {
        case 'accepted': return accept;
        case 'queueItemNotFound': return failure('session/queue-item-not-found', '消息已不在队列中。', { itemId });
        case 'steerUnavailable': return failure('session/steer-unavailable', '当前回合已无法插入这条消息。', { itemId });
        case 'unsupportedQueueContent': return failure('session/attachment-invalid', '当前兼容窗口可以编辑纯文本队列消息。',
          { reason: 'QUEUE_EDIT_NON_TEXT' });
        default: return failure('gateway/service-unavailable', 'Rust Core 暂时无法更改队列。');
      }
    });
    registerUnaryRoute(ctx, 'session/cancel', async ({ request }, signal, failure) => {
      if (request?.sessionId !== sessionId) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      const result = await mutate('dshr:turn', { operation: 'cancel' }, signal);
      return result === 'accepted' ? accept : failure('gateway/service-unavailable', '无法停止当前回合。');
    });
    if (config.page === 'session') {
      ctx.inject(['subagents'], (scope) => {
        scope.effect(() => {
          const stop = mountSubagentRoutes(scope, sessionId, () => journal, () => attachments, mutate, pluginLifetime.signal);
          return stop;
        }, 'DSHR selected tree subagent control');
      });
    }
  }
  const ownedKeys = new Set(config.selectedWindow === true ? ['permissions', 'modelSelection', 'title'] : ['permissions']);
  ctx.effect(() => {
    const { follow, control, observeEvent, observeProjections, projections: readProjections, list, fork, attachment } = controller;
    controller.list = async function (request, signal) {
      const result = await list.call(this, request, signal);
      const activeJournal = journal;
      if (!activeJournal) return result;
      const items = await Promise.all(result.items.map(async item => {
        const id = item.sessionId;
        if (id !== sessionId && !activeJournal.isFork(id)) return item;
        const selected = activeJournal.forId(id);
        await selected.ready;
        const summary = selected.summaryProjections(signal);
        if (!summary) return item;
        const { metadata, projections } = summary;
        return { ...item, blank: metadata?.blank ?? item.blank,
          updatedAt: Math.max(item.updatedAt, metadata?.lastPromptAt ?? 0),
          ...(projections === undefined ? {} : { projections }) };
      }));
      return { ...result, items };
    };
    controller.follow = function (request, signal) {
      if (config.selectedWindow === true
        || request.address?.kind === 'session' && request.address.sessionId === sessionId) {
        const original = follow.call(this, { ...request, activate: false }, signal);
        const forkId = request.address?.kind === 'session' ? request.address.sessionId : undefined;
        if (request.activate === true && journal?.isFork(forkId) && process.connected
          && this.ctx.remoteAccess.allows({ kind: 'session', id: forkId })) {
          process.send({ type: 'dshr:open-fork', sessionId, forkId }, () => {});
        }
        const addressed = journal?.forAddress(request.address);
        return addressed ? addressed.follow(original, signal, request.assistantStream === true) : original;
      }
      return follow.call(this, request, signal);
    };
    controller.observeEvent = function (request, signal) {
      const addressed = journal?.forAddress(request.address);
      return addressed ? addressed.observeEvents(request.address, signal) : observeEvent.call(this, request, signal);
    };
    // The upstream fast path reads a live Agent before consulting sessionQuery.
    // The same Core journal must supply both the first read and later updates.
    if (config.sessionOnly) controller.projections = async function (request, signal) {
      const id = request?.sessionId;
      const selected = journal?.forId(id);
      if (!selected) return readProjections.call(this, request, signal);
      if (!this.ctx.remoteAccess.allows({ kind: 'session', id })) return null;
      await selected.ready;
      const { asOfSeq, values } = selected.currentProjections(signal);
      return { kind: 'sequenced', asOfSeq, values };
    };
    controller.observeProjections = function (request, signal) {
      const addressed = journal?.forId(request.sessionId);
      return addressed ? addressed.observeProjections(signal) : observeProjections.call(this, request, signal);
    };
    controller.control = function (signal) {
      if (sessionId === undefined || !this.ctx.remoteAccess.allows({ kind: 'session', id: sessionId })) {
        return control.call(this, signal);
      }
      return mergeControl((lifetime) => {
        const source = control.call(this, lifetime);
        return journal ? journal.control(source, lifetime, ownedKeys) : source;
      },
        AbortSignal.any([signal, pluginLifetime.signal]), sessionId,
        ownedKeys, projections, projectionListeners);
    };
    if (config.selectedWindow === true) {
      controller.fork = (request) => forkSession(request, pluginLifetime.signal, (code, message, details = {}) => {
        throw Object.assign(new Error(message), { isDSHRemoteError: true, code, details });
      }).then(({ value }) => value);
      if (sessionId !== undefined) {
        controller.attachment = async function (request) {
          const id = request.sessionId;
          if (id !== sessionId && !journal?.forId(id)) {
            throw Object.assign(new Error('当前窗口的会话已更改。'), {
              isDSHRemoteError: true, code: 'session/not-found', details: { sessionId: id },
            });
          }
          return attachment.call(this, request);
        };
      }
    }
    return () => {
      controller.list = list;
      controller.follow = follow;
      controller.control = control;
      controller.observeEvent = observeEvent;
      if (config.sessionOnly) controller.projections = readProjections;
      controller.observeProjections = observeProjections;
      controller.fork = fork;
      controller.attachment = attachment;
    };
  }, 'DSHR session projection bridge');

  // Reading the original global descriptor avoids warming an Agent for command discovery.
  function permissionCommands() {
    return ctx.commands.list(undefined).filter(({ definitionId }) => definitionId === permissionCommandId);
  }

  function globalCommand(id) {
    return ctx.commands.list(undefined).find(({ definitionId }) => definitionId === id);
  }

  async function selectedHostCommands(signal) {
    const selected = journal?.forId(sessionId);
    if (!selected) return [];
    await selected.ready;
    const { values } = selected.currentProjections(signal);
    const registry = ctx.get('agentPresets');
    const preset = values.agentPreset ?? (values.sessionListMetadata?.blank === true ? registry?.defaultId : undefined);
    const commands = (key) => [goalCommand(ctx, key), planCommand(ctx, key), compactCommand(ctx, key)].filter(Boolean);
    if (preset === undefined) return commands(undefined);
    try {
      await using scope = await registry?.acquireScope(preset);
      return scope ? commands(scope.key) : [];
    } catch {
      return [];
    }
  }

  registerUnaryRoute(ctx, 'commands/list', async ({ agentId }, signal) => {
    if (sessionId === undefined || agentId !== sessionId) return { ok: true, value: [] };
    const globals = [exportCommandId, feedbackCommandId].map(globalCommand).filter(Boolean);
    return { ok: true, value: [...permissionCommands(), ...await selectedHostCommands(signal), ...globals] };
  });
  registerUnaryRoute(ctx, 'commands/execute', async (args, signal, failure) => {
    if (sessionId === undefined || args.agentId !== sessionId) {
      return failure('gateway/arguments-invalid', 'The selected desktop session has changed.');
    }
    const standaloneCommand = typeof args.line === 'string' && /^\/(export|feedback)(?=$|[\t\n\r ])/u.exec(args.line)?.[1];
    if (standaloneCommand) {
      const feedback = standaloneCommand === 'feedback';
      if (!globalCommand(feedback ? feedbackCommandId : exportCommandId)) {
        return failure('gateway/invocation-unavailable', `The ${standaloneCommand} plugin is disabled.`);
      }
      if (!Array.isArray(args.submittedAttachments) || args.line.length > 8192) {
        return failure('gateway/arguments-invalid', 'The command input is invalid.');
      }
      const events = [];
      const selected = { id: sessionId, session: { id: sessionId, append(type, data) { events.push({ type, data }); } } };
      const execution = await ctx.commands.execute(selected, args.line, args.submittedAttachments, signal);
      if (!execution) return failure('gateway/invocation-unavailable', `The selected session does not provide /${standaloneCommand}.`);
      const command = { execution: { ...execution, events }, rawInput: args.line.slice(standaloneCommand.length + 1),
        hasAttachments: args.submittedAttachments.length !== 0 };
      const outcome = feedback
        ? await mutate('dshr:message-feedback', { targetSessionId: sessionId, write: { kind: 'command', ...command } }, signal, null)
        : await mutate('dshr:export-command', command, signal);
      if (outcome === true || outcome?.feedback === 'committed') return { ok: true, value: execution };
      if (outcome === 'busy') return failure('session/agent-busy', 'The selected session is busy.', { sessionId });
      return failure('gateway/service-unavailable', 'Rust could not record the command.');
    }
    const contentCommand = typeof args.line === 'string' && /^\/(goal|plan)(?=$|[\t\n\r ])/u.exec(args.line)?.[1];
    if (contentCommand) {
      const parts = args.submittedAttachments;
      if (!Array.isArray(parts) || !parts.every(part => part?.type !== 'text' && validPromptPart(part))) {
        return failure('gateway/arguments-invalid', 'Command attachments are invalid.');
      }
      if (!(await selectedHostCommands(signal)).some(({ name }) => name === contentCommand)) {
        return failure('gateway/invocation-unavailable', `The selected Agent preset does not provide /${contentCommand}.`);
      }
      const operation = `${contentCommand}Command`;
      const execute = (parts, attachmentError) => mutate('dshr:turn', { operation,
        command: { rawInput: args.line.slice(contentCommand.length + 1), attachments: parts, attachmentError } }, signal, null);
      let outcome;
      if (parts.length === 0) outcome = await execute([]);
      else if (!attachments) outcome = await execute([], `/${contentCommand}: attachments are unavailable because no attachment store is composed`);
      else {
        let admitted;
        let attachmentError;
        try {
          admitted = await attachments.admitCommand(sessionId, parts);
        } catch (error) {
          if (error?.code !== 'session/attachment-invalid') throw error;
          attachmentError = error.message;
        }
        outcome = await execute(admitted ?? [], attachmentError);
      }
      if (outcome?.[operation]) return { ok: true, value: outcome[operation] };
      return failure('gateway/service-unavailable', `Rust could not execute /${contentCommand} for the selected session.`);
    }
    if (typeof args.line === 'string' && /^\/compact(?=$|[\t\n\r ])/u.test(args.line)) {
      if (!Array.isArray(args.submittedAttachments)) {
        return failure('gateway/arguments-invalid', 'Compaction command attachments are invalid.');
      }
      if (!(await selectedHostCommands(signal)).some(({ name }) => name === 'compact')) {
        return failure('gateway/invocation-unavailable', 'The selected Agent preset does not provide /compact.');
      }
      const outcome = await mutate('dshr:turn', { operation: 'compactCommand',
        rawInput: args.line.slice(8), hasAttachments: args.submittedAttachments.length > 0 }, signal, null);
      if (outcome?.compactCommand) return { ok: true, value: outcome.compactCommand };
      if (outcome === 'busy') return failure('session/agent-busy', 'The selected session is busy.', { sessionId });
      if (outcome === 'workspaceArchived') return failure('workspace/session-archived', 'The selected session is archived.', { sessionId });
      return failure('gateway/service-unavailable', 'Rust could not compact the selected session.');
    }
    const preset = typeof args.line === 'string' && /^\/permission (read-only|workspace-write)$/.exec(args.line)?.[1];
    if (!preset || !Array.isArray(args.submittedAttachments) || args.submittedAttachments.length !== 0
      || permissionCommands().length === 0) {
      return failure('gateway/invocation-unavailable', 'This command is not available through the desktop permission bridge.');
    }
    const result = await mutate('dshr:permission', { preset }, signal);
    if (!result?.commandId || result.currentValue !== preset || !Number.isSafeInteger(result.asOfSeq)) {
      return failure('gateway/service-unavailable', 'Rust could not change the selected session permission.');
    }
    publish('permissions', result.permissionSeq, { currentValue: result.currentValue });
    return { ok: true, value: { commandId: result.commandId, result: { kind: 'success', text: `preset ${preset}` } } };
  });
  if (config.selectedWindow === true) {
    if (!config.sessionOnly) ctx.on('plugin-manager/changed', () => {
      if (process.connected) process.send({ type: 'dshr:ui-settings-changed' }, () => {});
    });
    const syncTitle = (message) => {
      const event = message?.event;
      if (message?.type === 'dshr:journal' && message.sessionId === sessionId
        && event?.type === 'session/title' && typeof event.data?.title === 'string') {
        publish('title', event.seq, event.data.title);
      }
    };
    ctx.effect(() => {
      process.on('message', syncTitle);
      return () => process.off('message', syncTitle);
    }, 'DSHR title projection');
    registerUnaryRoute(ctx, 'session/rename', async ({ request }, signal, failure) => {
      const target = request?.sessionId;
      if (sessionId === undefined || (target !== sessionId && !journal?.isFork(target))) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      const { title } = request;
      const invalid = () => failure('session/title-invalid', '会话名称必须含有可显示字符并符合长度限制。', { sessionId });
      if (typeof title !== 'string' || Buffer.byteLength(JSON.stringify(title)) > 20 * 1024) return invalid();
      if (!ctx.get('sessionTitle')) {
        return failure('gateway/internal', '当前配置未启用会话标题服务。');
      }
      const saved = await mutate('dshr:title', { sessionId: target, title }, signal);
      if (saved?.invalid) return invalid();
      if (typeof saved?.title !== 'string' || !Number.isSafeInteger(saved.seq)) {
        return failure('gateway/service-unavailable', '无法保存会话名称。');
      }
      return { ok: true, value: saved };
    });
    registerUnaryRoute(ctx, 'session/fork', ({ request }, signal, failure) => forkSession(request, signal, failure));
    const nativeCatalog = config.modelCatalog;
    let defaultModel = nativeCatalog.default;
    const compatibilityCatalog = async () => {
      const live = await controller.modelCatalog();
      const pi = [...ctx.loader.entries()].find(({ options, fiber }) => fiber?.uid != null
        && options.id === 'llm-pi-ai' && options.name === '@deepseek-ai/dsh-llm-pi-ai');
      const permits = id => id === 'deepseek-account' || Object.hasOwn(pi?.options.config?.providers ?? {}, id);
      return {
        groups: live.groups.filter(group => permits(group.id)),
        failures: live.failures.filter(failure => permits(failure.id)),
      };
    };
    if (sessionId !== undefined) {
      registerUnaryRoute(ctx, 'session/modelCatalog', async () => {
        const live = await compatibilityCatalog().catch(() => ({ groups: [], failures: [] }));
        const groups = [...nativeCatalog.groups, ...live.groups];
        return {
          ok: true,
          value: { default: defaultModel, routableProviders: groups.map(group => group.id), groups, failures: live.failures },
        };
      });
    }
    registerUnaryRoute(ctx, 'session/selectModel', async ({ request }, signal, failure) => {
      if (sessionId === undefined || request?.sessionId !== sessionId) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      const { provider, model, reasoningEffort } = request;
      if (typeof provider !== 'string' || typeof model !== 'string'
        || (reasoningEffort !== undefined && typeof reasoningEffort !== 'string')) {
        return failure('gateway/arguments-invalid', '模型选择的参数无效。');
      }
      if (!nativeCatalog.routableProviders.includes(provider)) {
        const selected = await compatibilityCatalog().then(catalog => catalog.groups
          .find(group => group.id === provider)?.models.find(entry => entry.id === model), () => undefined);
        if (!selected || (reasoningEffort !== undefined && !selected.reasoning?.efforts.some(effort => effort.id === reasoningEffort))) {
          return failure('session/model-unavailable', '此模型当前不可用。请检查模型配置或账号登录。');
        }
      }
      const result = await mutate('dshr:model', { provider, model, reasoningEffort }, signal);
      if (!result?.selected) {
        return failure('session/model-unavailable', '无法在此会话选择此模型。请检查 Rust Core 支持的模型和推理档位。');
      }
      if (result.defaultSaved) defaultModel = result.selected;
      publish('modelSelection', result.selectionSeq, { lastUsed: result.lastUsed, next: result.selected });
      return { ok: true, value: { selected: result.selected } };
    });
    if (sessionId !== undefined) registerUnaryRoute(ctx, 'agentPresets/select', async ({ agentId, agentPreset }, signal, failure) => {
      if (agentId !== sessionId || typeof agentPreset !== 'string' || agentPreset.length === 0) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改，或预设参数无效。');
      }
      const registry = ctx.get('agentPresets');
      if (!registry) return failure('gateway/invocation-unavailable', '当前配置未启用 Agent 预设。');
      let preset;
      try { preset = await registry.resolve(agentPreset); }
      catch (error) { return failure(error.code ?? 'agent-preset/not-found', error.message, error.details); }
      if (preset.broken !== undefined) return failure('agent-preset/invalid', preset.broken, { agentPreset, reason: preset.broken });
      const saved = await mutate('dshr:agent-preset', { agentPreset }, signal);
      if (saved?.selected === agentPreset) return { ok: true, value: agentPreset };
      if (saved === 'locked') return failure('agent-preset/locked', 'This session has already started', { sessionId, agentPreset });
      if (saved === 'busy') return failure('session/writer-held', '会话正在写入，请稍后重试。', { sessionId });
      return failure('agent-preset/invalid', '无法应用 Agent 预设。', { agentPreset, reason: '无法应用 Agent 预设。' });
    });
  }

  async function forkSession(request, signal, failure) {
    const details = { sessionId: request?.sessionId };
    if (sessionId === undefined || request?.sessionId !== sessionId) {
      return failure('session/not-found', '找不到当前会话。', details);
    }
    const { atSeq, allowMigration } = request;
    if (atSeq !== undefined && (!Number.isSafeInteger(atSeq) || atSeq < 0)) {
      return failure('gateway/bad-request', 'atSeq must be a non-negative safe integer', {});
    }
    if (allowMigration !== undefined && typeof allowMigration !== 'boolean') {
      return failure('gateway/arguments-invalid', 'allowMigration 必须是布尔值。');
    }
    const result = await mutate('dshr:fork', { atSeq, allowMigration: allowMigration !== false }, signal, null);
    if (typeof result?.sessionId === 'string') return { ok: true, value: result };
    if (result === 'forkUnavailable') return failure('session/fork-unavailable', '当前会话没有可用的分叉位置。', details);
    if (result === 'migrationRequired') return failure('session/migration-required', '打开源会话以完成迁移。', details);
    if (result === 'notFound') return failure('session/not-found', '找不到当前会话。', details);
    return failure('gateway/service-unavailable', '无法分叉当前会话。');
  }
}

function mountGoals(ctx, sessionId, journal, mutate) {
  let activation;
  const sync = (message) => {
    if (message?.type !== 'dshr:goal-activation' || message.sessionId !== sessionId) return;
    activation = message.goal;
    ctx.emit('goal/activation-changed', { sessionId, ...(activation == null ? {} : { goal: activation }) });
  };
  process.on('message', sync);
  const disposers = ['get', 'create', 'edit', 'pause', 'resume', 'complete', 'clear'].map(operation =>
    registerUnaryRoute(ctx, 'goals/' + operation, async (args, signal, failure) => {
      if (args.agentId !== sessionId) {
        return failure('gateway/arguments-invalid', '当前窗口的会话已更改。');
      }
      if (operation === 'get') {
        const selected = journal()?.forId(sessionId);
        if (!selected) return failure('gateway/service-unavailable', '暂时无法读取目标。');
        await selected.ready;
        const current = selected.currentProjections(signal)?.values?.goal;
        if (!current) return { ok: true };
        const { goal, roundsStarted, createdAt, updatedAt } = current;
        const state = activation?.id === goal.id && activation.revision === goal.revision
          ? activation.activation : 'disarmed';
        return { ok: true, value: { ...goal, roundsStarted, createdAt, updatedAt, activation: state } };
      }
      const action = { operation };
      if (operation !== 'create') {
        const target = args.ref;
        if (typeof target?.id !== 'string' || !Number.isSafeInteger(target.revision) || target.revision < 1) {
          return failure('gateway/arguments-invalid', '目标 ID 或修订号无效。');
        }
        action.target = { id: target.id, revision: target.revision };
      }
      if (operation === 'create' || operation === 'edit') {
        const { objective, maxGoalRounds } = args.request ?? {};
        if (((objective !== undefined || operation === 'create') && typeof objective !== 'string')
          || (maxGoalRounds !== undefined && (!Number.isSafeInteger(maxGoalRounds) || maxGoalRounds < 1))) {
          return failure('gateway/arguments-invalid', '目标文本或轮次上限无效。');
        }
        Object.assign(action, { objective, maxGoalRounds });
      }
      const result = await mutate(action, signal);
      if (Object.hasOwn(result?.goal ?? {}, 'applied')) return { ok: true, value: result.goal.applied };
      if (result?.goal?.rejected) {
        const { code, message } = result.goal.rejected;
        return failure(code, message, {});
      }
      if (result === 'workspaceArchived') return failure('gateway/bad-request', '请先取消归档。', {});
      return failure('gateway/service-unavailable', '暂时无法更新目标。');
    }));
  return () => {
    process.off('message', sync);
    for (const dispose of disposers) if (typeof dispose === 'function') dispose();
  };
}

function validPromptPart(part) {
  switch (part?.type) {
    case 'text': return typeof part.text === 'string';
    case 'image': return typeof part.mediaType === 'string' && typeof part.data === 'string'
      && (part.name === undefined || typeof part.name === 'string');
    case 'file': return typeof part.receiptId === 'string' && part.receiptId.length <= 128;
    default: return false;
  }
}

function mountApprovals(ctx, sessionId, decide) {
  let approval;
  function close() {
    const previous = approval;
    approval = undefined;
    previous?.lifetime.abort();
  }
  function receive(message) {
    if (message?.sessionId !== sessionId) return;
    if (message.type === 'dshr:approval-closed' && message.approvalId === approval?.id) close();
    if (message.type !== 'dshr:approval') return;
    const { id, toolName, callId, reason } = message.request;
    if (id === approval?.id) return;
    close();
    const lifetime = new AbortController();
    approval = { id, lifetime };
    const subject = {};
    // Use the scoped waterfall entry in the locked Gateway. It owns delivery,
    // reconnection, and connection-bound answers. Rust owns the approval.
    ctx.typertGateway.startRemoteEvent({
      event: 'approval/request',
      context: { value: ctx, subject, agentId: sessionId },
      request: { agent: subject, signal: lifetime.signal, toolName, callId, reason },
      resolve(outcome) {
        if (approval?.id === id && outcome.kind === 'result'
          && ['allowed-once', 'rejected'].includes(outcome.value)) {
          void decide(id, outcome.value).catch(() => {});
        }
      },
      reject() {},
    });
  }
  process.on('message', receive);
  return () => {
    process.off('message', receive);
    close();
  };
}

function mountPlanReview(ctx, sessionId, decide) {
  let current;
  function close() {
    const previous = current;
    current = undefined;
    previous?.lifetime.abort();
  }
  function receive(message) {
    if (message?.sessionId !== sessionId) return;
    if (message.type === 'dshr:plan-review-closed' && message.callId === current?.callId) close();
    if (message.type !== 'dshr:plan-review' || message.request.callId === current?.callId) return;
    close();
    const { callId, plan } = message.request;
    const lifetime = new AbortController();
    current = { callId, lifetime };
    const subject = {};
    const answer = decision => {
      if (current?.callId === callId) void decide(callId, decision).catch(() => {});
    };
    ctx.typertGateway.startRemoteEvent({
      event: 'user-questions/request',
      context: { value: ctx, subject, agentId: sessionId },
      request: { agent: subject, signal: lifetime.signal, questions: [{
        id: 'plan-review', header: 'Plan review', question: 'Approve this plan and leave plan mode?', detail: plan,
        options: [
          { label: 'Approve', description: 'Leave plan mode; the plan is carried out from the next step.' },
          { label: 'Keep planning', description: 'Stay in plan mode; feedback goes back to the model.' },
        ],
        intent: { kind: 'plan-review', approve: 'Approve', callId },
      }] },
      resolve(outcome) {
        if (outcome.kind !== 'result') return;
        const items = outcome.value?.answers;
        if (!Array.isArray(items) || items.length !== 1 || items[0]?.id !== 'plan-review') return;
        const { selected, custom } = items[0];
        if (!Array.isArray(selected) || selected.length > 1 || selected.some(label => !['Approve', 'Keep planning'].includes(label))
          || (custom !== undefined && (typeof custom !== 'string' || custom.length > 65536))
          || (selected.length === 0 && !custom?.trim())) return;
        answer(selected[0] === 'Approve' && custom === undefined ? { kind: 'approve' }
          : { kind: 'keepPlanning', feedback: custom });
      },
      reject(error) { if (error?.code === 'ASK_CANCELLED') answer({ kind: 'dismiss' }); },
    });
  }
  process.on('message', receive);
  return () => { process.off('message', receive); close(); };
}

function mountQuestions(ctx, sessionId, decide, claim) {
  const requests = new Map();
  const subject = Object.freeze({ id: sessionId });
  const invocation = new AsyncLocalStorage();
  const gateway = ctx.typertGateway;
  const service = ctx.userQuestions;
  const { openStream, resolveParameter } = gateway;
  const { attachWait } = service;
  const endpoint = 'userQuestions/attachWait';

  // Use the original descriptor, authentication and validation. Only this
  // method needs a subject for a Rust-owned root that has no live JS Agent.
  gateway.openStream = function (request, control) {
    if (request.namespace === 'userQuestions' && request.method === 'attachWait'
      && request.peer?.principal?.kind === 'owner' && request.args?.agentId === sessionId) {
      return invocation.run(subject, () => openStream.call(this, request, control));
    }
    return openStream.call(this, request, control);
  };
  gateway.resolveParameter = function (parameter, args, name) {
    if (invocation.getStore() === subject && name === endpoint && parameter.lookup === 'agent'
      && parameter.wire === 'agentId' && args.agentId === sessionId) return subject;
    return resolveParameter.call(this, parameter, args, name);
  };
  service.attachWait = async function* (agent, callId, signal) {
    if (agent !== subject) {
      yield* attachWait.call(this, agent, callId, signal);
      return;
    }
    const request = requests.get(callId);
    if (!request?.timed) return;
    const lifetime = AbortSignal.any([signal, request.lifetime.signal]);
    if (lifetime.aborted) return;
    const claimId = randomUUID();
    try {
      const result = await claim(callId, claimId, true, lifetime);
      if (!Number.isSafeInteger(result?.questionClaimed) || lifetime.aborted) return;
      yield { remainingMs: result.questionClaimed };
      if (!lifetime.aborted) await once(lifetime, 'abort', { signal: lifetime }).catch(() => {});
    } finally {
      void claim(callId, claimId, false, lifetime).catch(() => {});
    }
  };

  function close(callId) {
    requests.get(callId)?.lifetime.abort();
    requests.delete(callId);
  }
  function receive(message) {
    if (message?.sessionId !== sessionId) return;
    if (message.type === 'dshr:question-closed') close(message.callId);
    if (message.type !== 'dshr:question') return;
    const { callId, questions, keyed, remainingMs } = message.request;
    if (requests.has(callId)) return;
    const lifetime = new AbortController();
    const timed = remainingMs !== undefined;
    requests.set(callId, { lifetime, timed });
    const answer = decision => {
      if (!lifetime.signal.aborted) void decide(callId, decision).catch(() => {});
    };
    ctx.typertGateway.startRemoteEvent({
      event: 'user-questions/request',
      context: { value: ctx, subject, agentId: sessionId },
      request: { agent: subject, signal: lifetime.signal, questions, ...(keyed ? {
        wait: { callId, ...(timed ? { timed: true } : {}) },
      } : {}) },
      resolve(outcome) {
        if (outcome.kind === 'result' && Array.isArray(outcome.value?.answers)
          && Buffer.byteLength(JSON.stringify(outcome.value)) < 768 * 1024) {
          answer({ kind: 'submit', answers: outcome.value.answers });
        }
      },
      reject(error) {
        if (error?.code === 'ASK_CANCELLED') answer({ kind: 'dismiss' });
        if (timed && error?.code === 'ASK_TIMED_OUT') answer({ kind: 'expire' });
      },
    });
  }
  process.on('message', receive);
  return () => {
    process.off('message', receive);
    for (const id of requests.keys()) close(id);
    gateway.openStream = openStream;
    gateway.resolveParameter = resolveParameter;
    service.attachWait = attachWait;
  };
}

function normalizeClientTimeZone(zone) {
  if (typeof zone !== 'string' || zone.length > 128) return undefined;
  try {
    const normalized = new Intl.DateTimeFormat('en', { timeZone: zone }).resolvedOptions().timeZone;
    return normalized === 'UTC' || normalized.includes('/') ? normalized : undefined;
  } catch {
    return undefined;
  }
}

function mountDelegation(ctx, path) {
  let queued;
  let collecting = false;
  let dirty = false;
  let closed = false;
  let last;
  function digest(name) {
    try {
      return createHash('sha256').update(readFileSync(join(ctx.profileContext.dir, name))).digest('hex');
    } catch (error) {
      if (error.code === 'ENOENT') return null;
      throw error;
    }
  }
  const profile = () => [digest('package.json'), digest('cordis.patch.yml')];

  async function publish() {
    queued = undefined;
    collecting = true;
    dirty = false;
    try {
      const stamp = profile();
      const service = ctx.get('subagents');
      const globals = [...ctx.loader.entries()].filter(({ fiber }) => fiber?.uid != null).map(({ options }) => options);
      const presets = Object.create(null);
      const presetOrder = [];
      const tools = delegationTools(ctx, service, globals, []);
      const goalToolsFor = (key) => ['get_goal', 'create_goal', 'update_goal'].filter(name => ctx.tools.get(name, key));
      const teamSettings = (rows, key) => {
        const service = rows.find(row => row.name === '@deepseek-ai/dsh-agent-team');
        if (!service || !ctx.get('agentTeams') || !rows.some(row => row.name === '@deepseek-ai/dsh-tool-agent-team')
          || !['team_task_create', 'team_task_list', 'team_task_get', 'team_task_update'].every(name => ctx.tools.get(name, key))) {
          return undefined;
        }
        return { maxTasks: service.config?.maxTasks ?? 256, defaultEnabled: service.config?.defaultEnabled ?? false };
      };
      const todoParallel = (rows, key) => {
        if (!ctx.tools.get('todo_write', key)) return undefined;
        const value = rows.find(row => row.name === '@deepseek-ai/dsh-tool-todo')?.config?.allowParallelInProgress;
        return typeof value === 'boolean' ? value : undefined;
      };
      const questionConfig = (rows, key) => {
        if (!ctx.get('userQuestions') || !ctx.tools.get('ask_user_question', key)) return undefined;
        const row = rows.find(row => row.name === '@deepseek-ai/dsh-tool-ask-user');
        if (!row) return undefined;
        const mode = row.config?.mode ?? 'legacy';
        const timeout = row.config?.timeout ?? 120;
        if (['legacy', 'timed'].includes(mode) && (timeout === -1 || Number.isInteger(timeout) && timeout >= 1 && timeout <= 2_147_483)) {
          return { mode, timeout };
        }
      };
      const webTools = (rows, key) => {
        const providers = ctx.get('web')?.listProviders();
        const tool = rows.find(row => row.name === '@deepseek-ai/dsh-tool-web');
        if (!providers || !tool) return undefined;
        const fetchEnabled = !!ctx.tools.get('web_fetch', key);
        const searchEnabled = !!ctx.tools.get('web_search', key);
        if (!fetchEnabled && !searchEnabled) return undefined;
        const web = rows.find(row => row.name === '@deepseek-ai/dsh-web');
        const sections = ctx.get('settings')?.describe();
        const value = ns => sections?.find(row => row.ns === ns)?.value;
        const configured = value('web');
        const fetchRow = rows.find(row => row.name === '@deepseek-ai/dsh-web-fetch-http');
        const fetch = fetchRow && fetchEnabled && providers.fetch.some(provider => provider.id === 'http')
          ? fetchRow.config ?? {} : undefined;
        const searchRow = rows.find(row => row.name === '@deepseek-ai/dsh-web-search-deepseek');
        const fetchProvider = configured?.fetchProvider ?? web?.config?.fetchProvider ?? process.env.DSH_WEB_FETCH_PROVIDER;
        const searchProvider = configured?.searchProvider ?? web?.config?.searchProvider ?? process.env.DSH_WEB_SEARCH_PROVIDER;
        const settings = (row, namespace, fields) => {
          const config = { ...row.config, ...value(namespace) };
          // Save only the configuration fields that the worker accepts. Credential values stay in the credential store.
          return Object.fromEntries(fields.filter(field => config[field] !== undefined).map(field => [field, config[field]]));
        };
        let search;
        if (searchRow && searchEnabled
          && providers.search.some(provider => provider.id === 'deepseek-official')) {
          search = settings(searchRow, 'web-search-deepseek', ['apiKeyEnv', 'baseURL', 'model', 'apiVersion', 'maxTokens', 'maxUses']);
        }
        const apiRow = rows.find(row => row.name === '@deepseek-ai/dsh-web-deepseek-api');
        const api = apiRow && (fetchEnabled && providers.fetch.some(provider => provider.id === 'deepseek-fetch-api')
          || searchEnabled && providers.search.some(provider => provider.id === 'deepseek-search-api'))
          ? settings(apiRow, 'web-deepseek-api', ['count', 'searchRequestsPerSecond', 'sendOriginalQuestion',
            'searchBilling', 'fetchBilling', 'searchBaseURL', 'searchApiKeyEnv', 'fetchBaseURL', 'fetchApiKeyEnv'])
          : undefined;
        return { tool: tool.config ?? null, fetch, search, api, fetchEnabled, searchEnabled, fetchProvider, searchProvider,
          timeoutPolicy: rows.some(row => row.name === '@deepseek-ai/dsh-tool-call-timeout-policy') };
      };
      const shellTools = (rows, key) => {
        const tool = ctx.tools.get('pwsh', key);
        if (!tool) return undefined;
        const persistent = rows.some(row => row.name === '@deepseek-ai/dsh-tool-pwsh-persistent')
          && !Object.hasOwn(tool.parameters ?? {}, 'description');
        const timeoutPolicy = rows.some(row => row.name === '@deepseek-ai/dsh-tool-call-timeout-policy');
        if (persistent) {
          const mounts = {};
          for (const [id, name] of [
            ['subprocess', 'dsh-subprocess-local'], ['sandbox', 'dsh-sandbox-local'],
            ['pty', 'dsh-terminal'], ['terminal-pwsh', 'dsh-terminal-bash'],
            ['persistent-pwsh', 'dsh-tool-pwsh-persistent'],
          ]) {
            const row = rows.find(row => row.name === `@deepseek-ai/${name}`
              && (id !== 'terminal-pwsh' || row.config?.shellDialect === 'pwsh'));
            if (!row) return undefined;
            mounts[id] = row.config ?? null;
          }
          return { tools: ['pwsh'], mounts, timeoutPolicy, persistent };
        }
        const jobTools = ['job_list', 'job_output', 'job_kill'].filter(name => ctx.tools.get(name, key));
        const dependencies = [
          ['subprocess', 'dsh-subprocess-local'], ['sandbox', 'dsh-sandbox-local'],
          ['pwsh-sandbox', 'dsh-pwsh-sandbox'], ['shell-env', 'dsh-shell-env'], ['tool-pwsh', 'dsh-tool-pwsh'],
          ...(jobTools.length ? [['jobs', 'dsh-jobs-local'], ['tool-jobs', 'dsh-tool-jobs']] : []),
        ];
        const mounts = {};
        for (const [id, name] of dependencies) {
          const row = rows.find(row => row.name === `@deepseek-ai/${name}`);
          if (!row) return undefined;
          mounts[id] = row.config ?? null;
        }
        const controller = rows.find(row => row.name === '@deepseek-ai/dsh-api-job-controller');
        if (jobTools.length && controller) {
          mounts['job-controller'] = controller.config ?? null;
        }
        return { tools: ['pwsh', ...jobTools], mounts, timeoutPolicy };
      };
      const goalTools = goalToolsFor(undefined);
      const globalGoalCommand = goalCommand(ctx, undefined) !== undefined;
      const globalCompactPolicy = compactPolicy(ctx, globals, [], undefined);
      const globalPlanSection = planSection(ctx, globals, [], undefined);
      const presentLimit = (rows, key) => {
        const row = rows.find(row => row.name === '@deepseek-ai/dsh-tool-present');
        if (!row || !ctx.tools.get('present', key)) return undefined;
        const limit = row.config?.maxFiles ?? 8;
        return Number.isSafeInteger(limit) && limit > 0 ? limit : undefined;
      };
      const skillSettings = (rows, key) => {
        const tool = rows.find(row => row.name === '@deepseek-ai/dsh-tool-skill');
        if (!tool || !ctx.get('skills') || !ctx.tools.get('skill', key)) return undefined;
        const activeConfig = (name) => {
          const row = rows.find(row => row.name === name);
          return row ? row.config ?? {} : undefined;
        };
        const filesystem = activeConfig('@deepseek-ai/dsh-skill-filesystem');
        const packagedExpression = "process.getBuiltinModule('node:path').join(process.getBuiltinModule('node:path').dirname(process.getBuiltinModule('node:module').createRequire(baseUrl).resolve('@deepseek-ai/dsh-agent-preset/package.json')), 'skills')";
        const custom = filesystem?.customSkillDirs;
        const packagedPreset = Array.isArray(custom) && custom.some(path => path?.__jsExpr === packagedExpression);
        let office = activeConfig('@deepseek-ai/dsh-skill-office');
        const officeEnvironment = "ctx.get('profileContext')?.name === 'desktop' && process.env.DSH_PRIMARY_RUNTIME ? 'workspace-dependencies' : 'user'";
        if (office?.pythonEnvironment?.__jsExpr === officeEnvironment) {
          office = { ...office, pythonEnvironment: ctx.get('profileContext')?.name === 'desktop' && process.env.DSH_PRIMARY_RUNTIME
            ? 'workspace-dependencies' : 'user' };
        }
        return { registry: activeConfig('@deepseek-ai/dsh-skill') ?? {}, tool: tool.config ?? {},
          filesystem: packagedPreset ? { ...filesystem, customSkillDirs: custom.filter(path => path?.__jsExpr !== packagedExpression) } : filesystem,
          packagedPreset, office, badge: activeConfig('@deepseek-ai/dsh-skill-badge') };
      };
      const workspaceDependencies = (rows, key) => {
        const row = rows.find(row => row.name === '@deepseek-ai/dsh-tool-workspace-dependencies');
        return row?.config?.source?.__jsExpr === 'process.env.DSH_PRIMARY_RUNTIME'
          && row.config.root?.__jsExpr === "dshHomePath('dsh-runtimes', 'dsh-primary-runtime')"
          && Boolean(ctx.tools.get('load_workspace_dependencies', key));
      };
      const officeTools = (rows, key) => {
        const tool = rows.find(row => row.name === '@deepseek-ai/dsh-tool-office');
        const kit = rows.find(row => row.name === '@deepseek-ai/dsh-office-kit');
        if (!tool || !kit || !ctx.get('officeKit')
            || !['office_render', 'office_convert', 'office_recalculate'].every(name => ctx.tools.get(name, key))) return undefined;
        return { tool: tool.config ?? {}, kit: kit.config ?? {} };
      };
      const registry = ctx.get('agentPresets');
      if (registry) {
        const roster = await registry.compositionInventory();
        for (const preset of roster) {
          if (preset.broken !== undefined) continue;
          try {
            await using scope = await registry.acquireScope(preset.id);
            const document = await registry.readDocument(preset.id);
            const scoped = await presetRows(document.content, preset.rows);
            const active = [...scoped, ...globals];
            const executor = active.find(row => row.name === '@deepseek-ai/dsh-tool-executor-ptc'
              || row.name === '@deepseek-ai/dsh-tool-executor-native');
            const ptcRuntime = active.find(row => row.name === '@deepseek-ai/dsh-ptc-runtime-node');
            const search = active.find(row => row.name === '@deepseek-ai/dsh-tool-fs-search');
            const dependencies = workspaceDependencies(active, scope.key);
            const office = officeTools(active, scope.key);
            const delegation = delegationTools(ctx, service, globals, scoped, scope.key);
            const subagentNames = new Set([
              ...(delegation.spawnDepth !== null ? ['subagent'] : []),
              ...(delegation.forkDepth !== null ? ['subagent_fork'] : []),
              ...(delegation.modelDiscovery ? ['list_subagent_models'] : []),
              ...(delegation.control ? ['list_agents', 'wait_agent', 'send_message'] : []),
              ...(delegation.interrupt ? ['interrupt_agent'] : []),
            ]);
            presets[preset.id] = { name: document.name ?? null,
              nativeTools: ['read', 'write', 'edit', 'glob', 'grep', 'skill'].filter(name => ctx.tools.get(name, scope.key))
                .concat(dependencies ? ['load_workspace_dependencies'] : [],
                  office ? ['office_render', 'office_convert', 'office_recalculate'] : []),
              ptc: executor?.name === '@deepseek-ai/dsh-tool-executor-ptc' && ptcRuntime && ctx.get('ptcRuntime') ? {
                executor: executor.config ?? null, runtime: ptcRuntime.config ?? null,
                search: search?.config ?? null,
                subagentBindings: ctx.tools.schemas(scope.key).flatMap(schema => {
                  if (!subagentNames.has(schema.name)) return [];
                  const tool = ctx.tools.executable(schema.name, scope.key);
                  return tool ? [{ ...schema, output: tool.output.schema }] : [];
                }),
              } : null,
              goalTools: goalToolsFor(scope.key),
              team: teamSettings(active, scope.key),
              todoParallel: todoParallel(active, scope.key),
              presentMaxFiles: presentLimit(active, scope.key),
              skills: skillSettings(active, scope.key),
              workspaceDependencies: dependencies,
              office,
              questions: questionConfig(active, scope.key),
              web: webTools(active, scope.key),
              shell: shellTools(active, scope.key),
              goalCommand: goalCommand(ctx, scope.key) !== undefined,
              compactPolicy: compactPolicy(ctx, globals, scoped, scope.key),
              planSection: planSection(ctx, globals, scoped, scope.key),
              tools: delegation };
            presetOrder.push(preset.id);
          } catch (error) {
            ctx.logger.warn(`DSHR subagent preset ${preset.id}: ${error.message}`);
          }
        }
      }
      if (closed || dirty) return;
      if (JSON.stringify(stamp) !== JSON.stringify(profile())) {
        dirty = true;
        return;
      }
      const selection = ctx.get('subagentModelSelection')?.current();
      const allowedModels = selection?.enabled ? selection.allowedModels : null;
      const defaultPreset = Object.hasOwn(presets, registry?.defaultId) ? registry.defaultId : null;
      const codingTools = ctx.get('settings')?.describe().find(row => row.ns === 'ui-settings')?.value?.enabled === true;
      const workspaceChanges = globals.find(row => row.name === '@deepseek-ai/dsh-workspace-changes');
      const workspaceChangesActive = ctx.get('workspaceChanges') !== undefined;
      const snapshot = JSON.stringify({ version: 1, profile: stamp, tools, goalTools, goalCommand: globalGoalCommand,
        teamCatalog: true, team: teamSettings(globals, undefined),
        mcpAvailable: hasMcpServers(ctx),
        sessionExport: ctx.get('commands')?.list(undefined).some(({ definitionId }) => definitionId === exportCommandId) === true,
        sessionFeedback: Boolean(ctx.get('sessionFeedback') && ctx.get('messageFeedback')),
        feedbackCommand: ctx.get('commands')?.list(undefined).some(({ definitionId }) => definitionId === feedbackCommandId) === true,
        workspaceOpen: globals.some(({ id, name }) => id === 'open-in-app' && name === '@deepseek-ai/dsh-host-open-in-app'),
        todoParallel: todoParallel(globals, undefined),
        presentCatalog: true, presentMaxFiles: presentLimit(globals, undefined),
        skillCatalog: true, skills: skillSettings(globals, undefined),
        workspaceDependencyCatalog: true, workspaceDependencies: workspaceDependencies(globals, undefined),
        officeCatalog: !globals.some(row => row.name === '@deepseek-ai/dsh-office-kit') || Boolean(ctx.get('officeKit')),
        office: officeTools(globals, undefined),
        workspaceChangesCatalog: !workspaceChanges || workspaceChangesActive,
        workspaceChanges: workspaceChangesActive ? workspaceChanges?.config ?? {} : null,
        questions: questionConfig(globals, undefined),
        web: webTools(globals, undefined), webApiCatalog: true,
        shell: shellTools(globals, undefined), shellCatalog: true, persistentShellCatalog: true,
        jobControllerCatalog: true,
        compactPolicy: globalCompactPolicy, compactCatalog: true, planSection: globalPlanSection, planCatalog: true,
        presets, allowedModels, defaultPreset, presetOrder, codingTools, programCatalog: true, programSearchCatalog: true });
      if (snapshot === last) return;
      const staging = `${path}.${randomUUID()}.tmp`;
      try {
        writeFileSync(staging, snapshot, { flag: 'wx' });
        renameSync(staging, path);
      } finally {
        rmSync(staging, { force: true });
      }
      last = snapshot;
      if (process.connected) process.send({ type: 'dshr:preset-catalog-changed' }, () => {});
    } catch (error) {
      ctx.logger.warn(`DSHR subagent activation snapshot: ${error.message}`);
    } finally {
      collecting = false;
      if (!closed && dirty) refresh();
    }
  }
  function refresh() {
    dirty = true;
    if (!closed && !collecting && queued === undefined) queued = setImmediate(publish);
  }
  ctx.on('tools/change', refresh, { global: true });
  ctx.on('web/providers-changed', refresh, { global: true });
  ctx.on('commands/change', refresh, { global: true });
  ctx.on('plugin-manager/changed', refresh, { global: true });
  ctx.on('settings/document-updated', refresh, { global: true });
  ctx.inject(['mcpManager'], scope => scope.effect(() => {
    const controller = new AbortController();
    const watch = async () => {
      let available;
      for await (const servers of scope.mcpManager.watch(controller.signal)) {
        const next = servers.some(({ status }) => status.state !== 'disabled');
        if (next !== available) refresh();
        available = next;
      }
    };
    void watch().catch(() => { if (!controller.signal.aborted) refresh(); });
    return () => {
      controller.abort();
      refresh();
    };
  }, 'DSHR MCP catalog readiness'));
  ctx.inject(['workspaceChanges'], (scope) => scope.effect(() => {
    refresh();
    return refresh;
  }, 'DSHR workspace recorder catalog readiness'));
  ctx.inject(['officeKit'], (scope) => scope.effect(() => {
    refresh();
    return refresh;
  }, 'DSHR Office catalog readiness'));
  ctx.effect(() => {
    refresh();
    return () => {
      closed = true;
      clearImmediate(queued);
    };
  }, 'DSHR Desktop subagent activation snapshot');
}

let presetYaml;
async function presetRows(content, live) {
  presetYaml ??= (async () => {
    const anchor = join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules',
      '@deepseek-ai', 'dsh-agent-preset-registry', 'package.json');
    const require = createRequire(anchor);
    const { load } = require('js-yaml');
    const { entryListSchema } = await import(pathToFileURL(require.resolve('@deepseek-ai/cordis-plugin-include')));
    return text => load(text, { schema: entryListSchema });
  })();
  const parse = await presetYaml;
  const enabled = live.filter(row => row.enabled === true);
  function flatten(entries) {
    return entries.flatMap(row => {
      if (!row || typeof row.id !== 'string') return [];
      if (row.group === true && Array.isArray(row.config)) return flatten(row.config);
      return enabled.some(entry => entry.entryId === row.id && entry.moduleName === row.name) ? [row] : [];
    });
  }
  return flatten(parse(content));
}

function delegationTools(ctx, service, globals, scoped, key) {
  const active = (rows, id, moduleName) => {
    const matches = rows.filter(row => row.id === id && row.name === moduleName);
    return matches.length === 1 ? matches[0] : undefined;
  };
  const serviceRow = active(globals, 'subagent', '@deepseek-ai/dsh-subagent');
  const maxActive = service?.config?.maxActiveSubagents?.get?.() ?? serviceRow?.config?.maxActiveSubagents ?? 8;
  const from = name => ctx.tools.get(name, key) === ctx.tools.get(name) ? globals : scoped;
  const binding = (kind, id, name) => {
    const row = active(from(name), id, '@deepseek-ai/dsh-tool-subagent');
    const provider = active(globals, `subagent-${kind}-in-process`, `@deepseek-ai/dsh-subagent-${kind}-in-process`);
    if (!service || !serviceRow || !provider || !row || !ctx.tools.get(name, key)
      || typeof service.getProvider(kind)?.prepareContinuable !== 'function') return null;
    const { provider: providerName, toolName, modelSelection, modelDiscovery, maxDepth, ...custom } = row.config ?? {};
    if (providerName !== kind || toolName !== name || Object.keys(custom).length !== 0
      || (kind === 'fork' && (modelSelection === true || modelDiscovery === true))) return null;
    const limit = service.resolveMaxDepth(maxDepth);
    return limit === 0 || limit === 1 ? { depth: limit, modelSelection, modelDiscovery } : null;
  };
  const control = Boolean(service && serviceRow && ['list_agents', 'wait_agent', 'send_message'].every(name =>
    ctx.tools.get(name, key) && active(from(name), 'tool-subagent-control', '@deepseek-ai/dsh-tool-subagent-control')));
  const interrupt = control && Boolean(ctx.tools.get('interrupt_agent', key)
    && active(from('interrupt_agent'), 'tool-subagent-control', '@deepseek-ai/dsh-tool-subagent-control'));
  if (!Number.isSafeInteger(maxActive) || maxActive < 1) {
    return { spawnDepth: null, forkDepth: null, maxActive: 8, control: false, interrupt: false };
  }
  const spawn = binding('spawn', 'tool-subagent', 'subagent');
  const fork = binding('fork', 'tool-subagent-fork', 'subagent_fork');
  const modelDiscovery = Boolean(spawn?.modelDiscovery && ctx.tools.get('list_subagent_models', key)
    && from('list_subagent_models') === from('subagent'));
  return { spawnDepth: spawn?.depth ?? null, forkDepth: fork?.depth ?? null, maxActive, control, interrupt,
    ...(spawn?.modelSelection === true ? { spawnModelSelection: true } : {}),
    ...(modelDiscovery ? { modelDiscovery: true } : {}) };
}

function mountSubagentRoutes(ctx, sessionId, journal, attachments, mutate, lifetime) {
  const inFlight = new Map();
  const admittedReceipts = new Map();
  const ownsChild = (id) => typeof id === 'string' && id !== sessionId && journal()?.forId(id) !== undefined;
  const unauthorized = (failure, childSessionId) => failure('subagent/unauthorized', '子代理不属于当前会话树。', { childSessionId });
  const prompt = registerUnaryRoute(ctx, 'subagents/prompt', async ({ request }, signal, failure) => {
    const { childSessionId, requestId, delivery, content } = request ?? {};
    if (typeof childSessionId !== 'string' || !childSessionId.trim() || typeof requestId !== 'string'
      || !requestId.trim() || requestId.length > 128 || !['queue', 'steer'].includes(delivery) || !Array.isArray(content)) {
      return failure('gateway/bad-request', '子代理消息参数无效。', {});
    }
    if (!ownsChild(childSessionId)) return unauthorized(failure, childSessionId);
    if (!content.every(validPromptPart)) {
      return failure('subagent/attachment-invalid', '附件或文本格式无效。', { reason: 'INVALID_PROMPT_CONTENT' });
    }
    const hasAttachment = content.some(({ type }) => type !== 'text');
    if (!hasAttachment && !content.some(({ text }) => text.trim())) {
      return failure('gateway/bad-request', '消息必须包含非空白文本。', {});
    }
    const clientTimeZone = normalizeClientTimeZone(request.clientTimeZone);
    if (request.clientTimeZone !== undefined && clientTimeZone === undefined) {
      return failure('subagent/invalid-time-zone', '客户端时区须为 UTC 或有效的 IANA 时区。', { value: request.clientTimeZone });
    }
    if (signal.aborted) return failure('gateway/cancelled', '子代理消息已取消。', {});
    const key = JSON.stringify([childSessionId, requestId]);
    let operation = inFlight.get(key);
    if (!operation) {
      operation = (async () => {
        const known = admittedReceipts.get(key) ?? await journal()?.forId(childSessionId)?.promptReceipt(requestId, lifetime);
        if (known !== undefined) return { childPrompt: known };
        const deliver = (admitted) => {
          const submitted = { requestId, clientTimeZone, content: admitted };
          if (Buffer.byteLength(JSON.stringify(submitted)) > 768 * 1024) return 'oversize';
          return mutate('dshr:turn', { operation: 'childPrompt', childSessionId, submitted, placement: delivery }, lifetime, null);
        };
        const staged = attachments();
        const result = hasAttachment ? await staged?.submit(childSessionId, requestId, content, deliver)
          : await deliver(content.map(({ text }) => ({ type: 'text', text })));
        if (typeof result?.childPrompt === 'string') admittedReceipts.set(key, result.childPrompt);
        return result;
      })().catch((error) => error?.isDSHRemoteError === true ? error : undefined).finally(() => inFlight.delete(key));
      inFlight.set(key, operation);
    }
    const result = await operation;
    if (typeof result?.childPrompt === 'string') return { ok: true, value: { messageId: result.childPrompt } };
    if (result === 'childUnauthorized') return unauthorized(failure, childSessionId);
    if (result === 'childNotResumable') return failure('subagent/not-resumable', '当前子代理无法续接。', { childSessionId });
    if (result === 'unsupportedImageModel') return failure('subagent/attachment-invalid', '当前模型不支持图片输入。', { reason: 'MODEL_DOES_NOT_SUPPORT_IMAGES' });
    if (result === 'workspaceArchived') return failure('gateway/bad-request', '请先取消归档。', {});
    if (result === 'oversize') return failure('gateway/bad-request', '消息超过兼容窗口的长度限制。', {});
    if (result?.isDSHRemoteError === true) return failure('subagent/attachment-invalid', result.message, result.details);
    return failure('subagent/delivery-unavailable', 'Rust Core 暂时无法接收子代理消息。', { childSessionId });
  });
  const interrupt = registerUnaryRoute(ctx, 'subagents/interruptByUser', async ({ childSessionId }, signal, failure) => {
    if (typeof childSessionId !== 'string' || !childSessionId.trim()) return failure('gateway/bad-request', '子代理 ID 无效。', {});
    if (!ownsChild(childSessionId)) return unauthorized(failure, childSessionId);
    const result = await mutate('dshr:turn', { operation: 'childInterrupt', childSessionId }, signal);
    return result === 'accepted' ? { ok: true, value: { accepted: true } } : failure('gateway/internal', '无法停止当前子代理。', {});
  });
  return () => {
    if (typeof prompt === 'function') prompt();
    if (typeof interrupt === 'function') interrupt();
  };
}

function mountMessageFeedback(service, getJournal, persist, signal) {
  const original = service.withSession;
  if (typeof original !== 'function') throw new Error('Incompatible original message feedback storage');
  const retry = Symbol('feedback changed before commit');
  // The original service still validates the request, assigns versions and runs the Remote.
  // The selected Rust session owns the committed view and the write lease.
  service.withSession = async (sessionId, write, operation) => {
    const absent = { ok: false, error: { code: 'session-not-found', sessionId } };
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const synced = await persist(sessionId);
      if (synced === 'unavailable') return absent;
      if (synced !== 'accepted') throw new Error('DSHR could not read message feedback');
      const journal = getJournal()?.forId(sessionId);
      if (!journal) return absent;
      const view = await journal.observe({ projectionMode: 'none', signal });
      try {
        const events = view.events;
        return await operation(events, async event => {
          if (event === undefined) return;
          if (!write) throw new Error('A read-only feedback operation attempted to write');
          const messageId = event.data.item?.messageId ?? event.data.messageId;
          const last = events.findLast(({ type, data }) => data.sessionId === sessionId
            && ((type === 'feedback/message-put' && data.item?.messageId === messageId)
              || (type === 'feedback/message-delete' && data.messageId === messageId)));
          const expectedVersion = last?.type === 'feedback/message-put' ? last.data.item.version : null;
          const result = await persist(sessionId, { kind: 'message', expectedVersion, event });
          if (result?.feedback === 'retry') throw retry;
          if (result?.feedback !== 'committed') throw new Error('DSHR could not commit message feedback');
        });
      } catch (error) {
        if (error !== retry) throw error;
      } finally {
        view[Symbol.dispose]();
      }
    }
    throw new Error('The selected message feedback changed during the request');
  };
  return () => { service.withSession = original; };
}

function registerUnaryRoute(ctx, endpoint, handle) {
  return ctx.connection.fetch.register({
    path: `/api/${endpoint}`,
    methods: ['POST'],
    requestBody: 'buffered',
    async fetch(request) {
      if (request.headers.get('content-type')?.split(';', 1)[0]?.trim().toLowerCase() !== 'application/json') {
        return new Response(null, { status: 415 });
      }
      const body = await request.json().catch(() => null);
      if (body?.type !== 'client-request' || body.method !== endpoint || typeof body.rpcId !== 'string') {
        return new Response(null, { status: 400 });
      }
      const failure = (code, message, details = { endpoint }) => ({ ok: false, error: { code, message, details } });
      const result = await handle(body.payload?.args ?? {}, request.signal, failure);
      return Response.json({ type: 'server-response', rpcId: body.rpcId, result });
    },
  });
}

async function* mergeControl(openHost, signal, sessionId, ownedKeys, projections, listeners) {
  const lifetime = new AbortController();
  const active = AbortSignal.any([signal, lifetime.signal]);
  const iterator = openHost(active)[Symbol.asyncIterator]();
  let wake = Promise.withResolvers();
  let host;
  const sent = new Map();
  const notify = () => wake.resolve();
  const pull = () => iterator.next().then(
    (item) => { host = { item }; notify(); },
    (error) => { host = { error }; notify(); },
  );
  listeners.add(notify);
  active.addEventListener('abort', notify, { once: true });
  try {
    const opening = await iterator.next();
    if (opening.done || active.aborted) return;
    yield opening.value;
    pull();
    while (!active.aborted) {
      const next = Array.from(projections.values())
        .filter(({ key, seq }) => seq > (sent.get(key) ?? -1))
        .sort((left, right) => left.seq - right.seq)[0];
      if (next) {
        const { key, seq, val } = next;
        sent.set(key, seq);
        yield { type: 'projection', sessionId, seq, changes: [{ key, val }] };
      } else if (host) {
        if ('error' in host) throw host.error;
        const { item } = host;
        host = undefined;
        if (item.done) return;
        pull();
        let frame = item.value;
        if (frame.type === 'projection' && frame.sessionId === sessionId) {
          frame = { ...frame, changes: frame.changes.filter(({ key }) =>
            !ownedKeys.has(key) || (key === 'title' && !projections.has(key))) };
          if (!frame.changes.length) continue;
        }
        yield frame;
      } else {
        await wake.promise;
        wake = Promise.withResolvers();
      }
    }
  } finally {
    listeners.delete(notify);
    active.removeEventListener('abort', notify);
    lifetime.abort();
    await iterator.return?.();
  }
}
