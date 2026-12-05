import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import { inspectDesktopArchive } from '../../../tools/dsh/desktop-asar.mjs';

const adapter = readFileSync(new URL('./question-drafts.js', import.meta.url), 'utf8');
const official = process.env.DSHR_DESKTOP_DSH;
const chrome = process.env.DSHR_TEST_CHROME;
const browserFixture = process.env.DSHR_TEST_BROWSER_FIXTURE;
const original = official && inspectDesktopArchive(join(dirname(official), 'resources', 'app.asar'), archive => {
  const assets = 'dsh/node_modules/@deepseek-ai/dsh-web-frontend/dist/assets';
  const entry = archive.list(assets).find(file => /^index-.+\.js$/.test(file));
  const bundle = archive.readText(`${assets}/${entry}`);
  const read = bundle.indexOf('localStorage.getItem(');
  assert.ok(read >= 0, 'locked web client has a storage hydrator');
  const start = bundle.lastIndexOf('function ', read);
  const end = bundle.indexOf('function ', read);
  const body = bundle.slice(start, end);
  assert.match(body, /localStorage\.setItem\(/);
  assert.match(body, /^function \w+\(/);
  return `(${body})`;
});

function windowRealm(origin, sessionId, entries = {}, documentOrigin = origin, preload = {}) {
  const frames = [];
  const ctx = createContext({ console, location: { origin: documentOrigin },
    ipc: { postMessage: body => frames.push(JSON.parse(body)) } });
  runInContext(`
    class Storage {
      values = new Map();
      getItem(key) { return this.values.get(key) ?? null; }
      setItem(key, value) { this.values.set(key, String(value)); }
      removeItem(key) { this.values.delete(key); }
    }
    globalThis.window = globalThis.top = globalThis;
    globalThis.localStorage = new Storage();
    globalThis.sessionStorage = new Storage();
    for(const [key, value] of Object.entries(${JSON.stringify(preload)})) {
      localStorage.setItem(key, JSON.stringify(value));
    }
  `, ctx);
  runInContext(`${adapter}(${JSON.stringify({ origin, sessionId, entries })});`, ctx);
  if (original) runInContext(`
    globalThis.store = {
      state: { progressByRequest: {} },
      setState(value) { this.state = value; },
      subscribe(listener) { this.notify = listener; }
    };
    globalThis.bindOfficialStore = key => ${original}(store, key);
  `, ctx);
  return { frames, run: text => runInContext(text, ctx) };
}

test('the installed client hydrates and saves its original draft format across distinct origins', {
  skip: !official && 'set DSHR_DESKTOP_DSH to the locked Desktop executable',
}, () => {
  const key = 'dsh.user-questions.drafts.v1.selected';
  const state = { progressByRequest: {
    'question:selected:timed:ptc:1': { index: 0,
      drafts: [{ selected: ['Rust'], custom: '草稿  ', skipped: false }], wait: 'editing' },
  } };
  const first = windowRealm('http://127.0.0.1:34151', 'selected');
  first.run(`bindOfficialStore(${JSON.stringify(key)})`);
  first.run(`store.notify(${JSON.stringify(state)})`);
  assert.deepEqual(first.frames, [{ kind: 'question-draft', key, value: state }]);

  const second = windowRealm('http://127.0.0.1:34152', 'selected', { [key]: first.frames[0].value });
  second.run(`bindOfficialStore(${JSON.stringify(key)})`);
  assert.deepEqual(JSON.parse(second.run('JSON.stringify(store.state)')), state);
  second.run(`localStorage.removeItem(${JSON.stringify(key)})`);
  assert.equal(second.run(`localStorage.getItem(${JSON.stringify(key)})`), null);
  assert.deepEqual(second.frames, [{ kind: 'question-draft', key, value: null }]);
});

test('the injected adapter leaves unrelated storage, session scopes and origins alone', () => {
  const origin = 'http://127.0.0.1:34153';
  const key = 'dsh.user-questions.drafts.v1';
  const state = { progressByRequest: {
    'question:other:timed': { index: 0, drafts: [{ selected: [], custom: 'other', skipped: false }] },
  } };
  const local = windowRealm(origin, 'selected', { [key]: state }, origin, { [key]: { current: true } });
  assert.equal(local.run(`localStorage.getItem(${JSON.stringify(key)})`), '{"current":true}');
  local.run(`
    sessionStorage.setItem('${key}', '{}');
    localStorage.setItem('${key}.other', '{}');
    localStorage.setItem('dsh.sidebar-layout', '{}');
    localStorage.setItem('${key}', ${JSON.stringify(JSON.stringify(state))});
  `);
  assert.deepEqual(local.frames, [{ kind: 'question-draft', key, value: { progressByRequest: {} } }]);
  const foreign = windowRealm(origin, 'selected', { [key]: state }, 'http://127.0.0.1:34154');
  assert.equal(foreign.run(`localStorage.getItem('${key}')`), null);
  foreign.run(`localStorage.setItem('${key}', '{}')`);
  assert.deepEqual(foreign.frames, []);
});

async function sampleBrowser(entries, exercise) {
  const profile = mkdtempSync(join(browserFixture, 'question-browser-'));
  const server = createServer((req, res) => {
    const origin = `http://127.0.0.1:${server.address().port}`;
    const init = JSON.stringify({ origin, sessionId: 'selected', entries }).replaceAll('<', '\\u003c');
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(`<!doctype html><output id="proof"></output><script>
      const proof = document.getElementById('proof');
      const key = 'dsh.user-questions.drafts.v1.selected';
      const prior = localStorage.getItem(key);
      const frames = [];
      window.ipc = { postMessage: body => frames.push(JSON.parse(body)) };
      ${adapter}(${init});
      const store = { state: { progressByRequest: {} },
        setState(value) { this.state = value; },
        subscribe(listener) { this.save = listener; } };
      ${original}(store, key);
      ${exercise}
      proof.textContent = JSON.stringify({ origin: location.origin, prior, state: store.state, frames });
    </script>`);
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = `http://127.0.0.1:${server.address().port}/`;
  const child = spawn(chrome, ['--headless', '--disable-background-networking', '--no-first-run',
    '--no-default-browser-check', `--user-data-dir=${profile}`, '--dump-dom', url],
  { windowsHide: true, signal: AbortSignal.timeout(20_000) });
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  let stdout = '', stderr = '';
  child.stdout.on('data', chunk => stdout += chunk);
  child.stderr.on('data', chunk => stderr += chunk);
  try {
    const [code] = await once(child, 'close');
    assert.equal(code, 0, stderr.slice(-1000));
    const record = /<output id="proof">([^<]+)<\/output>/.exec(stdout);
    assert.ok(record, stdout.slice(-800) || stderr.slice(-800));
    return JSON.parse(record[1]);
  } finally {
    server.close();
  }
}

test('the original store persists through the bridge in two fresh Chromium profiles', {
  skip: !(official && chrome && browserFixture) && 'set the official Desktop, Chromium, and isolated test directory',
}, async () => {
  const key = 'dsh.user-questions.drafts.v1.selected';
  const state = { progressByRequest: {
    'question:selected:timed': { index: 0, drafts: [{ selected: ['Rust'], custom: '草稿  ', skipped: false }] },
  } };
  const first = await sampleBrowser({}, `store.save(${JSON.stringify(state)});`);
  assert.equal(first.prior, null);
  assert.deepEqual(first.frames, [{ kind: 'question-draft', key, value: state }]);
  const second = await sampleBrowser({ [key]: first.frames[0].value }, '');
  assert.notEqual(first.origin, second.origin);
  assert.equal(second.prior, null);
  assert.deepEqual(second.state, state);
  assert.deepEqual(second.frames, []);
});
