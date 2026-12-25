// Stage verified backend packages for the Windows development build. No installer
// or upstream host is launched. Existing distributions are never overwritten.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { desktopIndex } from './desktop-index.mjs';
import { clientRegistry } from './client-registry.mjs';
import { inspectDesktopArchive, readDesktopRelease } from '../dsh/desktop-asar.mjs';
import { artifact, cache, registry, root, verifySource } from './source.mjs';

const pin = registry.candidate ?? registry.active;
const version = '0.3.0-rc.5';
assert.equal(pin.tag, 'dsh-v' + version);
verifySource(pin);
assert.ok(artifact(pin));
const archive = join(cache, 'rc5-desktop.exe');
const sha512 = '4yCg1u5eZXULCDoK/B628OdpjNvcCWxz1aKSPz2rjsPCGxCPwSFj8DII0vpZb49oniVvpO3u+Embvk47gbeiXA==';
async function hash(file, algorithm = 'sha256', format = 'hex') {
  const digest = createHash(algorithm);
  for await (const data of createReadStream(file)) digest.update(data);
  return digest.digest(format);
}
assert.equal(await hash(archive, 'sha512', 'base64'), sha512);
const destination = join(root, 'target/debug/dsh-' + version);
mkdirSync(join(root, 'target/debug'), { recursive: true });
const staging = existsSync(destination) ? destination : mkdtempSync(join(cache, 'staging-'));
if (staging !== destination) {
  const seven = 'C:/Program Files/7-Zip/7z.exe';
  const temp = mkdtempSync(join(cache, 'payload-'));
  execFileSync(seven, ['e', archive, '-o' + temp, '$PLUGINSDIR\\app-64.7z']);
  execFileSync(seven, ['x', join(temp, 'app-64.7z'), '-o' + staging]);
}
const executable = join(staging, 'DeepSeek Harness.exe');
const asar = join(staging, 'resources/app.asar');
const exeHash = await hash(executable);
const asarHash = await hash(asar);
assert.equal(exeHash, 'd7a480e68dd9577b48ffd57d6bf3989af00d7e9843f523caae09e7f375a5a0c1');
assert.equal(asarHash, 'dcba596dba0a2658307a1565ff0bce2b01303d826e6b8fe52d977cff6eda4e96');
const desktopPackages = {};
const index = desktopIndex(asar);
assert.deepEqual(clientRegistry(asar, index), JSON.parse(readFileSync(join(root, 'crates/desktop/compat/client-registry-0.3.json'))));
inspectDesktopArchive(asar, a => {
  const scope = 'dsh/node_modules/@deepseek-ai';
  for (const name of a.list(scope).filter(name => name.startsWith('dsh-')).sort()) {
    const dir = scope + '/' + name;
    const manifest = a.readJson(dir + '/package.json');
    assert.equal(manifest.name, '@deepseek-ai/' + name);
    assert.equal(manifest.version, version, name);
    desktopPackages[name] = manifest.version;
  }
});
assert.deepEqual(index, JSON.parse(readFileSync(join(root, 'crates/desktop/compat/desktop-index-0.3.json'))));
assert.equal(Object.keys(desktopPackages).length, 380);
assert.equal(Object.keys(index.files).filter(path => path.endsWith('/lib/client.js')).length, 111);
writeFileSync(join(cache, 'desktop-index.json'), JSON.stringify(index, null, 2) + '\n');
const desktop = inspectDesktopArchive(asar, a => {
  const info = readDesktopRelease(a);
  assert.equal(info.release.version, version);
  assert.equal(info.release.hostProtocolVersion, 5);
  assert.equal(info.release.nodeVersion, '24.22.3');
  const build = a.readJson('package.json').dshBuildCommit;
  assert.equal(build, '2166715e06e8545311716ac63f070f8ee8edcb19');
  const cordis = a.readJson('dsh/node_modules/@deepseek-ai/cordis/package.json').version;
  assert.equal(cordis, '4.2.1');
  return { ...info, build, cordis };
});
const lock = JSON.parse(readFileSync(join(cache, 'rc5/package-lock.json')));
const npm = {};
const modules = Object.keys(lock.packages).filter(path => /^node_modules\/@deepseek-ai\/dsh-[^/]+$/.test(path))
  .map(path => path.split('/').at(-1)).sort();
assert.equal(modules.length, 378);
for (const name of ['dsh', 'cordis', ...modules]) {
  const path = 'node_modules/@deepseek-ai/' + name;
  const { version: actual, integrity } = lock.packages[path];
  assert.equal(actual, name === 'cordis' ? desktop.cordis : version);
  if (name === 'dsh-cua-macos') {
    assert.equal(lock.packages[path].optional, true);
    assert.deepEqual(lock.packages[path].os, ['darwin']);
    continue;
  }
  assert.equal(JSON.parse(readFileSync(join(cache, 'rc5', path, 'package.json'))).version, actual);
  if (name === 'dsh') assert.equal(integrity, pin.integrity);
  npm[name] = { version: actual, integrity };
}
if (staging !== destination) renameSync(staging, destination);
writeFileSync(join(cache, 'distribution.json'), JSON.stringify({ pin, sha512, exeHash, asarHash, desktop, desktopPackages, npm }, null, 2) + '\n');
console.log(destination);
