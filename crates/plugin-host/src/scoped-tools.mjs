import { dirname, join as joinToolPath } from 'node:path';
import { isDeepStrictEqual as sameSchema } from 'node:util';

// Only Rust-compiled adapter sources enter this factory. Each owner has
// independent mutable handlers and paged results, without a session registry.
const loadAdapter = source => import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
function createScopedTools(loadPackage, release, createScope) {
  const current = release === '0.3.0-rc.1';
  const loadDsh = name => loadPackage(current && name === 'dsh-tool-executor-native'
    ? 'dsh-tool-registry-native' : name);
  loadDsh.registryRelease = current;
  const { onSnapshot, installSessionRoute } = sessionRoutes(loadDsh, undefined, current);
  async function promptScope() {
    const scope = createScope();
    if (current) {
      try {
        await scope.plugin((await loadDsh('dsh-session-data')).SessionDataService);
        await scope.plugin((await loadDsh('dsh-session-projection')).default);
      } catch (error) {
        await scope.fiber.dispose();
        throw error;
      }
    }
    return scope;
  }
  let sequence = 0, team, web;
  let fileTools, skillTools, office, workspaceChanges, shell;
  async function handle(operation, args, callHost) {
    switch (operation) {
      case 'team/open': {
        if (team) throw Error('Team tools are already active');
        const started = args.benchmark ? performance.now() : undefined;
        const { createTeamHandlers } = await loadAdapter(args.adapter);
        const workflow = args.workflow ? (await loadAdapter(args.workflow)).createWorkflowActivation : undefined;
        const files = args.files ? (await loadAdapter(args.files)).createFileToolHandlers(await promptScope(), loadDsh) : undefined;
        const handlers = createTeamHandlers(createScope(), loadDsh, onSnapshot, installSessionRoute, workflow, files, withFetchAudit);
        try {
          const ready = args.benchmark ? performance.now() : undefined;
          const benchmark = await handlers.open(args.settings, args.benchmark);
          team = { handlers, generation: ++sequence };
          return { generation: sequence, ...(benchmark && { benchmark: {
            adaptersMs: ready - started, ...benchmark, totalMs: performance.now() - started,
          } }) };
        } catch (error) {
          await handlers.dispose();
          throw error;
        }
      }
      case 'team/describe':
      case 'team/execute': {
        if (!team || team.generation !== args.generation) throw Error('stale Team tool generation');
        return operation === 'team/describe' ? team.handlers.describe(args, callHost) : team.handlers.execute(args, callHost);
      }
      case 'team/close': {
        if (!team || team.generation !== args.generation) throw Error('stale Team tool generation');
        const { handlers } = team;
        team = undefined;
        await handlers.dispose();
        return null;
      }
      case 'web/open': {
        if (web) throw Error('web tools are already active');
        const { createWebHandlers } = await loadAdapter(args.adapter);
        const handlers = createWebHandlers(await promptScope(), loadDsh, args.measure, withFetchAudit);
        try {
          const response = await handlers.open(args.settings);
          web = handlers;
          return response;
        } catch (error) {
          await handlers.dispose();
          throw error;
        }
      }
      case 'web/execute':
        if (!web) throw Error('web tools are inactive');
        return web.execute(args, callHost);
      case 'web/page':
        if (!web) throw Error('web tools are inactive');
        return web.page();
      case 'web/close': {
        if (!web) throw Error('web tools are inactive');
        const reply = await web.close();
        web = undefined;
        return reply;
      }
      case 'web/render-html': {
        const { formatFetchOutput, fetchMetaFromValue, DEFAULT_FETCH_MAX_OUTPUT_CHARS } = await loadDsh('dsh-tool-web');
        const value = { ...args, body: { kind: 'html', content: args.body } };
        const text = formatFetchOutput(value, DEFAULT_FETCH_MAX_OUTPUT_CHARS);
        return { content: [{ type: 'text', text }], meta: fetchMetaFromValue(value, DEFAULT_FETCH_MAX_OUTPUT_CHARS) };
      }
      case 'workspace-changes/start': {
        if (workspaceChanges) throw Error('Workspace recording is already active');
        const { openWorkspaceChanges } = await loadAdapter(args.adapter);
        const scope = createScope();
        try {
          workspaceChanges = await openWorkspaceChanges(scope, loadDsh, args.settings);
        } catch (error) {
          await scope.fiber.dispose();
          throw error;
        }
        return null;
      }
      case 'workspace-changes/capture': {
        if (!workspaceChanges) throw Error('Workspace recording is inactive');
        await workspaceChanges.capture(args.path);
        return null;
      }
      case 'workspace-changes/finish': {
        if (!workspaceChanges) throw Error('Workspace recording is inactive');
        const recorder = workspaceChanges;
        workspaceChanges = undefined;
        return recorder.finish(args);
      }
      case 'workspace-changes/close': {
        const recorder = workspaceChanges;
        workspaceChanges = undefined;
        await recorder?.dispose();
        return null;
      }
      case 'shell/open': {
        if (shell) throw Error('PowerShell tool is already active');
        const { createShellHandlers } = await loadAdapter(args.adapter);
        const workflow = args.workflow ? (await loadAdapter(args.workflow)).createWorkflowActivation : undefined;
        const handlers = createShellHandlers(createScope, loadDsh, name => name === 'package.json' ?
          resolve(process.argv[1], 'package.json') : require.resolve(name), workflow, await promptScope());
        try {
          const schema = await handlers.open(args.settings);
          shell = handlers;
          return schema;
        } catch (error) {
          await handlers.dispose();
          throw error;
        }
      }
      case 'shell/execute':
        if (!shell) throw Error('PowerShell tool is inactive');
        return shell.execute(args, callHost);
      case 'shell/updates':
      case 'shell/finish':
        if (!shell) throw Error('PowerShell tool is inactive');
        return shell.updates(args, operation === 'shell/finish', callHost);
      case 'shell/pulse':
        if (!shell) throw Error('PowerShell tool is inactive');
        return shell.pulse(args, callHost);
      case 'shell/page':
        if (!shell) throw Error('PowerShell tool is inactive');
        return shell.page();
      case 'shell/job-ui':
        if (!shell) throw Error('PowerShell tool is inactive');
        return shell.jobUi(args);
      case 'fs/activate': {
        if (!fileTools) {
          const { createFileToolHandlers } = await loadAdapter(args.adapter);
          fileTools = createFileToolHandlers(await promptScope(), loadDsh);
        }
        if (release === '0.3.0-rc.1') {
          for (const row of args.settings.mounts) {
            if (row.id === 'tool-executor-native') row.id = 'tool-registry-native';
          }
        }
        return fileTools.handle(operation, args.settings, callHost);
      }
      case 'fs/execute':
      case 'fs/part':
        if (!fileTools) throw Error('filesystem tools are inactive');
        return fileTools.handle(operation, args, callHost);
      case 'skills/open': {
        if (skillTools) throw Error('skill tools are already active');
        const { createSkillHandlers } = await loadAdapter(args.adapter);
        const packagedPreset = args.settings.packagedPreset === true
          ? joinToolPath(dirname(require.resolve('@deepseek-ai/dsh-agent-preset/package.json')), 'skills') : undefined;
        const handlers = createSkillHandlers(await promptScope(), loadDsh, args.measureStartup, packagedPreset);
        try {
          const schema = await handlers.handle(operation, args.settings, callHost);
          skillTools = handlers;
          return schema;
        } catch (error) {
          await handlers.dispose();
          throw error;
        }
      }
      case 'skills/list':
      case 'skills/compose':
      case 'skills/execute':
      case 'response-next':
        if (!skillTools) throw Error('skill tools are inactive');
        return skillTools.handle(operation, args, callHost);
      case 'office/open': {
        if (office) throw Error('Office tools are already active');
        const { createOfficeHandlers } = await loadAdapter(args.adapter);
        const handlers = createOfficeHandlers(await promptScope(), loadDsh);
        try {
          await handlers.open(args.settings);
          office = handlers;
          return true;
        } catch (error) {
          await handlers.dispose();
          throw error;
        }
      }
      case 'office/execute':
        if (!office) throw Error('Office tools are inactive');
        return office.execute(args, callHost);
      case 'workspace-dependencies/execute': {
        const scope = await promptScope();
        try {
          const upstream = await loadDsh('dsh-tool-workspace-dependencies');
          if ((await upstream.readPrimaryRuntime(args.config.source)).desktopVersion !== release) {
            throw Error('the primary runtime does not match the locked Desktop');
          }
          for (const name of ['dsh-system-prompt', 'dsh-tools', 'dsh-tool-executor-native']) {
            const pkg = await loadDsh(name);
            await scope.plugin(pkg.default ?? pkg);
          }
          await scope.plugin(upstream, args.config);
          const { projectToolSchema } = await loadDsh('dsh-tools');
          const schemas = current ? scope.tools.getAll().map(tool => projectToolSchema(tool, false))
            : scope.tools.selectExecutor().describe(scope.tools.definitions()).schemas;
          if (schemas.length !== 1 || !sameSchema(JSON.parse(JSON.stringify(schemas[0])), args.schema)) {
            throw Error('workspace dependency tool schema differs from the locked definition');
          }
          const { results, concluded, additionalContexts } = await scope.tools.execute({
            calls: [{ type: 'tool-call', id: args.callId, name: 'load_workspace_dependencies', arguments: args.arguments }],
            signal: new AbortController().signal,
          });
          if (results.length !== 1 || concluded || additionalContexts.length) throw Error('invalid workspace dependency result');
          return results[0];
        } finally {
          await scope.fiber.dispose();
        }
      }
      default: throw Error('unsupported scoped tool operation');
    }
  }
  async function dispose() {
    const settled = await Promise.allSettled([team?.handlers, web, shell, workspaceChanges, skillTools, office, fileTools]
      .map(async handler => handler?.dispose()));
    const failure = settled.find(result => result.status === 'rejected');
    if (failure) throw failure.reason;
  }
  return { handle, dispose };
}
