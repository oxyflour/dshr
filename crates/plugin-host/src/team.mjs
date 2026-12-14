import { setTimeout as delay } from 'node:timers/promises';
import { AsyncLocalStorage } from 'node:async_hooks';
import { isDeepStrictEqual } from 'node:util';

const PLAN_REVIEW_TOOL = 'exit_plan_mode';
const ASK_TOOL = 'ask_user_question';
const PRESENT_TOOL = 'present';

export function createTeamHandlers(ctx, loadDsh, onSnapshot, installSessionRoute, createWorkflowActivation, files, withFetchAudit) {
  let grants;
  let emitAgentEvent;
  let activeControl;
  let activeProgram;
  let ptcExecutor;
  let ptcRegistry;
  let desktopChildProgram = false;
  let desktopTeamRelay;
  let desktopTeamBoard = false;
  let mcpInstructions = [];
  const questionCall = new AsyncLocalStorage();
  const shellCall = new AsyncLocalStorage();

  async function desktopTeamTools(settings) {
    const [{ name, inject, apply, Config }, { HarnessError }] = await Promise.all([
      loadDsh('dsh-tool-agent-team'), loadDsh('dsh-error'),
    ]);
    return { name, inject, Config, apply(context, options) {
      const tools = { register(tool, registration) {
        if (!settings.program) return context.tools.register(tool, registration);
        return context.tools.register({ ...tool, async execute(args, exec) {
          const scope = activeProgram;
          if (!scope || scope.agent !== exec.agent || scope.args.name !== 'run_code'
              || exec.rootCallId !== scope.args.callId || !grants.has(tool.name)) {
            throw Error('Team tool is outside the active program');
          }
          const { result } = await scope.route.withHostEvents(startSeq => {
            exec.signal.throwIfAborted();
            return programCallback(scope, 'program/team', {
              name: tool.name, subCallId: exec.callId, arguments: args, startSeq,
            });
          });
          if (result.isError === true) {
            const { message, info } = result.error;
            if (!info) throw Error(message);
            const error = new HarnessError(message, info.code);
            error.name = info.name;
            throw error;
          }
          if (result.isError !== false || !Object.hasOwn(result, 'value')) throw Error('invalid Team result');
          return result.value;
        } }, registration);
      } };
      apply(new Proxy(context, { get(target, key) {
        if (key === 'tools') return tools;
        if (key === 'agentTeams' && desktopTeamRelay === 'member') {
          // Rust granted these definitions for this live child. Operations still run on the
          // original service with its exact caller and the root's current task projection.
          return { isEnabled: agent => agent?.session.header.origin === 'subagent' };
        }
        const value = Reflect.get(target, key, target);
        return typeof value === 'function' ? value.bind(target) : value;
      } }), options);
    } };
  }

  async function mountProgramShell(mounts, config) {
    const [pwsh, { SandboxEscalationError }, { HarnessError }] = await Promise.all([
      loadDsh('dsh-tool-pwsh'), loadDsh('dsh-sandbox'), loadDsh('dsh-error'),
    ]);
    const managedJobs = config.grants.some(name => name !== 'pwsh');
    let shellTail = Promise.resolve();
    function wrap({ name, inject, apply, Config }) {
      return { name, inject, Config, apply(context, options) {
        const tools = { register(tool, registration) {
          return context.tools.register({ ...tool, async execute(args, exec) {
            const scope = activeProgram;
            if (!scope || scope.agent !== exec.agent || scope.args.name !== 'run_code'
              || scope.args.callId !== exec.rootCallId || !grants.has(tool.name)) {
              throw Error('PowerShell or job dispatch is outside the active program');
            }
            async function dispatch() {
              let receipt = await scope.route.withHostEvents(startSeq => {
                exec.signal.throwIfAborted();
                return programCallback(scope, 'program/shell', {
                  subCallId: exec.callId, name: tool.name, arguments: args, startSeq,
                });
              });
              while (receipt.pending) {
                await delay(40);
                receipt = await scope.route.withHostEvents(startSeq => programCallback(scope, 'program/shell-poll', {
                  subCallId: exec.callId, startSeq, cancelled: exec.signal.aborted,
                }));
              }
              return receipt;
            }
            const pending = managedJobs ? shellTail.then(dispatch) : dispatch();
            if (managedJobs) shellTail = pending.then(() => undefined, () => undefined);
            const receipt = await pending;
            if (receipt.failure) {
              const message = receipt.message.replace(/^Error: /, '');
              if (receipt.failure.name === 'SandboxEscalationError') {
                throw new SandboxEscalationError(message, receipt.failure.code);
              }
              throw new Error(message);
            }
            exec.signal.throwIfAborted();
            if (!managedJobs) {
              return shellCall.run({ scope, mode: receipt.mode }, () => tool.execute(receipt.arguments, exec));
            }
            const result = receipt.result;
            if (result.isError) {
              const { message, info } = result.error;
              if (!info) throw new Error(message);
              if (info.name === 'SandboxEscalationError') throw new SandboxEscalationError(message, info.code);
              const error = new HarnessError(message, info.code);
              error.name = info.name;
              if (info.reason !== undefined) error.reason = info.reason;
              throw error;
            }
            return result.value;
          } }, registration);
        } };
        const scoped = new Proxy(context, { get(target, key) {
          if (key === 'tools') return tools;
          const value = Reflect.get(target, key, target);
          return typeof value === 'function' ? value.bind(target) : value;
        } });
        apply(scoped, options ?? {});
      } };
    }
    if (managedJobs) {
      mounts.push(['dsh-jobs-local', config.jobs],
        [wrap(await loadDsh('dsh-tool-jobs')), config['tool-jobs']]);
    }
    mounts.push(['dsh-pwsh-sandbox', config['pwsh-sandbox']],
      ['dsh-shell-env', { dshHome: config.home, ...config['shell-env'] }],
      [wrap(pwsh), managedJobs ? config['tool-pwsh']
        : { ...config['tool-pwsh'], enableRunInBackground: false, promoteOnTimeout: false }]);
  }

  async function mountProgramWeb(settings) {
    await mountWebAuth(ctx, loadDsh, settings);
    const search = new AsyncLocalStorage();
    ctx.on('tools/execute', (exec, next) => {
      if (!settings.grants.includes(exec.name)) return next();
      const scope = activeProgram;
      if (!scope || scope.agent !== exec.agent || exec.rootCallId !== scope.args.callId) {
        throw Error('web dispatch is outside the active program');
      }
      return search.run({ name: exec.name, scope, audits: [] }, () => withFetchAudit(auditFetch, () => ctx.agents.withInitiator(scope.agent, next)));
    });
    ctx.on('session/event', (session, event) => {
      if (event.type !== WEB_SEARCH_AUDIT) return;
      const call = search.getStore();
      if (call?.scope.agent.session === session) call.audits.push(event.data);
    });
    async function auditFetch(resource, init) {
      const call = search.getStore();
      if (call && needsWebAudit(call, init, settings.searchAudit)) {
        const at = call.audits.findIndex(audit => audit.endpoint === resource && JSON.stringify(audit.body) === init?.body);
        if (at === -1) throw Error('original program search request did not match its audit');
        call.audits.splice(at, 1);
        if (!await ctx.sessions.flush(call.scope.agent.session)) throw Error('could not commit the nested web search request');
        init.signal?.throwIfAborted();
      }
    }
  }

  async function programPresentPlugin() {
    const [{ name, inject, apply, Config }, { FsError }, { ToolArgsError }] = await Promise.all([
      loadDsh('dsh-tool-present'), loadDsh('dsh-fs'), loadDsh('dsh-tools'),
    ]);
    const delivery = new AsyncLocalStorage();
    function targetFor(path) {
      const target = delivery.getStore()?.files.get(path);
      if (!target) throw Error('file lookup is outside the verified presentation');
      return target;
    }
    const regular = Object.freeze({ type: 'file' });
    function verifiedTarget(target) {
      if (!delivery.getStore()?.targets.has(target)) throw Error('unknown presentation file target');
      return target;
    }
    const fs = {
      lstat(path) { targetFor(path); return regular; },
      resolve: targetFor,
      stat(target) { verifiedTarget(target); return regular; },
      processPath(target) { return verifiedTarget(target).path; },
    };
    return { name, inject, Config, apply(context, options) {
      const tools = { register(tool, registration) {
        return context.tools.register({ ...tool, async execute(args, exec) {
          const scope = activeProgram;
          if (!scope || scope.args.name !== 'run_code' || scope.agent !== exec.agent
              || scope.args.callId !== exec.rootCallId || !grants.has(PRESENT_TOOL)) {
            throw Error('presentation is outside the active program');
          }
          if (!await ctx.sessions.flush(scope.agent.session)) throw Error('could not commit the nested presentation dispatch');
          exec.signal.throwIfAborted();
          const receipt = await programCallback(scope, 'program/present', { subCallId: exec.callId, arguments: args });
          if (receipt.failure?.name === 'ToolArgsError') throw new ToolArgsError([receipt.message]);
          if (receipt.failure) throw new FsError(receipt.message, receipt.failure.code);
          exec.signal.throwIfAborted();
          const files = new Map(args.files.map(({ path }, index) => [path, Object.freeze({ path: receipt.files[index].path })]));
          return delivery.run({ files, targets: new Set(files.values()) }, () => tool.execute(args, exec));
        } }, registration);
      } };
      apply({
        get agents() { return context.get('agents'); },
        get workingDirectory() { return context.get('workingDirectory'); },
        on: context.on.bind(context),
        fs,
        tools,
      }, options);
    } };
  }

  const officeTools = loadDsh.registryRelease
    ? ['document_render', 'document_convert', 'document_recalculate']
    : ['office_render', 'office_convert', 'office_recalculate'];
  async function relayedProgramTools(packageName, names, operation, office = false) {
    const { name, Config, apply } = await loadDsh(packageName);
    return { name, Config, inject: ['tools'], apply(context, config) {
      // The Rust turn runs the original tool in a worker outside the program's IPC channel.
      const relay = { register(tool, registration) {
        const toolName = tool.name;
        if (!names.includes(toolName)) throw Error(`unexpected tool in ${packageName}`);
        return context.tools.register({ ...tool, async execute(args, exec) {
          const scope = activeProgram;
          if (!scope || scope.args.name !== 'run_code' || scope.agent !== exec.agent || scope.args.callId !== exec.rootCallId
              || !grants.has(toolName) || office && scope.args.officeActive !== true) {
            throw Error(`${toolName} is outside the active program`);
          }
          if (!await ctx.sessions.flush(scope.agent.session)) throw Error(`could not commit the nested ${toolName} dispatch`);
          exec.signal.throwIfAborted();
          const result = await programCallback(scope, operation, { name: toolName, subCallId: exec.callId, arguments: args });
          if (result.isError === true) throw Error(result.error.message);
          if (result.isError !== false || !result.value) throw Error(`invalid nested ${toolName} result`);
          return result.value;
        } }, office ? { ...registration, when: ({ agent }) => activeProgram?.args.officeActive === true
            && activeProgram.agent === agent } : registration);
      } };
      apply({ on() {}, effect(fn) { if (loadDsh.registryRelease) fn(); },
        agents: { list: () => [] }, tools: { ...relay, include(source) {
          for (const tool of source.getAll()) relay.register(tool);
        } } }, config);
    } };
  }

  function mountProgramMcp(config) {
    return { name: 'dshr-program-mcp', inject: ['tools'], apply(context) {
      for (const { name, description, parameters, output } of config.tools) {
        const projections = new WeakMap();
        context.tools.register({
          name, description, parameters,
          ...(['list_mcp_resources', 'list_mcp_resource_templates', 'read_mcp_resource',
            'schedule_list', 'schedule_view'].includes(name)
            ? { isConcurrencySafe: () => true } : {}),
          output: { schema: output, render: () => [] },
          projectContent(exec, result) {
            const projection = projections.get(exec);
            if (!result.isError && projection && isDeepStrictEqual(result.value, projection.value)) {
              return projection.content;
            }
          },
          async execute(args, exec) {
            const scope = activeProgram;
            if (!scope || scope.args.name !== 'run_code' || scope.agent !== exec.agent
                || scope.args.callId !== exec.rootCallId || !grants.has(name)) {
              throw Error('Desktop tool is outside the active program');
            }
            if (!await ctx.sessions.flush(scope.agent.session)) throw Error('could not commit the nested Desktop tool dispatch');
            const call = { subCallId: exec.callId };
            exec.signal.throwIfAborted();
            await programCallback(scope, 'program/mcp-start', { ...call, name, arguments: args });
            let settled = false;
            const pages = [];
            try {
              for (;;) {
                exec.signal.throwIfAborted();
                const reply = await programCallback(scope, 'program/mcp-poll', call);
                if (reply) {
                  if (typeof reply.part !== 'string' || typeof reply.more !== 'boolean') throw Error('invalid nested MCP response page');
                  pages.push(reply.part);
                  if (reply.more) continue;
                  settled = true;
                  exec.signal.throwIfAborted();
                  const result = JSON.parse(pages.join(''));
                  if (result.isError === true) throw Error(result.error.message);
                  if (result.isError !== false || !Object.hasOwn(result, 'value') || !Array.isArray(result.content)) {
                    throw Error('invalid nested MCP result');
                  }
                  projections.set(exec, result);
                  return result.value;
                }
                await delay(35, undefined, { signal: exec.signal });
              }
            } finally {
              if (!settled) await programCallback(scope, 'program/mcp-cancel', call);
            }
          },
        });
      }
    } };
  }

  function mountProgramSubagents(bindings, HarnessError) {
    const activations = new Set(['subagent', 'subagent_fork']);
    function render(name, args, value) {
      if (activations.has(name)) return `started subagent ${value.name}`;
      if (name === 'list_agents') return value.map(row =>
        `${row.name} [${row.status}]${row.description === undefined ? '' : ` — ${row.description}`}`).join('\n');
      if (name === 'send_message') return `message delivered to agent ${args.agent}`;
      if (name === 'interrupt_agent') return `interrupt requested for agent ${args.agent}`;
      return name === 'list_subagent_models' ? value : JSON.stringify(value);
    }
    return { name: 'dshr-program-subagents', inject: ['tools'], apply(context) {
      for (const { name, description, parameters, output } of bindings) {
        context.tools.register({
          name, description, parameters,
          isConcurrencySafe: () => activations.has(name) || name === 'list_agents' || name === 'list_subagent_models',
          output: {
            schema: output,
            render: (args, value) => [{ type: 'text', text: render(name, args, value) }],
            ...(activations.has(name) && { presentationMeta: (_args, value) => ({ kind: value.kind, name: value.name }) }),
          },
          async execute(args, exec) {
            const scope = activeProgram;
            if (!scope || scope.args.name !== 'run_code' || scope.agent !== exec.agent
                || scope.args.callId !== exec.rootCallId || !grants.has(name)) {
              throw Error('subagent is outside the active program');
            }
            let result = await scope.route.withHostEvents(startSeq => {
              exec.signal.throwIfAborted();
              return programCallback(scope, 'program/subagent', { name, subCallId: exec.callId, arguments: args, startSeq });
            });
            while (result.pending === true) {
              await delay(35, undefined, { signal: exec.signal }).catch(error => {
                if (!exec.signal.aborted) throw error;
              });
              result = await scope.route.withHostEvents(startSeq => programCallback(scope, 'program/subagent-wait', {
                subCallId: exec.callId, startSeq, cancelled: exec.signal.aborted,
              }));
              exec.signal.throwIfAborted();
            }
            if (result.isError === true) {
              const error = new HarnessError(result.error.message, result.error.code);
              error.name = result.error.name;
              throw error;
            }
            if (result.isError !== false || !Object.hasOwn(result, 'value')) {
              throw Error('invalid native subagent receipt');
            }
            return result.value;
          },
        });
      }
    } };
  }

  async function relayQuestions(scope, callId, questions, signal, keyed, remainingMs) {
    if (!scope || typeof callId !== 'string') throw Error('question is outside an active tool call');
    if (scope.args.name === 'run_code' && !await ctx.sessions.flush(scope.agent.session)) {
      throw Error('could not commit the nested question dispatch');
    }
    const request = { callId, questions: questions.map(({ id, question, header, options, multiSelect }) => ({
      id, question, header, options: options?.map(({ label, description }) => ({ label, description })), multiSelect,
    })), keyed, remainingMs };
    signal.throwIfAborted();
    await programCallback(scope, 'question/open', { request });
    let decision;
    try {
      for (;;) {
        signal.throwIfAborted();
        ({ decision } = await programCallback(scope, 'question/poll', { questionCallId: callId }));
        if (decision !== null) return decision;
        await delay(40, undefined, { signal });
      }
    } finally {
      await programCallback(scope, 'question/close', { questionCallId: callId, continued: decision?.kind === 'expire' });
    }
  }

  async function open(settings, benchmark = false) {
    const started = benchmark ? performance.now() : undefined;
    const isolatedProgram = settings.fileOnlyProgram === true;
    if (isolatedProgram && (!settings.program || settings.teamTools && settings.desktopTeam !== true
      || settings.controlTools || settings.workflow)) {
      throw Error('File-only programs cannot initialize collaboration services');
    }
    desktopChildProgram = isolatedProgram && settings.desktopChildProgram === true;
    desktopTeamRelay = settings.desktopTeamRelay;
    desktopTeamBoard = settings.desktopTeamBoard === true;
    const mounts = [
      ...(loadDsh.registryRelease ? [[(await loadDsh('dsh-session-data')).SessionDataService],
        ['dsh-session-projection'], ['dsh-session-store']] : [['dsh-session'], ['dsh-session-projection']]),
      ['dsh-agent'], ['dsh-system-prompt'],
      ['dsh-fs-local', { cwd: settings.workspace }],
      ['dsh-working-directory', { defaultDirectory: settings.workspace }],
    ];
    // Team task owner lookups use the committed catalog. The active session route still owns every flush.
    if (!isolatedProgram || settings.teamTools) mounts.push(
      ['dsh-session-persistence-jsonl', { root: settings.root, compression: settings.compression }],
      ['dsh-session-query-sqlite', { path: ':memory:', openAt: 'never' }],
      ['dsh-subagent', settings.subagent],
    );
    mounts.push(['dsh-tools']);
    if (!loadDsh.registryRelease || !settings.program) {
      mounts.push(['dsh-tool-executor-native', settings['tool-executor-native']]);
    }
    if (typeof settings.desktopTodoParallel === 'boolean' && isolatedProgram) {
      mounts.push(['dsh-tool-todo', { allowParallelInProgress: settings.desktopTodoParallel }]);
    }
    if (settings.desktopPresent) {
      if (!isolatedProgram) throw Error('Desktop file presentation requires an isolated program');
      mounts.push([await programPresentPlugin(), settings.desktopPresent]);
    }
    if (settings.desktopSkill) {
      if (!isolatedProgram) throw Error('Desktop skills require an isolated program');
      mounts.push([await relayedProgramTools('dsh-tool-skill', ['skill'], 'program/skill'), settings.desktopSkill]);
    }
    if (settings.desktopWorkspaceDependencies) {
      if (!isolatedProgram) throw Error('Workspace dependencies require an isolated program');
      mounts.push([await relayedProgramTools('dsh-tool-workspace-dependencies', ['load_workspace_dependencies'],
        'program/workspace-dependencies'), settings.desktopWorkspaceDependencies]);
    }
    if (settings.desktopOffice) {
      if (!isolatedProgram) throw Error('Office tools require an isolated program');
      const pkg = loadDsh.registryRelease ? 'dsh-tool-document' : 'dsh-tool-office';
      mounts.push([await relayedProgramTools(pkg, officeTools, 'program/office', true), settings.desktopOffice]);
    }
    if (settings.desktopMcp) {
      if (!isolatedProgram) throw Error('Desktop MCP tools require an isolated program');
      mounts.push([mountProgramMcp(settings.desktopMcp)]);
      mcpInstructions = settings.desktopMcp.instructions;
    }
    if (settings.desktopSubagents) {
      if (!isolatedProgram) throw Error('Desktop subagents require an isolated program');
      const { HarnessError } = await loadDsh('dsh-error');
      mounts.push([mountProgramSubagents(settings.desktopSubagents, HarnessError)]);
    }
    if (settings.desktopWeb) {
      if (!isolatedProgram) throw Error('Desktop Web tools require an isolated program');
      const { tool, mounts: providers, grants: webTools } = settings.desktopWeb;
      for (const { id, config } of providers) mounts.push([`dsh-${id}`, config]);
      mounts.push(['dsh-tool-web', { ...tool, fetch: webTools.includes('web_fetch'), search: webTools.includes('web_search') }]);
    }
    if (settings.desktopWeb?.timeoutPolicy || settings.desktopShell?.timeoutPolicy) {
      mounts.push(['dsh-tool-call-timeout-policy']);
    }
    if (settings.desktopPlan || settings.desktopQuestions) {
      if (settings.desktopPlan && !isolatedProgram) throw Error('Desktop plan review requires an isolated program');
      const { UserQuestionError } = await loadDsh('dsh-user-questions');
      ctx.provide('userQuestions', {
        async ask({ agent, questions, signal, wait }) {
          const scope = activeProgram;
          const [question] = questions;
          if (scope?.agent === agent && scope && question?.intent === undefined && settings.desktopQuestions) {
            if (!questions.length) throw new UserQuestionError('ask_user_question requires at least one question', 'EMPTY_QUESTIONS');
            const answer = await relayQuestions(scope, questionCall.getStore(), questions, signal, wait !== undefined);
            if (answer.kind === 'dismiss') throw new UserQuestionError('The user closed the questions.', 'ASK_CANCELLED');
            return { answers: answer.answers };
          }
          const subCallId = question?.intent?.callId;
          if (!scope || agent !== scope.agent || questions.length !== 1
              || question.intent?.kind !== 'plan-review' || typeof subCallId !== 'string') {
            throw Error('plan review is outside the authorized program call');
          }
          if (!await ctx.sessions.flush(agent.session)) throw Error('could not commit the plan review dispatch');
          signal.throwIfAborted();
          await programCallback(scope, 'program/plan-review/open', { subCallId, plan: question.detail });
          let decision;
          for (;;) {
            signal.throwIfAborted();
            ({ decision } = await programCallback(scope, 'program/plan-review/poll', { subCallId }));
            if (decision !== null) break;
            await delay(40, undefined, { signal });
          }
          if (decision.kind === 'dismiss') {
            scope.dismissedPlanReview = true;
            throw new UserQuestionError('The user closed the plan review.', 'ASK_CANCELLED');
          }
          if (decision.kind === 'approve') {
            return { answers: [{ id: question.id, selected: [question.intent.approve] }] };
          }
          if (decision.kind !== 'keepPlanning') throw Error('unknown plan review decision');
          return { answers: [{ id: question.id, selected: ['Keep planning'],
            ...(decision.feedback == null ? {} : { custom: decision.feedback }) }] };
        },
        async askTimed({ agent, questions, signal }, callId, timeoutMs) {
          const scope = activeProgram;
          if (!scope || scope.agent !== agent || callId !== questionCall.getStore()) {
            throw new UserQuestionError('question caller is not live', 'CALLER_NOT_LIVE');
          }
          if (!questions.length) throw new UserQuestionError('ask_user_question requires at least one question', 'EMPTY_QUESTIONS');
          const answer = await relayQuestions(scope, callId, questions, signal, true, timeoutMs);
          if (answer.kind === 'expire') return { pending: true, callId };
          if (answer.kind === 'dismiss') throw new UserQuestionError('The user closed the questions.', 'ASK_CANCELLED');
          return { answers: answer.answers };
        },
      });
    }
    if (settings.desktopPlan) {
      mounts.push(['dsh-plan-mode', settings.desktopPlan]);
    }
    if (settings.desktopQuestions) {
      const { name, inject, apply } = await loadDsh('dsh-tool-ask-user');
      mounts.push([{ name, inject, apply(scope) {
        // The legacy plugin's service request omits its tool call ID.
        // Carry the executor's ID through the original tool without changing its schema.
        apply({
          get userQuestions() { return scope.get('userQuestions'); },
          tools: { register(tool) {
            scope.tools.register({ ...tool, execute(args, exec) {
              return questionCall.run(exec.callId, () => tool.execute(args, exec));
            } });
          } },
        }, settings.desktopQuestions);
      } }]);
    }
    if (settings.teamTools) mounts.push(['dsh-agent-team', settings['agent-team']],
      [desktopTeamRelay ? await desktopTeamTools(settings) : 'dsh-tool-agent-team', settings['tool-agent-team']]);
    if (settings.controlTools) {
      mounts.push(['dsh-tool-subagent-control', settings['tool-subagent-control']]);
      ({ emitAgentEvent } = await loadDsh('dsh-agent'));
    }
    if (settings.workflow || settings.program) {
      ctx.provide('sandboxPolicy', {
        defaultMode: 'workspace-write',
        resolve({ session } = {}) {
          const scope = activeProgram;
          if (!scope || session !== scope.agent.session) throw Error('script execution requires the active Rust session policy');
          const shell = shellCall.getStore();
          const mode = shell?.scope === scope ? shell.mode : scope.args.mode;
          return { mode, workspaceRoot: settings.workspace, sessionId: session.id };
        },
      });
      // 0.3 defaults to a persistent REPL. Rust authorizes one fresh runtime per call.
      const runtime = settings['ptc-runtime'];
      if (runtime?.executionMode != null && runtime.executionMode !== 'per-call') {
        throw Error('Program tools require per-call execution');
      }
      mounts.push(['dsh-subprocess-local', settings.desktopShell ? settings.desktopShell.subprocess : settings.subprocess],
        ['dsh-sandbox-local', settings.desktopShell ? settings.desktopShell.sandbox : settings.sandbox],
        ['dsh-ptc-runtime-node', loadDsh.registryRelease ? { ...runtime, executionMode: 'per-call' } : runtime]);
    }
    if (settings.desktopShell) {
      if (!isolatedProgram) throw Error('Desktop PowerShell requires an isolated program');
      await mountProgramShell(mounts, settings.desktopShell);
    }
    if (settings.workflow) {
      mounts.push(['dsh-workflow-ptc', settings['workflow-ptc']],
        ['dsh-tool-workflow', { ...settings['tool-workflow'], enableRunInBackground: false }]);
    }
    const packages = await Promise.all(mounts.map(async ([name, config]) => {
      const module = typeof name === 'string' ? await loadDsh(name) : name;
      return [module.default ?? module, config];
    }));
    const imported = benchmark ? performance.now() : undefined;
    for (const [plugin, config] of packages) await ctx.plugin(plugin, config ?? undefined);
    if (settings.desktopWeb) await mountProgramWeb(settings.desktopWeb);
    const dependencies = ['agents', 'sessions', 'tools'];
    if (!isolatedProgram || settings.teamTools) dependencies.push('sessionQuery', 'subagents');
    if (settings.teamTools) dependencies.push('agentTeams');
    if (settings.workflow || settings.program) dependencies.push('ptcRuntime', 'sandbox', 'workingDirectory');
    if (settings.workflow) dependencies.push('workflowEngine');
    for (const dependency of dependencies) {
      if (ctx.get(dependency) === undefined) throw Error('Collaboration tool dependency did not activate: ' + dependency);
    }
    const mounted = benchmark ? performance.now() : undefined;
    grants = new Set(settings.grants);
    if (files) {
      const definitions = await files.programDefinitions(settings.programFiles, async (name, args, execution) => {
        const scope = activeProgram;
        if (!scope || scope.agent !== execution.agent || scope.args.name !== 'run_code' ||
          execution.rootCallId !== scope.args.callId || !grants.has(name)) {
          throw Error('filesystem dispatch is outside the authorized program');
        }
        const owner = { subCallId: execution.callId, name };
        const relay = (op, fields) => programCallback(scope, op, { ...fields, ...owner });
        if (!await ctx.sessions.flush(scope.agent.session)) throw Error('could not commit the nested filesystem dispatch');
        await relay('program/file-begin', { arguments: args });
        return { session: scope.agent.id, callId: execution.callId, name, cwd: scope.args.cwd,
          arguments: JSON.stringify(args),
          policy: Object.freeze({ mode: scope.args.mode, workspaceRoot: settings.workspace, sessionId: scope.agent.id }),
          callHost: (op, fields) => relay('program/file-operation', { op, fields }),
          finish: success => relay('program/file-end', { success }),
        };
      });
      for (const tool of definitions) ctx.tools.register(tool);
    }
    if (settings.program && loadDsh.registryRelease) {
      const { PtcToolRegistry, renderToolsSdk } = await loadDsh('dsh-tool-registry-ptc');
      const { projectToolSchema } = await loadDsh('dsh-tools');
      // The registry resolves bindings itself in 0.3. Filter both lookup paths
      // before inclusion so execution and the generated SDK share Rust grants.
      class GrantedRegistry extends PtcToolRegistry {
        include(source) {
          const allowed = (name, scope) => grants.has(name) && (!officeTools.includes(name)
            || scope === undefined || activeProgram?.agent === scope && activeProgram.args.officeActive === true);
          return super.include({
            get: (name, scope) => allowed(name, scope) ? source.get(name, scope) : undefined,
            getAll: scope => source.getAll(scope).filter(tool => allowed(tool.name, scope)),
          });
        }
      }
      ptcRegistry = new GrantedRegistry(ctx, {
        name: 'run_code', config: settings['tool-executor-ptc'] ?? undefined, host: 'bound',
      });
      ptcRegistry.mountRoot();
      ptcExecutor = {
        describe: () => ({ schemas: ptcRegistry.getAll().map(tool => projectToolSchema(tool, false)) }),
        sections: [{ text: tools => renderToolsSdk(tools.map(tool => ({
          ...projectToolSchema(tool, false), output: tool.output.schema,
        })), ctx.ptcRuntime.programFormat) }],
        execute: input => ctx.tools.execute(input),
      };
    } else if (settings.program) {
      const { PtcExecutor } = await loadDsh('dsh-tool-executor-ptc');
      ptcExecutor = new PtcExecutor(ctx, settings['tool-executor-ptc'] ?? undefined);
    }
    if (settings.workflow || settings.program) {
      const originalEnsure = ctx.workingDirectory.ensure.bind(ctx.workingDirectory);
      ctx.workingDirectory.ensure = (agent, signal) => {
        if (!activeProgram || activeProgram.agent !== agent) return originalEnsure(agent, signal);
        signal?.throwIfAborted();
        return activeProgram.args.cwd;
      };
    }
    if (settings.workflow) {
      const activate = await createWorkflowActivation(loadDsh);
      const service = ctx.subagents;
      const getProvider = service.getProvider.bind(service);
      service.getProvider = name => name === 'spawn' && activeProgram ? service : getProvider(name);
      const originalActivation = service.startActivation.bind(service);
      service.startActivation = async request => {
        const scope = activeProgram;
        if (!scope || scope.agent !== request.parent) return originalActivation(request);
        return activate(request, scope.args.cwd, (operation, packet) => programCallback(scope, operation, packet));
      };
    }
    if (!isolatedProgram && (grants.has('send_message') || grants.has('interrupt_agent'))) {
      const { SubagentError } = await loadDsh('dsh-subagent');
      const service = ctx.subagents;
      const owner = (agent, tool, target) => {
        const route = activeControl;
        if (!route || route.agent !== agent || route.args.name !== tool || agent.id === target) {
          throw new SubagentError(`${tool} requires another subagent in this tree`, 'UNAUTHORIZED');
        }
        return route;
      };
      const relay = async (route, operation, fields) => {
        const { agent, args, callHost } = route;
        const result = await callHost(operation, {
          session: agent.id, generation: args.generation, callId: args.callId, ...fields,
        });
        if (result.error) throw new SubagentError(result.error.message, result.error.code);
        return result;
      };
      // The isolated Node registry still resolves names and renders the locked tools.
      // The Rust parent is the sole owner of the child write lease and cancel signal.
      service.sendMessage = async (agent, target, content, { signal }) => {
        signal.throwIfAborted();
        const route = owner(agent, 'send_message', target);
        if (content.length !== 1 || content[0].type !== 'text') throw Error('Expected one text relay');
        const { messageId } = await relay(route, 'subagent/send', { target, message: content[0].text });
        if (typeof messageId !== 'string' || !messageId) throw Error('Missing committed subagent message ID');
        return messageId;
      };
      service.interrupt = (target, authority) => {
        if (authority.kind !== 'ancestor') throw new SubagentError('Only the active ancestor may interrupt', 'UNAUTHORIZED');
        const route = owner(authority.agent, 'interrupt_agent', target);
        route.interrupted = relay(route, 'subagent/interrupt', { target });
        void route.interrupted.catch(() => {});
      };
    }
    if (benchmark) return {
      importsMs: imported - started,
      mountMs: mounted - imported,
      bindingsMs: performance.now() - mounted,
    };
  }

  async function programCallback(scope, operation, fields = {}) {
    const { agent, args, callHost } = scope;
    const reply = await callHost(operation, { session: agent.id, generation: args.generation,
      callId: args.callId, ...fields });
    if (typeof reply?.error === 'string') throw Error(reply.error);
    return reply;
  }

  async function withAgent(args, callHost, action) {
    if (!grants || (args.member && !desktopTeamBoard)
        || (args.header.origin === 'subagent' && desktopTeamRelay !== 'member'
          && (!desktopChildProgram || (args.name !== undefined && args.name !== 'run_code')))) {
      throw Error('Team tools need an active root session or a delegated Desktop member');
    }
    if (desktopTeamRelay === 'member' && !ptcExecutor && args.name !== undefined) {
      throw Error('Standard member calls must be relayed by Rust');
    }
    return onSnapshot(args, async (session, start) => {
      const route = installSessionRoute(session, start, args.generation, callHost, ctx);
      const agent = { id: session.id, session, ctx, status: 'running', inbox: { nextStep: [] } };
      const detach = ctx.agents.enter(agent);
      const controller = new AbortController();
      const signal = controller.signal;
      const monitorDone = new AbortController();
      let monitor;
      if (args.name === 'workflow' || args.name === 'run_code' || args.name === ASK_TOOL) {
        activeProgram = { agent, args, callHost, route };
        const scope = activeProgram;
        monitor = (async () => {
          try {
            for (;;) {
              const { cancelled } = await programCallback(scope, `${args.name}/isCancelled`);
              if (cancelled) {
                controller.abort(Error('parent step aborted'));
                return;
              }
              await delay(80, undefined, { signal: monitorDone.signal });
            }
          } catch (error) {
            if (!monitorDone.signal.aborted) controller.abort(error);
          }
        })();
      }
      const detachChildren = [];
      try {
        for (const id of args.runningChildren ?? []) {
          detachChildren.push(ctx.agents.enter({ id, session: { id }, ctx, status: 'running' }));
        }
        if (args.startup) await ctx.agents.announce(agent, 'startup', signal);
        async function run(caller) {
          const toolSet = loadDsh.registryRelease ? {
            view: scope => new Map((ptcRegistry?.bindings(scope ?? caller) ?? ctx.tools.getAll(scope ?? caller))
              .map(tool => [tool.name, tool])),
            dispose() {},
          } : await ctx.tools.resolve({ agent: caller, signal, modelSelection: args.modelSelection });
          try {
            const granted = {
              view(scope) {
                return new Map([...toolSet.view(scope)].filter(([name]) => grants.has(name)));
              },
            };
            const result = await action(caller, signal, granted);
            const checkpoint = route.expectedSeq();
            if (route.durableSeq() !== checkpoint && (!await ctx.sessions.flush(session) || route.durableSeq() !== checkpoint)) {
              throw Error('Team flush did not account for all events');
            }
            return { ...result, nextSeq: checkpoint };
          } finally {
            toolSet.dispose();
          }
        }
        if (!args.member) return await run(agent);
        return await onSnapshot(args.member, async childSession => {
          if (childSession.header.origin !== 'subagent' || childSession.id === agent.id
            || childSession.header.parentSession !== agent.id || typeof args.member.name !== 'string') {
            throw Error('invalid Team member snapshot');
          }
          const child = { id: childSession.id, session: childSession, ctx, status: 'running', inbox: { nextStep: [] } };
          const detachChild = ctx.agents.enter(child);
          const service = ctx.subagents;
          const rootOf = service.rootOf;
          const namesOf = service.namesOf;
          service.rootOf = caller => caller === child && ctx.agents.get(child.id) === child
            ? agent : rootOf.call(service, caller);
          service.namesOf = caller => caller === child && ctx.agents.get(child.id) === child
            ? { self: args.member.name, parent: 'lead' } : namesOf.call(service, caller);
          try {
            return await run(child);
          } finally {
            service.rootOf = rootOf;
            service.namesOf = namesOf;
            await detachChild();
          }
        }, ctx);
      } finally {
        monitorDone.abort();
        await monitor;
        activeProgram = undefined;
        try {
          for (const off of detachChildren.reverse()) await off();
          await detach();
        }
        finally { await route.dispose(); }
      }
    }, ctx);
  }

  return {
    open,
    describe(args, callHost) {
      return withAgent(args, callHost, async (agent, signal, toolSet) => {
        const assembly = await ctx.systemPrompt.assemble({
          agent, scope: agent, signal, modelSelection: args.modelSelection, toolSet,
          ...(ptcRegistry && { toolStep: { agent, declarations: ctx.tools.getAll(agent) } }),
        });
        const schemas = assembly.tools.filter(schema => grants.has(schema.name));
        const policy = assembly.sections.find(section => section.name === 'team:policy')?.text;
        const identity = assembly.contexts.find(section => section.name === 'subagent:identity')?.text;
        if (ptcExecutor) {
          const definitions = [...toolSet.view(agent).values()].filter(tool => tool.name !== PLAN_REVIEW_TOOL);
          const direct = assembly.sections.find(section => section.name === 'tools:ptc-only')?.text;
          const instructions = tools => [policy, identity, direct, ...ptcExecutor.sections
            .map(({ text }) => typeof text === 'function' ? text(tools) : text), ...mcpInstructions].filter(Boolean);
          // Prepare the later plan-mode SDK without making the binding callable
          // on this step. The 0.3 registry hides it until the agent enters plan mode.
          const plan = ptcRegistry
            ? ptcRegistry.bindings().find(tool => tool.name === PLAN_REVIEW_TOOL && grants.has(tool.name))
            : toolSet.view(agent).get(PLAN_REVIEW_TOOL);
          const names = new Set(definitions.map(tool => tool.name));
          const office = (ptcRegistry?.bindings() ?? ctx.tools.definitions(agent)).filter(tool => names.has(tool.name)
            || officeTools.includes(tool.name) && grants.has(tool.name));
          return { schemas: ptcExecutor.describe(definitions).schemas, instructions: instructions(definitions),
            ...(plan === undefined ? {} : { planInstructions: instructions([...definitions, plan]) }),
            ...(office.length === definitions.length ? {} : { officeInstructions: instructions(office),
              ...(plan === undefined ? {} : { officePlanInstructions: instructions([...office, plan]) }) }) };
        }
        const workflow = grants.has('workflow') ? assembly.sections.find(section => section.name === 'tool:workflow')?.text : undefined;
        return { schemas, instructions: [policy, identity, workflow].filter(text => schemas.length && text) };
      });
    },
    execute(args, callHost) {
      if (!grants?.has(args.name)) throw Error('Team call is outside the grant');
      if (ptcExecutor && args.name !== 'run_code') throw Error('PTC bindings are only callable inside the program');
      return withAgent(args, callHost, async (agent, signal, toolSet) => {
        const control = { agent, args, callHost };
        activeControl = control;
        try {
          const input = { agent, signal, toolSet, calls: [
            { type: 'tool-call', id: args.callId, name: args.name, arguments: args.arguments },
          ] };
          const execution = ptcExecutor ? ptcExecutor.execute(input) : ctx.tools.execute(input);
          const pending = args.watchInbox ? callHost('agent/inbox/wait', {
            session: agent.id, generation: args.generation, callId: args.callId,
          }).then(({ ids }) => {
            if (!Array.isArray(ids) || ids.some(id => typeof id !== 'string')) throw Error('Invalid pending inbox IDs');
            if (ids.length) {
              agent.inbox.nextStep = ids.map(id => ({ id }));
              emitAgentEvent(ctx, agent, 'agent/inbox/inserted', { message: agent.inbox.nextStep[0] });
            }
          }) : undefined;
          const [batch] = await Promise.all([execution, pending]);
          await control.interrupted;
          const [settled] = batch.results;
          if (batch.results.length !== 1 || settled.callId !== args.callId ||
              (batch.concluded && !activeProgram?.dismissedPlanReview) ||
              (batch.additionalContexts.length && args.officeActive !== true && args.mcpActive !== true)) {
            throw Error('Team tool result does not match the dispatched call');
          }
          return { ...settled, ...(batch.concluded ? { concluded: true } : {}),
            ...(batch.additionalContexts.length ? { additionalContexts: batch.additionalContexts } : {}) };
        } finally {
          activeControl = undefined;
        }
      });
    },
    async dispose() {
      try { await ctx.fiber.dispose(); } finally { await files?.dispose(); }
    },
  };
}
