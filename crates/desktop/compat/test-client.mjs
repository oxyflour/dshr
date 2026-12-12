import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { crc32, deflateSync } from 'node:zlib';
import { on, once } from 'node:events';
import { appendFileSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { runInNewContext } from 'node:vm';
import { desktopBootEntries, desktopPluginGraph } from '../../../tools/dsh/desktop-plugin-graph.mjs';
import { verifyMessageFeedback, verifyAgentTeamBoard, verifyFilePreview, verifyOfficePreview, verifyScheduleTaskDetail, verifySessionExport, verifySessionFeedback, verifySessionSkill, verifySubagentSidebar, verifyTurnNavigation, verifyWorkspaceReview } from './file-preview-browser.mjs';

const fixture = JSON.parse(readFileSync(0, 'utf8'));
const url = new URL(fixture.url);
const signal = AbortSignal.timeout(fixture.phase.startsWith('bundle-') ? 90_000 : fixture.phase === 'session-export' ? 45_000 : 20_000);
const start = await fetch(url, { redirect: 'manual', signal });
const cookie = start.headers.getSetCookie().map((item) => item.split(';', 1)[0]).join('; ');
const redirect = new URL(start.headers.get('location'), url);
assert.equal(redirect.origin, url.origin);
async function bootPage() {
  const page = await fetch(redirect, { headers: { cookie }, signal });
  assert.equal(page.status, 200);
  const html = await page.text();
  if ((fixture.phase === 'subagent-tree' && fixture.endpoint === 'sidebar') || fixture.phase === 'sidebar-terminal') {
    assert.ok(html.includes('"__DSHR_SHARED_DESKTOP__"] = true'));
    assert.ok(!html.includes('"__DSHR_SELECTED_SESSION__"]'));
    assert.ok(desktopBootEntries(html).some(({ id }) => id === 'dshr-sidebar'));
  } else {
    assert.ok(html.includes(`"__DSHR_SELECTED_SESSION__"] = ${JSON.stringify(fixture.sessionId ?? null)}`));
  }
  return html;
}

async function bootEntries() {
  const entries = desktopBootEntries(await bootPage());
  const bridge = (fixture.phase === 'subagent-tree' && fixture.endpoint === 'sidebar') || fixture.phase === 'sidebar-terminal' ? 'dshr-sidebar' : 'dshr-desktop-compat';
  assert.ok(entries.some(({ id }) => id === bridge));
  return entries;
}

async function index() {
  return (await bootEntries()).map(({ id }) => id);
}

function rpcResponse(method, args, authenticated = true) {
  return fetch(new URL('/api/' + method, url), {
    method: 'POST', redirect: 'error', signal,
    headers: { ...(authenticated ? { cookie } : {}), origin: url.origin, 'content-type': 'application/json' },
    body: JSON.stringify({ type: 'client-request', method, rpcId: method, payload: { args } }),
  });
}

async function call(method, args, authenticated = true) {
  const response = await rpcResponse(method, args, authenticated);
  if (!authenticated) return response.status;
  assert.equal(response.status, 200, method);
  return (await response.json()).result;
}

async function withControl(exercise) {
  const address = new URL('/api/remote.mux', url);
  address.protocol = 'ws:';
  const socket = new WebSocket(address, { headers: { cookie, origin: url.origin } });
  const abort = new AbortController();
  const lifetime = AbortSignal.any([signal, abort.signal]);
  const frames = on(socket, 'message', { signal: lifetime });
  try {
    await once(socket, 'open', { signal: lifetime });
    const open = (streamId, endpoint = 'session/control', args = {}) => socket.send(JSON.stringify({
      type: 'open', streamId, endpoint, payload: { args },
    }));
    const send = (streamId, value) => socket.send(JSON.stringify({ type: 'item', streamId, value }));
    const waiting = new Map();
    function item(frame) {
      assert.equal(frame.type, 'item', JSON.stringify(frame));
      return frame.value;
    }
    async function nextFrame(streamId) {
      const buffered = waiting.get(streamId);
      if (buffered?.length) return buffered.shift();
      for (let entry = await frames.next(); !entry.done; entry = await frames.next()) {
        const [message] = entry.value;
        const frame = JSON.parse(message.data);
        if (frame.streamId === streamId) return frame;
        if (!waiting.has(frame.streamId)) waiting.set(frame.streamId, []);
        waiting.get(frame.streamId).push(frame);
      }
      throw new Error(`${streamId} ended before the next item`);
    }
    await exercise(open, async streamId => item(await nextFrame(streamId)), send, nextFrame);
  } finally {
    await frames.return();
    abort.abort();
    socket.close();
  }
}

const hostPlugin = '@deepseek-ai/dsh-permission-presets';
const clientPlugin = '@deepseek-ai/dsh-client-ui-permission-presets';
const marketBundle = '@deepseek-ai/dsh-experimental-plugin-market-bundle';
const marketClient = '@deepseek-ai/dsh-client-ui-plugin-market';
const command = { line: '/permission workspace-write', submittedAttachments: [] };
const modelClient = '@deepseek-ai/dsh-client-ui-model-selection';
const provider = 'deepseek-official';
const flash = { provider, model: 'deepseek-flash', reasoningEffort: 'off' };
const pro = { provider, model: 'deepseek-v4-pro', reasoningEffort: 'high' };
const nextFlash = { provider, model: 'deepseek-flash', reasoningEffort: 'max' };
const modelRequest = (selection, sessionId = fixture.sessionId) => ({ request: { sessionId, ...selection } });
const fixtureRef = 'DSHR_DESKTOP_MANAGED_KEY';
const fixtureKey = 'synthetic-desktop-settings-fixture';

async function describeCredential(configured, source = 'file') {
  const description = await call('credentials/describe', { refs: [fixtureRef] });
  assert.equal(description.ok, true);
  assert.ok(!JSON.stringify(description).includes(fixtureKey));
  assert.equal(description.value[fixtureRef].configured, configured);
  if (configured) assert.equal(description.value[fixtureRef].source, source);
}

async function pluginState(enabled) {
  const inventory = await call('pluginManager/listPlugins', {});
  assert.equal(inventory.ok, true);
  for (const moduleName of [hostPlugin, clientPlugin]) {
    const plugin = inventory.value.find((item) => item.moduleName === moduleName);
    assert.ok(plugin, moduleName);
    assert.equal(plugin.enabled, enabled, moduleName);
  }
  assert.equal((await index()).includes(clientPlugin), enabled);
  return inventory.value;
}

async function setEnabled(enabled) {
  const inventory = await pluginState(!enabled);
  for (const moduleName of enabled ? [hostPlugin, clientPlugin] : [clientPlugin, hostPlugin]) {
    const { entryId: id } = inventory.find((item) => item.moduleName === moduleName);
    const result = await call('pluginManager/setPluginEnabled', { id, enabled });
    assert.equal(result.ok, true, moduleName);
    assert.equal(result.value.application, 'applied', JSON.stringify(result.value));
    assert.equal(result.value.changed, true);
  }
  await pluginState(enabled);
}

async function marketState(enabled) {
  const bundles = await call('pluginManager/listBundles', {});
  assert.equal(bundles.ok, true);
  const market = bundles.value.find(({ name }) => name === marketBundle);
  assert.equal(market?.availability, 'installation');
  assert.equal(market.official, true);
  assert.equal(market.enabled, enabled);
  assert.equal((await index()).includes(marketClient), enabled);
  if (enabled) {
    const indexes = await call('pluginMarket/listIndexes', {});
    assert.deepEqual(indexes, { ok: true, value: [] });
  }
}

async function setMarket(enabled) {
  const result = await call('pluginManager/setBundleEnabled', { name: marketBundle, enabled });
  assert.equal(result.ok, true);
  assert.equal(result.value.application, 'applied', JSON.stringify(result.value));
  assert.equal(result.value.changed, true);
  await marketState(enabled);
}

const fixtureBundle = 'dshr-fixture-bundle';
const fixtureEntry = 'fixture-bundle-entry';

async function discoverBundle(indexUrl, status, installedVersion) {
  assert.ok((await index()).includes(marketClient), 'original Discover Client entry');
  const indexes = await call('pluginMarket/listIndexes', {});
  assert.equal(indexes.ok, true, JSON.stringify(indexes));
  assert.ok(indexes.value.some(({ url }) => url === indexUrl));
  const search = await call('pluginMarket/search', {
    url: indexUrl, query: { text: 'fixture', sort: { kind: 'relevance' }, offset: 0, limit: 5 },
  });
  assert.equal(search.ok, true, JSON.stringify(search));
  assert.equal(search.value.total, 1);
  const entry = search.value.entries[0];
  assert.equal(entry.name, fixtureBundle);
  assert.equal(entry.defaultVersion, '2.0.0');
  assert.equal(entry.installation.status, status);
  assert.equal(entry.installation.installedVersion, installedVersion);
  assert.ok(entry.versions.every(({ compatibility }) => compatibility.compatible));
  return entry.versions;
}

async function verifyBundle(version, enabled = true) {
  const bundles = await call('pluginManager/listBundles', {});
  assert.equal(bundles.ok, true, JSON.stringify(bundles));
  const row = bundles.value.find(({ name }) => name === fixtureBundle);
  assert.equal(row?.version, version, JSON.stringify(row));
  if (version !== undefined) {
    assert.equal(row.installed, true);
    assert.equal(row.enabled, enabled);
    assert.equal(row.update, 'registry');
  }
  const plugins = await call('pluginManager/listPlugins', {});
  assert.equal(plugins.ok, true, JSON.stringify(plugins));
  const plugin = plugins.value.find(({ patchId }) => patchId === fixtureEntry);
  if (version === undefined || !enabled) assert.equal(plugin?.enabled ?? false, false);
  else assert.equal(plugin?.enabled, true);
  const client = (await bootEntries()).find(({ id }) => id === fixtureBundle);
  assert.equal(Boolean(client), version !== undefined && enabled, 'official Web Client boot graph');
  if (client) {
    const asset = new URL(client.url, redirect);
    assert.equal(asset.origin, url.origin);
    const response = await fetch(asset, { headers: { cookie }, redirect: 'error', signal });
    assert.equal(response.status, 200);
    const script = await response.text();
    assert.ok(script.includes('__DSHR_BUNDLE_FIXTURE_VERSION__') && script.includes(JSON.stringify(version)));
  }
}

switch (fixture.phase) {
  case 'reference-candidates': {
    const agentId = fixture.sessionId;
    const files = await call('fileReferences/list', { agentId, query: 'notes/' });
    assert.deepEqual(files, { ok: true, value: [{ path: 'notes/fixture.md', kind: 'file' }] });
    const sessions = await call('sessionReferenceResolver/candidates', { agentId, query: 'remote-source' });
    assert.equal(sessions.ok, true, JSON.stringify(sessions));
    assert.deepEqual(sessions.value.map(({ sessionId, sameWorkspace }) => [sessionId, sameWorkspace]),
      [['remote-source', false]]);
    assert.match(sessions.value[0].mention, /^@\[remote-source\]\(dsh-session:[A-Za-z0-9_-]+\)$/);
    for (const endpoint of ['fileReferences/list', 'sessionReferenceResolver/candidates']) {
      const wrong = await call(endpoint, { agentId: 'remote-source', query: '' });
      assert.equal(wrong.error?.code, 'gateway/lookup-not-found', JSON.stringify(wrong));
      assert.ok([401, 403].includes(await call(endpoint, { agentId, query: '' }, false)));
    }
    const outside = await call('fileReferences/list', { agentId, query: '../' });
    assert.deepEqual(outside, { ok: true, value: [] });
    break;
  }
  case 'reference-disable':
  case 'reference-enable': {
    const enable = fixture.phase === 'reference-enable';
    const agentId = fixture.sessionId;
    const list = await call('pluginManager/listPlugins', {});
    assert.equal(list.ok, true);
    for (const [patchId, endpoint, query] of [
      ['session-reference', 'sessionReferenceResolver/candidates', 'remote-source'],
      ['file-reference-local', 'fileReferences/list', 'notes/'],
    ]) {
      const entry = list.value.find(item => item.patchId === patchId);
      assert.ok(entry, patchId);
      assert.equal(entry.enabled, !enable, patchId);
      const check = async expected => {
        const response = await rpcResponse(endpoint, { agentId, query });
        const result = response.status === 200 ? (await response.json()).result : undefined;
        if (expected) {
          assert.equal(result?.ok, true, JSON.stringify(result));
          assert.equal(result.value.length, 1, endpoint);
        } else {
          assert.ok(response.status === 404 || result?.ok === false, JSON.stringify(result));
        }
      };
      await check(!enable);
      const changed = await call('pluginManager/setPluginEnabled', { id: entry.entryId, enabled: enable });
      assert.equal(changed.value?.application, 'applied', JSON.stringify(changed));
      await check(enable);
    }
    break;
  }
  case 'jobs-while-model-waits': {
    const { jobId, blockingId } = JSON.parse(fixture.endpoint);
    const sessionId = fixture.sessionId;
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-jobs'), 'original Jobs client entry');
    const kill = (request, authenticated = true) => call('job/kill', { request }, authenticated);
    assert.ok([401, 403].includes(await kill({ sessionId, jobId }, false)));
    assert.equal((await kill({ sessionId: 'another-session', jobId })).ok, false);
    const unknown = await kill({ sessionId, jobId: 'pwsh-0000000000000000' });
    assert.equal(unknown.error?.code, 'job/not-found', JSON.stringify(unknown));
    await withControl(async (open, next, _send, nextFrame) => {
      open('foreign', 'job/list', { request: { sessionId: 'another-session' } });
      assert.equal((await nextFrame('foreign')).type, 'error');
      open('rows', 'job/list', { request: { sessionId } });
      const roster = await next('rows');
      assert.equal(roster.type, 'rows');
      for (const id of [jobId, blockingId]) {
        assert.equal(roster.jobs.find(job => job.id === id)?.status, 'running', JSON.stringify(roster));
      }
      open('output', 'job/follow', { request: { sessionId, jobId } });
      const anchor = await next('output');
      assert.equal(anchor.type, 'opened');
      assert.equal(anchor.job.id, jobId);
      let from = anchor.from;
      let text = '';
      while (!text.includes('job-panel-observed-first')) {
        const output = await next('output');
        assert.equal(output.type, 'output', JSON.stringify(output));
        text += output.chunks.map(chunk => chunk.text).join('');
        from = output.next;
      }
      open('resume', 'job/follow', { request: { sessionId, jobId, from } });
      assert.equal((await next('resume')).from, from);
      assert.deepEqual(await kill({ sessionId, jobId }), { ok: true, value: { outcome: 'requested' } });
      const status = await next('resume');
      assert.equal(status.type, 'status');
      assert.equal(status.job.status, 'killed');
      assert.match(status.job.detail, /cancelled by the user/);
      for (;;) {
        const update = await next('rows');
        const row = update.jobs.find(job => job.id === jobId);
        if (row?.status !== 'killed') continue;
        assert.equal(update.jobs.find(job => job.id === blockingId)?.status, 'running');
        break;
      }
    });
    break;
  }
  case 'jobs-other-session': {
    const jobId = fixture.endpoint;
    const sessionId = fixture.sessionId;
    await withControl(async (open, next) => {
      open('rows', 'job/list', { request: { sessionId } });
      assert.deepEqual(await next('rows'), { type: 'rows', jobs: [] });
    });
    const result = await call('job/kill', { request: { sessionId, jobId } });
    assert.equal(result.error.code, 'job/not-found');
    break;
  }
  case 'plugin-graph': {
    const graph = await desktopPluginGraph(await bootPage(), async (method, args) => {
      const result = await call(method, args);
      assert.equal(result?.ok, true, JSON.stringify(result?.error));
      return result.value;
    });
    assert.ok(graph.client.includes('dshr-desktop-compat'));
    process.stdout.write(JSON.stringify(graph));
    break;
  }
  case 'team-mode': {
    const { enabled } = JSON.parse(fixture.endpoint);
    const endpoint = 'agentTeams/setEnabled';
    assert.equal((await call(endpoint, { agentId: 'unrelated', enabled })).error?.code, 'gateway/arguments-invalid');
    assert.equal((await call(endpoint, { agentId: fixture.sessionId, enabled: 'yes' })).error?.code, 'gateway/arguments-invalid');
    for (let replay = 0; replay < 2; replay++) {
      const result = await call(endpoint, { agentId: fixture.sessionId, enabled });
      assert.equal(result.ok, true, JSON.stringify(result.error));
    }
    break;
  }
  case 'team-board': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-agent-team'));
    if (process.env.DSHR_TEST_CHROME) {
      await verifyAgentTeamBoard(process.env.DSHR_TEST_CHROME, url, fixture.endpoint, fixture.sessionId);
    }
    break;
  }
  case 'message-feedback': {
    const { messageId, otherSession, userId, stage, fixtureRoot } = JSON.parse(fixture.endpoint);
    const base = { sessionId: fixture.sessionId, messageId };
    const positive = { ...base, rating: 'positive', ifVersion: null };
    const read = async (name, args) => {
      const result = await call(`messageFeedback/${name}`, { request: args });
      assert.equal(result?.ok, true, JSON.stringify({ name, result }));
      return result.value;
    };
    const list = async () => {
      const result = await read('list', { sessionId: base.sessionId });
      assert.equal(result?.ok, true, JSON.stringify(result));
      return result.value.items;
    };
    if (stage === 'put') {
      assert.equal(await call('messageFeedback/put', { request: positive }, false), 401);
      assert.deepEqual(await list(), []);
      const foreign = await read('list', { sessionId: otherSession });
      assert.equal(foreign.error?.code, 'session-not-found');
      assert.equal((await read('put', { ...positive, messageId: userId })).error?.code, 'target-not-found');
      assert.equal((await read('put', { ...positive, note: '   ' })).error?.code, 'note-blank');
      assert.equal((await read('put', { ...positive, note: '长'.repeat(2731) })).error?.code, 'note-too-large');
      const created = await read('put', positive);
      assert.equal(created.ok, true, JSON.stringify(created));
      assert.deepEqual(await read('put', { ...positive, ifVersion: created.value.version }), created);
      const stale = await read('put', { ...positive, rating: 'negative' });
      assert.equal(stale.error?.code, 'version-conflict');
      assert.deepEqual(stale.error.current, created.value);
      const updated = await read('put', { ...base, rating: 'negative', category: 'task-result',
        note: '需要补充验证。', ifVersion: created.value.version });
      assert.equal(updated.ok, true, JSON.stringify(updated));
      assert.notEqual(updated.value.version, created.value.version);
      assert.equal(updated.value.createdAt, created.value.createdAt);
      assert.deepEqual(await list(), [updated.value]);
    } else if (stage === 'reopen') {
      const [saved, extra] = await list();
      assert.equal(extra, undefined);
      assert.equal(saved.messageId, messageId);
      assert.equal(saved.rating, 'negative');
      assert.equal(saved.note, '需要补充验证。');
      assert.equal(saved.category, 'task-result');
      assert.equal((await read('delete', { ...base, ifVersion: randomUUID() })).error?.code, 'version-conflict');
      let current = saved;
      if (process.env.DSHR_TEST_CHROME) {
        await verifyMessageFeedback(process.env.DSHR_TEST_CHROME, url, fixtureRoot, base.sessionId, messageId);
        [current] = await list();
        assert.equal(current.rating, 'positive');
        assert.equal(current.category, 'task-result');
        assert.equal(current.note, '从原版界面提交。');
      }
      for (let replay = 0; replay < 2; replay += 1) {
        assert.deepEqual(await read('delete', { ...base, ifVersion: current.version }), { ok: true, value: { absent: true } });
      }
      assert.deepEqual(await list(), []);
    } else if (stage === 'live') {
      assert.deepEqual(await list(), []);
      const live = await read('put', { ...positive, note: '保存时原生会话仍在运行。' });
      assert.equal(live.ok, true, JSON.stringify(live));
      assert.deepEqual(await list(), [live.value]);
    } else {
      throw new Error('unknown message feedback test stage');
    }
    break;
  }
  case 'session-feedback': {
    const { fixtureRoot, otherSession } = JSON.parse(fixture.endpoint);
    const sessionId = fixture.sessionId;
    const commands = await call('commands/list', { agentId: sessionId });
    assert.ok(commands.value?.some(row => row.definitionId === '@deepseek-ai/dsh-command-feedback' && row.name === 'feedback'));
    const record = request => call('sessionFeedback/record', { request });
    assert.equal((await record({ sessionId: otherSession, text: 'unrelated' })).value?.error?.code, 'session-not-found');
    assert.equal((await record({ sessionId, category: 'outside-catalog' })).error?.code, 'gateway/arguments-invalid');
    const saved = await record({ sessionId, text: '  分类备注。  ', category: 'product-interaction' });
    assert.deepEqual(saved.value, { ok: true, value: { recorded: true } });
    if (process.env.DSHR_TEST_CHROME) {
      await verifySessionFeedback(process.env.DSHR_TEST_CHROME, url, fixtureRoot, sessionId);
    }
    break;
  }
  case 'schedule-task-detail': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-schedule'));
    await verifyScheduleTaskDetail(process.env.DSHR_TEST_CHROME, url, fixture.endpoint, fixture.sessionId);
    break;
  }
  case 'subagent-sidebar': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-subagent'));
    assert.ok(process.env.DSHR_TEST_CHROME, 'set DSHR_TEST_CHROME to the local Chrome executable');
    await verifySubagentSidebar(process.env.DSHR_TEST_CHROME, url, fixture.endpoint, fixture.sessionId);
    break;
  }
  case 'workspace-review': {
    const { workspace, seq, turn, browser, files } = JSON.parse(fixture.endpoint);
    const address = (name, query = {}) => new URL(`/api/changes.${name}?${new URLSearchParams({ sessionId: fixture.sessionId, seq, ...query })}`, url);
    const read = async (name, query) => {
      const response = await fetch(address(name, query), { headers: { cookie, origin: url.origin }, signal });
      const body = await response.text();
      assert.equal(response.status, 200, `${name}, reopened=${browser}: ${body}`);
      return JSON.parse(body);
    };
    const summary = await read('summary');
    const history = await call('session/events', { request: { address: { kind: 'session', sessionId: fixture.sessionId } } });
    assert.equal(history.ok, true, JSON.stringify(history.error));
    const announced = history.value.records.map(({ event }) => event).find(event => event.seq === seq);
    assert.equal(announced?.type, 'workspace/changes', `reopened=${browser}; through ${history.value.records.at(-1)?.event.seq}`);
    assert.equal(announced.data.turn, turn);
    assert.match(announced.data.dshrArchive, /^[0-9a-f-]{36}$/);
    assert.equal(summary.turn, turn);
    const expectedLines = files.flatMap(({ lines }) => lines);
    assert.equal(summary.total, files.length);
    assert.equal(summary.added, expectedLines.filter(line => line.startsWith('+')).length);
    assert.equal(summary.deleted, expectedLines.filter(line => line.startsWith('-')).length);
    assert.deepEqual(summary.files.map(file => file.display), files.map(file => file.path));
    for (const [index, { before, lines }] of files.entries()) {
      const comparison = await read('diff', { index });
      assert.equal(comparison.kind, 'text');
      assert.equal(comparison.before, before);
      assert.equal(comparison.after, true);
      assert.deepEqual(comparison.hunks.flatMap(hunk => hunk.lines), lines);
    }
    const foreign = await fetch(address('summary', { sessionId: 'another-session' }), { headers: { cookie, origin: url.origin }, signal });
    assert.equal(foreign.status, 404);
    const missing = await fetch(address('diff', { index: files.length }), { headers: { cookie, origin: url.origin }, signal });
    assert.equal(missing.status, 404);
    if (browser && process.env.DSHR_TEST_CHROME) {
      await verifyWorkspaceReview(process.env.DSHR_TEST_CHROME, url, dirname(workspace), { sessionId: fixture.sessionId, seq, turn });
    }
    break;
  }
  case 'input-catalog': {
    const sessionId = fixture.sessionId;
    const commands = await call('commands/list', {agentId:sessionId});
    const skills = await call('skills/list',{request:{sessionId}});
    assert.ok(commands.ok && skills.ok);
    process.stdout.write(JSON.stringify({commands:commands.value,skills:skills.value.skills}));
    break;
  }
  case 'session-skills': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-skill'));
    const sessionId = fixture.sessionId;
    const result = await call('skills/list', { request: { sessionId } });
    assert.equal(result.ok, true, JSON.stringify(result.error));
    process.stdout.write(JSON.stringify({commands:(await call('commands/list',{agentId:sessionId})).value,skills:result.value.skills}));
    const skills = result.value.skills;
    const guide = skills.find(skill => skill.name === 'desk-guide');
    assert.equal(guide.modelInvocable, false);
    assert.match(guide.path, /[\\/]desk-guide[\\/]SKILL\.md$/);
    assert.ok(skills.some(skill => skill.name === 'office' && skill.modelInvocable));
    assert.ok(skills.some(skill => skill.name === 'profile-facts' && skill.modelInvocable));
    assert.equal(skills.some(skill => skill.name === 'dsh-doc'), sessionId === 'standard');
    assert.ok(!skills.some(skill => skill.name === 'model-facts'));
    assert.equal((await call('skills/list', { request: { sessionId: 'not-this-session' } })).ok, false);
    const office = skills.find(skill => skill.name === 'office');
    assert.equal(office.path, undefined);
    const previews = [
      [guide, 'Use the fixture guide'],
      [skills.find(skill => skill.name === 'profile-facts'), 'Profile-local instructions'],
    ];
    const bundledDoc = skills.find(skill => skill.name === 'dsh-doc');
    if (bundledDoc?.path) previews.push([bundledDoc]);
    for (const [skill, excerpt] of previews) {
      const stat = await call('workspaceFiles/stat', { workspaceFileScopeId: sessionId, path: skill.path });
      assert.equal(stat.ok, true, `${skill.name}: ${JSON.stringify(stat.error)}`);
      assert.ok(stat.value.absolutePath);
      const page = await call('workspaceFiles/read', { workspaceFileScopeId: sessionId, path: skill.path, range: { offset: 1 } });
      assert.equal(page.ok, true, `${skill.name}: ${JSON.stringify(page.error)}`);
      assert.ok(excerpt ? page.value.text.includes(excerpt) : page.value.text.trim());
    }
    if (sessionId === 'standard' && process.env.DSHR_TEST_CHROME) {
      const { fixtureRoot } = JSON.parse(fixture.endpoint);
      await verifySessionSkill(process.env.DSHR_TEST_CHROME, url, fixtureRoot);
    }
    break;
  }
  case 'session-export': {
    const { digest, file, browser, fixtureRoot } = JSON.parse(fixture.endpoint);
    assert.ok((await index()).includes('@deepseek-ai/dsh-session-log-export'));
    const exporter = join(dirname(process.execPath), 'resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-session-log-export/package.json');
    const { unzipSync, strFromU8 } = createRequire(exporter)('fflate');
    const request = (format, query, options = {}) => fetch(
      new URL(`/api/session.${format}?${new URLSearchParams({ sessionId: fixture.sessionId, ...query })}`, url),
      { signal, ...options, headers: { origin: url.origin, ...(options.anonymous ? {} : { cookie }) } });
    const markdown = await request('markdown');
    assert.equal(markdown.status, 200, await markdown.clone().text());
    assert.match(markdown.headers.get('content-type'), /^text\/markdown\b/);
    const transcript = await markdown.text();
    assert.ok(transcript.startsWith('# Latest export title'), transcript);
    assert.match(transcript, /Fresh export prompt\./);
    assert.match(transcript, /Fresh export reply\./);
    assert.match(transcript, /export-notes\.txt/);
    assert.doesNotMatch(transcript, /Private reasoning|host-sessions/);
    const head = await request('export', { includeDescendants: 'true' }, { method: 'HEAD' });
    assert.equal(head.status, 200);
    assert.equal(head.headers.get('content-disposition'), 'attachment; filename="dsh-session-selected.zip"');
    assert.equal(await head.text(), '');
    const fetchZip = async includeDescendants => {
      const archive = await request('export', { includeDescendants });
      assert.equal(archive.status, 200);
      assert.equal(archive.headers.get('content-type'), 'application/zip');
      return unzipSync(new Uint8Array(await archive.arrayBuffer()));
    };
    const entries = await fetchZip('true');
    const attachment = `files/${digest.slice(0, 2)}/${digest}/export-notes.txt`;
    assert.deepEqual(Object.keys(entries).sort(), [attachment, 'session.v4.jsonl',
      'subagents/new-descendant/session.v4.jsonl', 'subagents/new-helper/session.v4.jsonl'].sort());
    assert.equal(strFromU8(entries[attachment]), file);
    const records = strFromU8(entries['session.v4.jsonl']).trimEnd().split('\n').map(line => JSON.parse(line));
    assert.equal(records[0].id, fixture.sessionId);
    assert.deepEqual(records.slice(1).map(event => event.seq), records.slice(1).map((_, index) => index));
    assert.equal(records.findLast(event => event.type === 'session/title').data.title, 'Latest export title');
    assert.equal(records.findLast(event => event.type === 'turn/end').data.reason.kind, 'completed');
    const childHeader = path => JSON.parse(strFromU8(entries[path]).split('\n')[0]);
    assert.equal(childHeader('subagents/new-helper/session.v4.jsonl').parentSession, fixture.sessionId);
    assert.equal(childHeader('subagents/new-descendant/session.v4.jsonl').parentSession, 'new-helper');
    assert.deepEqual(Object.keys(await fetchZip('false')).sort(), [attachment, 'session.v4.jsonl'].sort());
    assert.equal((await request('export', { includeDescendants: 'broken' })).status, 400);
    assert.equal((await request('export', { sessionId: 'unrelated' })).status, 404);
    assert.equal((await request('markdown', { sessionId: 'foreign-helper' })).status, 404);
    assert.ok([401, 403].includes((await request('export', {}, { anonymous: true })).status));
    if (browser && process.env.DSHR_TEST_CHROME) {
      const exported = await verifySessionExport(process.env.DSHR_TEST_CHROME, url, fixtureRoot);
      assert.equal(exported.markdown, transcript);
      const downloaded = unzipSync(exported.archive);
      assert.deepEqual(Object.keys(downloaded).sort(), Object.keys(entries).sort());
      assert.deepEqual(downloaded['session.v4.jsonl'], entries['session.v4.jsonl']);
    }
    const agentId = fixture.sessionId;
    const catalog = await call('commands/list', { agentId });
    assert.ok(catalog.value.some(command => command.name === 'export' && command.definitionId === '@deepseek-ai/dsh-session-log-export'));
    const invoke = async (line, submittedAttachments = []) => {
      const response = await call('commands/execute', { agentId, line, submittedAttachments });
      assert.equal(response.ok, true, JSON.stringify(response.error));
      return response.value;
    };
    const requested = await invoke('/export');
    assert.deepEqual(requested.result, { kind: 'success', text: 'Session log download requested.' });
    const path = await invoke('/export path.zip');
    assert.deepEqual(path.result, { kind: 'error', text: 'The Web /export command does not accept a path.' });
    const attached = await invoke('/export', [{ type: 'file', receiptId: 'fixture-receipt' }]);
    assert.deepEqual(attached.result, { kind: 'error', text: '/export does not accept attachments' });
    const updated = await fetchZip('false');
    const log = strFromU8(updated['session.v4.jsonl']).trimEnd().split('\n').slice(1).map(line => JSON.parse(line));
    for (const [command, args] of [[requested, ''], [path, ' path.zip'], [attached, '']]) {
      const lifecycle = log.filter(event => event.data?.commandId === command.commandId);
      assert.deepEqual(lifecycle.map(event => event.type), ['command/run', 'command/done']);
      assert.equal(lifecycle[0].data.name, 'export');
      assert.equal(lifecycle[0].data.args, args);
      assert.equal(lifecycle[1].data.kind, command.result.kind);
    }
    if (!browser) {
      const inventory = await call('pluginManager/listPlugins', {});
      const row = inventory.value.find(({ patchId }) => patchId === 'session-log-download');
      assert.ok(row?.enabled);
      for (const enabled of [false, true]) {
        const setting = await call('pluginManager/setPluginEnabled', { id: row.entryId, enabled });
        assert.equal(setting.value.application, 'applied');
        assert.equal((await index()).includes('@deepseek-ai/dsh-session-log-export'), enabled);
        assert.equal((await request('markdown')).status, enabled ? 200 : 404);
        const commands = await call('commands/list', { agentId });
        assert.equal(commands.value.some(command => command.name === 'export'), enabled);
      }
    }
    break;
  }
  case 'present-deliverables': {
    const { workspace, seq, path } = JSON.parse(fixture.endpoint);
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-deliverables'));
    const resource = index => new URL(`/api/present.open?${new URLSearchParams({ sessionId: fixture.sessionId, seq, index })}`, url);
    const request = address => fetch(address, { headers: { cookie, origin: url.origin }, signal, redirect: 'manual' });
    const metadata = await request(new URL('/api/present.host', url));
    assert.equal(metadata.status, 200);
    assert.equal((await metadata.json()).available, true);
    const target = await request(resource(0));
    const file = await call('workspaceFiles/stat', { workspaceFileScopeId: fixture.sessionId, path });
    assert.equal(file.ok, true, JSON.stringify(file.error));
    const applications = await call('session/workspacePathApplications', { request: { path } });
    if (applications.ok) {
      assert.equal(target.status, 200);
      assert.deepEqual(await target.json(), applications.value);
    } else {
      // The stock Windows Shell enumerator can fail in a noninteractive session.
      assert.equal(applications.error.message, 'file application query failed');
      assert.equal(target.status, 500);
      assert.equal(await target.text(), 'Presented file unavailable.');
    }
    assert.equal((await request(resource(1))).status, 404);
    const foreign = resource(0);
    foreign.searchParams.set('sessionId', 'unowned');
    assert.equal((await request(foreign)).status, 404);
    const anonymous = await fetch(resource(0), { redirect: 'manual', signal });
    assert.notEqual(anonymous.status, 200);
    if (process.env.DSHR_TEST_CHROME) {
      const pathUtility = pathToFileURL(join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules',
        '@deepseek-ai', 'dsh-util-workspace-path', 'lib', 'index.js'));
      const { fileAddressFor } = await import(pathUtility);
      const address = fileAddressFor(fixture.sessionId, workspace, path);
      await verifyFilePreview(process.env.DSHR_TEST_CHROME, url, dirname(workspace),
        { sessionId: fixture.sessionId, path, line: 2 }, address, ['first report line', 'second report line'], 'Latest description');
    }
    break;
  }
  case 'office-preview': {
    const chrome = process.env.DSHR_TEST_CHROME;
    assert.ok(chrome, 'DSHR_TEST_CHROME must point to a local Chrome executable');
    const client = await index();
    assert.ok(client.includes('@deepseek-ai/dsh-client-ui-sidebar-documentpreview'));
    const method = 'officeKit/render';
    const selected = { workspaceFileScopeId: fixture.sessionId, priority: 'foreground' };
    const generation = await call('officeKit/generation', {});
    assert.equal(generation.ok, true);
    const path = 'notes/说明 #1.docx';
    const file = await call('workspaceFiles/stat', { workspaceFileScopeId: fixture.sessionId, path });
    assert.equal(file.ok, true, JSON.stringify(file.error));
    const response = await rpcResponse(method, { ...selected, path });
    assert.equal(response.status, 200);
    assert.match(response.headers.get('content-type') ?? '', /^multipart\/form-data;/);
    const parts = await response.formData();
    const { result, attachments } = JSON.parse(parts.get('metadata'));
    assert.equal(result.ok, true, JSON.stringify(result.error));
    assert.equal(result.value.generation, generation.value);
    assert.equal(result.value.version, file.value.version);
    assert.equal(result.value.absolutePath, file.value.absolutePath);
    assert.deepEqual(attachments.map(({ path, codec }) => ({ path, codec })), [{ path: ['data'], codec: 'bytes' }]);
    const pdf = parts.get(attachments[0].part);
    assert.equal(await pdf.slice(0, 5).text(), '%PDF-');
    assert.equal(pdf.size, result.value.bytes);
    const directory = await call(method, { ...selected, path: 'notes/directory.docx' });
    assert.equal(directory.error?.code, 'workspace-file/not-regular-file', JSON.stringify(directory));
    const other = await call(method, { ...selected, workspaceFileScopeId: 'other', path: 'outside.docx' });
    assert.equal(other.ok, false, JSON.stringify(other));
    assert.ok([401, 403].includes(await call(method, { ...selected, path }, false)));
    await verifyOfficePreview(chrome, url, fixture.endpoint, fixture.sessionId);
    break;
  }
  case 'workspace-files': {
    const html = await bootPage();
    assert.match(html, /"__DSHR_COMPAT_PAGE__"\] = "workspace-files"/);
    const client = desktopBootEntries(html).map(({ id }) => id);
    for (const module of ['dsh-api-workspace-files', 'dsh-client-ui-sidebar-files', 'dsh-client-ui-sidebar-documentpreview']) {
      assert.ok(client.includes(`@deepseek-ai/${module}`), module);
    }
    const scope = { workspaceFileScopeId: fixture.sessionId };
    async function workspace(method, args) {
      const result = await call(`workspaceFiles/${method}`, { ...scope, ...args });
      assert.equal(result.ok, true, JSON.stringify(result.error));
      return result.value;
    }
    const directory = await workspace('list', { path: '.' });
    assert.equal(directory.path, '');
    assert.deepEqual(directory.entries.map(({ name }) => name), ['notes']);
    const path = 'notes/reference.txt';
    const original = await workspace('read', { path, range: {} });
    assert.equal(original.text.trim(), 'selected workspace fixture');
    const search = await workspace('search', {
      request: { query: 'REFERENCE', excludedPaths: [], includeHidden: false, respectGitignore: true },
    });
    assert.deepEqual(search.matches, [{ path, type: 'file' }]);
    const other = await call('workspaceFiles/list', { workspaceFileScopeId: 'other', path: '.' });
    assert.equal(other.ok, false);
    const parent = await call('workspaceFiles/list', { ...scope, path: '..' });
    assert.equal(parent?.error?.code, 'workspace-file/outside-workspace');
    await withControl(async (open, next) => {
      open('file', 'workspaceFiles/changes', { ...scope, path });
      assert.equal((await next('file')).kind, 'ready');
      appendFileSync(join(fixture.endpoint, path), 'updated workspace fixture\n');
      const update = await next('file');
      assert.equal(update.kind, 'change');
      assert.notEqual(update.change.version, original.version);
      assert.equal(update.change.absolutePath, original.absolutePath);
    });
    assert.equal((await workspace('read', { path, range: {} })).text.trim(),
      'selected workspace fixture\nupdated workspace fixture');

    const relative = '说明 #1.txt';
    const workspaceRoot = fixture.endpoint;
    const current = join(workspaceRoot, 'notes');
    appendFileSync(join(current, relative), 'preview line one\npreview line two\n');
    const pathUtility = pathToFileURL(join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules',
      '@deepseek-ai', 'dsh-util-workspace-path', 'lib', 'index.js'));
    const { fileAddressFor, resolveWorkspacePath, parseFileAddress } = await import(pathUtility);
    const expectedAddress = fileAddressFor(fixture.sessionId, workspaceRoot, resolveWorkspacePath(current, relative));
    const actual = [];
    let mounted = 'other';
    let previewReady = false;
    let expanded = false;
    const listeners = new Set();
    const subscribe = listener => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    };
    const window = new EventTarget();
    const queue = [{ sessionId: fixture.sessionId, path: relative, line: 2 }, { sessionId: 'other', path }];
    const context = {
      sessions: {
        list: { getSnapshot: () => ({ byId: { [fixture.sessionId]: { cwd: workspaceRoot } } }), subscribe },
        binding: () => ({ session: { projections: { faceOf: () => ({ getSnapshot: () => current }) } } }),
      },
      uiWorkspace: { openSession: id => assert.equal(id, fixture.sessionId) },
      sidebarRightTabs: { get: id => id === 'files', candidates: () => previewReady ? [{}] : [], subscribe },
      sidebarRight: {
        mounted: { getSnapshot: () => mounted, subscribe },
        openTab: () => assert.fail('the file link should select the preview directly'),
        openResource: (address, options) => {
          expanded = true;
          actual.push([address, options?.params?.line]);
        },
        isExpanded: () => expanded,
        toggleExpanded: () => { expanded = !expanded; },
      },
      inject: (_services, attach) => attach(context),
      effect: start => start(),
    };
    window.__ModuleLoader__ = { load: ({ factory }) => factory().apply(context) };
    runInNewContext(readFileSync(new URL('client.js', import.meta.url), 'utf8'), {
      window, queueMicrotask,
      __DSHR_SELECTED_SESSION__: fixture.sessionId,
      __DSHR_COMPAT_PAGE__: 'workspace-files',
      __DSHR_FILE_PREVIEWS__: queue,
    });
    const refresh = async () => {
      for (const listener of listeners) listener();
      await Promise.resolve();
    };
    await refresh();
    assert.equal(actual.length, 0);
    mounted = fixture.sessionId;
    await refresh();
    assert.equal(actual.length, 0);
    previewReady = true;
    await refresh();
    assert.deepEqual(actual, [[expectedAddress, 2]]);
    assert.equal(expanded, true);
    queue.push({ sessionId: fixture.sessionId, path: relative, line: 1 });
    window.dispatchEvent(new Event('dshr:open-file-preview'));
    await Promise.resolve();
    assert.deepEqual(actual, [[expectedAddress, 2], [expectedAddress, 1]]);
    const parsed = parseFileAddress(actual[0][0]);
    assert.deepEqual(parsed, { scope: 'session', sessionId: fixture.sessionId, path: `notes/${relative}` });
    assert.equal((await workspace('read', { path: parsed.path, range: {} })).text.trim(), 'preview line one\npreview line two');
    if (process.env.DSHR_TEST_CHROME) {
      const request = { sessionId: fixture.sessionId, path: relative, line: 2 };
      await verifyFilePreview(process.env.DSHR_TEST_CHROME, url, dirname(workspaceRoot), request, expectedAddress,
        ['preview line one', 'preview line two']);
    }
    break;
  }
  case 'subagent-tree': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-subagent'));
    async function projections(id) {
      const result = await call('session/projections', { request: { sessionId: id } });
      assert.equal(result.ok, true, JSON.stringify(result.error));
      return result.value?.values;
    }
    if (fixture.endpoint === 'sidebar') {
      assert.ok(!(await index()).includes('@deepseek-ai/dsh-client-ui-schedule'));
      const legacy = await rpcResponse('schedule/catalog', {});
      assert.equal(legacy.status, 404, (await legacy.text()).slice(0, 240));
      const sessions = await call('session/list', { _request: {} });
      const selected = sessions.value.items.find(row => row.sessionId === fixture.sessionId);
      assert.ok(selected?.cwd);
      const environment = await call('terminal/environment', { agentId: fixture.sessionId });
      assert.equal(environment.value?.cwd, join(selected.cwd, 'nested'), JSON.stringify(environment));
      assert.deepEqual(sessions.value.items.map(row => row.sessionId), [fixture.sessionId]);
      const listing = await call('workspaceFiles/list', { workspaceFileScopeId: fixture.sessionId, path: '.' });
      assert.equal(listing.ok, true, JSON.stringify(listing.error));
    }
    const parent = await projections(fixture.sessionId);
    assert.deepEqual(parent.subagentCatalog.map(({ id }) => id).sort(), ['named', 'one-shot']);
    assert.equal(parent.subagentCatalog.find(({ id }) => id === 'named').name, 'named-worker');
    assert.deepEqual(parent.subagentCatalog.find(({ id }) => id === 'one-shot'), {
      id: 'one-shot', createdAt: 1, mode: 'one-shot', label: 'One-shot helper',
    });
    const first = await projections('one-shot');
    assert.equal(first.subagent.mode, 'one-shot');
    assert.deepEqual(first.subagentCatalog, [{ id: 'nested', createdAt: 1, mode: 'one-shot', label: 'Nested helper' }]);
    assert.equal(await projections('sibling'), undefined);
    assert.equal(await projections('outside'), undefined);

    const address = (parentSessionId, childSessionId, mode = 'one-shot') => ({
      kind: 'subagent', parentSessionId, childSessionId, mode,
    });
    await withControl(async (open, next) => {
      for (const [parent, child, mode] of [[fixture.sessionId, 'one-shot'], ['one-shot', 'nested'], [fixture.sessionId, 'named', 'continuable']]) {
        open(child, 'session/follow', { request: { address: address(parent, child, mode), activate: true } });
        const snapshot = await next(child);
        assert.equal(snapshot.type, 'snapshot');
        assert.equal(snapshot.header.id, child);
        assert.equal(snapshot.header.parentSession, parent);
        assert.ok(JSON.stringify(snapshot).includes(`Stored reply from ${child}.`));
      }
    });
    const invalid = await call('session/page', { request: { address: address(fixture.sessionId, 'nested') } });
    assert.equal(invalid.error?.code, 'subagent/unauthorized');
    const prompt = await call('session/prompt', { request: { sessionId: 'named', requestId: 'write-child', mode: 'queue',
      content: [{ type: 'text', text: 'This should never be written from the history panel.' }],
    } });
    assert.equal(prompt.error?.code, 'gateway/arguments-invalid');
    break;
  }
  case 'delegation-plugin-enable':
  case 'delegation-plugin-disable': {
    const enable = fixture.phase === 'delegation-plugin-enable';
    const rows = ['tool-subagent', 'tool-subagent-fork'];
    const expected = enable ? [null, null] : [1, 1];
    async function snapshot([spawnDepth, forkDepth]) {
      const deadline = Date.now() + 3000;
      for (;;) {
        let tools;
        try { tools = JSON.parse(readFileSync(fixture.endpoint, 'utf8')).tools; }
        catch (error) { if (error.code !== 'ENOENT') throw error; }
        if (tools?.spawnDepth === spawnDepth && tools.forkDepth === forkDepth) {
          assert.equal(tools.maxActive, 8);
          return;
        }
        assert.ok(Date.now() < deadline, `native delegation snapshot ${JSON.stringify(tools)}`);
        await new Promise(resolve => setTimeout(resolve, 35));
      }
    }
    await snapshot(expected);
    for (const [index, patchId] of rows.entries()) {
      const listing = await call('pluginManager/listPlugins', {});
      assert.equal(listing.ok, true);
      const row = listing.value.find(row => row.patchId === patchId);
      assert.equal(row.enabled, !enable);
      const result = await call('pluginManager/setPluginEnabled', { id: row.entryId, enabled: enable });
      assert.equal(result.value?.application, 'applied', JSON.stringify(result));
      expected[index] = enable ? 1 : null;
      await snapshot(expected);
    }
    break;
  }
  case 'delegation-follow': {
    await withControl(async (open, next) => {
      open('catalog');
      const first = await next('catalog');
      assert.deepEqual(first.value.projections[fixture.sessionId].values.subagentCatalog, []);
      appendFileSync(fixture.endpoint, 'subscribed\n');
      let children = [];
      while (children.length < 2) {
        const frame = await next('catalog');
        if (frame.sessionId !== fixture.sessionId) continue;
        children = frame.changes.find(({ key }) => key === 'subagentCatalog')?.val ?? children;
      }
      assert.deepEqual(children.map(({ name }) => name).sort(), ['fork-worker', 'spawn-worker']);
      for (const child of children) {
        const address = { kind: 'subagent', parentSessionId: fixture.sessionId, childSessionId: child.id, mode: 'continuable' };
        open(child.id, 'session/follow', { request: { address, assistantStream: true } });
        const snapshot = await next(child.id);
        assert.equal(snapshot.header.parentSession, fixture.sessionId);
        assert.equal(snapshot.header.isSeeded, child.name === 'fork-worker');
        const expected = child.name === 'fork-worker' ? 'Fork confirmed.' : 'Spawn confirmed.';
        if (JSON.stringify(snapshot.records).includes(expected)) continue;
        for (;;) {
          const frame = await next(child.id);
          if (frame.type === 'event' && frame.event.type === 'assistant/message') {
            assert.ok(JSON.stringify(frame.event.data.message).includes(expected));
            break;
          }
          assert.notEqual(frame.event?.type, 'turn/end', JSON.stringify(frame));
        }
      }
    });
    break;
  }
  case 'delegation-controls-enable':
  case 'delegation-controls-disable': {
    const enable = fixture.phase.endsWith('-enable');
    const listing = await call('pluginManager/listPlugins', {});
    const row = listing.value.find(row => row.patchId === 'tool-subagent-control');
    assert.equal(row.enabled, !enable);
    const result = await call('pluginManager/setPluginEnabled', { id: row.entryId, enabled: enable });
    assert.equal(result.value?.application, 'applied', JSON.stringify(result));
    const deadline = Date.now() + 3000;
    for (;;) {
      let tools;
      try { tools = JSON.parse(readFileSync(fixture.endpoint, 'utf8')).tools; }
      catch (error) { if (error.code !== 'ENOENT') throw error; }
      if (tools?.control === enable && tools.interrupt === false) break;
      assert.ok(Date.now() < deadline, `control activation snapshot ${JSON.stringify(tools)}`);
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'delegation-controls-start-child': {
    const result = await call('subagents/prompt', { request: { childSessionId: 'sentinel', requestId: 'browser-sentinel',
      delivery: 'queue', content: [{ type: 'text', text: 'Browser holds the sentinel active.' }] } });
    assert.equal(result.ok, true, JSON.stringify(result));
    assert.ok(result.value.messageId);
    break;
  }
  case 'delegation-preset-scopes': {
    const result = await call('agentPresets/list', {});
    assert.equal(result.ok, true, JSON.stringify(result));
    const roster = result.value.presets;
    assert.equal(roster.find(row => row.id === 'standard')?.isDefault, true);
    const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(projections.ok, true, JSON.stringify(projections));
    assert.equal(projections.value.values.agentPreset, fixture.sessionId === 'chosen' ? 'standard' : 'minimal');
    const deadline = Date.now() + 6000;
    for (;;) {
      let snapshot;
      try { snapshot = JSON.parse(readFileSync(fixture.endpoint, 'utf8')); }
      catch (error) { if (error.code !== 'ENOENT') throw error; }
      if (snapshot?.presets?.standard && snapshot.presets.minimal) {
        assert.equal(snapshot.tools.control, false);
        assert.equal(snapshot.tools.forkDepth, null);
        assert.deepEqual(snapshot.presets.standard.tools,
          {spawnDepth: 1, forkDepth: 1, maxActive: 8, control: true, interrupt: false,
            spawnModelSelection: true, modelDiscovery: true});
        assert.deepEqual(snapshot.presets.minimal.tools,
          {spawnDepth: null, forkDepth: null, maxActive: 8, control: false, interrupt: false});
        break;
      }
      assert.ok(Date.now() < deadline, `preset attachment ${JSON.stringify({roster, snapshot})}`);
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'preset-choose': {
    const endpoint = 'agentPresets/select';
    const choose = {agentId: fixture.sessionId, agentPreset: fixture.endpoint};
    const sessions = await call('session/list', {_request:{}});
    assert.equal(sessions.value?.items.find(row => row.sessionId === fixture.sessionId)?.blank, true, JSON.stringify(sessions));
    assert.ok([401, 403].includes(await call(endpoint, choose, false)));
    assert.equal((await call(endpoint, {...choose, agentId:'other'})).error.code, 'gateway/arguments-invalid');
    assert.equal((await call(endpoint, {...choose, agentPreset:'missing'})).error.code, 'agent-preset/not-found');
    await withControl(async (open, next) => {
      open('preset');
      const baseline = await next('preset');
      assert.equal(baseline.type, 'baseline');
      assert.equal(baseline.value.projections[fixture.sessionId].values.agentPreset, null);
      assert.deepEqual(await call(endpoint, choose), {ok:true,value:choose.agentPreset});
      const update = await next('preset');
      assert.equal(update.sessionId, fixture.sessionId);
      assert.deepEqual(update.changes.find(({key}) => key === 'agentPreset'), {key:'agentPreset',val:choose.agentPreset});
      assert.deepEqual(await call(endpoint, choose), {ok:true,value:choose.agentPreset});
    });
    break;
  }
  case 'preset-projection': {
    const deadline = Date.now() + 5000;
    for (;;) {
      const result = await call('session/projections', {request:{sessionId:fixture.sessionId}});
      if (result.ok && result.value.values.agentPreset === fixture.endpoint) break;
      assert.ok(Date.now() < deadline, `selected agent preset ${JSON.stringify(result)}`);
      await new Promise(resolve => setTimeout(resolve, 30));
    }
    break;
  }
  case 'mcp-configure': {
    const { enabled, snapshot, trace, http, extra } = JSON.parse(fixture.endpoint);
    const result = await call('settings/describe', {});
    const section = result.value.namespaces.find(({ ns }) => ns === 'mcp-manager');
    assert.ok(section, 'original MCP Manager settings namespace');
    const server = http
      ? { transport: 'streamable-http', url: http, headers: { Authorization: 'Bearer dshr-mcp-http-fixture' }, enabled }
      : { transport: 'stdio', command: 'node',
        args: [join(dirname(process.argv[1]), 'test-mcp-server.mjs'), ...(trace ? [trace] : [])], enabled };
    const changed = await call('settings/mutate', { ns: section.ns, expectedRevision: section.revision,
      ops: [{ op: 'set', path: ['servers'], value: { fixture: server, ...(extra ? { late: server } : {}) } }] });
    assert.equal(changed.ok, true, JSON.stringify(changed));
    const deadline = Date.now() + 8000;
    for (;;) {
      const prefs = JSON.parse(readFileSync(snapshot, 'utf8'));
      if (prefs.mcpAvailable === enabled) break;
      assert.ok(Date.now() < deadline, `expected MCP availability ${enabled}, got ${prefs.mcpAvailable}`);
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'mcp-http-probe-restart': {
    const probe = await call('mcpManager/probe', { name: 'fixture' });
    assert.equal(probe.ok, true, JSON.stringify(probe));
    assert.equal(probe.value.ok, true, JSON.stringify(probe.value));
    assert.equal(probe.value.closeConfirmed, true);
    assert.deepEqual(probe.value.toolNames, ['add']);
    const restart = await call('mcpManager/restart', { name: 'fixture' });
    assert.equal(restart.ok, true, JSON.stringify(restart));
    break;
  }
  case 'mcp-http-credential': {
    const { state, http } = JSON.parse(fixture.endpoint);
    const ref = 'DSHR_FIXTURE_MCP_TOKEN';
    const template = `Bearer \${credential:${ref}}`;
    const source = async () => {
      const settings = await call('settings/describe', {});
      const section = settings.value.namespaces.find(({ ns }) => ns === 'mcp-manager');
      assert.ok(section);
      return section;
    };
    const secrets = ['dshr-mcp-stream-fixture-first', 'dshr-mcp-stream-fixture-next'];
    function checkRedacted(value) {
      assert.ok(secrets.every(secret => !JSON.stringify(value).includes(secret)));
    }
    if (state === 'missing') {
      const section = await source();
      const setTransport = transport => call('settings/mutate', { ns: section.ns, expectedRevision: section.revision,
        ops: [{ op: 'set', path: ['servers', 'fixture'], value: { transport, url: http,
          headers: { Authorization: template }, enabled: true } }] });
      assert.equal((await setTransport('sse')).error?.code, 'settings/rejected');
      const changed = await setTransport('streamable-http');
      assert.equal(changed.ok, true, JSON.stringify(changed));
    }
    const ready = !['missing', 'remove'].includes(state);
    await withControl(async (open, next) => {
      open('mcp-status', 'mcpManager/watch');
      const previous = state === 'next'
        ? (await next('mcp-status')).find(({ name }) => name === 'fixture')?.status.connectedAt
        : undefined;
      if (state === 'next') assert.equal(typeof previous, 'number');
      if (state === 'first' || state === 'next') {
        const stored = await call('credentials/set', { ref, value: secrets[state === 'first' ? 0 : 1] });
        assert.equal(stored.ok, true);
        checkRedacted(stored);
      } else if (state === 'remove') {
        assert.equal((await call('credentials/unset', { ref })).ok, true);
      }
      for (;;) {
        const rows = await next('mcp-status');
        checkRedacted(rows);
        const status = rows.find(({ name }) => name === 'fixture')?.status;
        if (status?.state === (ready ? 'connected' : 'waiting-credentials')) {
          if (ready && status.connectedAt === previous) continue;
          assert.ok(ready ? status.toolCount === 1 : status.lastError.includes(ref));
          break;
        }
      }
    });
    const description = await call('credentials/describe', { refs: [ref] });
    assert.equal(description.value?.[ref]?.configured, ready);
    checkRedacted(description);
    const section = await source();
    assert.equal(section.value.servers.fixture.headers.Authorization, template);
    checkRedacted(section);
    break;
  }
  case 'preset-default': {
    const {snapshot, agentPreset} = JSON.parse(fixture.endpoint);
    const result = await call('settings/describe', {});
    const section = result.value.namespaces.find(({ns}) => ns === 'agent-preset-registry');
    assert.ok(section);
    const changed = await call('settings/mutate', {ns:section.ns, expectedRevision:section.revision,
      ops:[{op:'set',path:['selectedDefault'],value:agentPreset}]});
    assert.equal(changed.ok, true, JSON.stringify(changed));
    const deadline = Date.now() + 6000;
    for (;;) {
      const prefs = JSON.parse(readFileSync(snapshot, 'utf8'));
      const roster = await call('agentPresets/list', {});
      const selected = roster.value?.presets.find(row => row.isDefault)?.id;
      if (prefs.defaultPreset === agentPreset && selected === agentPreset) break;
      assert.ok(Date.now() < deadline, JSON.stringify({prefs,roster}));
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'preset-locked': {
    const result = await call('agentPresets/select', {agentId:fixture.sessionId,agentPreset:'minimal'});
    assert.equal(result.error?.code, 'agent-preset/locked', JSON.stringify(result));
    assert.deepEqual(result.error.details, {sessionId:fixture.sessionId,agentPreset:'minimal'});
    break;
  }
  case 'delegation-model-policy': {
    const { snapshot, enabled } = JSON.parse(fixture.endpoint);
    const result = await call('settings/describe', {});
    assert.equal(result.ok, true, JSON.stringify(result));
    const setting = result.value.namespaces.find(row => row.ns === 'subagent-model-selection-settings');
    assert.ok(setting, 'original Subagent settings namespace');
    const routes = [{ provider: 'deepseek-official', model: 'deepseek-v4-pro' }];
    const changed = await call('settings/mutate', {
      ns: setting.ns, expectedRevision: setting.revision,
      ops: [{ op: 'set', path: ['allowedModels'], value: routes }, { op: 'set', path: ['enabled'], value: enabled }],
    });
    assert.equal(changed.ok, true, JSON.stringify(changed));
    const deadline = Date.now() + 6000;
    for (;;) {
      let current;
      try { current = JSON.parse(readFileSync(snapshot, 'utf8')); }
      catch (error) { if (error.code !== 'ENOENT') throw error; }
      if (current?.presets?.standard?.tools.spawnModelSelection === true
        && JSON.stringify(current.allowedModels) === JSON.stringify(enabled ? routes : null)) break;
      assert.ok(Date.now() < deadline, JSON.stringify(current));
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'delegation-ptc-interrupt-patch': {
    const snapshot = JSON.parse(readFileSync(fixture.endpoint, 'utf8'));
    assert.equal(snapshot.presets.ptc.tools.control, true);
    assert.equal(snapshot.presets.ptc.tools.interrupt, false);
    assert.equal(snapshot.presets.ptc.ptc.subagentBindings.some(({ name }) => name === 'interrupt_agent'), false);
    const preset = await call('agentPresets/read', { agentPreset: 'ptc' });
    assert.equal(preset.ok, true, JSON.stringify(preset));
    const stock = preset.value.content;
    assert.equal((stock.match(/^[ ]+interrupt: false$/gm) ?? []).length, 1);
    const overridden = stock.replace(/^([ ]+interrupt:) false$/m, '$1 true');
    process.stdout.write('\n- id: preset-ptc\n  config:\n    id: ptc\n    order: 2\n    plugins:\n' +
      overridden.trimEnd().split('\n').map(line => '      ' + line).join('\n') + '\n');
    break;
  }
  case 'timed-question-preset-patch': {
    const preset = await call('agentPresets/read', { agentPreset: 'standard' });
    assert.equal(preset.ok, true, JSON.stringify(preset));
    const timeout = Number(fixture.endpoint);
    assert(Number.isSafeInteger(timeout) && timeout > 0);
    const entry = /^([ ]*)- id: tool-ask-user\r?\n\1  name:[^\r\n]*$/gm;
    const stock = preset.value.content;
    assert.equal([...stock.matchAll(entry)].length, 1);
    const overridden = stock.replace(entry, (match, indent) =>
      `${match}\n${indent}  config:\n${indent}    mode: timed\n${indent}    timeout: ${timeout}`);
    process.stdout.write('\n- id: preset-standard\n  config:\n    id: standard\n    order: 1\n    plugins:\n' +
      overridden.trimEnd().split('\n').map(line => '      ' + line).join('\n') + '\n');
    break;
  }
  case 'delegation-ptc-interrupt-ready': {
    const presets = await call('agentPresets/list', {});
    const ptc = presets.value?.presets.find(({ id }) => id === 'ptc');
    assert.ok(ptc && ptc.broken === undefined, JSON.stringify(presets));
    const deadline = Date.now() + 6000;
    for (;;) {
      const snapshot = JSON.parse(readFileSync(fixture.endpoint, 'utf8'));
      if (snapshot.presets.ptc?.ptc?.subagentBindings.some(({ name }) => name === 'interrupt_agent')) break;
      assert.ok(Date.now() < deadline, `PTC interrupt projection ${JSON.stringify(snapshot.presets.ptc?.tools)}`);
      await new Promise(resolve => setTimeout(resolve, 35));
    }
    break;
  }
  case 'delegation-continue-selected-model': {
    const result = await call('subagents/prompt', { request: { childSessionId: fixture.endpoint,
      requestId: 'continue-selected-child', delivery: 'queue',
      content: [{ type: 'text', text: 'Continue selected child route.' }] } });
    assert.equal(result.ok, true, JSON.stringify(result));
    assert.ok(result.value.messageId);
    break;
  }
  case 'subagent-live': {
    const parent = fixture.sessionId;
    const child = (id, mode = 'one-shot') => ({
      kind: 'subagent', parentSessionId: parent, childSessionId: id, mode,
    });
    await withControl(async (open, next) => {
      open('control');
      assert.deepEqual((await next('control')).value.projections[parent].values.subagentCatalog.map(({ id }) => id), ['running-child']);
      open('history', 'session/follow', { request: { address: child('running-child'), assistantStream: true } });
      assert.equal((await next('history')).cursor, 0);
      open('events', 'session/observeEvent', { request: { address: child('running-child') } });
      assert.equal((await next('events')).type, 'ready');
      open('projections', 'session/observeProjections', { request: { sessionId: 'running-child' } });
      assert.equal((await next('projections')).type, 'ready');
      appendFileSync(fixture.endpoint, 'client subscribed\n');

      for (const stream of ['history', 'events']) {
        const received = [];
        for (;;) {
          const frame = await next(stream);
          assert.equal(frame.type, 'event');
          received.push(frame.event.seq);
          if (frame.event.type === 'turn/end') break;
        }
        assert.deepEqual(received, [1, 2, 3, 4, 5]);
      }
      const timing = await next('projections');
      assert.equal(timing.seq, 1);
      assert.ok(timing.changes.some(({ key, val }) => key === 'subagentTiming' && val.active));

      for (;;) {
        const frame = await next('control');
        if (frame.sessionId !== parent) continue;
        const catalog = frame.changes.find(({ key }) => key === 'subagentCatalog');
        if (!catalog) continue;
        assert.deepEqual(catalog.val.map(({ id }) => id).sort(), ['new-child', 'running-child']);
        break;
      }
      const request = { address: child('new-child') };
      open('new-history', 'session/follow', { request });
      let snapshot = await next('new-history');
      assert.equal(snapshot.header.parentSession, parent);
      assert.equal(snapshot.cursor, 0);
      const closed = await call('session/page', { request: { address: child('running-child') } });
      assert.ok(JSON.stringify(closed.value).includes('Durable live reply.'));
      open('reconnect', 'session/follow', { request: { address: child('running-child') } });
      snapshot = await next('reconnect');
      assert.equal(snapshot.cursor, 5);
      assert.ok(JSON.stringify(snapshot).includes('Durable live reply.'));
      const outside = await call('session/page', { request: { address: child('outside-live') } });
      assert.equal(outside.error?.code, 'subagent/not-found');
    });
    break;
  }
  case 'subagent-control': {
    const endpoint = 'subagents/prompt';
    const interrupt = 'subagents/interruptByUser';
    const send = (requestId, childSessionId = 'continuable', delivery = 'queue', content = [{ type: 'text', text: requestId }]) =>
      call(endpoint, { request: { childSessionId, requestId, delivery, content, clientTimeZone: 'UTC' } });
    const address = { kind: 'subagent', parentSessionId: fixture.sessionId, childSessionId: 'continuable', mode: 'continuable' };
    const request = { address, assistantStream: true, activate: true };
    assert.ok([401, 403].includes(await call(endpoint, { request: { childSessionId: 'continuable' } }, false)));
    assert.equal((await send('wrong tree', 'unrelated')).error?.code, 'subagent/unauthorized');
    assert.equal((await send('missing catalog', 'uncatalogued')).error?.code, 'subagent/unauthorized');
    assert.equal((await send('one-shot request', 'one-shot')).error?.code, 'subagent/not-resumable');
    assert.equal((await send('wider policy', 'policy-mismatch')).error?.code, 'subagent/not-resumable');
    assert.equal((await send('forged-file', 'continuable', 'queue', [{ type: 'file', receiptId: randomUUID() }])).error?.code,
      'subagent/attachment-invalid');
    assert.equal((await call(interrupt, { childSessionId: 'unrelated' })).error?.code, 'subagent/unauthorized');
    assert.deepEqual(await call(interrupt, { childSessionId: 'continuable' }), { ok: true, value: { accepted: true } });
    async function upload(sessionId) {
      const target = new URL('/api/session/uploadFileBinary', url);
      target.search = new URLSearchParams({ sessionId, name: 'child-note.txt' });
      const response = await fetch(target, { method: 'POST', body: Buffer.from('A note scoped to this submission.'), signal,
        headers: { cookie, origin: url.origin, 'content-type': 'application/octet-stream' } });
      const uploaded = await response.json();
      assert.equal(uploaded.ok, true, JSON.stringify(uploaded));
      return uploaded.value;
    }
    const parentFile = await upload(fixture.sessionId);
    assert.equal((await send('foreign-file', 'continuable', 'queue', [{ type: 'file', receiptId: parentFile.receiptId }])).error?.details.reason,
      'FILE_NOT_STAGED');
    const childFile = await upload('continuable');
    const firstContent = [{ type: 'text', text: 'Continue the frozen child.' }, { type: 'file', receiptId: childFile.receiptId }];
    await withControl(async (open, next) => {
      open('child', 'session/follow', { request });
      assert.equal((await next('child')).type, 'snapshot');
      const first = await send('child-first', 'continuable', 'queue', firstContent);
      assert.equal(first.ok, true, JSON.stringify(first));
      assert.ok(first.value.messageId);
      assert.deepEqual(await send('child-first', 'continuable', 'queue', firstContent), first);
      const admitted = [];
      const replies = [];
      const turns = [];
      let queued;
      let cancelled = false;
      let sawReconnectPrefix = false;
      while (turns.length < 2) {
        const frame = await next('child');
        if (frame.type === 'assistant-stream' && frame.frame.type === 'chunk') {
          const { text } = frame.frame.chunk;
          if (text === 'Child live first.') {
            assert.equal(queued, undefined);
            queued = send('child-queued');
            open('reconnect', 'session/follow', { request });
            const snapshot = await next('reconnect');
            assert.equal(snapshot.assistantStream.activeAttempt.stream[0].chunk.text, 'Child live first.');
            sawReconnectPrefix = true;
          }
          if (text === 'Child queued partial.') {
            assert.equal(cancelled, false);
            assert.deepEqual(await call(interrupt, { childSessionId: 'continuable' }), { ok: true, value: { accepted: true } });
            cancelled = true;
          }
        }
        if (frame.type !== 'event') continue;
        const { type, data } = frame.event;
        if (type === 'agent/inbox/spliced') admitted.push(...data.inserted.filter(({ source }) => source?.rpcId));
        if (type === 'assistant/message') replies.push(data);
        if (type === 'turn/end') turns.push(data.reason.kind);
      }
      assert.ok(sawReconnectPrefix);
      assert.ok(cancelled);
      assert.deepEqual(turns, ['completed', 'aborted']);
      const second = await queued;
      assert.equal(second.ok, true, JSON.stringify(second));
      assert.deepEqual(admitted.map(({ id, source }) => [id, source.rpcId, source.clientTimeZone]), [
        [first.value.messageId, 'child-first', 'UTC'], [second.value.messageId, 'child-queued', 'UTC'],
      ]);
      assert.deepEqual(admitted[0].content[1], { type: 'file', attachment: childFile.file });
      assert.equal(replies.length, 2);
      assert.equal(replies[1].interrupted, true);
      assert.equal(replies[1].message.content[0].text, 'Child queued partial.');
      console.log(first.value.messageId);
    });
    break;
  }
  case 'subagent-control-reopen': {
    const result = await call('subagents/prompt', { request: { childSessionId: 'continuable', requestId: 'child-first',
      delivery: 'queue', content: [{ type: 'text', text: 'Continue the frozen child.' }] } });
    assert.deepEqual(result, { ok: true, value: { messageId: fixture.endpoint } });
    const address = { kind: 'subagent', parentSessionId: fixture.sessionId, childSessionId: 'continuable', mode: 'continuable' };
    const history = await call('session/page', { request: { address } });
    assert.equal(history.ok, true, JSON.stringify(history));
    assert.ok(JSON.stringify(history.value).includes('Child queued partial.'));
    break;
  }
  case 'subagent-mcp-resume': {
    const request = { childSessionId: fixture.endpoint, requestId: 'mcp-resume',
      delivery: 'queue', content: [{ type: 'text', text: 'Resume the delegated HTTP calculation.' }] };
    const outside = await call('subagents/prompt', { request: { ...request, childSessionId: 'unrelated' } });
    assert.equal(outside.error?.code, 'subagent/unauthorized');
    const result = await call('subagents/prompt', { request });
    assert.ok(result.ok && typeof result.value.messageId === 'string', JSON.stringify(result));
    break;
  }
  case 'subagent-control-detach':
  case 'subagent-control-reattach': {
    const childSessionId = 'continuable';
    const address = { kind: 'subagent', parentSessionId: fixture.sessionId, childSessionId, mode: 'continuable' };
    await withControl(async (open, next) => {
      open('child', 'session/follow', { request: { address, assistantStream: true } });
      const snapshot = await next('child');
      assert.equal(snapshot.type, 'snapshot');
      const detached = fixture.phase === 'subagent-control-detach';
      if (detached) {
        const sent = await call('subagents/prompt', { request: { childSessionId, requestId: 'child-detached',
          delivery: 'queue', content: [{ type: 'text', text: 'Keep running when the plugin closes.' }] } });
        assert.equal(sent.ok, true, JSON.stringify(sent));
      }
      const hasPrefix = snapshot.assistantStream?.activeAttempt?.stream.some(({ chunk }) => chunk.text === 'Detached prefix.');
      if (!hasPrefix) {
        for (;;) {
          const frame = await next('child');
          if (frame.type === 'assistant-stream' && frame.frame.chunk?.text === 'Detached prefix.') break;
        }
      }
      if (!detached) {
        assert.deepEqual(await call('subagents/interruptByUser', { childSessionId }), { ok: true, value: { accepted: true } });
        for (;;) {
          const frame = await next('child');
          if (frame.type !== 'event' || frame.event.type !== 'turn/end') continue;
          assert.equal(frame.event.data.reason.kind, 'aborted');
          break;
        }
      }
    });
    break;
  }
  case 'sidebar-terminal':
  case 'session-terminal': {
    const html = await bootPage();
    if (fixture.phase === 'session-terminal') assert.match(html, /"__DSHR_COMPAT_PAGE__"\] = "terminal"/);
    const entries = desktopBootEntries(html).map(({ id }) => id);
    assert.ok(entries.includes('@deepseek-ai/dsh-api-terminal-controller'));
    assert.ok(entries.includes('@deepseek-ai/dsh-client-ui-sidebar-terminal'));
    async function terminal(method, args) {
      const result = await call(`terminal/${method}`, args);
      assert.equal(result.ok, true, `${method}: ${JSON.stringify(result.error)}`);
      return result.value;
    }
    const owner = { agentId: fixture.sessionId };
    const environment = await terminal('environment', owner);
    assert.equal(environment.cwd.toLowerCase(), fixture.endpoint.toLowerCase());
    assert.equal(await call('terminal/environment', owner, false), 401);
    const stale = await call('terminal/environment', { agentId: 'other' });
    assert.equal(stale.error?.code, 'gateway/lookup-not-found');
    const cmd = (await terminal('shells', owner)).find(({ path }) => /[\\/]cmd\.exe$/i.test(path));
    assert.ok(cmd, 'official shell discovery must include cmd');
    const id = 'dshr-terminal-fixture';
    const request = { id, cols: 80, rows: 24, shellPath: cmd.path };
    const created = await terminal('create', { ...owner, request });
    assert.equal(created.origin, 'user');
    assert.equal(created.control, 'user');
    assert.equal(created.cwd, environment.cwd);
    assert.deepEqual(await terminal('create', { ...owner, request }), created);
    assert.equal((await terminal('list', { sessionId: fixture.sessionId })).length, 1);
    assert.deepEqual(await terminal('list', { sessionId: 'other' }), []);

    await withControl(async (open, next, send) => {
      open('terminal', 'terminal/attach', { ...owner, id });
      const first = await next('terminal');
      assert.equal(first.type, 'snapshot');
      assert.equal(first.writable, true);
      send('terminal', { type: 'write', sequence: 1, data: 'echo dshr-terminal-io-%DSH_SESSION_ID%\r', typed: true });
      let acknowledged = false;
      let output = '';
      while (!acknowledged || !output.includes('dshr-terminal-io-selected')) {
        const frame = await next('terminal');
        if (frame.type === 'output') output += frame.data;
        if (frame.type === 'ack') {
          assert.equal(frame.sequence, 1);
          assert.equal(frame.refusal, undefined);
          acknowledged = true;
        }
      }
      send('terminal', { type: 'resize', sequence: 2, cols: 92, rows: 27 });
      for (;;) {
        const frame = await next('terminal');
        if (frame.type !== 'ack') continue;
        assert.equal(frame.sequence, 2);
        assert.equal(frame.refusal, undefined);
        break;
      }
    });
    await terminal('rename', { ...owner, id, title: 'Terminal fixture' });
    const [renamed] = await terminal('list', { sessionId: fixture.sessionId });
    assert.deepEqual([renamed.title, renamed.cols, renamed.rows], ['Terminal fixture', 92, 27]);
    await terminal('close', { ...owner, id });
    await terminal('close', { ...owner, id });
    assert.deepEqual(await terminal('list', { sessionId: fixture.sessionId }), []);
    const inventory = await call('pluginManager/listPlugins', {});
    assert.equal(inventory.ok, true);
    const controller = inventory.value.find(({ patchId }) => patchId === 'terminal-controller');
    assert.ok(controller?.entryId);
    for (const enabled of [false, true]) {
      const changed = await call('pluginManager/setPluginEnabled', { id: controller.entryId, enabled });
      assert.equal(changed.value?.application, 'applied', JSON.stringify(changed));
      const result = await call('terminal/environment', owner);
      assert.equal(result.ok, enabled, JSON.stringify(result));
      if (enabled) assert.equal(result.value.cwd, environment.cwd);
    }
    break;
  }
  case 'session-terminal-directory-fallback': {
    const owner = { agentId: fixture.sessionId };
    const id = 'terminal-missing-directory';
    const created = await call('terminal/create', { ...owner, request: { id, cols: 80, rows: 24 } });
    assert.equal(created.ok, true, JSON.stringify(created.error));
    assert.equal(created.value.cwd.toLowerCase(), fixture.endpoint.toLowerCase());
    await withControl(async (open, next) => {
      open('fallback', 'terminal/attach', { ...owner, id });
      const first = await next('fallback');
      assert.equal(first.type, 'snapshot');
      let display = first.screen;
      while (!display.includes('>')) {
        const frame = await next('fallback');
        if (frame.type === 'output') display += frame.data;
      }
    });
    const closed = await call('terminal/close', { ...owner, id });
    assert.equal(closed.ok, true, JSON.stringify(closed.error));
    break;
  }
  case 'bundle-title-enable':
  case 'bundle-title-disable': {
    const name = '@deepseek-ai/dsh-experimental-session-titles-bundle';
    const enabled = fixture.phase === 'bundle-title-enable';
    const changed = await call('pluginManager/setBundleEnabled', { name, enabled });
    assert.equal(changed.ok, true, JSON.stringify(changed));
    assert.equal(changed.value.changed, true);
    assert.equal(changed.value.application, 'applied', JSON.stringify(changed.value));
    const bundles = await call('pluginManager/listBundles', {});
    assert.equal(bundles.ok, true, JSON.stringify(bundles));
    assert.equal(bundles.value.find(bundle => bundle.name === name)?.enabled, enabled);
    break;
  }
  case 'bundle-install': {
    await verifyBundle(undefined);
    await setMarket(true);
    const indexUrl = new URL('market.json', fixture.endpoint).href;
    const badIndexUrl = new URL('invalid-index.json', fixture.endpoint).href;
    const configured = await call('pluginMarket/setIndexes', { urls: [indexUrl, badIndexUrl] });
    assert.equal(configured.ok, true, JSON.stringify(configured));
    const badIndex = await call('pluginMarket/search', {
      url: badIndexUrl, query: { sort: { kind: 'index' }, offset: 0, limit: 5 },
    });
    assert.equal(badIndex.error?.code, 'plugin-market/invalid-index', JSON.stringify(badIndex));
    const versions = await discoverBundle(indexUrl, 'not-installed');
    const { spec, registry } = versions.find(({ version }) => version === '1.0.0').install;
    assert.deepEqual([spec, registry], [fixtureBundle + '@1.0.0', fixture.endpoint]);
    const inspected = await call('pluginManager/inspect', { spec, options: { registry } });
    assert.equal(inspected.ok, true, JSON.stringify(inspected));
    assert.equal(inspected.value.status, 'accepted', JSON.stringify(inspected));
    const installed = await call('pluginManager/installBundle', {
      spec, options: { registry, enabled: false, saveExact: true, requestId: randomUUID() },
    });
    assert.equal(installed.ok, true, JSON.stringify(installed));
    assert.equal(installed.value.application, 'applied', JSON.stringify(installed));
    assert.equal(installed.value.version, '1.0.0');
    await verifyBundle('1.0.0', false);
    const enabled = await call('pluginManager/setBundleEnabled', { name: fixtureBundle, enabled: true });
    assert.equal(enabled.value?.application, 'applied', JSON.stringify(enabled));
    await verifyBundle('1.0.0');
    break;
  }
  case 'bundle-update': {
    await verifyBundle('1.0.0');
    const indexUrl = new URL('market.json', fixture.endpoint).href;
    await discoverBundle(indexUrl, 'update-available', '1.0.0');
    const versions = await call('pluginManager/listVersions', { name: fixtureBundle, options: {} });
    assert.equal(versions.ok, true, JSON.stringify(versions));
    assert.equal(versions.value.status, 'listed', JSON.stringify(versions));
    assert.deepEqual(versions.value.versions.map(({ version }) => version), ['3.0.0', '2.0.0']);
    const update = await call('pluginManager/updateBundle', {
      name: fixtureBundle, version: '2.0.0', options: { requestId: randomUUID() },
    });
    assert.equal(update.ok, true, JSON.stringify(update));
    assert.deepEqual([update.value.from, update.value.to, update.value.step, update.value.result.application],
      ['1.0.0', '2.0.0', 'install', 'applied'], JSON.stringify(update));
    await verifyBundle('2.0.0');
    await discoverBundle(indexUrl, 'installed', '2.0.0');
    break;
  }
  case 'bundle-rollback': {
    await verifyBundle('2.0.0');
    const update = await call('pluginManager/updateBundle', {
      name: fixtureBundle, version: '3.0.0', options: { requestId: randomUUID() },
    });
    assert.equal(update.ok, true, JSON.stringify(update));
    assert.deepEqual([update.value.from, update.value.to, update.value.step, update.value.result.application],
      ['2.0.0', '3.0.0', 'install', 'failed'], JSON.stringify(update));
    assert.equal(update.value.restore?.application, 'applied', JSON.stringify(update));
    await verifyBundle('2.0.0');
    break;
  }
  case 'bundle-remove': {
    await verifyBundle('2.0.0');
    const removed = await call('pluginManager/removeBundle', { name: fixtureBundle });
    assert.equal(removed.value?.application, 'applied', JSON.stringify(removed));
    await verifyBundle(undefined);
    break;
  }
  case 'bundle-absent': {
    await verifyBundle(undefined);
    await discoverBundle(new URL('market.json', fixture.endpoint).href, 'not-installed');
    const cleared = await call('pluginMarket/setIndexes', { urls: [] });
    assert.equal(cleared.ok, true, JSON.stringify(cleared));
    await marketState(true);
    await setMarket(false);
    break;
  }
  case 'credential-mask-disable':
  case 'credential-mask-enable': {
    const moduleName = '@deepseek-ai/dsh-client-ui-secret-mask';
    const enabled = fixture.phase === 'credential-mask-enable';
    const maskPlugin = async () => {
      const list = await call('pluginManager/listPlugins', {});
      assert.equal(list.ok, true);
      const entry = list.value.find(item => item.patchId === 'ui-secret-mask' && item.moduleName === moduleName);
      assert.ok(entry, 'The bundled credential display plugin is missing');
      return entry;
    };
    const { entryId, enabled: initial } = await maskPlugin();
    assert.equal(initial, !enabled);
    assert.equal((await index()).includes(moduleName), initial);
    const result = await call('pluginManager/setPluginEnabled', { id: entryId, enabled });
    assert.equal(result.value?.application, 'applied', JSON.stringify(result));
    assert.equal(result.value.changed, true);
    assert.equal((await maskPlugin()).enabled, enabled);
    assert.equal((await index()).includes(moduleName), enabled);
    break;
  }
  case 'appearance-write':
  case 'appearance-reset': {
    const reset = fixture.phase === 'appearance-reset';
    const described = await call('settings/describe', {});
    assert.equal(described.ok, true);
    const theme = described.value.namespaces.find(({ ns }) => ns === 'ui-theme');
    assert.ok(theme);
    if (reset) {
      assert.equal(theme.value.preference, 'dark');
      assert.equal(theme.value.fontSize, 22);
    }
    const fields = [['preference', 'dark'], ['fontSize', 22]];
    const ops = fields.map(([key, value]) => reset
      ? { op: 'unset', path: [key] }
      : { op: 'set', path: [key], value });
    const updated = await call('settings/mutate', { ns: theme.ns, ops, expectedRevision: theme.revision });
    assert.equal(updated.ok, true);
    assert.equal(updated.value.value.preference, reset ? 'system' : 'dark');
    assert.equal(updated.value.value.fontSize, reset ? 14 : 22);
    break;
  }
  case 'busy-enter-write':
  case 'busy-enter-reset': {
    const reset = fixture.phase === 'busy-enter-reset';
    const described = await call('settings/describe', {});
    assert.equal(described.ok, true);
    const conversation = described.value.namespaces.find(({ ns }) => ns === 'ui-conversation');
    assert.ok(conversation);
    assert.equal(conversation.value.busyEnter, reset ? 'steer' : 'queue');
    const updated = await call('settings/mutate', {
      ns: conversation.ns,
      ops: [reset
        ? { op: 'unset', path: ['busyEnter'] }
        : { op: 'set', path: ['busyEnter'], value: 'steer' }],
      expectedRevision: conversation.revision,
    });
    assert.equal(updated.ok, true, JSON.stringify(updated));
    assert.equal(updated.value.value.busyEnter, reset ? 'queue' : 'steer');
    break;
  }
  case 'performance-usage-compact':
  case 'performance-usage-reset': {
    const reset = fixture.phase === 'performance-usage-reset';
    const described = await call('settings/describe', {});
    assert.equal(described.ok, true);
    const chat = described.value.namespaces.find(({ ns }) => ns === 'ui-chat');
    assert.ok(chat);
    assert.equal(chat.value.performanceUsage, reset ? 'compact' : 'detailed');
    const updated = await call('settings/mutate', {
      ns: chat.ns,
      ops: [reset
        ? { op: 'unset', path: ['performanceUsage'] }
        : { op: 'set', path: ['performanceUsage'], value: 'compact' }],
      expectedRevision: chat.revision,
    });
    assert.equal(updated.ok, true, JSON.stringify(updated));
    assert.equal(updated.value.value.performanceUsage, reset ? 'detailed' : 'compact');
    break;
  }
  case 'session-statistics-projections': {
    const result = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(result.ok, true, JSON.stringify(result));
    const expected = JSON.parse(fixture.endpoint);
    assert.deepEqual(result.value.values.sessionStats, expected.totals);
    assert.deepEqual(result.value.values.tokenUsage, expected.tokens);
    break;
  }
  case 'session-turn-navigation': {
    const { outline, fixtureRoot } = JSON.parse(fixture.endpoint);
    const address = { kind: 'session', sessionId: fixture.sessionId };
    const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(projections.ok, true, JSON.stringify(projections));
    assert.deepEqual(projections.value.values.turnOutline, outline);
    const current = await call('session/events', { request: { address, maxMessages: 4 } });
    assert.equal(current.ok, true, JSON.stringify(current));
    assert.ok(current.value.records[0].event.seq > outline[0].seq);
    const older = await call('session/page', { request: { address, throughSeq: outline[1].seq - 1 } });
    assert.equal(older.ok, true, JSON.stringify(older));
    assert.ok(older.value.records.some(({ event }) => event.seq === outline[0].seq && event.type === 'turn/start'));
    assert.ok(older.value.records.some(({ event }) => event.type === 'user/message'
      && event.data.content[0]?.text?.startsWith('轮次导航题目 1 ·')));
    if (process.env.DSHR_TEST_CHROME) {
      await verifyTurnNavigation(process.env.DSHR_TEST_CHROME, url, fixtureRoot, outline[0].turn, outline.at(-1).turn, async enabled => {
        const settings = await call('settings/describe', {});
        assert.equal(settings.ok, true, JSON.stringify(settings));
        const developerTools = settings.value.namespaces.find(({ ns }) => ns === 'ui-settings');
        assert.ok(developerTools);
        const updated = await call('settings/mutate', {
          ns: developerTools.ns,
          ops: [{ op: 'set', path: ['enabled'], value: enabled }],
          expectedRevision: developerTools.revision,
        });
        assert.equal(updated.ok, true, JSON.stringify(updated));
      });
    }
    break;
  }
  case 'permission-default-write':
  case 'permission-default-unsupported':
  case 'permission-default-reset': {
    const reset = fixture.phase === 'permission-default-reset';
    const preset = fixture.phase === 'permission-default-unsupported' ? 'danger-full-access' : 'read-only';
    const described = await call('settings/describe', {});
    assert.equal(described.ok, true);
    const permission = described.value.namespaces.find(({ ns }) => ns === 'permission');
    assert.ok(permission);
    if (reset) assert.equal(permission.value.defaultPreset, 'danger-full-access');
    const ops = [reset
      ? { op: 'unset', path: ['defaultPreset'] }
      : { op: 'set', path: ['defaultPreset'], value: preset }];
    const updated = await call('settings/mutate', {
      ns: permission.ns, ops, expectedRevision: permission.revision,
    });
    assert.equal(updated.ok, true, JSON.stringify(updated));
    if (!reset) assert.equal(updated.value.value.defaultPreset, preset);
    break;
  }
  case 'provider-configure':
  case 'provider-web-api-configure':
  case 'provider-web-search-configure': {
    assert.ok((await index()).includes('@deepseek-ai/dsh-client-ui-settings-models'));
    const settings = await call('settings/describe', {});
    assert.equal(settings.ok, true);
    const adapter = settings.value.namespaces.find(({ ns }) => ns === 'llm-deepseek');
    assert.ok(adapter);
    const ops = [
      { op: 'set', path: ['apiKeyEnv'], value: fixtureRef },
      { op: 'set', path: ['baseURL'], value: fixture.endpoint },
    ];
    const changed = await call('settings/mutate', { ns: adapter.ns, ops, expectedRevision: adapter.revision });
    assert.equal(changed.ok, true, JSON.stringify(changed.error));
    assert.equal(changed.value.value.baseURL, fixture.endpoint);
    const stored = await call('credentials/set', { ref: fixtureRef, value: fixtureKey });
    assert.equal(stored.ok, true);
    assert.ok(!JSON.stringify(stored).includes(fixtureKey));
    await describeCredential(true);
    if (fixture.phase === 'provider-web-search-configure') {
      const search = settings.value.namespaces.find(({ ns }) => ns === 'web-search-deepseek');
      assert.ok(search);
      const searchEndpoint = new URL('/desktop-web-search', fixture.endpoint).href;
      const ref = 'DSHR_FIXTURE_WEB_SEARCH_KEY';
      const result = await call('settings/mutate', { ns: search.ns, expectedRevision: search.revision, ops: [
        { op: 'set', path: ['apiKeyEnv'], value: ref },
        { op: 'set', path: ['baseURL'], value: searchEndpoint },
      ] });
      assert.equal(result.ok, true, JSON.stringify(result.error));
      assert.equal((await call('credentials/set', { ref, value: 'synthetic-desktop-web-search-fixture' })).ok, true);
    }
    if (fixture.phase === 'provider-web-api-configure') {
      const web = settings.value.namespaces.find(({ ns }) => ns === 'web');
      const provider = settings.value.namespaces.find(({ ns }) => ns === 'web-deepseek-api');
      assert.ok(web && provider);
      const selected = await call('settings/mutate', { ns: web.ns, expectedRevision: web.revision, ops: [
        { op: 'set', path: ['searchProvider'], value: 'deepseek-search-api' },
        { op: 'set', path: ['fetchProvider'], value: 'deepseek-fetch-api' },
      ] });
      assert.equal(selected.ok, true, JSON.stringify(selected.error));
      const operations = [];
      for (const capability of ['search', 'fetch']) {
        const ref = `DSHR_FIXTURE_WEB_API_${capability.toUpperCase()}_KEY`;
        operations.push(
          { op: 'set', path: [`${capability}BaseURL`], value: new URL(`/desktop-api-${capability}`, fixture.endpoint).href },
          { op: 'set', path: [`${capability}ApiKeyEnv`], value: ref },
        );
        const credential = { ref, value: `synthetic-desktop-api-${capability}-fixture` };
        assert.equal((await call('credentials/set', credential)).ok, true);
      }
      const configured = await call('settings/mutate', { ns: provider.ns, expectedRevision: provider.revision, ops: operations });
      assert.equal(configured.ok, true, JSON.stringify(configured.error));
    }
    break;
  }
  case 'provider-web-api-inherit': {
    const settings = await call('settings/describe', {});
    const provider = settings.value.namespaces.find(({ ns }) => ns === 'web-deepseek-api');
    assert.ok(provider);
    const ops = ['searchBaseURL', 'searchApiKeyEnv', 'fetchBaseURL', 'fetchApiKeyEnv']
      .map(field => ({ op: 'unset', path: [field] }));
    ops.push({ op: 'set', path: ['sendOriginalQuestion'], value: false });
    const configured = await call('settings/mutate', { ns: provider.ns, expectedRevision: provider.revision, ops });
    assert.equal(configured.ok, true, JSON.stringify(configured.error));
    break;
  }
  case 'provider-remove': {
    await describeCredential(true);
    const removed = await call('credentials/unset', { ref: fixtureRef });
    assert.equal(removed.ok, true);
    await describeCredential(false);
    break;
  }
  case 'provider-remove-to-profile-env': {
    await describeCredential(true);
    assert.equal((await call('credentials/unset', { ref: fixtureRef })).ok, true);
    await describeCredential(true, 'project-env');
    const settings = await call('settings/describe', {});
    const adapter = settings.value.namespaces.find(({ ns }) => ns === 'llm-deepseek');
    const changed = await call('settings/mutate', {
      ns: adapter.ns, expectedRevision: adapter.revision, ops: [{ op: 'unset', path: ['baseURL'] }],
    });
    assert.equal(changed.ok, true, JSON.stringify(changed.error));
    break;
  }
  case 'provider-describe-user-env':
    await describeCredential(true, 'user-env');
    break;
  case 'provider-describe-no-env':
    await describeCredential(false);
    break;
  case 'provider-configure-pi': {
    const settings = await call('settings/describe', {});
    const namespace = settings.value.namespaces.find(({ ns }) => ns === 'llm-pi-ai');
    assert.ok(namespace);
    const configured = await call('settings/mutate', {
      ns: namespace.ns, expectedRevision: namespace.revision, ops: [{
        op: 'set', path: ['providers', 'desktop-fixture'], value: {
          api: 'openai-completions', displayName: 'Desktop fixture',
          baseURL: fixture.endpoint, apiKeyEnv: fixtureRef,
          models: [{ id: 'fixture-model', name: 'Selectable fixture model', contextWindow: 4096, maxTokens: 64 }],
        },
      }],
    });
    assert.equal(configured.ok, true, JSON.stringify(configured.error));
    assert.equal((await call('credentials/set', { ref: fixtureRef, value: fixtureKey })).ok, true);
    break;
  }
  case 'provider-select-pi':
  case 'provider-select-account':
  case 'provider-signed-out': {
    const isPi = fixture.phase === 'provider-select-pi';
    const choice = { provider: isPi ? 'desktop-fixture' : 'deepseek-account', model: isPi ? 'fixture-model' : 'deepseek-flash' };
    const catalog = await call('session/modelCatalog', {});
    assert.equal(catalog.ok, true);
    const group = catalog.value.groups.find(({ id }) => id === choice.provider);
    if (fixture.phase === 'provider-signed-out') {
      assert.equal(group, undefined);
      assert.equal((await call('session/selectModel', modelRequest(choice))).ok, false);
      break;
    }
    assert.ok(group?.models.some(({ id }) => id === choice.model), JSON.stringify(catalog.value));
    assert.equal((await call('session/selectModel', modelRequest({ ...choice, model: 'unknown-fixture-model' }))).ok, false);
    const selected = await call('session/selectModel', modelRequest(choice));
    assert.equal(selected.ok, true, JSON.stringify(selected.error));
    assert.deepEqual(selected.value.selected, choice);
    break;
  }
  case 'provider-web-search-remove': {
    const removed = await call('credentials/unset', { ref: 'DSHR_FIXTURE_WEB_SEARCH_KEY' });
    assert.equal(removed.ok, true);
    break;
  }
  case 'model': {
    assert.ok((await index()).includes(modelClient));
    const catalog = await call('session/modelCatalog', {});
    assert.equal(catalog.ok, true);
    assert.deepEqual(catalog.value.default, { provider, model: flash.model });
    const group = catalog.value.groups.find(({ id }) => id === provider);
    assert.ok(group?.models.some(({ id }) => id === flash.model), JSON.stringify(catalog.value));
    assert.ok(group?.models.some(({ id }) => id === pro.model), JSON.stringify(catalog.value));
    const route = 'session/selectModel';
    assert.ok([401, 403].includes(await call(route, modelRequest(pro), false)));
    assert.equal((await call(route, modelRequest(pro, 'other'))).error.code, 'gateway/arguments-invalid');
    for (const unsupported of [
      { ...pro, provider: 'deepseek-account' },
      { ...pro, model: 'missing' },
      { ...pro, reasoningEffort: 'missing' },
    ]) {
      assert.equal((await call(route, modelRequest(unsupported))).error.code, 'session/model-unavailable');
    }
    const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(projections.ok, true);
    assert.deepEqual(projections.value.values.modelSelection, { lastUsed: null, next: flash });
    await withControl(async (open, next) => {
      open('changes');
      const baseline = await next('changes');
      assert.equal(baseline.type, 'baseline');
      async function select(selection) {
        assert.deepEqual(await call(route, modelRequest(selection)), { ok: true, value: { selected: selection } });
      }
      await select(pro);
      assert.deepEqual((await call('session/modelCatalog', {})).value.default, pro);
      const modelChanged = await next('changes');
      assert.ok(Number.isSafeInteger(modelChanged.seq));
      assert.deepEqual(modelChanged.changes, [{ key: 'modelSelection', val: { lastUsed: null, next: pro } }]);
      await select(pro);
      const permission = await call('commands/execute', { ...command, agentId: fixture.sessionId });
      assert.equal(permission.value.result.kind, 'success');
      const permissionChanged = await next('changes');
      assert.ok(permissionChanged.seq > modelChanged.seq);
      assert.deepEqual(permissionChanged.changes, [{ key: 'permissions', val: { currentValue: 'workspace-write' } }]);
      await select(nextFlash);
      const secondModel = await next('changes');
      assert.ok(secondModel.seq > permissionChanged.seq);
      assert.deepEqual(secondModel.changes, [{ key: 'modelSelection', val: { lastUsed: null, next: nextFlash } }]);
      open('reconnect');
      assert.equal((await next('reconnect')).type, 'baseline');
      assert.deepEqual(await next('reconnect'), permissionChanged);
      assert.deepEqual(await next('reconnect'), secondModel);
    });
    break;
  }
  case 'model-reopen': {
    assert.deepEqual((await call('session/modelCatalog', {})).value.default, nextFlash);
    const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(projections.ok, true);
    assert.deepEqual(projections.value.values.modelSelection, { lastUsed: null, next: nextFlash });
    assert.equal(projections.value.values.permissions.currentValue, 'workspace-write');
    break;
  }
  case 'session-title': {
    const route = 'session/rename';
    const request = (title, sessionId = fixture.sessionId) => ({ request: { sessionId, title } });
    assert.equal((await call(route, request('wrong session', 'other'))).error.code, 'gateway/arguments-invalid');
    assert.equal((await call(route, request(' \t\n\u200b'))).error.code, 'session/title-invalid');
    assert.equal((await call(route, request('x'.repeat(32000)))).error.code, 'session/title-invalid');
    await withControl(async (open, next) => {
      async function nextTitle(stream) {
        for (;;) {
          const frame = await next(stream);
          if (frame.type === 'projection' && frame.changes.some(({ key }) => key === 'title')) return frame;
        }
      }
      open('titles');
      assert.equal((await next('titles')).type, 'baseline');
      const response = await call(route, request('  \u200b同一会话   的标题\u202e  '));
      assert.equal(response.ok, true, JSON.stringify(response));
      assert.equal(response.value.title, '同一会话 的标题');
      const edited = await nextTitle('titles');
      assert.equal(edited.seq, response.value.seq);
      assert.equal(edited.sessionId, fixture.sessionId);
      assert.deepEqual(edited.changes, [{ key: 'title', val: '同一会话 的标题' }]);
      const native = await nextTitle('titles');
      assert.ok(native.seq > edited.seq);
      assert.equal(native.sessionId, fixture.sessionId);
      assert.deepEqual(native.changes, [{ key: 'title', val: '原生名称 👩‍💻' }]);
      open('title-reconnect');
      assert.equal((await next('title-reconnect')).type, 'baseline');
      assert.deepEqual(await nextTitle('title-reconnect'), native);
    });
    break;
  }
  case 'session-title-reopen':
  case 'session-title-model-reopen': {
    const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(projections.ok, true, JSON.stringify(projections));
    const expected = fixture.phase === 'session-title-model-reopen' ? '标题由原包生成' : '原生名称 👩‍💻';
    assert.equal(projections.value.values.title, expected);
    break;
  }
  case 'session-title-fallback':
  case 'session-title-fallback-reopen': {
    const sessionId = fixture.sessionId;
    const source = pathToFileURL(join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules',
      '@deepseek-ai', 'dsh-session-title', 'lib', 'index.js'));
    const { fallbackSessionTitle } = await import(source);
    const expected = fallbackSessionTitle('   \u200b请 \t整理 目录 细节', 3, 11);
    assert.equal(expected, '请 整理');
    await withControl(async (open, next) => {
      open('titles');
      const baseline = await next('titles');
      assert.equal(baseline.type, 'baseline');
      if (fixture.phase === 'session-title-fallback') {
        assert.equal(baseline.value.projections[sessionId].values.title ?? null, null);
        appendFileSync(fixture.endpoint, 'subscribed\n');
        for (;;) {
          const frame = await next('titles');
          const title = frame.changes?.find(({ key }) => key === 'title');
          if (!title) continue;
          assert.equal(frame.sessionId, sessionId);
          assert.equal(title.val, expected);
          break;
        }
      } else {
        assert.equal(baseline.value.projections[sessionId].values.title, expected);
      }
      const listed = await call('session/list', { _request: {} });
      assert.equal(listed.ok, true, JSON.stringify(listed));
      const row = listed.value.items.find(item => item.sessionId === sessionId);
      assert.equal(row.blank, false);
      assert.equal(row.projections.kind, 'sequenced');
      assert.equal(row.projections.values.title, expected);
      const history = await call('session/projections', { request: { sessionId } });
      assert.equal(history.value.values.title, expected);
    });
    break;
  }
  case 'session-fork-empty': {
    const result = await call('session/fork', { request: { sessionId: fixture.sessionId } });
    assert.equal(result.error.code, 'session/fork-unavailable', JSON.stringify(result));
    break;
  }
  case 'session-fork': {
    const sessionId = fixture.sessionId;
    const session = pathToFileURL(join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules',
      '@deepseek-ai', 'dsh-session', 'lib', 'types', 'fork.js'));
    const { buildForkSeed } = await import(session);
    const { events: source, completedBoundary } = JSON.parse(readFileSync(fixture.endpoint, 'utf8'));
    const request = (extra = {}) => ({ request: { sessionId, ...extra } });
    assert.ok([401, 403].includes(await call('session/fork', request(), false)));
    assert.equal((await call('session/fork', request({ sessionId: 'other' }))).error.code, 'session/not-found');
    assert.equal((await call('session/fork', request({ atSeq: -1 }))).error.code, 'gateway/bad-request');
    assert.equal((await call('session/fork', request({ atSeq: source.length }))).error.code, 'session/fork-unavailable');

    const branches = {};
    for (const [label, at] of [
      ['latest', undefined],
      ['started', source.findLast(event => event.type === 'tool/call').seq],
      ['notStarted', source.findLast(event => event.type === 'assistant/message'
        && event.data.message.content.some(block => block.type === 'tool-call')).seq],
    ]) {
      const result = await call('session/fork', request({ atSeq: at, allowMigration: false }));
      assert.equal(result.ok, true, JSON.stringify(result));
      const child = branches[label] = result.value.sessionId;
      const events = await call('session/events', { request: { address: { kind: 'session', sessionId: child }, maxMessages: 100 } });
      assert.equal(events.ok, true, JSON.stringify(events));
      assert.deepEqual(events.value.records.map(({ event }) => event), buildForkSeed(source, at ?? completedBoundary));
    }
    const renamed = await call('session/rename', { request: { sessionId: branches.latest, title: '源会话 (1)' } });
    assert.equal(renamed.ok, true, JSON.stringify(renamed));
    const listed = await call('session/list', { _request: {} });
    assert.equal(listed.ok, true, JSON.stringify(listed));
    const child = listed.value.items.find(item => item.sessionId === branches.latest);
    assert.equal(child.blank, false);
    assert.equal(child.projections.values.title, '源会话 (1)');
    appendFileSync(fixture.endpoint + '.branches', JSON.stringify(branches));
    await withControl(async (open, next) => {
      open('fork-activate', 'session/follow', {
        request: { address: { kind: 'session', sessionId: branches.latest }, activate: true },
      });
      const snapshot = await next('fork-activate');
      assert.equal(snapshot.type, 'snapshot');
      assert.equal(snapshot.header.id, branches.latest);
      assert.equal(snapshot.header.isSeeded, true);
      assert.equal(snapshot.header.agentPreset, 'standard');
      assert.equal(snapshot.header.delegationDepth, 0);
      assert.equal(snapshot.projections.values.title, '源会话 (1)');
    });
    break;
  }
  case 'session-fork-reopen': {
    const result = await call('session/projections', { request: { sessionId: fixture.sessionId } });
    assert.equal(result.ok, true, JSON.stringify(result));
    assert.equal(result.value.values.title, '源会话 (1)');
    assert.equal(result.value.values.permissions.currentValue, 'read-only');
    assert.equal(result.value.values.agentPreset, 'standard');
    const events = await call('session/events', { request: { address: { kind: 'session', sessionId: fixture.sessionId } } });
    assert.ok(events.value.records.some(({ event }) => event.type === 'user/message'
      && event.data.content[0].text === 'Continue only the fork.'));
    break;
  }
  case 'session-plan-review': {
    const sessionId = fixture.sessionId;
    const ptc = fixture.endpoint === 'ptc';
    const reviewId = rootId => ptc ? `${rootId}:ptc:1` : rootId;
    const submit = (line, submittedAttachments = [], agentId = sessionId) => call('commands/execute', { agentId, line, submittedAttachments });
    const catalog = await call('commands/list', { agentId: sessionId });
    const descriptor = catalog.value.find(item => item.name === 'plan');
    assert.equal(descriptor?.definitionId, '@deepseek-ai/dsh-plan-mode', JSON.stringify(catalog));
    assert.deepEqual(descriptor.input, { hint: '[off|message]', attachments: true });
    assert.equal((await submit('/plan', [], 'another')).error.code, 'gateway/arguments-invalid');
    assert.equal((await submit('/plan off')).value.result.text, 'Plan mode is already inactive.');
    const target = new URL('/api/session/uploadFileBinary', url);
    target.search = new URLSearchParams({ sessionId, name: 'plan-notes.txt' });
    const upload = await (await fetch(target, { method: 'POST', body: 'Planning reference.\n', signal, headers: {
      cookie, origin: url.origin, 'content-type': 'application/octet-stream', connection: 'close',
    } })).json();
    assert.equal(upload.ok, true, JSON.stringify(upload));
    const attachment = { type: 'file', receiptId: upload.value.receiptId };
    assert.deepEqual((await submit('/plan off', [attachment])).value.result,
      { kind:'error', text:'Attachments cannot accompany /plan off.' });
    const events = async () => {
      const history = await call('session/events', { request: { address: { kind: 'session', sessionId } } });
      assert.ok(history.ok, JSON.stringify(history));
      return history.value.records.map(({ event }) => event);
    };
    const finalized = async (count) => {
      let current;
      for (let attempt = 0; attempt < 80; attempt++) {
        current = await events();
        if (current.filter(event => event.type === 'turn/end').length === count) return current;
        await new Promise(resolve => setTimeout(resolve, 30));
      }
      throw new Error(JSON.stringify(current.slice(-6)));
    };
    await withControl(async (open, next) => {
      open('remote', '$events');
      const client = await next('remote');
      assert.equal(client.type, 'ready');
      const nextReview = async (callId) => {
        for (;;) {
          const event = await next('remote');
          if (event.type !== 'waterfall') continue;
          assert.equal(event.agentId, sessionId);
          assert.equal(event.event, 'user-questions/request');
          assert.deepEqual(event.request.questions[0].intent, { kind: 'plan-review', approve: 'Approve', callId });
          return event;
        }
      };
      const answer = (eventId, outcome, authenticated = true) => call('$events/result', { clientId: client.clientId, eventId, outcome }, authenticated);
      const approved = { kind: 'result', value: { answers: [{ id: 'plan-review', selected: ['Approve'] }] } };
      const started = await submit('/plan  Prepare the fixture  ', [attachment]);
      assert.equal(started.value.result.text, 'Plan mode on. Use /plan off to leave.');
      const first = await nextReview(reviewId('plan-first'));
      assert.equal(first.request.questions[0].detail, '# Initial plan\nDraft first.');
      assert.ok([401, 403].includes(await answer(first.eventId, approved, false)));
      const feedback = { kind: 'result', value: { answers: [{ id: 'plan-review', selected: ['Keep planning'], custom: 'Include the regression' }] } };
      assert.ok((await answer(first.eventId, feedback)).ok);
      const revised = await nextReview(reviewId('plan-revised'));
      assert.ok((await answer(revised.eventId, approved)).ok);
      const committed = await finalized(1);
      assert.deepEqual(committed.find(event => event.type === 'user/message' && event.data.source.kind === 'user').data.content,
        [{ type:'file', attachment:upload.value.file }, { type:'text', text:'Prepare the fixture' }]);
      const modes = committed.filter(event => event.type === 'plan/mode');
      assert.deepEqual(modes.map(event => event.data.active), [true, false]);
      const review = committed.find(event => ptc
        ? event.type === 'tool/ptc-dispatch' && event.data.subCallId === reviewId('plan-revised') && event.data.isError === false
        : event.type === 'tool/result' && event.data.message.toolCallId === 'plan-revised');
      assert.ok(review, JSON.stringify(committed.slice(-8)));
      assert.ok(review.seq < modes[1].seq);
      const view = await call('session/projections', { request: { sessionId } });
      assert.deepEqual(view.value.values.plan, { active: false, pending: false });
      if (ptc) {
        const submitted = await submit('/plan Review then dismiss.');
        assert.equal(submitted.value.result.text, 'Plan mode on. Use /plan off to leave.');
        const dismissal = await nextReview(reviewId('plan-dismissed'));
        assert.equal(dismissal.request.questions[0].detail, '# Pending plan\nLeave it open.');
        assert.ok((await answer(dismissal.eventId, { kind: 'rejected', error: {
          name: 'UserQuestionError', message: 'The user closed the plan review.', code: 'ASK_CANCELLED',
        } })).ok);
        const finished = await finalized(2);
        assert.deepEqual(finished.filter(event => event.type === 'plan/mode').map(event => event.data.active), [true, false, true]);
        assert.ok(finished.some(event => event.type === 'tool/ptc-dispatch'
          && event.data.subCallId === reviewId('plan-dismissed') && event.data.isError === false));
        const remaining = await call('session/projections', { request: { sessionId } });
        assert.deepEqual(remaining.value.values.plan, { active: true, pending: false });
      }
    });
    break;
  }
  case 'session-plan-unavailable': {
    const agentId = fixture.sessionId;
    const catalog = await call('commands/list', { agentId });
    assert.ok(catalog.value.every(({ name }) => name !== 'plan'), JSON.stringify(catalog));
    assert.equal((await call('commands/execute', { agentId, line: '/plan', submittedAttachments: [] })).error.code, 'gateway/invocation-unavailable');
    break;
  }
  case 'session-question-answer': {
    const sessionId = fixture.sessionId;
    await withControl(async (open, next) => {
      open('remote', '$events');
      const client = await next('remote');
      assert.equal(client.type, 'ready');
      appendFileSync(fixture.endpoint, 'subscribed\n');
      for (;;) {
        const frame = await next('remote');
        if (frame.type !== 'waterfall') continue;
        assert.equal(frame.event, 'user-questions/request');
        assert.equal(frame.agentId, sessionId);
        assert.deepEqual(frame.request.questions, [
          { id: 'language', header: 'Language', question: 'Which languages?', options: [
            { label: 'Rust', description: 'Native Core' }, { label: 'TypeScript' },
          ], multiSelect: true },
          { id: 'notes', question: 'Any notes?' },
        ]);
        const request = { clientId: client.clientId, eventId: frame.eventId, outcome: {
          kind: 'result', value: { answers: [
            { id: 'language', selected: ['Rust', 'TypeScript'], custom: '中文反馈' },
            { id: 'notes', selected: [] },
          ] },
        } };
        assert.ok([401, 403].includes(await call('$events/result', request, false)));
        const submitted = await call('$events/result', request);
        assert.equal(submitted.ok, true, JSON.stringify(submitted));
        break;
      }
    });
    break;
  }
  case 'session-question-continued': {
    const agentId = fixture.sessionId;
    const { value } = await call('session/projections', { request: { sessionId: agentId } });
    const pending = value?.values?.userQuestions?.active;
    assert.deepEqual(pending, [{
      callId: fixture.endpoint, questions: [{ id: 'note', question: 'Anything to add?' }], state: 'continued',
    }]);
    const answer = { answers: [{ id: 'note', selected: [], custom: '迟到答复' }] };
    const request = { agentId, callId: fixture.endpoint, answer };
    assert.ok([401, 403].includes(await call('userQuestions/answer', request, false)));
    const outside = await call('userQuestions/answer', { ...request, agentId: 'another-session' });
    assert.equal(outside.error?.code, 'gateway/arguments-invalid');
    const submitted = await call('userQuestions/answer', request);
    assert.deepEqual(submitted, { ok: true, value: true });
    break;
  }
  case 'session-question-clock': {
    const { marker, callId, expire, limit } = JSON.parse(fixture.endpoint);
    const agentId = fixture.sessionId;
    await withControl(async (open, next, _send, nextFrame) => {
      open('remote', '$events');
      const client = await next('remote');
      assert.equal(client.type, 'ready');
      appendFileSync(marker, 'subscribed\n');
      let delivered;
      do { delivered = await next('remote'); } while (delivered.type !== 'waterfall');
      assert.deepEqual(delivered.request.wait, { callId, timed: true });
      assert.equal(delivered.agentId, agentId);
      open('clock', 'userQuestions/attachWait', { agentId, callId });
      const { remainingMs } = await next('clock');
      assert.ok(Number.isSafeInteger(remainingMs) && remainingMs > 0 && remainingMs <= limit, remainingMs);
      open('outside', 'userQuestions/attachWait', { agentId: 'another-session', callId });
      assert.equal((await nextFrame('outside')).type, 'error');
      await new Promise(resolve => setTimeout(resolve, remainingMs + 150));
      const log = await call('session/events', { request: { address: { kind: 'session', sessionId: agentId } } });
      assert.ok(log.ok, JSON.stringify(log));
      assert.ok(log.value.records.every(({ event }) => event.type !== 'tool/result' && event.type !== 'tool/ptc-dispatch'),
        'the original claim holds the question past the unclaimed deadline');
      if (expire) {
        const result = await call('$events/result', {
          clientId: client.clientId, eventId: delivered.eventId, outcome: { kind: 'rejected', error: {
            name: 'UserQuestionError', message: 'ask_user_question timed out before the user answered', code: 'ASK_TIMED_OUT',
          } },
        });
        assert.equal(result.ok, true, JSON.stringify(result));
      }
    });
    break;
  }
  case 'session-todo-dock': {
    const request = { sessionId: fixture.sessionId };
    const before = await call('session/projections', { request });
    assert.equal(before.value?.values?.todos, null, JSON.stringify(before));
    const expected = [
      [{ content: 'Review the fixture', status: 'in_progress' }, { content: 'Check the result', status: 'in_progress' }],
      [{ content: 'Review the fixture', status: 'completed' }, { content: 'Check the result', status: 'pending' }],
      null,
    ];
    await withControl(async (open, next) => {
      open('todos', 'session/observeProjections', { request });
      assert.deepEqual(await next('todos'), { type: 'ready' });
      appendFileSync(fixture.endpoint, 'subscribed\n');
      for (const items of expected) {
        for (;;) {
          const frame = await next('todos');
          const update = frame.changes?.find(change => change.key === 'todos');
          if (!update) continue;
          assert.deepEqual(update.val, items);
          break;
        }
      }
      const after = await call('session/projections', { request });
      assert.equal(after.value?.values?.todos, null, JSON.stringify(after));
    });
    break;
  }
  case 'session-compact-empty':
  case 'session-compact-summary': {
    const agentId = fixture.sessionId;
    const args = { agentId, line: '/compact', submittedAttachments: [] };
    const list = await call('commands/list', { agentId });
    assert.equal(list.value.find(({ name }) => name === 'compact')?.definitionId,
      '@deepseek-ai/dsh-command-compact', JSON.stringify(list));
    assert.ok([401, 403].includes(await call('commands/execute', args, false)));
    const run = async (overrides = {}) => {
      const outcome = await call('commands/execute', { ...args, ...overrides });
      assert.ok(outcome.ok, JSON.stringify(outcome));
      return outcome.value;
    };
    if (fixture.phase === 'session-compact-empty') {
      const usage = await run({ line: '/compact  typo' });
      assert.deepEqual(usage.result, { kind: 'error', text: 'Usage: /compact (no arguments)' });
      const attachment = await run({ submittedAttachments: [{ type: 'file', receiptId: 'untouched' }] });
      assert.deepEqual(attachment.result, { kind: 'error', text: '/compact does not accept attachments' });
      assert.deepEqual((await run()).result, { kind: 'success', text: 'No compactable history yet.' });
    } else {
      const settled = await run({ line: '/compact  ' });
      assert.equal(settled.result.kind, 'success', JSON.stringify(settled));
      assert.match(settled.result.text, /^Compacted [1-9]\d* history items/);
      const history = await call('session/events', { request: { address: { kind: 'session', sessionId: agentId } } });
      assert.ok(history.ok, JSON.stringify(history));
      const events = history.value.records.map(({ event }) => event);
      const start = events.findIndex(event => event.type === 'command/run' && event.data.commandId === settled.commandId);
      assert.ok(start >= 0);
      assert.deepEqual(events.slice(start).map(event => event.type),
        ['command/run', 'compaction/start', 'compaction/summary', 'user/message', 'compaction/end', 'command/done']);
      assert.equal(events[start].data.args, '  ');
      assert.equal(events[start + 2].seq, settled.result.sourceEventSeq);
      assert.equal(events[start + 2].data.sourceCommandId, settled.commandId);
    }
    break;
  }
  case 'session-goal-command': {
    const agentId = fixture.sessionId;
    const list = await call('commands/list', { agentId });
    const descriptor = list.value.find(({ name }) => name === 'goal');
    assert.equal(descriptor?.definitionId, '@deepseek-ai/dsh-command-goal', JSON.stringify(list));
    assert.equal(descriptor.input.attachments, true);
    assert.ok([401, 403].includes(await call('commands/execute', { agentId, line: '/goal', submittedAttachments: [] }, false)));
    const run = async (line, submittedAttachments, kind, text) => {
      const outcome = await call('commands/execute', { agentId, line, submittedAttachments });
      assert.ok(outcome.ok, JSON.stringify(outcome));
      assert.equal(typeof outcome.value.commandId, 'string');
      assert.equal(outcome.value.result.kind, kind);
      assert.match(outcome.value.result.text, text);
      return outcome.value.commandId;
    };
    await run('/goal', [], 'success', /^No goal is currently set\.\nUsage: /);
    await run('/goal pause', [], 'error', /^No goal is currently set; \/goal pause requires one\./);
    const target = new URL('/api/session/uploadFileBinary', url);
    target.search = new URLSearchParams({ sessionId: agentId, name: 'goal-notes.txt' });
    const upload = await (await fetch(target, { method: 'POST', body: 'Goal reference file.\n', signal, headers: {
      cookie, origin: url.origin, 'content-type': 'application/octet-stream', connection: 'close',
    } })).json();
    assert.equal(upload.ok, true, JSON.stringify(upload));
    const file = { type: 'file', receiptId: upload.value.receiptId };
    await run('/goal CLEAR', [file], 'error', /^Attachments only accompany a goal objective:/);
    await run('/goal edit First', [], 'error', /^No goal is currently set; \/goal edit requires one\./);
    await run('/goal Initial', [], 'success', /^Goal created\nStatus: active\nObjective: Initial$/m);
    await run('/goal EDIT  Revised', [], 'success', /^Goal updated\nStatus: active\nObjective: Revised$/m);
    await run('/goal PAUSE', [], 'success', /^Goal paused\nStatus: paused/m);
    await run('/goal clear', [], 'success', /^Goal cleared\.$/);
    const withFile = await run('/goal  Use the reference  ', [file], 'success', /^Goal created\nStatus: active\nObjective: Use the reference$/m);
    const unknown = { type: 'file', receiptId: 'unknown-receipt' };
    await run('/goal edit Unknown', [unknown], 'error', /^File upload receipt is unknown for this session\.$/);
    const header = Buffer.alloc(13);
    header.writeUInt32BE(4, 0);
    header.writeUInt32BE(4, 4);
    header[8] = 8;
    header[9] = 2;
    const chunk = (name, data) => {
      const bytes = Buffer.concat([Buffer.from(name), data]);
      const size = Buffer.alloc(4);
      const checksum = Buffer.alloc(4);
      size.writeUInt32BE(data.length);
      checksum.writeUInt32BE(crc32(bytes));
      return Buffer.concat([size, bytes, checksum]);
    };
    const encoded = Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', header),
      chunk('IDAT', deflateSync(Buffer.alloc((4 * 3 + 1) * 4))), chunk('IEND', Buffer.alloc(0))]);
    const image = { type: 'image', mediaType: 'image/png', name: 'goal.png', data: encoded.toString('base64') };
    const mixed = await run('/goal edit Use both references', [image, file], 'success', /^Goal updated\nStatus: active\nObjective: Use both references$/m);
    const history = await call('session/events', { request: { address: { kind: 'session', sessionId: agentId } } });
    assert.ok(history.ok, JSON.stringify(history));
    const events = history.value.records.map(({ event }) => event);
    const start = events.findIndex(event => event.type === 'command/run' && event.data.commandId === withFile);
    assert.ok(start >= 0);
    assert.deepEqual(events.slice(start, start + 4).map(event => event.type), ['command/run', 'goal/change', 'agent/inbox/spliced', 'command/done']);
    assert.equal(events[start].data.args, '  Use the reference  ');
    assert.deepEqual(events[start + 2].data.inserted[0].content, [
      { type: 'file', attachment: upload.value.file },
      { type: 'text', text: 'Reference attachments for the goal objective.' },
    ]);
    const mixedStart = events.findIndex(event => event.type === 'command/run' && event.data.commandId === mixed);
    const content = events[mixedStart + 2].data.inserted[0].content;
    assert.deepEqual(content.map(({ type }) => type), ['image', 'file', 'text']);
    assert.equal(content[0].attachment.name, 'goal.png');
    assert.deepEqual(content[1].attachment, upload.value.file);
    break;
  }
  case 'session-goal-command-disabled': {
    const agentId = fixture.sessionId;
    const catalog = await call('commands/list', { agentId });
    assert.ok(catalog.ok, JSON.stringify(catalog));
    assert.ok(catalog.value.every(({ name }) => name !== 'goal'), JSON.stringify(catalog));
    const outcome = await call('commands/execute', { agentId, line: '/goal', submittedAttachments: [] });
    assert.equal(outcome.error?.code, 'gateway/invocation-unavailable', JSON.stringify(outcome));
    break;
  }
  case 'session-goal-live':
  case 'session-goal-reopen': {
    const agentId = fixture.sessionId;
    const action = (operation, args = {}) => call('goals/' + operation, { agentId, ...args });
    const ref = ({ id, revision }) => ({ id, revision });
    async function goalWhen(check) {
      let last;
      for (let attempt = 0; attempt < 100; attempt += 1) {
        const current = await action('get');
        assert.equal(current.ok, true, JSON.stringify(current));
        if (current.value && check(current.value)) return current.value;
        last = current.value;
        await new Promise(resolve => setTimeout(resolve, 35));
      }
      throw new Error('Goal did not reach the requested state: ' + JSON.stringify(last));
    }
    if (fixture.phase === 'session-goal-live') {
      assert.ok([401, 403].includes(await call('goals/get', { agentId }, false)));
      assert.equal((await action('get', { agentId: 'other' })).error.code, 'gateway/arguments-invalid');
      assert.equal((await action('get')).value, undefined);
      const created = await action('create', { request: { objective: '  Verify the fixture.  ', maxGoalRounds: 3 } });
      assert.equal(created.ok, true, JSON.stringify(created));
      const first = await goalWhen(value => value.roundsStarted === 1 && value.activation === 'armed');
      assert.deepEqual(ref(first), created.value.ref);
      assert.equal(first.objective, 'Verify the fixture.');
      const paused = await action('pause', { ref: ref(first) });
      assert.equal(paused.value.phase, 'paused', JSON.stringify(paused));
      assert.equal(paused.value.activation, 'disarmed');
      const stale = await action('edit', { ref: ref(first), request: { objective: 'Stale edit' } });
      assert.equal(stale.error.code, 'GOAL_STALE_REVISION', JSON.stringify(stale));
      const edited = await action('edit', { ref: ref(paused.value), request: {
        objective: 'Verify the updated fixture.', maxGoalRounds: 2,
      } });
      assert.equal(edited.value.phase, 'paused', JSON.stringify(edited));
      assert.equal(edited.value.objective, 'Verify the updated fixture.');
      const resumed = await action('resume', { ref: ref(edited.value) });
      assert.equal(resumed.value.phase, 'active', JSON.stringify(resumed));
      assert.equal(resumed.value.activation, 'armed');
      const blocked = await goalWhen(value => value.phase === 'blocked');
      assert.equal(blocked.roundsStarted, 2);
      assert.equal(blocked.blockedReason.code, 'round-limit');
      assert.equal(blocked.activation, 'disarmed');
      const projections = await call('session/projections', { request: { sessionId: agentId } });
      assert.equal(projections.value.values.goal.goal.phase, 'blocked');
      assert.equal(projections.value.values.goal.roundsStarted, 2);
    } else {
      const current = await goalWhen(value => value.phase === 'blocked');
      assert.equal(current.activation, 'disarmed');
      assert.equal(current.objective, 'Verify the updated fixture.');
      const complete = await action('complete', { ref: ref(current) });
      assert.equal(complete.value.phase, 'complete', JSON.stringify(complete));
      const cleared = await action('clear', { ref: ref(complete.value) });
      assert.deepEqual(cleared.value, { id: current.id, revision: complete.value.revision + 1 });
      assert.equal((await action('get')).value, undefined);
    }
    break;
  }
  case 'session-model-activity': {
    const address = { kind: 'session', sessionId: fixture.sessionId };
    const result = await call('session/events', { request: { address, maxMessages: 100 } });
    assert.equal(result.ok, true, JSON.stringify(result));
    const events = result.value.records.map(({ event }) => event);
    const byType = type => events.filter(event => event.type === type).map(event => event.data);
    const retry = byType('llm/retry');
    assert.deepEqual(retry.map(({ turn, retry }) => [turn, retry]), [[1, 1], [1, 2], [2, 1], [3, 1]]);
    assert.equal(retry[0].retryId, retry[1].retryId);
    assert.deepEqual(byType('llm/retry-started').map(({ turn, retry }) => [turn, retry]), [[1, 1], [1, 2], [3, 1]]);
    const ending = byType('turn/end');
    assert.deepEqual(ending.map(({ reason }) => reason.kind), ['completed', 'aborted', 'error', 'error']);
    assert.equal(ending[2].reason.error.code, 'INVALID_REQUEST');
    assert.equal(ending[3].reason.error.code, 'QUOTA');
    break;
  }
  case 'session-journal': {
    const selected = { kind: 'session', sessionId: fixture.sessionId };
    const prompt = 'native-follow-' + 'あ'.repeat(22000);
    await withControl(async (open, next) => {
      open('journal', 'session/follow', { request: { address: selected, activate: true } });
      const seed = await next('journal');
      assert.equal(seed.type, 'snapshot');
      assert.equal(seed.header.id, fixture.sessionId);
      const worktree = seed.header.cwd;
      open('events', 'session/observeEvent', { request: { address: selected } });
      assert.deepEqual(await next('events'), { type: 'ready' });
      open('projections', 'session/observeProjections', { request: { sessionId: fixture.sessionId } });
      assert.deepEqual(await next('projections'), { type: 'ready' });
      open('control-live');
      const control = await next('control-live');
      assert.equal(control.type, 'baseline');
      assert.equal(control.value.projections[fixture.sessionId].asOfSeq, seed.cursor);
      const unavailable = await call('session/events', { request: { address: { kind: 'session', sessionId: 'other' } } });
      assert.equal(unavailable.error?.code, 'session/not-found');
      const renamed = await call('session/rename', { request: { sessionId: fixture.sessionId, title: 'journal fixture' } });
      assert.equal(renamed.ok, true, JSON.stringify(renamed));
      const entries = [];
      let through = seed.cursor;
      let connectedDuringRun = false;
      for (;;) {
        const record = await next('journal');
        assert.equal(record.type, 'event');
        assert.equal(record.event.seq, ++through);
        entries.push(record);
        if (entries.length === 1) {
          assert.equal(record.event.type, 'session/title');
          assert.equal(record.event.seq, renamed.value.seq);
          assert.deepEqual(await next('events'), record);
          assert.deepEqual(await next('projections'), {
            type: 'projection', seq: renamed.value.seq, changes: [{ key: 'title', val: 'journal fixture' }],
          });
        }
        if (record.event.type === 'user/message') {
          assert.equal(record.event.data.content[0].text, prompt);
          open('reconnect', 'session/follow', { request: { address: selected, maxMessages: 4 } });
          const snapshot = await next('reconnect');
          assert.equal(snapshot.type, 'snapshot');
          assert.equal(snapshot.header.cwd, worktree);
          assert.ok(snapshot.cursor >= through);
          assert.equal(snapshot.projections.values.title, 'journal fixture');
          assert.ok(snapshot.records.some(({ event }) => event.type === 'user/message'));
          assert.ok(!snapshot.records.some(({ event }) => event.type === 'turn/end'));
          connectedDuringRun = true;
        }
        if (record.event.type === 'turn/end') {
          assert.equal(record.event.data.reason.kind, 'completed');
          break;
        }
      }
      assert.ok(connectedDuringRun);
      const settled = await call('session/events', { request: { address: selected, maxMessages: 100 } });
      assert.equal(settled.ok, true, JSON.stringify(settled));
      assert.equal(settled.value.cursor, through);
      assert.deepEqual(settled.value.records.filter(({ event }) => event.seq > seed.cursor), entries);
      const previous = await call('session/page', { request: { address: selected, throughSeq: seed.cursor } });
      assert.equal(previous.value.cursor, seed.cursor);
      assert.deepEqual(previous.value.records, seed.records);
      const projections = await call('session/projections', { request: { sessionId: fixture.sessionId } });
      assert.equal(projections.value.asOfSeq, through);
      assert.equal(projections.value.values.title, 'journal fixture');
      assert.equal(projections.value.values.permissions.currentValue, 'read-only');
      for (;;) {
        const frame = await next('control-live');
        const outline = frame.changes.find(({ key }) => key === 'turnOutline')?.val;
        if (outline?.at(-1)?.response === 'journal reply') {
          assert.equal(frame.seq, through);
          assert.equal(outline.at(-1).turn, 1);
          break;
        }
      }
    });
    break;
  }
  case 'workspace-session-state':
  case 'workspace-session-detached':
  case 'workspace-session-reopen': {
    const sessionId = fixture.sessionId;
    const change = (method, extra = {}) => call(`workspace/${method}`, { request: { sessionId, ...extra } });
    await withControl(async (open, next) => {
      open('workspace', 'workspace/follow');
      const baseline = await next('workspace');
      assert.equal(baseline.type, 'baseline');
      assert.deepEqual(baseline.value.pinnedSessionIds, []);
      assert.deepEqual(baseline.value.archivedSessionIds, fixture.phase === 'workspace-session-reopen' ? [sessionId] : []);
      if (fixture.phase === 'workspace-session-reopen') {
        assert.deepEqual(await change('unarchiveSession'), { ok: true, value: { archivedSessionIds: [] } });
        assert.deepEqual(await next('workspace'), { type: 'archived', archivedSessionIds: [] });
        return;
      }
      const foreign = await change('pinSession', { sessionId: 'other' });
      assert.equal(foreign.error?.code, 'session/not-found');
      const anonymous = await call('workspace/archiveSession', { request: { sessionId } }, false);
      assert.ok([401, 403].includes(anonymous));
      assert.deepEqual(await change('pinSession'), { ok: true, value: { pinnedSessionIds: [sessionId] } });
      assert.deepEqual(await next('workspace'), { type: 'pinned', pinnedSessionIds: [sessionId] });
      const busy = await change('archiveSession');
      assert.equal(busy.error?.code, 'workspace/session-active');
      assert.deepEqual(busy.error?.details, {
        sessionId,
        activity: [{ kind: 'turn' }, { kind: 'job', items: [{ id: 'job-fixture', label: 'Archive fixture' }] }],
      });
      assert.deepEqual(await change('archiveSession', { stopActivity: true }), { ok: true, value: { archivedSessionIds: [sessionId] } });
      assert.deepEqual(await next('workspace'), { type: 'archived', archivedSessionIds: [sessionId] });
      assert.deepEqual(await next('workspace'), { type: 'pinned', pinnedSessionIds: [] });
      if (fixture.phase === 'workspace-session-detached') {
        assert.deepEqual(await change('unarchiveSession'), { ok: true, value: { archivedSessionIds: [] } });
        assert.deepEqual(await next('workspace'), { type: 'archived', archivedSessionIds: [] });
        const lateRename = await call('session/rename', { request: { sessionId, title: 'Late rename from the detached window' } });
        assert.equal(lateRename.ok, false);
      }
    });
    break;
  }
  case 'session-file':
  case 'session-file-reopen': {
    const sessionId = fixture.sessionId;
    const content = 'The read tool receives the original file bytes.\n';
    const attachment = { attachmentId: `sha256:${createHash('sha256').update(content).digest('hex')}`,
      name: 'notes.txt', bytes: Buffer.byteLength(content) };
    if (fixture.phase === 'session-file') {
      const upload = async (name) => {
        const target = new URL('/api/session/uploadFileBinary', url);
        target.search = new URLSearchParams({ sessionId, name });
        const response = await fetch(target, { method: 'POST', body: content, signal, headers: {
          cookie, origin: url.origin, 'content-type': 'application/octet-stream', connection: 'close',
        } });
        return response.json();
      };
      const first = await upload('browser\\notes.txt');
      assert.equal(first.ok, true, JSON.stringify(first));
      assert.deepEqual(first.value.file, attachment);
      const spare = await upload('unattached.txt');
      assert.equal(spare.ok, true, JSON.stringify(spare));
      assert.deepEqual(spare.value.file, { ...attachment, name: 'unattached.txt' });
      const request = { sessionId, requestId: 'desktop-file-prompt', mode: 'queue',
        content: [{ type: 'file', receiptId: first.value.receiptId }] };
      const accept = { ok: true, value: { accepted: true } };
      assert.deepEqual(await call('session/prompt', { request }), accept);
      assert.deepEqual(await call('session/prompt', { request }), accept);
    } else {
      const history = await call('session/events', { request: { address: { kind: 'session', sessionId } } });
      assert.equal(history.ok, true, JSON.stringify(history));
      const messages = history.value.records.map(({ event }) => event).filter(event => event.type === 'user/message');
      assert.equal(messages.length, 1);
      assert.equal(messages[0].data.source.rpcId, 'desktop-file-prompt');
      assert.deepEqual(messages[0].data.content, [{ type: 'file', attachment }]);
    }
    break;
  }
  case 'session-image':
  case 'session-mcp-image-reopen':
  case 'session-image-reopen': {
    const sessionId = fixture.sessionId;
    const address = { kind: 'session', sessionId };
    let reference;
    if (fixture.phase === 'session-image') {
      const header = Buffer.alloc(13);
      header.writeUInt32BE(1800, 0);
      header.writeUInt32BE(1500, 4);
      header[8] = 8;
      header[9] = 2;
      function chunk(name, data) {
        const encoded = Buffer.concat([Buffer.from(name), data]);
        const size = Buffer.alloc(4);
        const checksum = Buffer.alloc(4);
        size.writeUInt32BE(data.length);
        checksum.writeUInt32BE(crc32(encoded));
        return Buffer.concat([size, encoded, checksum]);
      }
      const png = Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', header),
        chunk('IDAT', deflateSync(Buffer.alloc((1800 * 3 + 1) * 1500))), chunk('IEND', Buffer.alloc(0))]);
      const upload = (selected, body, trusted = true) => {
        const target = new URL('/api/session/uploadFileBinary', url);
        target.search = new URLSearchParams({ sessionId: selected, name: 'desktop-image.png', mediaType: 'image/png' });
        return fetch(target, { method: 'POST', body, signal, headers: {
          ...(trusted ? { cookie } : {}), origin: url.origin, 'content-type': 'application/octet-stream', connection: 'close',
        } }).catch((error) => { throw new Error(`image upload ${selected}, ${body.length} bytes, authenticated ${trusted}`, { cause: error }); });
      };
      const anonymous = await upload(sessionId, Buffer.alloc(0), false);
      assert.ok([401, 403].includes(anonymous.status));
      const foreign = await upload('another', png).then((response) => response.json(), (error) => {
        if (error.cause?.cause?.code !== 'UND_ERR_SOCKET') throw error;
        return undefined;
      });
      if (foreign) assert.equal(foreign.error?.code, 'session/not-found', JSON.stringify(foreign));
      const malformed = await (await upload(sessionId, Buffer.from('invalid image'))).json();
      assert.equal(malformed.error?.code, 'session/attachment-invalid', JSON.stringify(malformed));
      const uploaded = await (await upload(sessionId, png)).json();
      assert.equal(uploaded.ok, true, JSON.stringify(uploaded));
      reference = uploaded.value.image;
      assert.equal(reference.name, 'desktop-image.png');
      assert.deepEqual([reference.width, reference.height], [1800, 1500]);
      const request = { sessionId, requestId: 'desktop-image-prompt', mode: 'queue',
        content: [{ type: 'file', receiptId: uploaded.value.receiptId }] };
      const forged = await call('session/prompt', { request: { ...request, content: [{ type: 'file', receiptId: randomUUID() }] } });
      assert.equal(forged.error?.details.reason, 'FILE_NOT_STAGED');
      const accept = { ok: true, value: { accepted: true } };
      assert.deepEqual(await call('session/prompt', { request }), accept);
      assert.deepEqual(await call('session/prompt', { request }), accept);
    } else if (fixture.phase === 'session-mcp-image-reopen') {
      const history = await call('session/events', { request: { address } });
      assert.equal(history.ok, true);
      const images = history.value.records.flatMap(({ event }) => {
        const content = event.type === 'tool/result' && event.data.message.toolCallId === 'mcp-media'
          ? event.data.message.content
          : event.type === 'user/message' && event.data.source.kind === 'ptc-mode' ? event.data.content : [];
        return content.filter(part => part.type === 'image');
      });
      assert.equal(images.length, 1, 'one MCP image in the original session history');
      reference = images[0].attachment;
      const foreign = await call('session/attachment', { request: { sessionId: 'unrelated-session', attachment: reference } });
      assert.equal(foreign.error?.code, 'session/not-found');
      const anonymous = await call('session/attachment', { request: { sessionId, attachment: reference } }, false);
      assert.ok([401, 403].includes(anonymous));
    } else {
      const history = await call('session/events', { request: { address } });
      assert.equal(history.ok, true, JSON.stringify(history));
      const matches = history.value.records.filter(({ event }) => event.type === 'user/message'
        && event.data.source.rpcId === 'desktop-image-prompt');
      assert.equal(matches.length, 1);
      const [part] = matches[0].event.data.content;
      assert.equal(part.type, 'image');
      reference = part.attachment;
    }
    const loaded = await call('session/attachment', { request: { sessionId, attachment: reference } });
    assert.equal(loaded.ok, true, JSON.stringify(loaded));
    assert.deepEqual(loaded.value.attachment, reference);
    const body = Buffer.from(loaded.value.data, 'base64');
    assert.equal(body.length, reference.bytes);
    assert.equal(`sha256:${createHash('sha256').update(body).digest('hex')}`, reference.attachmentId);
    break;
  }
  case 'session-assistant-stream': {
    const sessionId = fixture.sessionId;
    const request = { address: { kind: 'session', sessionId }, maxMessages: 20 };
    const accept = { ok: true, value: { accepted: true } };
    const send = (requestId) => call('session/prompt', { request: {
      sessionId, requestId, mode: 'queue', content: [{ type: 'text', text: requestId }],
    } });
    await withControl(async (open, next) => {
      const live = (key) => open(key, 'session/follow', { request: { ...request, assistantStream: true } });
      live('live');
      open('plain', 'session/follow', { request });
      const original = await next('live');
      assert.deepEqual(original.assistantStream, { revision: 0 });
      assert.equal((await next('plain')).assistantStream, undefined);
      assert.deepEqual(await send('completed-stream'), accept);
      const liveState = { cursor: original.cursor, revision: 0, chunks: [] };

      async function receive(key, state, stopAt) {
        for (;;) {
          const frame = await next(key);
          if (frame.type === 'event') {
            assert.equal(frame.event.seq, ++state.cursor);
            if (frame.event.type === 'assistant/message') state.message = frame.event;
            if (stopAt === 'turn-end' && frame.event.type === 'turn/end') return frame.event;
            continue;
          }
          assert.equal(frame.type, 'assistant-stream');
          const value = frame.frame;
          assert.equal(value.revision, ++state.revision);
          if (value.type === 'start') {
            assert.equal(value.startedAfterSeq, state.cursor);
            assert.equal(typeof value.attemptId, 'string');
            state.id = value.attemptId;
            state.chunks = [];
            state.message = undefined;
            continue;
          }
          assert.equal(value.attemptId, state.id);
          assert.equal(value.index, state.chunks.length);
          if (value.type === 'chunk') {
            state.chunks.push(value.chunk);
            if (value.chunk.type === stopAt) return value;
            continue;
          }
          assert.equal(value.type, 'end');
          assert.ok(state.message, 'durable assistant message precedes its named end frame');
          assert.deepEqual(value.outcome, { kind: 'committed', eventType: 'assistant/message', seq: state.message.seq });
          if (stopAt === 'end') return value;
        }
      }

      const reasoning = { type: 'reasoning-delta', index: 0, text: 'Thinking before text.' };
      const first = { type: 'text-delta', index: 1, text: 'Stream alpha.' };
      const second = { type: 'text-delta', index: 1, text: ' 再见。' };
      assert.deepEqual((await receive('live', liveState, 'reasoning-delta')).chunk, reasoning);
      live('reconnect');
      const reconnect = await next('reconnect');
      const active = reconnect.assistantStream.activeAttempt;
      assert.equal(active.attemptId, liveState.id);
      assert.ok(active.startedAfterSeq <= reconnect.cursor);
      assert.equal(active.nextIndex, active.stream.length);
      assert.deepEqual(active.stream[0].chunk, reasoning);
      assert.equal(reconnect.records.some(({ event }) => event.type === 'assistant/message'), false);
      const reconnected = { cursor: reconnect.cursor, revision: reconnect.assistantStream.revision,
        id: active.attemptId, chunks: active.stream.map(({ chunk }) => chunk) };
      await receive('live', liveState, 'end');
      await receive('reconnect', reconnected, 'end');
      assert.deepEqual(liveState.chunks, [reasoning, first, second]);
      assert.deepEqual(reconnected.chunks, liveState.chunks);
      assert.deepEqual(reconnected.message, liveState.message);
      assert.equal(liveState.message.data.message.content.find(({ type }) => type === 'text').text, 'Stream alpha. 再见。');
      assert.equal((await receive('live', liveState, 'turn-end')).data.reason.kind, 'completed');

      let plainMessages = 0;
      for (;;) {
        const frame = await next('plain');
        assert.equal(frame.type, 'event');
        if (frame.event.type === 'assistant/message') plainMessages++;
        if (frame.event.type === 'turn/end') break;
      }
      assert.equal(plainMessages, 1);

      assert.deepEqual(await send('interrupted-stream'), accept);
      assert.deepEqual((await receive('live', liveState, 'text-delta')).chunk, first);
      assert.deepEqual(await call('session/cancel', { request: { sessionId } }), accept);
      await receive('live', liveState, 'end');
      assert.deepEqual(liveState.chunks, [reasoning, first]);
      assert.equal(liveState.message.data.interrupted, true);
      assert.equal(liveState.message.data.message.content.find(({ type }) => type === 'text').text, first.text);
      assert.equal((await receive('live', liveState, 'turn-end')).data.reason.kind, 'aborted');
      live('settled');
      const settled = await next('settled');
      assert.equal(settled.assistantStream.activeAttempt, undefined);
      assert.equal(settled.records.filter(({ event }) => event.type === 'assistant/message').length, 2);
    });
    break;
  }
  case 'session-nested-tool-history': {
    const address = { kind: 'session', sessionId: fixture.sessionId };
    await withControl(async (open, next) => {
      open('nested', 'session/follow', { request: { address, maxMessages: 20 } });
      const snapshot = await next('nested');
      assert.equal(snapshot.header.id, fixture.sessionId);
      const events = snapshot.records.map(({ event }) => event);
      const nested = events.filter(({ type }) => type === 'tool/ptc-dispatch-start' || type === 'tool/ptc-dispatch');
      assert.deepEqual(nested.map(({ type, data }) => [type, data.parentCallId, data.subCallId, data.isError]), [
        ['tool/ptc-dispatch-start', 'program', 'branch', undefined],
        ['tool/ptc-dispatch-start', 'branch', 'read-ok', undefined],
        ['tool/ptc-dispatch-start', 'program', 'read-missing', undefined],
        ['tool/ptc-dispatch', 'program', 'read-missing', true],
        ['tool/ptc-dispatch', 'branch', 'read-ok', false],
        ['tool/ptc-dispatch-start', 'branch', 'read-pending', undefined],
        ['tool/ptc-dispatch', 'program', 'branch', false],
      ]);
      assert.ok(nested.every(({ data, surfaceOp }) => data.rootCallId === 'program' && surfaceOp === undefined));
      assert.deepEqual(nested[4].data.content, [{ type: 'text', text: '文档内容' }]);
      assert.equal(events.filter(({ type }) => type === 'tool/result').length, 2);
    });
    break;
  }
  case 'session-live-tool-arguments':
  case 'session-settled-tool-arguments': {
    const request = { address: { kind: 'session', sessionId: fixture.sessionId }, assistantStream: true };
    const fragment = { type: 'tool-call-delta', index: 0, id: 'read-live', argumentsDelta: '{"file_path":"文' };
    await withControl(async (open, next) => {
      open('initial', 'session/follow', { request });
      const snapshot = await next('initial');
      if (fixture.phase === 'session-settled-tool-arguments') {
        assert.equal(snapshot.assistantStream.activeAttempt, undefined);
        const access = snapshot.records.map(({ event }) => event)
          .filter(({ type }) => type === 'assistant/message' || type === 'tool/call' || type === 'tool/result');
        const calls = access.flatMap(({ data }) => data.message?.content ?? [])
          .filter(({ type }) => type === 'tool-call');
        assert.deepEqual(calls.map(({ id, name, arguments: input }) => [id, name, input]), [
          ['read-live', 'read', '{"file_path":"文档.txt"}'],
        ]);
        assert.equal(access.filter(({ type }) => type === 'tool/result').length, 1);
        return;
      }
      const prefix = snapshot.assistantStream.activeAttempt?.stream ?? [];
      if (!prefix.some(({ chunk }) => chunk.argumentsDelta === fragment.argumentsDelta)) {
        for (;;) {
          const frame = await next('initial');
          if (frame.frame?.chunk?.argumentsDelta === fragment.argumentsDelta) break;
        }
      }
      open('reconnected', 'session/follow', { request });
      const reconnected = await next('reconnected');
      const stream = reconnected.assistantStream.activeAttempt.stream.map(({ chunk }) => chunk);
      assert.deepEqual(stream, [{ ...fragment, name: 'read', argumentsDelta: '' }, fragment]);
      assert.equal(reconnected.records.some(({ event }) =>
        ['assistant/message', 'tool/call', 'tool/result'].includes(event.type)), false);
    });
    break;
  }
  case 'session-approval': {
    const sessionId = fixture.sessionId;
    const accept = { ok: true, value: { accepted: true } };
    const startPrompt = (requestId) => call('session/prompt', { request: {
      sessionId, requestId, mode: 'queue', content: [{ type: 'text', text: requestId }],
    } });
    const answer = (clientId, eventId, value, authenticated = true) => call('$events/result', {
      clientId, eventId, outcome: { kind: 'result', value },
    }, authenticated);
    const nextApproval = async (next) => {
      for (;;) {
        const event = await next('remote');
        if (event.type === 'waterfall') return event;
      }
    };
    let firstClient;
    let firstApproval;
    await withControl(async (open, next) => {
      open('remote', '$events');
      firstClient = await next('remote');
      assert.equal(firstClient.type, 'ready');
      assert.deepEqual(await startPrompt('approval-first'), accept);
      firstApproval = await nextApproval(next);
      assert.equal(firstApproval.agentId, sessionId);
      assert.equal(firstApproval.event, 'approval/request');
      assert.deepEqual(firstApproval.request, { toolName: 'write', callId: 'call-first', reason: 'first approval fixture' });
    });
    await withControl(async (open, next) => {
      open('remote', '$events');
      const client = await next('remote');
      assert.equal(client.type, 'ready');
      assert.notEqual(client.clientId, firstClient.clientId);
      assert.deepEqual(await nextApproval(next), firstApproval);
      assert.ok([401, 403].includes(await answer(client.clientId, firstApproval.eventId, 'allowed-once', false)));
      assert.equal((await answer(client.clientId, firstApproval.eventId, 'rejected')).ok, true);
      assert.equal((await answer(client.clientId, firstApproval.eventId, 'allowed-once')).ok, true);

      assert.deepEqual(await startPrompt('approval-stopped'), accept);
      const secondApproval = await nextApproval(next);
      assert.equal(secondApproval.request.callId, 'call-stopped');
      assert.deepEqual(await call('session/cancel', { request: { sessionId } }), accept);
      for (;;) {
        const frame = await next('remote');
        if (frame.type !== 'cancel') continue;
        assert.equal(frame.eventId, secondApproval.eventId);
        break;
      }
      assert.equal((await answer(client.clientId, secondApproval.eventId, 'allowed-once')).ok, true);
    });
    break;
  }
  case 'session-queue': {
    const sessionId = fixture.sessionId;
    const readQueue = async () => {
      const read = await call('session/projections', { request: { sessionId } });
      assert.equal(read.ok, true, JSON.stringify(read));
      return read.value.values.inbox['next-turn'];
    };
    const [original, removable] = await readQueue();
    assert.equal(original.content[0].text, 'edit me');
    assert.equal(removable.content[0].text, 'remove me');
    const update = (itemId, action, selected = sessionId) => call('session/updateQueue', { request: { sessionId: selected, itemId, action } });
    const assertFailure = async (promise, code) => {
      const result = await promise;
      assert.equal(result.error?.code, code, JSON.stringify(result));
    };
    await assertFailure(update(original.id, { kind: 'remove' }, 'wrong-session'), 'gateway/arguments-invalid');
    await assertFailure(update(original.id, { kind: 'edit', content: [{ type: 'file' }] }), 'session/attachment-invalid');
    await assertFailure(update(original.id, { kind: 'edit', content: [{ type: 'text', text: ' ' }] }), 'gateway/bad-request');
    await assertFailure(update(original.id, { kind: 'steer' }), 'session/steer-unavailable');
    const accepted = { ok: true, value: { accepted: true } };
    const content = [{ type: 'text', text: 'edited ' }, { type: 'text', text: 'by original client' }];
    assert.deepEqual(await update(original.id, { kind: 'edit', content }), accepted);
    assert.deepEqual(await update(removable.id, { kind: 'remove' }), accepted);
    await assertFailure(update(removable.id, { kind: 'remove' }), 'session/queue-item-not-found');
    const [edited, ...rest] = await readQueue();
    assert.deepEqual(rest, []);
    assert.equal(edited.id, original.id);
    assert.deepEqual(edited.source, original.source);
    assert.equal(edited.source.rpcId, 'queue-edit-request');
    assert.deepEqual(edited.content, content);
    break;
  }
  case 'session-turn': {
    const sessionId = fixture.sessionId;
    const request = {
      sessionId, requestId: 'official-web-prompt', clientTimeZone: 'Asia/Shanghai', mode: 'queue',
      content: [{ type: 'text', text: 'Official ' }, { type: 'text', text: 'window test' }],
    };
    const accepted = { ok: true, value: { accepted: true } };
    const wrong = { request: { ...request, sessionId: 'another' } };
    assert.equal((await call('session/prompt', wrong)).error.code, 'gateway/arguments-invalid');
    assert.equal((await call('session/cancel', wrong)).error.code, 'gateway/arguments-invalid');
    assert.equal((await call('session/prompt', { request: { ...request, content: [{ type: 'image' }] } })).error.code,
      'session/attachment-invalid');
    assert.equal((await call('session/prompt', { request: { ...request, clientTimeZone: '+01:00' } })).error.code,
      'session/invalid-time-zone');
    assert.ok([401, 403].includes(await call('session/prompt', { request }, false)));
    assert.deepEqual(await Promise.all([call('session/prompt', { request }), call('session/prompt', { request })]),
      [accepted, accepted]);
    const listed = await call('session/list', { _request: {} });
    assert.equal(listed.ok, true, JSON.stringify(listed));
    const selected = listed.value.items.find((item) => item.sessionId === sessionId);
    assert.equal(selected?.agentAvailable, true, JSON.stringify(listed));
    assert.equal(selected.running, true);
    assert.deepEqual(await call('session/cancel', { request: { sessionId } }), accepted);
    break;
  }
  case 'session-turn-reopen': {
    const request = {
      sessionId: fixture.sessionId, requestId: 'official-web-prompt', mode: 'queue',
      content: [{ type: 'text', text: 'This retry cannot append another message' }],
    };
    assert.deepEqual(await call('session/prompt', { request }), { ok: true, value: { accepted: true } });
    break;
  }
  case 'permission': {
    await index();
    const catalog = await call('commands/list', { agentId: fixture.sessionId });
    assert.equal(catalog.value[0].definitionId, hostPlugin);
    const wrong = await call('commands/execute', { ...command, agentId: 'other' });
    assert.equal(wrong.error.code, 'gateway/arguments-invalid');
    const creation = await call('session/create', { request: { sessionId: 'node-should-not-create' } });
    assert.equal(creation.ok, false);
    const valid = await call('commands/execute', { ...command, agentId: fixture.sessionId });
    assert.equal(valid.value.result.kind, 'success');
    break;
  }
  case 'disable': {
    const bundles = await call('pluginManager/listBundles', {});
    assert.ok(bundles.value.some(({ name }) => name === '@deepseek-ai/dsh-web-app'));
    await setEnabled(false);
    await marketState(false);
    await setMarket(true);
    const wrong = await call('commands/execute', { ...command, agentId: 'other' });
    assert.equal(wrong.error.code, 'gateway/arguments-invalid');
    const invalidInstall = await call('pluginManager/installBundle', { spec: ' ' });
    assert.equal(invalidInstall.value.application, 'failed');
    assert.equal(invalidInstall.value.error.code, 'invalid-spec');
    break;
  }
  case 'reenable': {
    await pluginState(false);
    const catalog = await call('commands/list', { agentId: fixture.sessionId });
    assert.ok(catalog.value.every(({ definitionId }) => definitionId !== hostPlugin));
    const disabled = await call('commands/execute', { ...command, agentId: fixture.sessionId });
    assert.equal(disabled.error.code, 'gateway/invocation-unavailable');
    await marketState(true);
    await setMarket(false);
    await setEnabled(true);
    break;
  }
  case 'verify-enabled':
    await pluginState(true);
    await marketState(false);
    break;
  default:
    throw new Error('unknown Host integration fixture');
}
