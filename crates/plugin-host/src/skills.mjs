import { isAbsolute, relative, sep } from 'node:path';

export function createSkillHandlers(context, load, measureStartup, packagedPreset) {
  const dependencies = new Map([
    ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
    ['tool-executor-native', 'dsh-tool-executor-native'], ['tool-registry-native', 'dsh-tool-registry-native'], ['timeout-policy', 'dsh-tool-call-timeout-policy'],
  ]);
  let active;
  let mounted = false;
  let aclSkill = true;
  let response;
  let offset = 0;
  const session = {
    get seq() { return active.history.length; },
    surface: { nodes: [] },
    eventAt: index => active.history[index],
  };
  const agent = { get id() { return active.id; }, session };
  context.provide('agents', {});
  context.provide('workingDirectory', { host: () => undefined, ensure: () => active.cwd });
  context.provide('logger', console);

  async function access(operation, target) {
    const reply = await active.callHost('skills/' + operation, { path: target.displayPath });
    if (reply?.error) throw Object.assign(Error(reply.error), { code: reply.code });
    return reply;
  }

  context.provide('fs', {
    resolve: displayPath => ({ displayPath }),
    async stat(target) {
      const info = await access('stat', target);
      target.canonical = info?.canonical;
      return info ?? undefined;
    },
    listDir: target => access('list', target),
    processPath: target => target.canonical,
    async readText(target) {
      const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
      const parts = [];
      for (;;) {
        const part = await access('chunk', target);
        if (part === null) break;
        try {
          parts.push(decoder.decode(Buffer.from(part, 'hex'), { stream: true }));
        } catch (error) {
          throw Object.assign(Error('Skill file is not UTF-8 text', { cause: error }), { code: 'FS_NOT_TEXT' });
        }
      }
      try {
        parts.push(decoder.decode());
      } catch (error) {
        throw Object.assign(Error('Skill file is not UTF-8 text', { cause: error }), { code: 'FS_NOT_TEXT' });
      }
      return parts.join('');
    },
  });

  async function install(args) {
    aclSkill = args.aclSkill !== false;
    let importsMs = 0;
    const started = measureStartup && performance.now();
    const measureImport = async operation => {
      if (!measureStartup) return operation();
      const before = performance.now();
      const result = await operation();
      importsMs += performance.now() - before;
      return result;
    };
    for (const { id, config } of args.mounts) {
      if (!dependencies.has(id)) throw Error('unsupported skill tool dependency ' + id);
      const pkg = await measureImport(() => load(dependencies.get(id)));
      await context.plugin(pkg.default ?? pkg, config ?? undefined);
    }
    const [{ default: SkillRegistry }, { FileSystemSkillProvider }, tool] = await measureImport(() => Promise.all([
      load('dsh-skill'), load('dsh-skill-filesystem'), load('dsh-tool-skill'),
    ]));
    await context.plugin(SkillRegistry, args.registry ?? {});
    // Use the original provider and selection ranks, including for packaged skills.
    // The locked ASAR root is visible only to Electron's filesystem.
    class ScopedFilesystemProvider extends FileSystemSkillProvider {
      async roots(cwd) {
        return (await super.roots(cwd)).map(root => ({ ...root, trustedHost: root.path === packagedPreset }));
      }
      async get(candidate, options) {
        const path = packagedPreset && relative(packagedPreset, candidate.locator.path);
        const packaged = path && !isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`);
        const source = packaged ? 'bundled' : candidate.source === 'bundled' ? 'custom' : candidate.source;
        if (source === candidate.source) return super.get(candidate, options);
        const skill = await super.get({ ...candidate, source }, options);
        return skill === undefined ? undefined : { ...skill, source: candidate.source };
      }
    }
    for (const provider of ['office', 'badge']) {
      if (args[provider] === undefined) continue;
      const pkg = await measureImport(() => load(`dsh-skill-${provider}`));
      await context.plugin(pkg.default ?? pkg, args[provider]);
    }
    if (args.filesystemEnabled !== false) {
      await context.plugin({
        inject: ['skills'],
        apply(ctx) {
          let provider;
          const customSkillDirs = [...(args.filesystem.customSkillDirs ?? [])];
          if (packagedPreset) customSkillDirs.push(packagedPreset);
          ctx.skills.registerProvider(control => (provider = new ScopedFilesystemProvider(ctx, control,
            { ...args.filesystem, customSkillDirs, watch: false })));
          ctx.effect(() => () => provider.dispose());
        },
      });
    }
    await context.plugin(tool, args.tool ?? {});
    const { projectToolSchema } = await load('dsh-tools');
    const schemas = load.registryRelease ? context.tools.getAll().map(tool => projectToolSchema(tool, false))
      : context.tools.selectExecutor().describe(context.tools.definitions()).schemas;
    if (schemas.length !== 1 || schemas[0].name !== 'skill') throw Error('unexpected skill registration');
    mounted = true;
    if (measureStartup) console.error('DSHR_SKILLS_JS_STARTUP ' + JSON.stringify({
      importsMs, mountMs: performance.now() - started - importsMs,
    }));
    return schemas[0];
  }

  function page() {
    if (response === undefined) throw Error('no pending skill response');
    let end = Math.min(offset + 256 * 1024, response.length);
    const last = response.charCodeAt(end - 1);
    if (end < response.length && last >= 0xd800 && last <= 0xdbff) end -= 1;
    const part = response.slice(offset, end);
    const more = end < response.length;
    offset = end;
    if (!more) response = undefined;
    return { part, more };
  }

  async function handle(operation, args, callHost) {
    if (operation === 'skills/open' && !mounted) return install(args);
    if (operation === 'response-next') return page();
    if (!mounted || active || response !== undefined) throw Error('invalid skill lifecycle');
    active = { ...args, callHost, history: (args.history ?? []).map(({ data }, seq) => ({ type: 'user/message', data, seq })) };
    session.surface.nodes = (args.history ?? []).flatMap(({ visible }, seq) => visible ? [seq] : []);
    const signal = new AbortController().signal;
    try {
      let result;
      if (operation === 'skills/list') {
        // The pinned Windows desktop's local sandbox contributes a built-in
        // skill even though this request does not mount the shell service.
        if (process.platform === 'win32' && aclSkill) {
          const { registerAclDiagnosisSkill } = await load('dsh-sandbox-windows-acl');
          registerAclDiagnosisSkill(context);
        }
        const skills = await context.skills.list({ cwd: active.cwd, scope: agent, signal });
        result = skills.filter(skill => skill.invocation.userInvocable).map(skill => ({
          name: skill.name, path: skill.path, description: skill.description,
          whenToUse: skill.whenToUse, modelInvocable: skill.invocation.modelInvocable,
        }));
      } else if (operation === 'skills/compose') {
        context.skills.invalidateCache();
        const messages = args.claimed;
        const outcome = await context.waterfall('agent/pre-step', { agent, messages, step: args.step, signal },
          () => ({ kind: 'accept', messages }));
        result = outcome.messages.filter(message => !messages.includes(message));
      } else if (operation === 'skills/execute') {
        const batch = await context.tools.execute({
          agent, signal, calls: [{ type: 'tool-call', id: args.callId, name: 'skill', arguments: args.arguments }],
        });
        if (batch.results.length !== 1 || batch.additionalContexts.length || batch.concluded) {
          throw Error('unexpected skill execution result');
        }
        result = batch.results[0];
      } else throw Error('unsupported skills operation');
      response = JSON.stringify(result);
      offset = 0;
      return page();
    } finally {
      active = undefined;
    }
  }
  return { handle, dispose: () => context.fiber.dispose() };
}
