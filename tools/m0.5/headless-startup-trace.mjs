import assert from 'node:assert/strict';
import { createRequire, registerHooks } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';

// Diagnostic preload for the pinned published packages. Project and installed files stay intact.
const install = process.env.DSHR_TRACE_INSTALL;
assert.ok(install, 'provide the locked DSH installation in DSHR_TRACE_INSTALL');
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-app-boot']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, '0.2.2-rc.5');
}
const bootModule = pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')).href;
const dshRoot = dirname(require.resolve('@deepseek-ai/dsh/package.json'));
const launchModule = pathToFileURL(join(dshRoot, 'lib', 'profile-boot-')).href;
const traceKey = 'dshr.bench.headlessStartup';
const trace = `globalThis[Symbol.for(${JSON.stringify(traceKey)})]`;
const marks = { preload: performance.now() };
globalThis[Symbol.for(traceKey)] = (stage, context) => {
  marks[stage] = performance.now();
  if (context) {
    const graph = [...context.loader.entries()].map(entry => ({ id: entry.id, state: entry.fiber?.state ?? null }));
    process.stderr.write('DSHR_HEADLESS_STARTUP ' + JSON.stringify({ marks, graph }) + '\n');
  }
};

function surround(source, statement, before, after) {
  assert.equal(source.split(statement).length, 2, `startup probe could not locate ${statement}`);
  const statements = [before && `${trace}(${JSON.stringify(before)});`, statement,
    after && `${trace}(${JSON.stringify(after)});`].filter(Boolean);
  return source.replace(statement, () => statements.join('\n'));
}

registerHooks({ load(url, context, nextLoad) {
  const result = nextLoad(url, context);
  if (url === bootModule) {
    let source = String(result.source);
    source = surround(source, 'await prepare?.(ctx);', null, 'hostPrepared');
    source = surround(source,
      'const prepared = prepareProfilePatches(ctx, [...patches], pathToFileURL(dirname(absoluteConfigPath)).href + "/", binName);',
      'preflightStarted', 'preflightReady');
    source = surround(source, 'await mountRootInclude(ctx, absoluteConfigPath, patches, bareModuleBaseUrl, binName);',
      null, 'includeMounted');
    source = surround(source, 'await ctx.get("loader")?.await();', null, 'loaderSettled');
    source = surround(source, 'await auditStartupEntries(ctx, binName);', null, 'auditReady');
    return { ...result, source };
  }
  if (url.startsWith(launchModule) && url.endsWith('.js')) {
    let source = String(result.source);
    source = surround(source,
      'const composed = await composeProfile(options.profile, options.patchFiles, options.fromDefaultProfile, options.resolvedProfile);',
      'compositionStarted', 'compositionReady');
    source = surround(source, 'const profile = resolvedProfile?.profile ?? prepareProfile(name, true, fromDefaultProfile);',
      null, 'profileLoaded');
    source = surround(source, 'await hostCtx.plugin(PluginPackages, { resolution: composed.resolution });',
      'packageLoaderStarted', 'packageLoaderReady');
    const commit = 'appReady.commit();';
    assert.equal(source.split(commit).length, 2);
    source = source.replace(commit, () => `{ ${commit} ${trace}("appReady", ctx); }`);
    return { ...result, source };
  }
  return result;
} });
