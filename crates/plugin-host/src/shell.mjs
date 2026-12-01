import { tmpdir } from 'node:os';
import { dirname } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';

const packages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
  ['tool-executor-native', 'dsh-tool-executor-native'], ['timeout-policy', 'dsh-tool-call-timeout-policy'],
  ['subprocess', 'dsh-subprocess-local'], ['sandbox', 'dsh-sandbox-local'],
  ['pwsh-sandbox', 'dsh-pwsh-sandbox'], ['shell-env', 'dsh-shell-env'], ['tool-pwsh', 'dsh-tool-pwsh'],
  ['jobs', 'dsh-jobs-local'], ['tool-jobs', 'dsh-tool-jobs'],
  ['workflow-fs', 'dsh-fs-local'], ['ptc-runtime', 'dsh-ptc-runtime-node'],
  ['workflow-ptc', 'dsh-workflow-ptc'], ['tool-workflow', 'dsh-tool-workflow'],
]);
const jobTools = ['job_kill', 'job_list', 'job_output'];

export function createShellHandlers(Context, load, resolveRunner, createWorkflowActivation) {
  const context = new Context();
  let originalSandbox;
  let active;
  let allowed;
  let jobsEnabled;
  let owner;
  let ownerFiber;
  const lifecycle = [];
  const notices = new Map();
  const workflowScopes = new WeakMap();
  const pending = [];
  let response;
  let offset = 0;
  context.provide('agents', { get: id => owner?.id === id ? owner : undefined });
  context.provide('workingDirectory', {
    ensure(agent) {
      const workflow = workflowScopes.get(agent);
      if (workflow) return workflow.cwd;
      if (agent?.session !== active?.session) throw Error('unexpected PowerShell session scope');
      return active.cwd;
    },
  });
  context.provide('sandboxPolicy', {
    defaultMode: 'workspace-write',
    resolve({ session } = {}) {
      if (!active || session !== active.session) throw Error('PowerShell policy requires the Rust session scope');
      return { mode: active.mode, workspaceRoot: active.workspace, sessionId: session.id };
    },
  });

  async function open(settings) {
    const mark = () => settings.measureStartup ? performance.now() : 0;
    const started = mark();
    allowed = settings.tools;
    jobsEnabled = allowed.some(name => jobTools.includes(name));
    if (createWorkflowActivation) {
      const activate = await createWorkflowActivation(load);
      context.provide('subagents', {
        getProvider(name) { return name === 'spawn' ? this : undefined; },
        startActivation(request) {
          const scope = workflowScopes.get(request.parent);
          if (!scope) throw Error('workflow child is outside its active program');
          return activate(request, scope.cwd, (operation, packet) => {
            const ticket = Promise.withResolvers();
            pending.push({ operation, packet: { ...packet, id: scope.id, callId: scope.callId }, ticket });
            return ticket.promise;
          });
        },
      });
    }
    const upstreamAclRunner = settings.nativeAcl ? resolveRunner('@deepseek-ai/dsh-sandbox-windows-acl/runner') : undefined;
    if (settings.profile) {
      const anchor = resolveRunner('@deepseek-ai/dsh/package.json');
      context.provide('profileContext', { name: settings.profile.name, dir: settings.profile.directory ?? dirname(anchor),
        installAnchor: resolveRunner('package.json') });
    }
    const importMs = {};
    const mounts = await Promise.all([...settings.shared, ...settings.mounts].map(async ({ id, config }) => {
      const name = id === 'sandbox' && settings.nativeReadOnlySandbox ? 'dsh-sandbox' : packages.get(id);
      if (name === undefined) throw Error('unsupported PowerShell dependency ' + id);
      const importStarted = mark();
      const module = await load(name);
      if (settings.measureStartup) importMs[id] = mark() - importStarted;
      return { id, config, module };
    }));
    const imported = mark();
    for (const { id, config, module } of mounts) {
      if (id === 'sandbox' && settings.nativeReadOnlySandbox) {
        context.provide('sandbox', {
          async confine(argv, policy, signal) {
            signal?.throwIfAborted();
            if (policy.mode === 'read-only') {
              // The pinned Windows provider selects this runner without probing or creating grants.
              return {
                argv: [process.execPath, upstreamAclRunner, '--workspace', module.canonicalPath(policy.workspaceRoot),
                  '--temp', tmpdir(), '--mode', 'read-only', '--', ...argv],
                enforcement: 'partial',
                denialSignatures: ['access is denied', 'access to the path', 'permission denied', 'operation not permitted'],
                runnerFailureRules: [{ allowedExitCodes: [127], fatalSignatures: ['windows-acl-run: '] }],
              };
            }
            if (originalSandbox === undefined) {
              const { default: provider } = await load(packages.get('sandbox'));
              const scope = new Context();
              try { await scope.plugin(provider); } catch (error) {
                await scope.fiber.dispose();
                throw error;
              }
              originalSandbox = scope;
            }
            return originalSandbox.sandbox.confine(argv, policy, signal);
          },
        });
        continue;
      }
      let options = config ?? undefined;
      if (id === 'tool-pwsh' && !jobsEnabled) options = { ...options, enableRunInBackground: false, promoteOnTimeout: false };
      if (id === 'shell-env') options = { dshHome: settings.home, ...options };
      await context.plugin(module.default ?? module, options);
    }
    if (createWorkflowActivation) {
      const engine = context.workflowEngine;
      const start = engine.start.bind(engine);
      engine.start = request => {
        if (active?.name !== 'workflow' || request.parent !== owner) throw Error('unexpected workflow owner');
        const parent = Object.create(owner);
        workflowScopes.set(parent, active);
        return start({ ...request, parent });
      };
    }
    const mounted = mark();
    if (settings.runner) {
      const { installWindowsJob } = await import(`data:text/javascript;base64,${Buffer.from(settings.windowsJob).toString('base64')}`);
      const provider = context.subprocess;
      const spawn = provider.spawn.bind(provider);
      const upstreamRunner = resolveRunner('@deepseek-ai/dsh-subprocess-local/runner');
      const trace = settings.measureJob ? (_, mode) => {
        console.error('DSHR_NATIVE_JOB');
        if (mode === 'read-only') console.error('DSHR_NATIVE_ACL');
        if (mode === 'workspace-write') console.error('DSHR_NATIVE_WRITE_ACL');
      } : undefined;
      provider.spawn = spec => {
        const undo = installWindowsJob(settings.runner, upstreamRunner, trace, upstreamAclRunner, settings.nativeWriteAcl);
        try { return spawn(spec); } finally { undo(); }
      };
    }
    const { schemas } = context.tools.selectExecutor().describe(context.tools.definitions());
    const selected = schemas.filter(schema => allowed.includes(schema.name));
    if (selected.length !== allowed.length) throw Error('missing original PowerShell or job tool registration');
    if (settings.expectedSchemas) {
      const declarations = selected.map(({ name, description, parameters }) => ({ name, description, parameters }));
      if (!isDeepStrictEqual(JSON.parse(JSON.stringify(declarations)), settings.expectedSchemas)) {
        throw Error('original PowerShell declaration differs from the registered definition');
      }
    }
    const instructions = createWorkflowActivation ? (await context.systemPrompt.assemble()).sections
      .filter(section => section.name === 'tool:workflow' || section.name === 'tool:jobs').map(section => section.text) : [];
    return { schemas: selected, instructions, ...(settings.measureStartup && { benchmark: {
      pluginImportMs: imported - started,
      importMs,
      nativeReadOnlySandbox: settings.nativeReadOnlySandbox,
      pluginMountMs: mounted - imported,
      declarationMs: mark() - mounted,
    } }) };
  }

  async function ownerFor(id, workspace) {
    if (owner) {
      if (owner.id !== id || owner.session.header.cwd !== workspace) throw Error('unexpected job owner scope');
      return owner;
    }
    let scope;
    ownerFiber = context.plugin({ apply(ctx) { scope = ctx; } });
    await ownerFiber;
    const inject = message => notices.set(message.id, message);
    const session = {
      id, header: { id, cwd: workspace }, surface: { nodes: [] },
      append(type, data) {
        if (type !== 'job/registered' && type !== 'job/settled' && !(createWorkflowActivation && [
          'tool-workflow/run-start', 'tool-workflow/agent-start', 'tool-workflow/agent-end', 'tool-workflow/run-end',
        ].includes(type))) throw Error('unexpected job lifecycle event');
        lifecycle.push({ type, data });
      },
    };
    owner = {
      id, ctx: scope, session, status: 'running', inject, followup: inject,
      inbox: {
        get nextStep() { return [...notices.values()]; },
        remove: id => notices.delete(id),
      },
    };
    return owner;
  }

  async function drain(callHost) {
    for (const { operation, packet, ticket } of pending.splice(0)) {
      try {
        const reply = await callHost(operation, packet);
        if (reply.error) throw Error(reply.error);
        ticket.resolve(reply);
      } catch (error) { ticket.reject(error); }
    }
  }

  async function pulse(args, callHost) {
    if (!createWorkflowActivation || owner?.id !== args.id || active) {
      throw Error('invalid background workflow poll');
    }
    await drain(callHost);
    return null;
  }

  async function withPump(callHost, cancel, action) {
    const completed = new AbortController();
    const poll = (async () => {
      try {
        for (;;) {
          await delay(createWorkflowActivation ? 25 : 100, undefined, { signal: completed.signal });
          if (createWorkflowActivation) await drain(callHost);
          if (cancel && !cancel.signal.aborted && await callHost('shell/cancel', null)) {
            cancel.abort(Error('PowerShell or workflow tool cancelled'));
            if (!createWorkflowActivation) return;
          }
        }
      } catch (error) {
        if (!completed.signal.aborted) cancel?.abort(error);
      }
    })();
    try { return await action(); } finally { completed.abort(); await poll; }
  }

  function verifyOwner({ id, workspace, delivered }) {
    if (!owner || owner.id !== id || owner.session.header.cwd !== workspace || !Array.isArray(delivered)
      || !delivered.every(id => typeof id === 'string' && id.length > 0)) throw Error('invalid Rust job scope');
    for (const id of delivered) {
      context.emit('session/event', owner.session, { type: 'user/message', data: { id, source: { kind: 'tool-jobs' } } });
    }
  }

  async function execute(args, callHost) {
    if (active || response !== undefined) throw Error('PowerShell call has not settled');
    const { id, callId, cwd, workspace, mode, name } = args;
    if (!allowed.includes(name) || ![id, callId, workspace].every(value => typeof value === 'string' && value.length > 0)
      || typeof args.arguments !== 'string') throw Error('invalid Rust PowerShell scope');
    if (name === 'pwsh' || name === 'workflow') {
      if (typeof cwd !== 'string' || !cwd || !['read-only', 'workspace-write', 'danger-full-access'].includes(mode)) {
        throw Error('invalid Rust PowerShell authority');
      }
      const input = JSON.parse(args.arguments);
      if (input && (Object.hasOwn(input, 'sandbox_permissions') || Object.hasOwn(input, 'justification'))) {
        throw Error('shell escalation must be handled by Rust before dispatch');
      }
    }
    const agent = jobsEnabled ? await ownerFor(id, workspace)
      : { id, session: { id, header: { id, cwd: workspace }, surface: { nodes: [] } } };
    if (jobsEnabled) verifyOwner(args);
    if (name === 'workflow' && (mode === 'danger-full-access' || !createWorkflowActivation)) {
      throw Error('invalid Rust workflow authority');
    }
    active = { id, name, callId, session: agent.session, cwd, workspace, mode };

    const cancel = new AbortController();
    try {
      const batch = await withPump(callHost, cancel, () => context.tools.execute({ agent, signal: cancel.signal,
        calls: [{ type: 'tool-call', id: callId, name, arguments: args.arguments }] }));
      const [settled] = batch.results;
      if (batch.results.length !== 1 || settled.callId !== callId || batch.additionalContexts.length || batch.concluded) {
        throw Error('original PowerShell tool did not settle the authorized call');
      }
      return respond(jobsEnabled ? { result: settled.result, events: lifecycle.splice(0) } : settled.result);
    } finally {
      active = undefined;
    }
  }

  async function updates(args, finish, callHost) {
    if (active || response !== undefined) throw Error('PowerShell call has not settled');
    verifyOwner(args);
    if (finish && createWorkflowActivation) await withPump(callHost, null, () => ownerFiber.dispose());
    else if (finish) await ownerFiber.dispose();
    const result = respond({ events: lifecycle.splice(0), notices: finish ? [] : [...notices.values()] });
    notices.clear();
    if (finish) {
      owner = undefined;
      ownerFiber = undefined;
    }
    return result;
  }

  function respond(value) {
    response = JSON.stringify(value);
    offset = 0;
    return page();
  }

  function page() {
    if (response === undefined) throw Error('no pending PowerShell response');
    let end = Math.min(offset + 256 * 1024, response.length);
    const last = response.charCodeAt(end - 1);
    if (end < response.length && last >= 0xd800 && last <= 0xdbff) end--;
    const part = response.slice(offset, end);
    offset = end;
    const more = end < response.length;
    if (!more) response = undefined;
    return { part, more };
  }

  async function dispose() {
    try { await context.fiber.dispose(); } finally { await originalSandbox?.fiber.dispose(); }
  }

  return { open, execute, updates, pulse, page, dispose };
}
