import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(resolve(process.argv[1], 'package.json'));
const dsh = require('@deepseek-ai/dsh/package.json').version;
const cordis = dsh === '0.3.0-rc.1' ? '4.2.0' : '4.1.0';
function locked(name, version = dsh) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg + '/package.json').version !== version) throw Error(`${name} requires ${version}`);
  return pathToFileURL(require.resolve(pkg));
}
if (!['0.2.2-rc.5', '0.3.0-rc.1'].includes(dsh)) throw Error('incorrect DSH release');
const credential = process.env.DSHR_MODEL_CREDENTIAL;
delete process.env.DSHR_MODEL_CREDENTIAL;
globalThis.console = new Console(process.stderr);
const abi = await import(locked('cordis', cordis));
const session = createModelSession(credential);
await serveExecutor(session.handle, session.close, operation =>
  operation === 'model/stream' ? 'stream' : 'control');
