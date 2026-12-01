import { setTimeout as delay } from 'node:timers/promises';

export function createTeamHandlers(ctx, loadDsh, onSnapshot, installSessionRoute, createWorkflowActivation, files) {
  let grants;
  let emitAgentEvent;
  let activeControl;
  let activeProgram;
  let ptcExecutor;

  async function open(settings, benchmark = false) {
    const started = benchmark ? performance.now() : undefined;
    const isolatedProgram = settings.fileOnlyProgram === true;
    if (isolatedProgram && (!settings.program || settings.teamTools || settings.controlTools || settings.workflow)) {
      throw Error('File-only programs cannot initialize collaboration services');
    }
    const mounts = [
      ['dsh-session'], ['dsh-session-projection'], ['dsh-agent'], ['dsh-system-prompt'],
      ['dsh-fs-local', { cwd: settings.workspace }],
      ['dsh-working-directory', { defaultDirectory: settings.workspace }],
    ];
    // The Rust session route acknowledges every flush of an isolated program.
    // It has no subagent or catalog operations that need a local store.
    if (!isolatedProgram) mounts.push(
      ['dsh-session-persistence-jsonl', { root: settings.root, compression: settings.compression }],
      ['dsh-session-query-sqlite', { path: ':memory:', openAt: 'never' }],
      ['dsh-subagent', settings.subagent],
    );
    mounts.push(['dsh-tools'], ['dsh-tool-executor-native', settings['tool-executor-native']]);
    if (settings.teamTools) mounts.push(['dsh-agent-team', settings['agent-team']],
      ['dsh-tool-agent-team', settings['tool-agent-team']]);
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
          return { mode: scope.args.mode, workspaceRoot: settings.workspace, sessionId: session.id };
        },
      });
      mounts.push(['dsh-subprocess-local', settings.subprocess], ['dsh-sandbox-local', settings.sandbox],
        ['dsh-ptc-runtime-node', settings['ptc-runtime']]);
    }
    if (settings.workflow) {
      mounts.push(['dsh-workflow-ptc', settings['workflow-ptc']],
        ['dsh-tool-workflow', { ...settings['tool-workflow'], enableRunInBackground: false }]);
    }
    const packages = await Promise.all(mounts.map(async ([name, config]) => {
      const module = await loadDsh(name);
      return [module.default ?? module, config];
    }));
    const imported = benchmark ? performance.now() : undefined;
    for (const [plugin, config] of packages) await ctx.plugin(plugin, config ?? undefined);
    const dependencies = ['agents', 'sessions', 'tools'];
    if (!isolatedProgram) dependencies.push('sessionQuery', 'subagents');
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
    if (settings.program) {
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
    if (grants.has('send_message') || grants.has('interrupt_agent')) {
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
    if (args.header.origin === 'subagent' || !grants) throw Error('Team tools need an active root session');
    return onSnapshot(args, async (session, start) => {
      const firstSeq = session.seq;
      const route = installSessionRoute(session, start, args.generation, callHost, ctx);
      const agent = { id: session.id, session, ctx, status: 'running', inbox: { nextStep: [] } };
      const detach = ctx.agents.enter(agent);
      const controller = new AbortController();
      const signal = controller.signal;
      const monitorDone = new AbortController();
      let monitor;
      if (args.name === 'workflow' || args.name === 'run_code') {
        activeProgram = { agent, args, callHost };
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
        const toolSet = await ctx.tools.resolve({ agent, signal, modelSelection: args.modelSelection });
        try {
          const granted = {
            view(scope) {
              return new Map([...toolSet.view(scope)].filter(([name]) => grants.has(name)));
            },
          };
          const result = await action(agent, signal, granted);
          const checkpoint = start + session.seq - firstSeq;
          if (route.durableSeq() !== checkpoint && (!await ctx.sessions.flush(session) || route.durableSeq() !== checkpoint)) {
            throw Error('Team flush did not account for all events');
          }
          return { ...result, nextSeq: checkpoint };
        } finally {
          toolSet.dispose();
        }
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
        });
        const schemas = assembly.tools.filter(schema => grants.has(schema.name));
        const policy = assembly.sections.find(section => section.name === 'team:policy')?.text;
        const identity = assembly.contexts.find(section => section.name === 'subagent:identity')?.text;
        if (ptcExecutor) {
          const definitions = [...toolSet.view(agent).values()];
          const model = ptcExecutor.describe(definitions);
          const sections = ptcExecutor.sections.map(({ text }) => typeof text === 'function' ? text(definitions) : text);
          return { schemas: model.schemas, instructions: [policy, identity, ...sections].filter(Boolean) };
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
          if (batch.results.length !== 1 || settled.callId !== args.callId || batch.concluded || batch.additionalContexts.length) {
            throw Error('Team tool result does not match the dispatched call');
          }
          return settled;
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
