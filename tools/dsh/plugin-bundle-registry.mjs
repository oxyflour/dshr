import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { promisify } from 'node:util';

export const fixtureName = 'dshr-fixture-bundle';
export const fixtureEntry = 'fixture-bundle-entry';

export async function startPluginBundleRegistry(directory, { client = false } = {}) {
  const exec = promisify(execFile);
  const archives = new Map();
  const manifests = {};
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(`${request.method} ${request.url}`);
    if (request.url === '/market.json') {
      response.setHeader('content-type', 'application/json');
      return response.end(JSON.stringify({
        format: 1,
        title: 'Fixture plugin index',
        plugins: [{
          name: fixtureName,
          title: 'Fixture plugin bundle',
          versions: ['2.0.0', '1.0.0'].map(version => ({
            version,
            publishTimestamp: 1704067200,
            source: { type: 'npm', registry: url },
          })),
        }],
      }));
    }
    if (request.url === '/invalid-index.json') {
      response.setHeader('content-type', 'application/json');
      return response.end(JSON.stringify({ format: 2 }));
    }
    if (request.url === `/${fixtureName}`) {
      response.setHeader('content-type', 'application/json');
      return response.end(JSON.stringify({
        name: fixtureName,
        'dist-tags': { latest: '3.0.0' },
        versions: manifests,
        time: Object.fromEntries(Object.keys(manifests).map(version => [version, '2024-01-01T00:00:00.000Z'])),
      }));
    }
    const bytes = archives.get(request.url);
    if (bytes) return response.end(bytes);
    response.writeHead(404).end();
  });
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  const url = `http://127.0.0.1:${server.address().port}/`;
  const close = () => new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));

  async function makeBundle(version, broken = false) {
    const work = join(directory, version);
    const pkg = join(work, 'package');
    await mkdir(pkg, { recursive: true });
    const manifest = {
      name: fixtureName,
      version,
      type: 'module',
      dsh: {
        bundle: { patch: 'cordis.patch.yml' },
        ...(client ? { client: { platform: 'web' } } : {}),
      },
      ...(client ? { exports: { './client': './client.js' } } : {}),
    };
    await writeFile(join(pkg, 'package.json'), JSON.stringify(manifest));
    await writeFile(join(pkg, 'cordis.patch.yml'), broken ? '[[invalid\n' : JSON.stringify([
      { insert: [{ id: fixtureEntry, name: './entry.mjs' }] },
    ]));
    await writeFile(join(pkg, 'entry.mjs'), `
      import { appendFileSync } from 'node:fs';
      import { join } from 'node:path';
      export const inject = ['profileContext'];
      export function apply(ctx) {
        const marker = join(ctx.profileContext.dir, 'bundle-lifecycle.txt');
        appendFileSync(marker, 'open ${version}\\n');
        ctx.effect(() => () => appendFileSync(marker, 'close ${version}\\n'));
      }
    `);
    if (client) {
      await writeFile(join(pkg, 'client.js'), `
        window.__ModuleLoader__.load({
          id: ${JSON.stringify(fixtureName)},
          factory() {
            return { apply() { globalThis.__DSHR_BUNDLE_FIXTURE_VERSION__ = ${JSON.stringify(version)}; } };
          }
        });
      `);
    }
    const tarball = join(work, 'bundle.tgz');
    await exec('tar.exe', ['-czf', tarball, '-C', work, 'package']);
    const bytes = await readFile(tarball);
    const path = `/${fixtureName}/-/${fixtureName}-${version}.tgz`;
    archives.set(path, bytes);
    manifests[version] = {
      ...manifest,
      dist: {
        tarball: new URL(path, url).href,
        integrity: 'sha512-' + createHash('sha512').update(bytes).digest('base64'),
      },
    };
  }

  try {
    await makeBundle('1.0.0');
    await makeBundle('2.0.0');
    await makeBundle('3.0.0', true);
    return { url, requests, close };
  } catch (error) {
    await close();
    throw error;
  }
}
