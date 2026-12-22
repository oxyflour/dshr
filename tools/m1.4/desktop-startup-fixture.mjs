import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { completedTextHistory, withDshHistory, writeHistory } from '../m0.5/session-history-fixture.mjs';
import { inspectDesktopArchive, readDesktopRelease, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';

const [desktopResources, scratch, requestedTurns] = process.argv.slice(2);
if (desktopResources === '--quit') {
  const [port, pid] = [scratch, Number(requestedTurns)];
  assert.match(port, /^\d+$/u);
  const signal = AbortSignal.timeout(5000);
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal });
  const [{ webSocketDebuggerUrl }] = await response.json();
  const endpoint = new URL(webSocketDebuggerUrl);
  assert.equal(endpoint.origin, `ws://127.0.0.1:${port}`);
  const socket = new WebSocket(endpoint);
  await once(socket, 'open', { signal });
  let id = 0;
  async function evaluate(expression) {
    const request = ++id;
    socket.send(JSON.stringify({ id: request, method: 'Runtime.evaluate', params: { expression, returnByValue: true } }));
    for (;;) {
      const [{ data }] = await once(socket, 'message', { signal });
      const reply = JSON.parse(data);
      if (reply.id !== request) continue;
      assert.ok(!reply.error && !reply.result.exceptionDetails, JSON.stringify(reply.error ?? reply.result.exceptionDetails));
      return reply.result.result.value;
    }
  }
  try {
    assert.equal(await evaluate('process.pid'), pid, 'Only the isolated benchmark process may be closed');
    await evaluate(`(() => {
      const { app } = process.getBuiltinModule('module').createRequire(process.execPath)('electron');
      setTimeout(() => app.quit(), 50);
      return true;
    })()`);
  } finally {
    socket.close();
  }
  process.exit(0);
}
const turns = Number(requestedTurns);
assert.ok(Number.isSafeInteger(turns) && turns > 0);
const archive = join(resolve(desktopResources), 'app.asar');
const index03 = JSON.parse(await readFile(new URL('../../crates/desktop/compat/desktop-index-0.3.json', import.meta.url), 'utf8'));
const registry03 = JSON.parse(await readFile(new URL('../uc/registry.json', import.meta.url), 'utf8'));
function readRelease() {
  const previous = process.noAsar;
  process.noAsar = true;
  try {
    return inspectDesktopArchive(archive, a => {
      if (a.archiveSize === index03.size) {
        const info = readDesktopRelease(a);
        const pin = registry03.candidate ?? registry03.active;
        assert.equal('dsh-v' + info.release.version, pin.tag);
        return { tag: pin.tag, commit: a.readJson('package.json').dshBuildCommit, ...info };
      }
      return readLockedDesktopRelease(a);
    });
  } finally {
    process.noAsar = previous;
  }
}
const release = readRelease();
const root = resolve(scratch);
const sessionId = 'desktop-history-benchmark';
const workspace = join(root, 'history workspace');
const official = join(root, 'original', 'sessions');
const native = join(root, 'native', 'sessions');
await mkdir(workspace, { recursive: true });
const events = ['delivery', 'mcp'].includes(process.argv[5])
  ? (await import('./desktop-delivery-history.mjs')).deliveryHistory(turns, process.argv[5] === 'mcp')
  : completedTextHistory(turns);
if (process.argv[5] === 'syntax') {
  const last = events.findLast(event => event.type === 'assistant/message');
  last.data.message.content[0].text = '```json\n{"status":"ready","count":42,"active":true}\n```';
}
const artifact = await withDshHistory(join(archive, 'dsh'), official, 'zstd', async store => {
  await writeHistory(store, sessionId, workspace, events);
  return (await store.stat(sessionId)).location.path;
});
await cp(official, native, { recursive: true });
const profile = join(root, 'original', 'profiles', 'desktop');
await mkdir(profile, { recursive: true });
await writeFile(join(profile, 'cordis.patch.yml'), JSON.stringify([
  { id: 'llm-deepseek', config: { apiKeyEnv: 'DSHR_BENCHMARK_MODEL_KEY', baseURL: 'http://127.0.0.1:9' } },
], null, 2));
const bytes = await readFile(artifact);
console.log(JSON.stringify({ releaseTag: release.tag, releaseCommit: release.commit,
  packageVersion: release.release.version, sessionId, turns, events: events.length, workspace,
  bytes: bytes.length, storedSha256: createHash('sha256').update(bytes).digest('hex'),
  eventSha256: createHash('sha256').update(JSON.stringify(events)).digest('hex') }));
