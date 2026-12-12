import { setTimeout as delay } from 'node:timers/promises';

// The locked runtime acknowledges delivery through sessions.flush(agent.session).
// A private session handle maps that call to Rust's durable inbox receipt.
export function mountSchedule(ctx, request, signal, persistence = process.env.DSHR_COMPAT_SESSION_PERSISTENCE_MODULE) {
  const handles = new WeakMap();
  const { sessions, sessionController } = ctx;
  const flush = sessions.flush;
  const create = sessionController.create;

  // The original scheduler persists each reservation before calling create.
  // Only requests matching that reservation can provision a Rust session here.
  sessionController.create = async function (input) {
    if (typeof input?.sessionId !== 'string' || !input.sessionId.startsWith('session-')
      || input.workspaceId !== undefined) return create.call(this, input);
    const target = await request(input.sessionId, {
      kind: 'reservation', cwd: input.cwd, agentPreset: input.agentPreset,
    });
    if (target === 'scheduleNotReserved') return create.call(this, input);
    if (target !== 'accepted') throw new Error('无法确认自动化任务预留的会话');
    const registry = ctx.get('agentPresets');
    const resolved = await registry?.resolve(input.agentPreset);
    if (resolved?.broken !== undefined) throw new Error(resolved.broken);
    const preset = resolved?.id;
    const result = await request(input.sessionId, {
      kind: 'reservation', cwd: input.cwd, agentPreset: input.agentPreset, create: { preset },
    });
    if (result !== 'accepted') throw new Error('无法创建自动化任务的原生会话');
    return { sessionId: input.sessionId, ...(preset === undefined ? {} : { agentPreset: preset }) };
  };

  async function snapshot(sessionId) {
    const result = await request(sessionId, { kind: 'snapshot' });
    if (result === 'workspaceNotFound') {
      const { SessionPersistenceNotFoundError } = await import(persistence);
      throw new SessionPersistenceNotFoundError(sessionId);
    }
    const { scheduleSnapshot } = result ?? {};
    if (!scheduleSnapshot) throw new Error('无法读取原生会话的自动化任务队列');
    return scheduleSnapshot;
  }

  const dispose = ctx.on('schedule/resolve-agent', async sessionId => {
    const initial = await snapshot(sessionId);
    const state = { receipt: undefined, titled: initial.titled, title: undefined };
    const session = { id: sessionId };
    handles.set(session, state);
    const inbox = {
      nextTurn: initial.pending,
      nextStep: [],
      remove(id) {
        this.nextTurn = this.nextTurn.filter(message => message.id !== id);
      },
    };
    return {
      id: sessionId,
      session,
      inbox,
      status: initial.running ? 'working' : 'idle',
      followup(message) {
        const [block] = message.content ?? [];
        if (message.source?.kind !== 'schedule' || message.role !== 'user'
          || typeof message.id !== 'string' || message.content.length !== 1
          || block?.type !== 'text' || typeof block.text !== 'string') {
          throw new Error('原版自动化任务消息格式无效');
        }
        state.receipt = request(sessionId, {
          kind: 'deliver', reminder: { messageId: message.id, text: block.text, title: state.title },
        }).then(result => result?.scheduleCommitted);
      },
      async whenIdle() {
        const receipt = await state.receipt;
        if (state.receipt && receipt !== 'pending') return;
        let started = initial.running;
        while (!signal.aborted) {
          const current = await snapshot(sessionId);
          if (!current.running && (started || current.pending.length === 0)) return;
          started ||= current.running;
          await delay(200, undefined, { signal });
        }
      },
    };
  });

  sessions.flush = async function (session, ...args) {
    const state = handles.get(session);
    if (!state) return flush.call(this, session, ...args);
    return (await state.receipt) !== undefined;
  };
  const titleBridge = ctx.inject(['sessionTitle'], scope => scope.effect(() => {
    const titles = scope.sessionTitle;
    const { get, rename } = titles;
    titles.get = function (session) {
      const state = handles.get(session);
      if (!state) return get.call(this, session);
      return state.titled ? {} : undefined;
    };
    titles.rename = function (session, title) {
      const state = handles.get(session);
      if (!state) return rename.call(this, session, title);
      const limit = titles.config.maxTitleBytes;
      if (Number.isSafeInteger(limit) && limit > 0) state.title = { text: title, maxBytes: limit };
    };
    return () => {
      titles.get = get;
      titles.rename = rename;
    };
  }, 'DSHR scheduled Session title'));
  return () => {
    dispose();
    sessions.flush = flush;
    sessionController.create = create;
    return titleBridge.dispose();
  };
}
