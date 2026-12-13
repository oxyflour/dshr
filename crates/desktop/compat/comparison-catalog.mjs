/* Independent upstream comparison only. Never mount or persist a tool catalog in the product. */
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { hasMcpServers } from './mcp.mjs';
import { goalCommand, compactCommand, planCommand, planCommandId, exportCommandId, feedbackCommandId } from './permissions.mjs';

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

export function mountDelegation(ctx, path) {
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
              nativeTools: ['read', 'write', 'edit', 'glob', 'grep', 'skill', 'read_image', 'working_directory'].filter(name => ctx.tools.get(name, scope.key))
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
