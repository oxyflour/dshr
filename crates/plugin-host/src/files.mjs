import { isDeepStrictEqual } from 'node:util';
import { AsyncLocalStorage } from 'node:async_hooks';

export function createFileToolHandlers(context, loadDsh) {
  let schemas;
  let active;
  let pendingResult;
  let resultSequence = 0;
  let FsError;
  let SearchError;
  let WorkingDirectoryError;
  let programCalls;
  const current = () => programCalls?.getStore() ?? active;

  function sessionCall(agent) {
    const call = current();
    if (!call || agent?.session?.id !== call.session) throw Error('filesystem operation is outside the active session');
    return call;
  }

  async function directoryCall(call, operation, cd) {
    const response = await call.callHost(operation, {
      session: call.session, callId: call.callId, name: call.name, cd,
    });
    if (response.error) {
      const { message, code } = response.error;
      const Kind = code.startsWith('FS_') ? FsError : WorkingDirectoryError;
      throw new Kind(message, code);
    }
    return response.cwd;
  }

  context.provide('workingDirectory', {
    ensure(agent) {
      const call = sessionCall(agent);
      return call.name === 'working_directory' ? directoryCall(call, 'cwd/ensure') : call.cwd;
    },
    set(agent, cd) {
      const call = sessionCall(agent);
      if (call.name !== 'working_directory') throw Error('unauthorized working directory change');
      return directoryCall(call, 'cwd/set', cd);
    },
  });
  context.provide('subprocess', {
    spawn(spec) {
      const call = programCalls?.getStore();
      if (call) return programRipgrep(call, spec);
      if (!active || active.used || spec.cwd !== active.cwd ||
          !isDeepStrictEqual(spec.argv.slice(1), active.argv)) {
        if (active) active.mismatch = true;
        throw Error('search arguments differ from the approved Rust invocation');
      }
      active.used = true;
      const { capture } = active;
      return {
        done: Promise.resolve({ exitCode: capture.code, signal: null }),
        collected: {
          stdout: { readFrom: () => ({ text: capture.stdout, lossy: false }) },
          stderr: { readFrom: () => ({ text: capture.stderr, lossy: capture.stderrLossy }) },
        },
      };
    },
  });

  async function programRipgrep(call, spec) {
    if (!['glob', 'grep'].includes(call.name) || call.used || spec.cwd !== call.cwd) {
      throw Error('search is outside the authorized program call');
    }
    call.used = true;
    const identity = { session: call.session, callId: call.callId, name: call.name };
    const first = await call.callHost('search/run', { ...identity, argv: spec.argv.slice(1) });
    if (first.error) {
      call.searchFailure = new SearchError(first.error.message, first.error.code);
      throw call.searchFailure;
    }
    const stdout = [first.stdout];
    const stderr = [first.stderr];
    for (let more = first.more; more;) {
      const next = await call.callHost('search/next', identity);
      stdout.push(next.stdout);
      stderr.push(next.stderr);
      more = next.more;
    }
    const out = stdout.join('');
    const err = stderr.join('');
    return {
      done: Promise.resolve({ exitCode: first.code, signal: null }),
      collected: {
        stdout: { readFrom: () => ({ text: out, lossy: false }) },
        stderr: { readFrom: () => ({ text: err, lossy: first.stderrLossy }) },
      },
    };
  }
  context.provide('spillStore', {
    async saveText({ owner, source, suggestedName, content }) {
      if (!active?.spillEnabled || !active.used || active.saved || owner.sessionId !== active.session ||
          source.kind !== 'tool' || source.toolName !== active.name || source.callId !== active.callId ||
          source.label !== 'result' || suggestedName !== `${active.name}-results.txt` ||
          typeof content !== 'string' || content.length === 0) {
        throw Error('search spill is unavailable for this invocation');
      }
      active.saved = true;
      let reference;
      for (const [part, last] of splitText(content)) {
        reference = await active.callHost('search/spill', {
          session: owner.sessionId, callId: source.callId, name: source.toolName, content: part, last,
        });
      }
      if (!reference) throw Error('search spill could not be saved');
      return reference;
    },
  });

  async function filesystemRequest(call, operation, fields = {}) {
    const response = await call.callHost(operation, {
      session: call.session, callId: call.callId, name: call.name, ...fields,
    });
    if (response?.error) throw new FsError(response.error.message, response.error.code);
    return response;
  }

  function fileCall(target) {
    const call = current();
    if (!call?.target || target !== call.target) {
      throw Error('filesystem operation is outside the authorized file');
    }
    return call;
  }

  async function* streamAuthorizedText(target) {
    const call = fileCall(target);
    if (call.name !== 'read' || call.reading) throw Error('invalid authorized read');
    call.reading = true;
    const decoder = new TextDecoder('utf-8', { fatal: true });
    let sample = 8192;
    for (;;) {
      const chunk = await filesystemRequest(call, 'fs/chunk');
      const bytes = chunk === null ? undefined : Buffer.from(chunk, 'hex');
      if (bytes && sample > 0) {
        const inspected = bytes.subarray(0, sample);
        sample -= inspected.length;
        if (inspected.includes(0)) throw new FsError('cannot read "' + target.displayPath + '": binary file', 'FS_NOT_TEXT');
      }
      let text;
      try {
        text = bytes ? decoder.decode(bytes, { stream: true }) : decoder.decode();
      } catch (error) {
        if (!(error instanceof TypeError)) throw error;
        throw new FsError('cannot read "' + target.displayPath + '": invalid UTF-8 text', 'FS_NOT_TEXT');
      }
      if (text) yield text;
      if (!bytes) return;
    }
  }

  async function changeFile(call) {
    if (call.changed) throw Error('authorized file change already started');
    call.changed = true;
    await filesystemRequest(call, 'fs/change');
    const chunks = [];
    for (;;) {
      const part = await filesystemRequest(call, 'fs/change-page');
      chunks.push(part.chunk);
      if (part.done) break;
    }
    const { path, ...result } = JSON.parse(chunks.join(''));
    call.changedPath = path;
    return result;
  }

  const fs = {
    async resolve(path, options) {
      const call = current();
      if (!['read', 'write', 'edit'].includes(call?.name) || call.target || options?.cwd !== call.cwd) {
        throw Error('unexpected file resolution');
      }
      const { path: canonical, displayPath, info } = await filesystemRequest(call, 'fs/open', { path });
      call.target = Object.freeze({ targetKey: canonical, displayPath });
      call.info = info ?? undefined;
      return call.target;
    },
    stat(target) {
      const call = fileCall(target);
      if (call.name !== 'read') throw Error('stat is outside the authorized read');
      return call.info;
    },
    processPath(target) { return fileCall(target).changedPath ?? target.targetKey; },
    streamText: streamAuthorizedText,
    async readText(target) {
      const chunks = [];
      for await (const chunk of streamAuthorizedText(target)) chunks.push(chunk);
      return chunks.join('');
    },
    writeText(target, content, intent, _signal, policy) {
      const call = fileCall(target);
      if (call.name !== 'write' || intent !== undefined || policy !== call.policy ||
          JSON.parse(call.arguments).content !== content) {
        throw Error('write differs from the authorized arguments');
      }
      return changeFile(call);
    },
    editText(target, edit, intent, _signal, policy) {
      const call = fileCall(target);
      const input = JSON.parse(call.arguments);
      if (call.name !== 'edit' || intent !== undefined || policy !== call.policy ||
          !isDeepStrictEqual(edit, { oldString: input.old_string, newString: input.new_string, replaceAll: input.replace_all ?? false })) {
        throw Error('edit differs from the authorized arguments');
      }
      return changeFile(call);
    },
  };
  context.provide('fs', fs);

  async function activate(settings) {
    if (schemas) throw Error('original filesystem tools are already active');
    if (settings.program) {
      programCalls = new AsyncLocalStorage();
      fs.sandboxMode = 'workspace-write';
      context.provide('sandboxPolicy', {
        resolve({ session }) { return sessionCall({ session }).policy; },
      });
    }
    const started = settings.benchmark ? performance.now() : undefined;
    const timings = [];
    const packages = new Map([
      ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
      ['tool-executor-native', 'dsh-tool-executor-native'], ['tool-registry-native', 'dsh-tool-registry-native'],
      ['timeout-policy', 'dsh-tool-call-timeout-policy'],
    ]);
    const plugins = settings.mounts.map(({ id, config }) => {
      const name = packages.get(id);
      if (!name) throw Error('unexpected Cordis dependency ' + id);
      return [name, config];
    });
    if (settings.search) plugins.push(['dsh-tool-fs-search', settings.search]);
    if (settings.file || settings.directory) {
      ({ FsError } = await loadDsh('dsh-fs'));
    }
    if (settings.file) plugins.push(['dsh-tool-fs', settings.file]);
    if (settings.directory) {
      ({ WorkingDirectoryError } = await loadDsh('dsh-working-directory'));
      plugins.push(['dsh-tool-working-directory', undefined]);
    }
    const servicesReady = started === undefined ? undefined : performance.now();
    for (const [name, config] of plugins) {
      try {
        const beforeLoad = started === undefined ? undefined : performance.now();
        const module = await loadDsh(name);
        if (settings.program && name === 'dsh-tool-fs-search') ({ SearchError } = module);
        const beforeMount = started === undefined ? undefined : performance.now();
        const plugin = module.default ?? module;
        const missing = (plugin.inject ?? []).filter(service => context.get(service) === undefined);
        if (missing.length) throw Error('missing services: ' + missing.join(', '));
        await context.plugin(plugin, config ?? undefined);
        if (started !== undefined) {
          timings.push({ name, loadMs: beforeMount - beforeLoad, mountMs: performance.now() - beforeMount });
        }
      } catch (error) {
        throw Error('filesystem dependency @deepseek-ai/' + name + ': ' + error.message, { cause: error });
      }
    }
    if (settings.mounts.some(row => row.id === 'tool-registry-native')) {
      const { projectToolSchema } = await loadDsh('dsh-tools');
      schemas = context.tools.getAll().map(tool => projectToolSchema(tool, false));
    } else {
      schemas = context.tools.selectExecutor().describe(context.tools.definitions()).schemas;
    }
    if (started !== undefined) {
      process.stderr.write('DSHR_FS_JS_STARTUP ' + JSON.stringify({
        prerequisiteLoadMs: servicesReady - started, totalMs: performance.now() - started, packages: timings,
      }) + '\n');
    }
    return schemas;
  }

  async function programDefinitions(config, begin) {
    const { search, glob, grep, ...file } = config;
    const root = loadDsh.registryRelease ? 'tool-registry-native' : 'tool-executor-native';
    await activate({ program: true, file, search, mounts: ['system-prompt', 'tools', root].map(id => ({ id })) });
    const allowed = tool => tool.name === 'glob' ? glob : tool.name === 'grep' ? grep : true;
    const definitions = loadDsh.registryRelease ? context.tools.getAll() : context.tools.definitions();
    return definitions.filter(allowed).map(tool => ({
      ...tool,
      async execute(args, execution) {
        const call = await begin(tool.name, args, execution);
        let completed = false;
        try {
          const value = await programCalls.run(call, () => tool.execute(args, execution));
          completed = true;
          return value;
        } catch (error) {
          throw call.searchFailure ?? error;
        } finally {
          await call.finish(completed);
        }
      },
    }));
  }

  async function execute(args, callHost) {
    if (!schemas?.some(schema => schema.name === args.name) || pendingResult || active) {
      throw Error('invalid filesystem tool dispatch');
    }
    active = { ...args, callHost };
    let result;
    try {
      const search = args.name === 'glob' || args.name === 'grep';
      const session = { id: args.session, header: { id: args.session } };
      const batch = await context.tools.execute({
        agent: { id: session.id, session }, signal: new AbortController().signal,
        calls: [{ type: 'tool-call', name: args.name, id: args.callId,
          arguments: search ? JSON.stringify(args.input) : args.arguments }],
      });
      const [settled] = batch.results;
      if (active.mismatch || batch.results.length !== 1 || settled.callId !== args.callId ||
          batch.additionalContexts.length || batch.concluded || (search && !active.used) ||
          (['write', 'edit'].includes(args.name) && !settled.result.isError && !active.changedPath)) {
        throw Error('original filesystem tool did not settle the approved invocation');
      }
      result = {
        callId: settled.callId, isError: settled.result.isError, content: settled.result.content,
        error: settled.result.error, meta: settled.result.meta,
      };
    } finally {
      active = undefined;
    }
    // The read plugin applies its line cap in UTF-16 units. A bisected surrogate
    // is replaced consistently in the rendered text and persisted metadata.
    const encoded = JSON.stringify(result, (_, value) => typeof value === 'string' ? value.toWellFormed() : value);
    if (encoded.length <= 256 * 1024) return { result: JSON.parse(encoded) };
    const parts = Array.from(splitText(encoded), ([part]) => part);
    const id = ++resultSequence;
    pendingResult = { id, parts, next: 0 };
    return { id, count: parts.length };
  }

  function* splitText(text) {
    for (let begin = 0; begin < text.length;) {
      let end = Math.min(begin + 256 * 1024, text.length);
      const unit = text.charCodeAt(end - 1);
      if (end < text.length && unit >= 0xd800 && unit <= 0xdbff) end--;
      yield [text.slice(begin, end), end === text.length];
      begin = end;
    }
  }

  async function handle(operation, args, callHost) {
    switch (operation) {
      case 'fs/activate': return activate(args);
      case 'fs/execute': return execute(args, callHost);
      case 'fs/part': {
        if (!pendingResult || pendingResult.id !== args.id || pendingResult.next !== args.part) {
          throw Error('filesystem result part is not available');
        }
        const part = pendingResult.parts[pendingResult.next++];
        if (pendingResult.next === pendingResult.parts.length) pendingResult = undefined;
        return part;
      }
      default: throw Error('unsupported filesystem executor operation');
    }
  }

  return { handle, programDefinitions, dispose: () => context.fiber.dispose() };
}
