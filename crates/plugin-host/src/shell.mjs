import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';

const packages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
  ['tool-registry-native', 'dsh-tool-registry-native'], ['timeout-policy', 'dsh-tool-call-timeout-policy'],
  ['subprocess', 'dsh-subprocess-local'], ['sandbox', 'dsh-sandbox-local'],
  ['pwsh-sandbox', 'dsh-pwsh-sandbox'], ['shell-env', 'dsh-shell-env'], ['tool-pwsh', 'dsh-tool-pwsh'],
  ['pty', 'dsh-terminal'], ['terminal-pwsh', 'dsh-terminal-bash'], ['persistent-pwsh', 'dsh-tool-pwsh-persistent'],
  ['jobs', 'dsh-jobs-local'], ['tool-jobs', 'dsh-tool-jobs'],
  ['workflow-fs', 'dsh-fs-local'], ['ptc-runtime', 'dsh-ptc-runtime-node'],
  ['workflow-ptc', 'dsh-workflow-ptc'], ['tool-workflow', 'dsh-tool-workflow'],
]);
const jobTools = ['job_kill', 'job_list', 'job_output'];
const partSize = 256 * 1024;

function jsonPart(text, start) {
  let end = Math.min(start + partSize, text.length);
  const last = text.charCodeAt(end - 1);
  if (end < text.length && last >= 0xd800 && last <= 0xdbff) end--;
  return { part: text.slice(start, end), more: end < text.length };
}

function jobStreams(controller) {
  const streams = new Map();
  const close = (key) => {
    const entry = streams.get(key);
    if (!entry) return;
    clearTimeout(entry.timer);
    streams.delete(key);
    entry.abort.abort();
    void entry.iterator.return().catch(() => {});
  };
  function poll(key, entry) {
    clearTimeout(entry.timer);
    // A client or its compatibility Host can disappear without sending close.
    entry.timer = setTimeout(() => close(key), 20_000).unref();
    const ready = entry.ready;
    if (ready?.done || ready?.error) close(key);
    else if (ready || !entry.pulling) {
      entry.ready = undefined;
      entry.pulling = true;
      void entry.iterator.next().then(
        frame => { entry.ready = frame.done ? { done: true } : { frame: frame.value }; },
        error => { entry.ready = { error: error.code ?? 'gateway/internal' }; },
      );
    }
    return ready ?? {};
  }
  return {
    invoke(id, command) {
      const { operation, stream, jobId, from } = command;
      switch (operation) {
        case 'kill': return controller.kill({ sessionId: id, jobId });
        case 'close':
          close(stream);
          return {};
        case 'next': {
          const entry = streams.get(stream);
          return entry ? poll(stream, entry) : { missing: true };
        }
        case 'list':
        case 'follow': {
          close(stream);
          const abort = new AbortController();
          const source = operation === 'list' ? controller.list({ sessionId: id }, abort.signal)
            : controller.follow({ sessionId: id, jobId, from }, abort.signal);
          const entry = { abort, iterator: source[Symbol.asyncIterator]() };
          streams.set(stream, entry);
          return poll(stream, entry);
        }
        default: throw Error('invalid desktop job operation');
      }
    },
    close() {
      for (const key of streams.keys()) close(key);
    },
  };
}

const aclConsoleRelay = `
const [file, ...args] = process.argv.slice(1);
const env = { ...process.env };
if (${globalThis.__dshrEmbeddedNodeWorker ? 'false' : 'true'}) env.ELECTRON_RUN_AS_NODE = '1';
const child = require('node:child_process').spawn(file, args, {
  stdio: 'inherit', env,
});
child.once('exit', code => { process.exitCode = code ?? 127; });
child.once('error', error => { console.error(error.message); process.exitCode = 127; });
`;

async function mountPersistentConsole(context, load, resolveRunner, getMode) {
  const [{ ENCODING_PREAMBLE }, { PWSH_PROMPT_SETUP }] = await Promise.all([
    load('dsh-pwsh-local'), load('dsh-terminal-bash'),
  ]);
  const originalPrompt = ENCODING_PREAMBLE + PWSH_PROMPT_SETUP + '\r';
  const terminalPrompt = "Set-PSReadLineOption -HistorySaveStyle SaveNothing; "
    + "function prompt { Write-Host -NoNewline ([char]27 + ']133;D;' + [int]$LASTEXITCODE + [char]7); 'dsh> ' }\r";
  const node = globalThis.__dshrEmbeddedNodeWorker
    ? join(process.argv[1], '..', '..', 'runtime', 'primary-runtime', 'dependencies', 'node', 'bin', 'node.exe')
    : join(dirname(process.execPath), 'resources', 'runtime', 'primary-runtime', 'dependencies', 'node', 'bin', 'node.exe');
  const nodeExists = !globalThis.__dshrEmbeddedNodeWorker || require('node:fs').existsSync(node);
  const aclRunner = resolveRunner('@deepseek-ai/dsh-sandbox-windows-acl/runner');
  const provider = context.subprocess;
  const spawn = provider.spawnTerminal.bind(provider);
  provider.spawnTerminal = async request => {
    if (getMode() === 'danger-full-access') {
      return spawn(request);
    }
    if (request.argv[0] !== process.execPath || request.argv[1] !== aclRunner) {
      throw Error('persistent PowerShell requires the original Windows ACL runner');
    }
    // The console Node process supplies inherited console handles to the runner.
    const relayArgv = globalThis.__dshrEmbeddedNodeWorker && !nodeExists
      ? [process.execPath, '--internal-node-worker', '-e', aclConsoleRelay, '--', ...request.argv]
      : [node, '-e', aclConsoleRelay, '--', ...request.argv];
    const terminal = await spawn({ ...request, argv: relayArgv });
    const write = terminal.write.bind(terminal);
    let initializing = true;
    terminal.write = data => {
      // The scoped tool starts in Constrained Language Mode. Preserve its readiness protocol
      // and only adapt the pinned startup command, before accepting any model input.
      if (initializing && data === originalPrompt) {
        initializing = false;
        return write(terminalPrompt);
      }
      return write(data);
    };
    return terminal;
  };
}

export function createShellHandlers(createScope, load, resolveRunner, createWorkflowActivation, context = createScope()) {
  let originalSandbox;
  let active;
  let allowed;
  let jobsEnabled;
  let desktopJobs;
  let nestedPipeline;
  let persistent;
  let persistentMode;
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
    overrideOf(session) { return session === owner?.session ? persistentMode : undefined; },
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
    persistent = settings.persistent === true;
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
      const directory = settings.profile.directory ?? dirname(resolveRunner('@deepseek-ai/dsh/package.json'));
      context.provide('profileContext', { name: settings.profile.name, dir: directory,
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
              const scope = createScope();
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
    if (jobsEnabled && settings.desktopJobController) {
      const [{ default: Typert }, { default: JobController }] = await Promise.all([
        load('dsh-typert-registry'), load('dsh-api-job-controller'),
      ]);
      await context.plugin(Typert);
      await context.plugin(JobController, settings.desktopJobController.config ?? {});
      desktopJobs = jobStreams(context.jobController);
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
    if (persistent) await mountPersistentConsole(context, load, resolveRunner, () => active?.mode);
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
    const { projectToolSchema } = await load('dsh-tools');
    const schemas = context.tools.getAll().map(tool => projectToolSchema(tool, false));
    const selected = schemas.filter(schema => allowed.includes(schema.name));
    if (selected.length !== allowed.length) throw Error('missing original PowerShell or job tool registration');
    if (settings.expectedSchemas) {
      const declarations = selected.map(({ name, description, parameters }) => ({ name, description, parameters }));
      if (!isDeepStrictEqual(JSON.parse(JSON.stringify(declarations)), settings.expectedSchemas)) {
        throw Error('original PowerShell declaration differs from the registered definition');
      }
    }
    const instructionNames = new Set();
    if (createWorkflowActivation) instructionNames.add('tool:workflow').add('tool:jobs');
    if (settings.desktopInstructions && allowed.includes('pwsh')) instructionNames.add('tool:pwsh');
    if (settings.desktopInstructions && jobsEnabled) instructionNames.add('tool:jobs');
    const instructions = instructionNames.size === 0 ? [] : (await context.systemPrompt.assemble()).sections
      .filter(section => instructionNames.has(section.name)).map(section => section.text);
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
          let cancelled = false;
          if (desktopJobs) {
            const reply = await callHost('shell/job-ui/pump', null);
            cancelled = reply.cancelled === true;
            if (reply.job) {
              const result = JSON.stringify(await runDesktopJob(reply.job));
              let offset = 0;
              for (;;) {
                const frame = jsonPart(result, offset);
                await callHost('shell/job-ui/part', frame);
                if (!frame.more) break;
                offset += frame.part.length;
              }
            }
          } else if (cancel && !cancel.signal.aborted) {
            cancelled = await callHost('shell/cancel', null);
          }
          if (cancel && !cancel.signal.aborted && cancelled) {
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

  async function runDesktopJob({ id, workspace, command }) {
    if (!desktopJobs || typeof id !== 'string' || !id || typeof workspace !== 'string' || !workspace) {
      throw Error('invalid desktop job scope');
    }
    await ownerFor(id, workspace);
    try {
      if (command.operation === 'archiveActivity' || command.operation === 'archiveStop') {
        const jobs = context.jobs.list(id)
          .filter(job => job.owner === id && (job.status === 'running' || job.status === 'stopping'));
        if (command.operation === 'archiveActivity') {
          return { jobs: jobs.map(job => ({ id: job.id, label: job.label })) };
        }
        const failures = [];
        for (const job of jobs) {
          try { context.jobs.kill(job.id, id, 'session archived'); }
          catch (error) { failures.push(`${job.id}: ${String(error)}`); }
        }
        return { failures };
      }
      return desktopJobs.invoke(id, command);
    } catch (error) {
      return { error: error.code ?? 'gateway/internal' };
    }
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
    const { id, callId, rootCallId, cwd, workspace, mode, name } = args;
    if (!allowed.includes(name) || ![id, callId, workspace].every(value => typeof value === 'string' && value.length > 0)
      || typeof args.arguments !== 'string') throw Error('invalid Rust PowerShell scope');
    if (rootCallId != null && (!jobsEnabled || typeof rootCallId !== 'string' || !rootCallId
      || !callId.startsWith(rootCallId + ':ptc:'))) throw Error('invalid nested PowerShell scope');
    if (name === 'pwsh' || name === 'workflow') {
      if (typeof cwd !== 'string' || !cwd || !['read-only', 'workspace-write', 'danger-full-access'].includes(mode)) {
        throw Error('invalid Rust PowerShell authority');
      }
      const input = JSON.parse(args.arguments);
      if (input && (Object.hasOwn(input, 'sandbox_permissions') || Object.hasOwn(input, 'justification'))) {
        throw Error('shell escalation must be handled by Rust before dispatch');
      }
    }
    if (persistent && persistentMode !== undefined && persistentMode !== mode) {
      throw Error('persistent PowerShell requires an unchanged mode');
    }
    const agent = jobsEnabled || persistent ? await ownerFor(id, workspace)
      : { id, session: { id, header: { id, cwd: workspace }, surface: { nodes: [] } } };
    if (persistent) persistentMode = mode;
    if (jobsEnabled) verifyOwner(args);
    if (name === 'workflow' && !createWorkflowActivation) {
      throw Error('invalid Rust workflow authority');
    }
    active = { id, name, callId, session: agent.session, cwd, workspace, mode };

    const cancel = new AbortController();
    try {
      const result = await withPump(callHost, cancel, async () => {
        if (rootCallId != null) {
          if (!nestedPipeline) {
            const { ToolExecutionPipeline } = await import(pathToFileURL(resolveRunner('@deepseek-ai/dsh-tools/pipeline')));
            nestedPipeline = new ToolExecutionPipeline(context);
          }
          const prepared = await nestedPipeline.prepare({
            agent, signal: cancel.signal, name, callId, rootCallId, arguments: JSON.parse(args.arguments),
          });
          const outcome = prepared.kind === 'dispatch' ? await nestedPipeline.dispatch(prepared.exec) : prepared;
          return nestedPipeline.complete(prepared.exec, outcome);
        }
        const batch = await context.tools.execute({ agent, signal: cancel.signal,
          calls: [{ type: 'tool-call', id: callId, name, arguments: args.arguments }] });
        const [settled] = batch.results;
        if (batch.results.length !== 1 || settled.callId !== callId || batch.additionalContexts.length || batch.concluded) {
          throw Error('original PowerShell tool did not settle the authorized call');
        }
        return settled.result;
      });
      return respond(jobsEnabled ? { result, events: lifecycle.splice(0) } : result);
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
    const frame = jsonPart(response, offset);
    offset += frame.part.length;
    if (!frame.more) response = undefined;
    return frame;
  }

  async function dispose() {
    desktopJobs?.close();
    try { await context.fiber.dispose(); } finally { await originalSandbox?.fiber.dispose(); }
  }

  return { open, execute, updates, pulse, page, dispose, jobUi: async args => respond(await runDesktopJob(args)) };
}
