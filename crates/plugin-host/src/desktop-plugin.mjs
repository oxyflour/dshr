const manifest = require(resolve(process.argv[1], '../package.json'));
const desktopRelease = require(resolve(process.argv[1], 'desktop-runtime.json')).release;
const currentDesktop = dsh === '0.3.0-rc.1';
if (manifest.name !== '@deepseek-ai/dsh-desktop' || manifest.version !== dsh
    || desktopRelease.version !== dsh || desktopRelease.hostProtocolVersion !== (currentDesktop ? 5 : 4)
    || manifest.dshBuildCommit !== (currentDesktop ? '644b8bfaad077cfdef8e12e9a99185faddc444bc' : '3f85d888b1297107937d9bd5b853f7e733e179a4')) {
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
