const manifest = require(resolve(process.argv[1], '../package.json'));
const desktopRelease = require(resolve(process.argv[1], 'desktop-runtime.json')).release;
if (manifest.name !== '@deepseek-ai/dsh-desktop' || manifest.version !== dsh
    || desktopRelease.version !== dsh || desktopRelease.hostProtocolVersion !== 5
    || manifest.dshBuildCommit !== '327753d5d26552086d3a6d962d16abc45eea6434') {
  throw Error('Unexpected Desktop release');
}
function moduleUrl(name) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg.split('/').slice(0, 2).join('/') + '/package.json').version !== (name === 'cordis' ? cordis : dsh)) {
    throw Error('Unexpected Desktop plugin dependency version');
  }
  return pathToFileURL(require.resolve(pkg)).href;
}

const abi = await import(moduleUrl('cordis'));
