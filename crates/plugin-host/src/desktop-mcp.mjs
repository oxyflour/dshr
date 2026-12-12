import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const dsh = '0.2.2-rc.5';
const cordis = '4.1.0';
const require = createRequire(resolve(process.argv[1], 'package.json'));
const manifest = require(resolve(process.argv[1], '../package.json'));
if (manifest.name !== '@deepseek-ai/dsh-desktop' || manifest.version !== dsh
    || manifest.dshBuildCommit !== '3f85d888b1297107937d9bd5b853f7e733e179a4') {
  throw Error('Unexpected Desktop release');
}
function moduleUrl(name) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg.split('/').slice(0, 2).join('/') + '/package.json').version !== (name === 'cordis' ? cordis : dsh)) {
    throw Error('Unexpected MCP dependency version');
  }
  return pathToFileURL(require.resolve(pkg)).href;
}

const { Context } = await import(moduleUrl('cordis'));
const root = new Context();
let dispatch;
let response;
let offset;
function page() {
  let end = Math.min(offset + 128 * 1024, response.length);
  if (end < response.length && /[\uD800-\uDBFF]/.test(response[end - 1])) end--;
  const part = response.slice(offset, end);
  offset = end;
  const more = offset < response.length;
  if (!more) response = undefined;
  return { part, more };
}

await serveExecutor(async (operation, args, _call, signal) => {
  if (operation === 'hello') {
    const environment = await import(moduleUrl('dsh-launch-environment'));
    root.provide(environment.DSH_LAUNCH_ENVIRONMENT_KEY, environment.createLaunchEnvironmentSnapshot([]));
    for (const { name, config } of args.plugins) {
      const plugin = await import(moduleUrl(name));
      await root.plugin(plugin.default ?? plugin, config ?? undefined);
    }
    dispatch = createMcpDispatch(root, args.root, {
      scope: moduleUrl('dsh-scope'), pipeline: moduleUrl('dsh-tools/pipeline'),
    });
    return { dsh, cordis };
  }
  if (operation === 'mcp/next') return page();
  if (operation !== 'mcp/request' || args.includeSchedule || !['catalog', 'execute'].includes(args.operation)) {
    throw Error('Invalid MCP request');
  }
  response = JSON.stringify(await dispatch(args, signal) ?? null);
  offset = 0;
  return page();
}, () => root.fiber.dispose());
