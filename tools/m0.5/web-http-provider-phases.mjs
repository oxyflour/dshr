import assert from 'node:assert/strict';
import { subscribe } from 'node:diagnostics_channel';
import { once } from 'node:events';
import { writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { exec } from './windows-shell-fixture.mjs';

const [install, output, trialCount = '21', fixtureUrl, loadMode] = process.argv.slice(2);
assert.ok(install && output, 'Pass the locked install and output path.');
const require = createRequire(join(resolve(install), 'package.json'));
const providerName = '@deepseek-ai/dsh-web-fetch-http';
const toolName = '@deepseek-ai/dsh-tool-web';
for (const name of [providerName, toolName]) assert.equal(require(name + '/package.json').version, '0.2.2-rc.5');
const requireProvider = createRequire(require.resolve(providerName + '/package.json'));
const transport = pathToFileURL(requireProvider.resolve('undici')).href;
const marker = 'Fixture transport sample 中文';

if (fixtureUrl) {
  assert.ok(loadMode === 'cold' || loadMode === 'preload');
  const { HttpFetchProvider, DEFAULT_USER_AGENT } = await import(pathToFileURL(require.resolve(providerName)).href);
  const { formatFetchOutput } = await import(pathToFileURL(require.resolve(toolName)).href);
  const provider = new HttpFetchProvider({ maxResponseBytes: 5e6, maxBodyChars: 1e5, timeoutMs: 30e3,
    maxRedirects: 5, userAgent: DEFAULT_USER_AGENT });
  let current;
  subscribe('undici:request:create', ({ request }) => { current.request = request; current.create = performance.now(); });
  subscribe('undici:request:headers', ({ request }) => { if (current.request === request) current.headers = performance.now(); });
  subscribe('undici:request:trailers', ({ request }) => { if (current.request === request) current.received = performance.now(); });
  const started = performance.now();
  if (loadMode === 'preload') await import(transport);
  const importMs = loadMode === 'preload' ? performance.now() - started : undefined;
  const calls = [];
  for (let index = 0; index < 2; index++) {
    current = {};
    const beforeProvider = performance.now();
    const value = await provider.fetch({ url: fixtureUrl });
    const afterProvider = performance.now();
    const formatted = formatFetchOutput(value, 30_000);
    const renderMs = performance.now() - afterProvider;
    assert.equal(value.statusCode, 200);
    assert.ok(formatted.includes(marker));
    const { create, headers, received } = current;
    const row = { providerMs: afterProvider - beforeProvider, beforeRequestMs: create - beforeProvider,
      headersMs: headers - create, bodyWireMs: received - headers, afterWireMs: afterProvider - received, renderMs };
    assert.ok(Object.values(row).every(value => Number.isFinite(value) && value >= 0));
    calls.push(row);
  }
  console.log(JSON.stringify({ importMs, calls }));
  const { getGlobalDispatcher } = await import(transport);
  await getGlobalDispatcher().close();
} else {
  const trials = Number(trialCount);
  assert.ok(output && Number.isSafeInteger(trials) && trials > 0);
  const warmups = trials > 1 ? 2 : 0;
  const pages = {
    text: ['text/plain', marker.repeat(150)],
    html: ['text/html', '<!DOCTYPE html><html><body><article>' +
      `<p><strong>${marker}</strong></p>`.repeat(150) + '</article></body></html>'],
  };
  const server = createServer((req, res) => {
    const [type, body] = pages[req.url.slice(1)];
    assert.equal(req.method, 'GET');
    assert.equal(req.headers.authorization, undefined);
    res.writeHead(200, { 'Content-Type': type + '; charset=utf-8', 'Content-Length': Buffer.byteLength(body) }).end(body);
  }).listen(0, '127.0.0.1');
  await once(server, 'listening');
  const samples = [];
  try {
    for (let index = 0; index < trials + warmups; index++) {
      const round = {};
      for (const page of Object.keys(pages)) {
        round[page] = {};
        for (const mode of index % 2 ? ['preload', 'cold'] : ['cold', 'preload']) {
          const url = `http://127.0.0.1:${server.address().port}/${page}`;
          const { stdout } = await exec(process.execPath, [fileURLToPath(import.meta.url), install, output, trialCount, url, mode],
            { timeout: 15_000 });
          round[page][mode] = JSON.parse(stdout);
        }
      }
      if (index >= warmups) samples.push(round);
    }
  } finally {
    server.closeAllConnections();
    await new Promise(done => server.close(done));
  }
  function stats(values) {
    const sorted = values.toSorted((a, b) => a - b);
    return { p50: sorted[Math.ceil(sorted.length * 0.5) - 1], p95: sorted[Math.ceil(sorted.length * 0.95) - 1] };
  }
  const summaries = Object.fromEntries(Object.keys(pages).map(page => [page,
    Object.fromEntries(['cold', 'preload'].map(mode => {
      const rows = samples.map(round => round[page][mode]);
      return [mode, { ...(mode === 'preload' && { importMs: stats(rows.map(row => row.importMs)) }),
        calls: rows[0].calls.map((call, index) => Object.fromEntries(Object.keys(call).map(key =>
          [key, stats(rows.map(row => row.calls[index][key]))]))),
      }];
    })),
  ]));
  await writeFile(output, JSON.stringify({ upstreamVersion: '0.2.2-rc.5', node: process.version,
    undici: requireProvider('undici/package.json').version, windowsBuild: release(), arch: arch(), processor: cpus()[0].model,
    trials, warmups, summaries, samples,
  }, null, 2) + '\n');
}
