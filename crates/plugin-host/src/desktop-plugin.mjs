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
    throw Error('Unexpected Desktop plugin dependency version');
  }
  return pathToFileURL(require.resolve(pkg)).href;
}

const { Context } = await import(moduleUrl('cordis'));
const root = new Context();
