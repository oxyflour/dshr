import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, readFile, readdir, unlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { constants, zstdCompressSync } from 'node:zlib';

const [install, logExe, cliExe, workerId, workerMode, writerExe] = process.argv.slice(2);
assert.ok(install && logExe && cliExe, 'pass DSH installation, dshr-session-log and dshr');
const require = createRequire(resolve(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
for (const name of ['dsh-session-format-v0-to-v1', 'dsh-session-format-v2-to-v3', 'dsh-session-persistence-jsonl']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ releasedV2SessionFormatCodec, releasedV3SessionFormatCodec }, { Context }, { default: SessionStore, SessionId }, persistence]
  = await Promise.all([load('dsh-session-format-v2-to-v3'), load('cordis'), load('dsh-session'),
    load('dsh-session-persistence-jsonl')]);

if (logExe === '--migrate-official' || logExe === '--read-official') {
  const reading = logExe === '--read-official';
  const stored = await official(cliExe, workerMode, workerId, reading ? 'read' : 'write');
  const response = reading ? historyShape(stored) : { events: stored.events.length };
  process.stdout.write(JSON.stringify(response) + '\n', () => process.exit(0));
  await new Promise(() => {});
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-v3-interop-'));
const workspace = join(scratch, '旧会话 workspace');
await mkdir(workspace);
const time = 1795924800000;
const encode = (string) => string.split('').map((unit) => /[a-zA-Z0-9_.-]/.test(unit) ? unit
  : `~${unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`).join('');
const project = (cwd) => `--${encode(cwd.replace(/[\\/:]+/g, '-').replace(/^-+/, '')).slice(0, 251)}--`;
const header = (id, extra = {}) => ({ version: 3, id, createdAt: time, isSeeded: false,
  delegationDepth: 0, cwd: workspace, ...extra });
const user = (id, text, source = { kind: 'user' }) => ({
  role: 'user', id, source, content: [{ type: 'text', text }],
});
const script = fileURLToPath(new URL('../m0.2/scripted-model.json', import.meta.url));

function conversation() {
  const events = [];
  const add = (type, data, extra = {}) => events.push({ type, seq: events.length, time: time + events.length, data, ...extra }) - 1;
  const surfaceOp = 'append';
  const coordinates = { turn: 1, step: 1 };
  const tool = { id: 'call-v3', name: 'count_chars', arguments: '{"text":"旧记录"}' };
  const toolBlock = { type: 'tool-call', ...tool };
  add('user/message', user('old-human', '旧会话 😀'), { surfaceOp });
  add('turn/start', { turn: 1 });
  add('step/start', coordinates);
  add('assistant/message', {
    ...coordinates,
    message: { id: 'old-model', role: 'assistant', source: { kind: 'model', provider: 'scripted', model: 'fixture' },
      content: [toolBlock] },
    stream: [
      { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'tool-call' } },
      { type: 'tool-call-chunks', index: 0, time0: time, dt: [], id: tool.id, name: tool.name, args: [tool.arguments] },
      { type: 'chunk', time, chunk: { type: 'block-end', index: 0, block: toolBlock } },
      { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'tool-calls' } } },
    ],
  }, { surfaceOp });
  const call = add('tool/call', { ...coordinates, callId: tool.id, name: tool.name, arguments: tool.arguments });
  add('tool/result', {
    ...coordinates,
    message: { id: 'old-tool-result', role: 'user', source: { kind: 'tool', callId: tool.id },
      content: [{ type: 'tool-result', toolCallId: tool.id, content: [{ type: 'text', text: '3' }],
        isError: false, resultExtension: { seq: 0 } }], messageExtension: 'preserved' },
  }, { surfaceOp, sourceEventSeqs: [call] });
  add('step/end', coordinates);
  const next = user('second-human', '中断后继续');
  add('agent/inbox/spliced', { target: 'next-turn', start: 0, inserted: [next] });
  add('turn/start', { turn: 2 });
  const promptSeq = add('user/message', next, { surfaceOp });
  add('user/message', user('old-plugin', '第三方上下文', { kind: 'plugin', plugin: 'fixture-source' }),
    { surfaceOp, sourceEventSeqs: [promptSeq - 2, promptSeq - 1, promptSeq] });
  add('fixture/debug', { coordinate: promptSeq, preserved: true }, { ignorable: true, sourceEventSeqs: [promptSeq] });
  add('turn/end', { turn: 2, reason: { kind: 'completed' } });
  add('session/title', { title: '实际迁移结果', messageSeqs: [promptSeq], source: { kind: 'fallback' } });
  return events;
}

function conversationV2() {
  const events = [];
  const add = (type, data, extra = {}) => events.push({ type, seq: events.length, time: time + events.length, data, ...extra }) - 1;
  const surfaceOp = 'append';
  const legacy = conversation();
  const config = { provider: 'scripted', model: 'fixture' };
  add('agent-preset/selected', { agentPreset: 'code' });
  add('turn/start', { turn: 1 });
  add('step/start', { turn: 1, step: 1 });
  const human = add('user/message', user('v2-human', '之前的请求 😀'), { surfaceOp });
  add('request/header', { reason: 'initial', header: { config, system: '初始提示 😀', tools: [], adapterDefaults: {} } });
  add('assistant/message', legacy.find(({ type }) => type === 'assistant/message').data, { surfaceOp });
  const callData = legacy.find(({ type }) => type === 'tool/call').data;
  const call = add('tool/call', callData);
  const dispatch = { rootCallId: callData.callId, parentCallId: callData.callId,
    subCallId: 'subcall-v2', name: 'fixture', arguments: { seq: 2, preset: 'code' } };
  add('tool/code-dispatch-start', dispatch);
  add('tool/code-dispatch', { ...dispatch, isError: false, content: [] });
  const tool = legacy.find(({ type }) => type === 'tool/result').data;
  const result = { type: 'tool-result', toolCallId: callData.callId, content: [{ type: 'text', text: '3' }], isError: false };
  add('tool/result', { ...tool, message: { role: 'user', id: 'v2-tool', source: tool.message.source, content: [result] } },
    { surfaceOp, sourceEventSeqs: [call] });
  const origin = { kind: 'plugin', plugin: 'tools-code-mode' };
  const stale = add('user/message', user('v2-plugin', '旧执行上下文', origin), { surfaceOp });
  add('user/message', user('v2-plugin-replacement', '最新执行上下文', origin), {
    surfaceOp: { op: 'replace', start: stale, end: stale }, sourceEventSeqs: [stale],
  });
  add('step/end', { turn: 1, step: 1 });
  add('step/start', { turn: 1, step: 2 });
  add('request/header', { reason: 'change', header: { config, system: '第二个提示' } });
  add('request/header', { reason: 'change', header: { config, system: '第二个提示' } });
  add('request/header', { reason: 'change', header: { config } });
  add('step/end', { turn: 1, step: 2 });
  add('turn/end', { turn: 1, reason: { kind: 'completed' } });
  add('session/title', { title: 'v2 迁移样本', messageSeqs: [human], source: { kind: 'fallback' } });
  return events;
}

function conversationV1() {
  const rows = [];
  let seq = 0;
  const coordinates = { turn: 1, step: 1 };
  const add = (type, data, extra = {}) => {
    rows.push({ type, seq, time: time + seq, data, ...extra });
    return seq++;
  };
  const chunk = (value) => add('assistant/chunk', { ...coordinates, chunk: value });
  const packed = (type, index, gaps, fields) => {
    const start = seq;
    rows.push({ type, seq0: seq, time0: time + seq,
      data: { ...coordinates, index, dt: gaps, ...fields } });
    seq += gaps.length + 1;
    return [start, seq - 1];
  };
  add('turn/start', { turn: 1 });
  add('step/start', coordinates);
  const human = add('user/message', user('v1-human', '请继续工具调用'), { surfaceOp: 'append' });
  add('request/header', { reason: 'initial',
    header: { config: { provider: 'scripted', model: 'fixture' }, system: '历史系统提示' } });

  chunk({ type: 'block-start', index: 0, blockType: 'text' });
  packed('text-chunks', 0, [2], { texts: ['前缀', '测试'] });
  const failure = { code: 'TIMEOUT', message: 'fixture timeout' };
  chunk({ type: 'finish', reason: { kind: 'error', failure } });
  add('feedback/record', { text: '失败尝试之后' });
  add('llm/retry', { ...coordinates, provider: 'scripted', retryId: 'retry-v1',
    policyKey: 'fixture', mode: 'normal', retry: 1, maxRetries: 1, delayMs: 5, failure });
  add('llm/retry-started', { ...coordinates, retryId: 'retry-v1', retry: 1 });

  const text = { type: 'text', text: '理🙂解' };
  const usage = { inputTokens: 7, outputTokens: 3 };
  const replayState = { response: { transcript: 'fixture' }, blocks: [{ match: 'text' }, null] };
  const tool = { type: 'tool-call', id: 'tool-v1', name: 'count_chars', arguments: '{"text":"测量"}' };
  const sources = [];
  sources.push(chunk({ type: 'block-start', index: 0, blockType: 'text' }));
  sources.push(packed('text-chunks', 0, [-1], { texts: ['理', '🙂'] }));
  add('feedback/record', { text: '两块分片之间' });
  sources.push(chunk({ type: 'text-delta', index: 0, text: '解' }));
  sources.push(chunk({ type: 'block-end', index: 0, block: text }));
  sources.push(chunk({ type: 'block-start', index: 1, blockType: 'tool-call' }));
  sources.push(packed('tool-call-chunks', 1, [4], { id: tool.id, name: tool.name, args: ['{"text":', '"测量"}'] }));
  sources.push(chunk({ type: 'block-end', index: 1, block: tool }));
  sources.push(chunk({ type: 'usage', usage }));
  sources.push(chunk({ type: 'finish', reason: { kind: 'tool-calls' }, replayState }));
  add('assistant/message', { ...coordinates, usage, message: {
    id: 'v1-assistant', role: 'assistant', source: { kind: 'model', provider: 'scripted', model: 'fixture', replayState },
    content: [text, tool],
  } }, { surfaceOp: 'append', sourceEventSeqs: sources });
  const call = add('tool/call', { ...coordinates, callId: tool.id, name: tool.name, arguments: tool.arguments });
  add('tool/result', { ...coordinates, message: { id: 'v1-result', role: 'user', source: { kind: 'tool', callId: tool.id },
    content: [{ type: 'tool-result', toolCallId: tool.id, content: [{ type: 'text', text: '2' }] }],
  } }, { surfaceOp: 'append', sourceEventSeqs: [call] });
  add('step/end', coordinates);
  add('turn/end', { turn: 1, reason: { kind: 'completed' } });
  add('session/title', { title: 'v1 迁移样本', messageSeqs: [human], source: { kind: 'fallback' } });
  return rows;
}

function terminalV1(interrupted) {
  const coordinates = { turn: 1, step: 1 };
  const usage = { inputTokens: 8, outputTokens: 2 };
  const replayState = { response: { provider: 'fixture' }, blocks: ['whitespace', 'text', 'tool'] };
  const chunks = [
    { type: 'text-delta', index: 0, text: '\uFEFF' },
    { type: 'text-delta', index: 1, text: '保留前缀' },
    { type: 'tool-call-delta', index: 2, id: 'partial-call', name: 'count_chars', argumentsDelta: '{' },
    { type: 'usage', usage },
    { type: 'finish', replayState, reason: interrupted
      ? { kind: 'aborted', failure: { message: 'cancelled', code: 'ABORTED' } }
      : { kind: 'max-tokens' } },
  ].map((chunk) => ({ type: 'assistant/chunk', data: { ...coordinates, chunk } }));
  const content = [
    ...interrupted ? [] : [{ type: 'text', text: '\uFEFF' }],
    { type: 'text', text: '保留前缀' },
  ];
  const message = { id: 'terminal-v1-assistant', role: 'assistant', content, source: {
    kind: 'model', provider: 'scripted', model: 'fixture',
    replayState: interrupted ? replayState : { ...replayState, blocks: replayState.blocks.slice(0, 2) },
  } };
  return [
    { type: 'turn/start', data: { turn: 1 } },
    { type: 'step/start', data: coordinates },
    { type: 'user/message', data: user('terminal-v1-user', '旧消息'), surfaceOp: 'append' },
    ...chunks,
    { type: 'assistant/message', data: { ...coordinates, message, usage, ...(interrupted ? { interrupted: true } : {}) },
      surfaceOp: 'append', sourceEventSeqs: [[3, 3 + chunks.length - 1]] },
    { type: 'step/end', data: coordinates },
    { type: 'turn/end', data: { turn: 1, reason: interrupted
      ? { kind: 'aborted', reason: { kind: 'user' } } : { kind: 'max-tokens' } } },
  ].map((event, seq) => ({ ...event, seq, time: time + seq }));
}

function conversationV0(session) {
  const source = conversationV1();
  const retrySeq = source.find(({ type }) => type === 'llm/retry').seq;
  const originalResult = source.find(({ type }) => type === 'tool/result').seq;
  const rows = source.map((row) => {
    const data = row.data;
    switch (row.type) {
      case 'turn/start': return { ...row, data: { ...data, trigger: { kind: 'user' } } };
      case 'turn/end': return { ...row, data: { ...data, reason: { kind: 'disposed' } } };
      case 'user/message': return { ...row, data: { content: data.content, source: data.source } };
      case 'request/header':
        return { ...row, data: { ...data, header: { ...data.header, messagePrefix: [{ oldField: true }] } } };
      case 'llm/retry': {
        const { retryId, ...legacy } = data;
        return { ...row, data: legacy };
      }
      case 'llm/retry-started':
        return { ...row, data: { ...data, retryId: `legacy-retry:${session}:${retrySeq}` } };
      case 'assistant/message': {
        const { message, ...evidence } = data;
        const { kind, ...provenance } = message.source;
        return { ...row, data: { ...evidence, content: message.content, provenance } };
      }
      case 'tool/result': {
        const { message, ...coordinates } = data;
        return { ...row, data: { ...coordinates, callId: message.source.callId,
          content: message.content[0].content, isError: false } };
      }
      default: return row;
    }
  });
  const add = (type, data, extra = {}) => {
    const seq = rows.at(-1).seq + 1;
    rows.push({ type, seq, time: time + seq, data, ...extra });
    return seq;
  };
  add('turn/start', { turn: 2, trigger: { kind: 'user' } });
  const coordinates = { turn: 2, step: 1 };
  add('step/start', coordinates);
  const shadow = add('steering/message', { turn: 2,
    content: [{ type: 'text', text: '接着处理' }], source: { kind: 'user' } }, { surfaceOp: 'append' });
  add('steering/message', { turn: 2, message: user('wrapped-steering', '保持原有 ID') }, { surfaceOp: 'append' });
  add('tool/result', { turn: 1, step: 1, callId: 'tool-v1', content: [{ type: 'text', text: '修订结果' }], isError: false },
    { surfaceOp: { op: 'replace', start: originalResult, end: originalResult }, sourceEventSeqs: [originalResult] });
  add('step/end', coordinates);
  add('turn/end', { turn: 2, reason: { kind: 'error', step: 1, message: '旧错误文本' } });
  add('turn/start', { turn: 3 });
  add('turn/end', { turn: 3, reason: { kind: 'error', step: 0, failure: { code: 'TIMEOUT', message: '旧结构化错误', status: 504 } } });
  add('turn/start', { turn: 4 });
  add('turn/end', { turn: 4, reason: { kind: 'aborted' } });
  add('compact/start', { turn: null });
  const range = { shadowedRange: { start: shadow, end: shadow }, shadowedSeqs: [shadow], shadowedTokenCount: 8 };
  add('compact/prune', range);
  const summary = [{ type: 'text', text: '历史压缩内容' }];
  add('compact/summary', { ...range, summary, provider: 'scripted', model: 'fixture' });
  add('user/message', { content: summary, source: { kind: 'plugin', plugin: 'compact' } },
    { surfaceOp: { op: 'replace', start: shadow, end: shadow }, sourceEventSeqs: [shadow] });
  add('compact/end', { turn: null });
  add('session-log-deepseek/delivery-accepted', { sessionId: session, throughSeq: shadow });
  return rows;
}

function frame(bytes) {
  return zstdCompressSync(bytes, { params: { [constants.ZSTD_c_checksumFlag]: 1 } });
}

async function writeFixture(root, metadata, events, mode, cut = 0) {
  const directory = join(root, project(metadata.cwd), encode(metadata.id));
  await mkdir(directory, { recursive: true });
  const codec = metadata.version === 2 ? releasedV2SessionFormatCodec : releasedV3SessionFormatCodec;
  const rows = events.map((event) => JSON.stringify(metadata.version <= 1 ? event : codec.encodeEvent(event)) + '\n');
  const { isSeeded, ...fields } = metadata;
  const physical = metadata.version <= 1
    ? { type: 'session', ...fields, ...(isSeeded ? { seedLength: cut } : {}) }
    : codec.encodeHeader(metadata, cut);
  const first = Buffer.from(JSON.stringify(physical) + '\n');
  const body = Buffer.from(rows.join(''));
  const generation = metadata.version === 0 ? 'session' : `session.v${metadata.version}`;
  const artifact = join(directory, `${generation}.jsonl${mode === 'zstd' ? '.zstd' : ''}`);
  const bytes = mode === 'zstd' ? Buffer.concat([frame(first), ...(rows.length ? [frame(body)] : [])])
    : Buffer.concat([first, body]);
  await writeFile(artifact, bytes);
  return { artifact, bytes };
}

function invoke(exe, args, status = 0) {
  const result = spawnSync(resolve(exe), args, { encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  if (status === 0) assert.equal(result.status, status, result.stderr || result.stdout);
  else assert.notEqual(result.status, 0, result.stdout);
  return status === 0 ? result.stdout.trim().split('\n').map(JSON.parse) : result.stderr;
}

async function withOfficial(root, mode, use) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root, compression: mode });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

async function official(root, mode, id, accessMode) {
  return withOfficial(root, mode, async (store) => {
    const handle = await store.open(SessionId(id), accessMode);
    try {
      return { header: handle.header, events: (await handle.read()).events, cut: handle.inheritedEventCount };
    } finally {
      await handle.close();
    }
  });
}

function historyShape(stored) {
  return { header: { type: 'session', ...stored.header }, events: stored.events, tail: 'complete' };
}

function fixtureEvents(version, id) {
  if (version === 0) return conversationV0(id);
  if (version === 1) return conversationV1();
  if (version === 2) return conversationV2();
  return conversation();
}

function location(root, id) {
  return ['--data-dir', root, '--workspace', workspace, '--session', id];
}

function runArgs(where) {
  return ['run', ...where, '--script', script, '--allow-tool', 'count_chars', '--json', '--', '从历史续跑'];
}

async function withLease(args, use) {
  const probe = spawn(resolve(writerExe), args, { stdio: ['pipe', 'pipe', 'inherit'] });
  const exit = once(probe, 'close');
  const lines = createInterface({ input: probe.stdout });
  try {
    const [marker] = await Promise.race([once(lines, 'line'), exit]);
    assert.equal(marker, 'locked');
    return await use();
  } finally {
    lines.close();
    probe.stdin.end();
    assert.equal((await exit)[0], 0);
  }
}

async function confirmAutomaticOpen(torn) {
  assert.ok(writerExe, 'pass the session-writer-probe executable for automatic tests');
  const cases = [];
  for (const mode of ['none', 'zstd']) {
    for (const sourceVersion of [0, 1, 2, 3]) {
      const id = `自动续跑-${sourceVersion}😀`;
      const nativeRoot = join(scratch, `auto-${mode}-${sourceVersion}`);
      const upstreamRoot = join(scratch, `original-auto-${mode}-${sourceVersion}`);
      const events = fixtureEvents(sourceVersion, id);
      const meta = header(id, { version: sourceVersion });
      let original;
      for (const root of [upstreamRoot, nativeRoot]) {
        original = await writeFixture(root, meta, events, mode);
        if (torn) {
          original.bytes = mode === 'zstd' ? original.bytes.subarray(0, -2)
            : Buffer.concat([original.bytes, Buffer.from('{"type":"user/message"')]);
          await writeFile(original.artifact, original.bytes);
        }
      }
      let nativeChild;
      for (const root of [upstreamRoot, nativeRoot]) {
        nativeChild = await writeFixture(root, header('direct-child', { origin: 'subagent', delegationDepth: 1, parentSession: id }), [{
          type: 'subagent/descriptor', seq: 0, time, data: { version: 1, provider: 'fixture', label: '历史子会话' },
        }], mode);
      }
      if (sourceVersion === 3) {
        const suffix = mode === 'none' ? '.jsonl' : '.jsonl.zstd';
        await mkdir(join(nativeRoot, '--other-project--', 'not-a-session', 'session.v4' + suffix), { recursive: true });
      }
      const directory = dirname(original.artifact);
      const entries = (await readdir(nativeRoot, { recursive: true })).sort();
      const current = join(directory, mode === 'none' ? 'session.v4.jsonl' : 'session.v4.jsonl.zstd');
      const expected = historyShape(await official(upstreamRoot, mode, id, 'read'));
      const where = location(nativeRoot, id);
      const readArgs = ['history', ...where];
      assert.deepEqual(invoke(cliExe, readArgs)[0], expected);
      assert.deepEqual((await readdir(nativeRoot, { recursive: true })).sort(), entries);
      assert.deepEqual(await readFile(original.artifact), original.bytes);

      await withLease(['hold-lease', directory], async () => {
        assert.deepEqual(invoke(cliExe, readArgs)[0], expected);
        assert.match(invoke(cliExe, runArgs(where), 1), /session already has a writer/);
        await assert.rejects(access(current), { code: 'ENOENT' });
      });

      if (sourceVersion === 3) {
        const raceRoot = join(scratch, `race-${mode}`);
        const raceId = 'writer-handoff';
        const race = await writeFixture(raceRoot, header(raceId), events, mode);
        const raceCurrent = race.artifact.replace('.v3.', '.v4.');
        const raceWhere = location(raceRoot, raceId);
        const raceHistory = invoke(cliExe, ['history', ...raceWhere])[0];
        await withLease(['hold-session', raceRoot, workspace, raceId], async () => {
          await access(raceCurrent);
          assert.deepEqual(invoke(cliExe, ['history', ...raceWhere])[0], raceHistory);
          assert.match(invoke(cliExe, runArgs(raceWhere), 1), /session already has a writer/);
          await withOfficial(raceRoot, mode, async (store) => {
            await assert.rejects(store.open(SessionId(raceId), 'write'), { name: 'SessionAlreadyOwnedError' });
          });
        });
        await withOfficial(raceRoot, mode, async (store) => {
          const holder = await store.open(SessionId(raceId), 'write');
          try {
            assert.match(invoke(cliExe, runArgs(raceWhere), 1), /session already has a writer/);
            assert.deepEqual(invoke(cliExe, ['history', ...raceWhere])[0], raceHistory);
          } finally {
            await holder.close();
          }
        });
      }
      const resume = await withLease(['hold-lease', dirname(nativeChild.artifact)], () => invoke(cliExe, runArgs(where)));
      const closed = resume.at(-1).event;
      const lastTurn = expected.events.filter(({ type }) => type === 'turn/start').at(-1)?.data.turn ?? 0;
      assert.equal(closed.data.turn, lastTurn + 1);
      assert.equal(closed.data.reason.kind, 'completed');
      await access(current);
      assert.deepEqual(await readFile(original.artifact), original.bytes);
      const after = historyShape(await official(nativeRoot, mode, id, 'read'));
      assert.deepEqual(after, invoke(cliExe, readArgs)[0]);
      assert.deepEqual(after.events.slice(0, expected.events.length), expected.events);
      assert.equal(after.events.at(-1).seq, after.events.length - 1);
      cases.push({ mode, sourceVersion, restoredEvents: expected.events.length, afterResumeEvents: after.events.length,
        continuedTurn: closed.data.turn, historicalReadWithoutPublication: true, lockedReadSucceeds: true,
        lockedWriteRejected: true, stableChildMayHoldWriteLease: true,
        publishedWriteHandleFencesOriginal: sourceVersion === 3 ? true : undefined,
        originalWriteHandleFencesRust: sourceVersion === 3 ? true : undefined });
    }
  }

  const root = join(scratch, 'auto-selection');
  const id = 'selection';
  const { artifact, bytes } = await writeFixture(root, header(id), conversation(), 'none');
  const where = location(root, id);
  const current = join(dirname(artifact), 'session.v4.jsonl');
  const future = join(dirname(artifact), 'session.v5.jsonl');
  await writeFile(future, 'future generation fixture');
  assert.match(invoke(cliExe, ['history', ...where], 1), /format v5 requires a newer reader/);
  assert.match(invoke(cliExe, runArgs(where), 1), /format v5 requires a newer reader/);
  await assert.rejects(access(current), { code: 'ENOENT' });
  const previousCurrent = JSON.stringify({ type: 'session', ...header(id, { version: 4 }) }) + '\n';
  await writeFile(current, previousCurrent);
  assert.match(invoke(cliExe, ['history', ...where], 1), /format v5 requires a newer reader/);
  assert.match(invoke(cliExe, runArgs(where), 1), /format v5 requires a newer reader/);
  assert.equal(await readFile(current, 'utf8'), previousCurrent);
  assert.deepEqual(await readFile(artifact), bytes);

  const brokenId = 'broken-current';
  const broken = await writeFixture(root, header(brokenId), conversation(), 'none');
  const brokenWhere = location(root, brokenId);
  const regular = join(dirname(broken.artifact), 'session.v4.jsonl');
  await writeFile(regular, 'corrupt newer artifact\n');
  assert.match(invoke(cliExe, ['history', ...brokenWhere], 1), /invalid session header JSON/);
  assert.match(invoke(cliExe, runArgs(brokenWhere), 1), /invalid session header JSON/);
  assert.equal(await readFile(regular, 'utf8'), 'corrupt newer artifact\n');
  await writeFile(regular + '.zstd', 'ambiguous highest generation fixture');
  assert.match(invoke(cliExe, ['history', ...brokenWhere], 1), /mixed encodings/);
  assert.match(invoke(cliExe, runArgs(brokenWhere), 1), /mixed encodings/);
  await unlink(regular + '.zstd');
  assert.deepEqual(await readFile(broken.artifact), broken.bytes);

  const wrong = await writeFixture(root, header('wrong-id'), conversation(), 'none');
  const mismatch = await writeFixture(root, header('requested-id'), conversation(), 'none');
  await writeFile(mismatch.artifact, wrong.bytes);
  const mismatchWhere = location(root, 'requested-id');
  assert.match(invoke(cliExe, ['history', ...mismatchWhere], 1), /session id or workspace does not match/);
  assert.match(invoke(cliExe, runArgs(mismatchWhere), 1), /session id or workspace does not match/);
  await assert.rejects(access(mismatch.artifact.replace('.v3.', '.v4.')), { code: 'ENOENT' });

  const titleRoot = join(scratch, 'auto-title');
  const titleId = 'legacy-title';
  const titleSource = await writeFixture(titleRoot, header(titleId), conversation(), 'zstd');
  const titleTarget = titleSource.artifact.replace('.v3.', '.v4.');
  const titleArgs = ['title', ...location(titleRoot, titleId), '--dsh-install', install];
  assert.equal(invoke(cliExe, titleArgs)[0].title, '实际迁移结果');
  await assert.rejects(access(titleTarget), { code: 'ENOENT' });
  assert.equal(invoke(cliExe, [...titleArgs, '--rename', '升级时改名'])[0].title, '升级时改名');
  await access(titleTarget);
  const titled = await official(titleRoot, 'zstd', titleId, 'read');
  assert.equal(titled.events.at(-1).type, 'session/title');
  assert.equal(titled.events.at(-1).data.title, '升级时改名');
  assert.deepEqual(await readFile(titleSource.artifact), titleSource.bytes);
  return { cases, generationRefusals: ['future', 'corrupt-current', 'duplicate-current', 'identity-mismatch'],
    titleReadWithoutPublication: true, titleRenamePublished: true };
}

const torn = workerMode === 'auto-torn';
const automatic = workerMode === 'auto' || torn;
const sourceVersion = automatic ? null : workerMode === undefined ? 3 : Number(workerMode.slice(1));
assert.ok(automatic || (Number.isInteger(sourceVersion) && sourceVersion >= 0 && sourceVersion <= 3));
const automaticResults = automatic ? await confirmAutomaticOpen(torn) : null;
const results = automaticResults?.cases ?? [];
for (const mode of sourceVersion === 3 ? ['none', 'zstd'] : []) {
  const nativeRoot = join(scratch, `native-${mode}`);
  const officialRoot = join(scratch, `official-${mode}`);
  const id = 'm04-历史😀';
  const events = conversation();
  const childMeta = { origin: 'subagent', parentSession: id, delegationDepth: 1 };
  let source, childSource;
  for (const root of [officialRoot, nativeRoot]) {
    source = await writeFixture(root, header(id), events, mode);
    const child = header('child-labelled', { ...childMeta, isSeeded: true });
    const title = { type: 'session/title', seq: 0, time,
      data: { title: '继承标题', messageSeqs: [], source: { kind: 'user' } } };
    const marker = { type: 'session/end-seed', seq: 1, time, data: { inherited: true } };
    const descriptor = { type: 'subagent/descriptor', seq: 2, time,
      data: { version: 1, provider: 'fixture', label: '历史子代理' } };
    childSource = await writeFixture(root, child, [title, marker, descriptor], mode, 1);
    await writeFixture(root, header('child-unknown', { ...childMeta, createdAt: time + 1 }), [], mode);
  }

  const expected = await official(officialRoot, mode, id, 'write');
  const [{ path, events: migrated }] = invoke(logExe, ['upgrade-v3', source.artifact]);
  assert.equal(dirname(path), dirname(source.artifact));
  assert.equal(migrated, events.length + 3);
  assert.deepEqual(await readFile(source.artifact), source.bytes);
  assert.match(invoke(logExe, ['upgrade-v3', source.artifact], 1), /competing session generation/);
  const before = await official(nativeRoot, mode, id, 'read');
  assert.deepEqual(before, expected);
  const closure = before.events.find((event) => event.type === 'turn/end' && event.data.reason.kind === 'interrupted');
  assert.equal(closure.data.turn, 1);
  assert.equal(before.events.find((event) => event.type === 'session/title').data.messageSeqs[0],
    before.events.find((event) => event.data.id === 'second-human').seq);
  assert.equal(before.events.find((event) => event.type === 'plugin:fixture/debug').data.coordinate,
    events.find((event) => event.data.id === 'second-human').seq);
  assert.deepEqual(before.events.find((event) => event.data.id === 'old-plugin').sourceEventSeqs, [7, 9, 10]);
  assert.deepEqual(before.events.filter((event) => event.type === 'subagent/catalog').map(({ data }) => data.mode),
    ['continuable', 'unknown']);

  const coreArgs = ['--data-dir', nativeRoot, '--workspace', workspace, '--session', id];
  const output = invoke(cliExe, ['run', ...coreArgs, '--script', script, '--allow-tool', 'count_chars', '--json', '--', '迁移后继续']);
  assert.equal(output.at(-1).event.data.turn, 3);
  assert.equal(output.at(-1).event.data.reason.kind, 'completed');
  const [history] = invoke(cliExe, ['history', ...coreArgs]);
  const after = await official(nativeRoot, mode, id, 'read');
  assert.deepEqual(after.events, history.events);
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  assert.deepEqual(await readFile(source.artifact), source.bytes);

  const required = await writeFixture(nativeRoot, header('required-invalid'), [
    { type: 'fixture/required', seq: 0, time, data: { mustBeUnderstood: true } },
  ], mode);
  assert.match(invoke(logExe, ['upgrade-v3', required.artifact], 1), /required V3 event type/);
  await assert.rejects(access(required.artifact.replace('.v3.', '.v4.')), { code: 'ENOENT' });
  const truncated = await writeFixture(nativeRoot, header('truncated'), events, mode);
  await writeFile(truncated.artifact, truncated.bytes.subarray(0, -1));
  assert.match(invoke(logExe, ['upgrade-v3', truncated.artifact], 1), /incomplete/);
  await assert.rejects(access(truncated.artifact.replace('.v3.', '.v4.')), { code: 'ENOENT' });
  const childExpected = await official(officialRoot, mode, 'child-labelled', 'write');
  invoke(logExe, ['upgrade-v3', childSource.artifact]);
  assert.deepEqual(await official(nativeRoot, mode, 'child-labelled', 'read'), childExpected);
  assert.equal(childExpected.cut, 1);
  results.push({ mode, sourceEvents: events.length, migratedEvents: before.events.length,
    afterResumeEvents: after.events.length, continuedTurn: 3, originalParity: true, originalBytesRetained: true,
    catalogModes: ['continuable', 'unknown'], seededChildCut: childExpected.cut, packedReferencesRemapped: true,
    duplicateAndIncompleteRejected: true, unknownRequiredRejected: true });
}

for (const mode of sourceVersion === 2 ? ['none', 'zstd'] : []) {
  const nativeRoot = join(scratch, `native-v2-${mode}`);
  const officialRoot = join(scratch, `official-v2-${mode}`);
  const id = 'v2-历史😀';
  const childId = 'v2-child';
  const events = conversationV2();
  const v2 = (id, extra) => header(id, { version: 2, ...extra });
  let source, child;
  for (const root of [officialRoot, nativeRoot]) {
    source = await writeFixture(root, v2(id, { agentPreset: 'code' }), events, mode);
    const marker = { type: 'session/end-seed', seq: events.length, time, data: { inherited: true } };
    const descriptor = { type: 'subagent/descriptor', seq: events.length + 1, time,
      data: { version: 1, provider: 'fixture', label: 'v2 子会话' } };
    child = await writeFixture(root, v2(childId, { origin: 'subagent', parentSession: id,
      delegationDepth: 1, isSeeded: true }), [...events, marker, descriptor], mode, events.length);
  }

  const expected = await official(officialRoot, mode, id, 'write');
  const [{ path, sourceVersion: from, targetVersion, events: migrated }] = invoke(logExe, ['upgrade-v2', source.artifact]);
  assert.equal(dirname(path), dirname(source.artifact));
  assert.equal(from, 2);
  assert.equal(targetVersion, 4);
  assert.equal(migrated, events.length + 5);
  await assert.rejects(access(source.artifact.replace('.v2.', '.v3.')), { code: 'ENOENT' });
  assert.match(invoke(logExe, ['upgrade-v2', source.artifact], 1), /competing session generation/);
  const before = await official(nativeRoot, mode, id, 'read');
  assert.deepEqual(before, expected);
  const systems = before.events.filter(({ type }) => type === 'system/message');
  assert.deepEqual(systems.map(({ data }) => data.message.content[0]?.text ?? ''), ['', '初始提示 😀', '第二个提示', '']);
  assert.ok(systems.every(({ data }) => data.message.source.kind === 'system-prompt'));
  assert.equal(before.header.agentPreset, 'ptc');
  assert.equal(before.events.find(({ type }) => type === 'agent-preset/selected').data.agentPreset, 'ptc');
  assert.equal(before.events.find(({ type }) => type === 'tool/result').data.message.role, 'tool');
  assert.deepEqual(before.events.find(({ type }) => type === 'tool/ptc-dispatch').data.arguments, { seq: 2, preset: 'code' });
  const replacement = before.events.find(({ data }) => data.id === 'v2-plugin-replacement');
  assert.equal(replacement.data.source.kind, 'ptc-mode');
  assert.equal(before.events[replacement.surfaceOp.startSeq].data.id, 'v2-plugin');
  assert.equal(before.events.find(({ type }) => type === 'subagent/catalog').data.label, 'v2 子会话');

  const childExpected = await official(officialRoot, mode, childId, 'write');
  invoke(logExe, ['upgrade-v2', child.artifact]);
  assert.deepEqual(await official(nativeRoot, mode, childId, 'read'), childExpected);
  assert.equal(childExpected.cut, events.length + systems.length);

  const coreArgs = ['--data-dir', nativeRoot, '--workspace', workspace, '--session', id];
  const output = invoke(cliExe, ['run', ...coreArgs, '--script', script, '--allow-tool', 'count_chars', '--json', '--', 'v2 续跑']);
  assert.equal(output.at(-1).event.data.turn, 2);
  assert.equal(output.at(-1).event.data.reason.kind, 'completed');
  const after = await official(nativeRoot, mode, id, 'read');
  const [history] = invoke(cliExe, ['history', ...coreArgs]);
  assert.deepEqual(after.events, history.events);
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  assert.deepEqual(await readFile(source.artifact), source.bytes);
  assert.deepEqual(await readFile(child.artifact), child.bytes);

  const bad = [
    ['surface', [{ type: 'user/message', data: user('too-early', '迁移拒绝'), surfaceOp: 'append' }], /surface before first step/],
    ['prompt', [{ type: 'request/header', data: { reason: 'initial',
      header: { config: { provider: 'fixture', model: 'fixture' }, system: '无所属步骤' } } }], /prompt changed outside an open step/],
    ['extension', [{ type: 'fixture/extension', data: { x: 1 }, ignorable: true }], /unclassified V2 event type/],
    ['dispatch', [...events.slice(0, 3), events.find(({ type }) => type === 'tool/code-dispatch')],
      /PTC dispatch has no matching start/],
  ];
  const collisionId = 'v2-invalid-collision';
  const generated = 'v2-to-v3-system-' + createHash('sha256')
    .update(JSON.stringify(['session-format-v2-to-v3', collisionId, 2, 'step/start'])).digest('hex');
  bad.push(['collision', [...events.slice(0, 3),
    { type: 'user/message', data: user(generated, '发生冲突'), surfaceOp: 'append' }], /collides with a generated system message id/]);
  for (const [name, invalidEvents, error] of bad) {
    const invalidId = `v2-invalid-${name}`;
    const rows = invalidEvents.map((event, seq) => ({ ...event, seq, time: time + seq }));
    const invalid = await writeFixture(nativeRoot, v2(invalidId), rows, mode);
    assert.match(invoke(logExe, ['upgrade-v2', invalid.artifact], 1), error);
    assert.deepEqual(await readFile(invalid.artifact), invalid.bytes);
    await assert.rejects(access(invalid.artifact.replace('.v2.', '.v4.')), { code: 'ENOENT' });
    await assert.rejects(official(nativeRoot, mode, invalidId, 'write'));
  }
  const staleId = 'v2-stale';
  const stale = await writeFixture(nativeRoot, v2(staleId), [], mode);
  await writeFixture(nativeRoot, header(staleId), [], mode);
  assert.match(invoke(logExe, ['upgrade-v2', stale.artifact], 1), /competing session generation/);
  await assert.rejects(access(stale.artifact.replace('.v2.', '.v4.')), { code: 'ENOENT' });
  results.push({ mode, sourceEvents: events.length, migratedEvents: before.events.length, systemEvents: systems.length,
    afterResumeEvents: after.events.length, continuedTurn: 2, seededChildCut: childExpected.cut,
    originalParity: true, originalBytesRetained: true, newerGenerationWins: true, refusals: bad.map(([item]) => item) });
}

for (const mode of sourceVersion === 1 ? ['none', 'zstd'] : []) {
  const nativeRoot = join(scratch, `native-v1-${mode}`);
  const officialRoot = join(scratch, `official-v1-${mode}`);
  const id = 'v1-历史😀';
  const childId = 'v1-child';
  const rows = conversationV1();
  const sourceCount = rows.at(-1).seq + 1;
  const v1 = (id, extra) => header(id, { version: 1, ...extra });
  const inheritedMarkerStored = mode === 'zstd';
  let source, child;
  for (const root of [officialRoot, nativeRoot]) {
    source = await writeFixture(root, v1(id), rows, mode);
    const marker = { type: 'session/end-seed', seq: sourceCount, time, data: {} };
    const descriptor = { type: 'subagent/descriptor', seq: sourceCount + Number(inheritedMarkerStored), time,
      data: { version: 1, provider: 'fixture', label: 'v1 子会话' } };
    child = await writeFixture(root, v1(childId, { origin: 'subagent', parentSession: id,
      delegationDepth: 1, isSeeded: true }), [...rows, ...(inheritedMarkerStored ? [marker] : []), descriptor], mode, sourceCount);
  }
  const expected = await official(officialRoot, mode, id, 'write');
  const [{ path, sourceVersion: from, targetVersion }] = invoke(logExe, ['upgrade-v1', source.artifact]);
  assert.equal(dirname(path), dirname(source.artifact));
  assert.equal(from, 1);
  assert.equal(targetVersion, 4);
  const before = await official(nativeRoot, mode, id, 'read');
  assert.deepEqual(before, expected);
  const attempt = before.events.find(({ type }) => type === 'assistant/attempt');
  const retry = before.events.find(({ type }) => type === 'llm/retry');
  const message = before.events.find(({ type }) => type === 'assistant/message');
  assert.ok(attempt.seq < retry.seq && retry.seq < message.seq);
  assert.deepEqual(message.data.stream[1].texts, ['理', '🙂', '解']);
  assert.equal(message.data.stream[1].dt[0], -1);
  assert.equal(message.sourceEventSeqs, undefined);
  assert.equal(before.events.find(({ type }) => type === 'subagent/catalog').data.label, 'v1 子会话');
  assert.equal(before.events.some(({ type }) => type === 'assistant/chunk'), false);

  const childExpected = await official(officialRoot, mode, childId, 'write');
  invoke(logExe, ['upgrade-v1', child.artifact]);
  assert.deepEqual(await official(nativeRoot, mode, childId, 'read'), childExpected);
  assert.equal(childExpected.events[childExpected.cut].data.inherited, true);

  const coreArgs = ['--data-dir', nativeRoot, '--workspace', workspace, '--session', id];
  const output = invoke(cliExe, ['run', ...coreArgs, '--script', script, '--allow-tool', 'count_chars', '--json', '--', 'v1 续跑']);
  assert.equal(output.at(-1).event.data.turn, 2);
  assert.equal(output.at(-1).event.data.reason.kind, 'completed');
  const after = await official(nativeRoot, mode, id, 'read');
  const [history] = invoke(cliExe, ['history', ...coreArgs]);
  assert.deepEqual(after.events, history.events);
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  for (const fixture of [source, child]) {
    assert.deepEqual(await readFile(fixture.artifact), fixture.bytes);
    for (const intermediate of ['.v2.', '.v3.']) {
      await assert.rejects(access(fixture.artifact.replace('.v1.', intermediate)), { code: 'ENOENT' });
    }
  }
  const firstPacked = rows.find(({ type }) => type === 'text-chunks');
  const bad = [
    ['cut', rows, firstPacked.seq0 + 1, /cut .* splits one Assistant attempt/],
    ['partial', rows.map((row) => row.type === 'assistant/message'
      ? { ...row, sourceEventSeqs: row.sourceEventSeqs.slice(1) } : row), null, /complete ordered chunk attempt/],
    ['chunk-ref', rows.map((row) => row.type === 'session/title'
      ? { ...row, data: { ...row.data, messageSeqs: [firstPacked.seq0] } } : row), null, /consumed Assistant chunk/],
    ['content', rows.map((row) => row.type === 'assistant/message' ? {
      ...row, data: { ...row.data, message: { ...row.data.message, content: row.data.message.content.slice(1) } },
    } : row), null, /Assistant content disagrees with its embedded stream/],
    ['usage', rows.map((row) => row.type === 'assistant/message' ? {
      ...row, data: { ...row.data, usage: { inputTokens: 7, outputTokens: 1 } },
    } : row), null, /Assistant usage disagrees with its embedded stream/],
    ['replay', rows.map((row) => row.type === 'assistant/message' ? {
      ...row, data: { ...row.data, message: { ...row.data.message,
        source: { ...row.data.message.source, replayState: { response: { transcript: 'mismatch' } } } } },
    } : row), null, /Assistant replay state disagrees with its embedded stream/],
  ];
  for (const [name, input, cut, reason] of bad) {
    const badId = `v1-invalid-${name}`;
    const invalid = await writeFixture(nativeRoot, v1(badId, { isSeeded: cut !== null }), input, mode, cut ?? 0);
    assert.match(invoke(logExe, ['upgrade-v1', invalid.artifact], 1), reason);
    assert.deepEqual(await readFile(invalid.artifact), invalid.bytes);
    await assert.rejects(access(invalid.artifact.replace('.v1.', '.v4.')), { code: 'ENOENT' });
    await assert.rejects(official(nativeRoot, mode, badId, 'write'));
  }
  for (const [name, interrupted] of [['interrupted', true], ['max-tokens', false]]) {
    const terminalId = `v1-${name}`;
    const terminalRows = terminalV1(interrupted);
    await writeFixture(officialRoot, v1(terminalId), terminalRows, mode);
    const terminalNative = await writeFixture(nativeRoot, v1(terminalId), terminalRows, mode);
    const terminalExpected = await official(officialRoot, mode, terminalId, 'write');
    invoke(logExe, ['upgrade-v1', terminalNative.artifact]);
    assert.deepEqual(await official(nativeRoot, mode, terminalId, 'read'), terminalExpected);
  }
  results.push({ mode, physicalRows: rows.length, sourceEvents: sourceCount, migratedEvents: before.events.length,
    afterResumeEvents: after.events.length, continuedTurn: 2, seededChildCut: childExpected.cut, attemptsFolded: true,
    inheritedMarkerStored, originalParity: true, originalBytesRetained: true, terminalParity: ['interrupted', 'max-tokens'],
    refusals: bad.map(([name]) => name) });
}

for (const mode of sourceVersion === 0 ? ['none', 'zstd'] : []) {
  const nativeRoot = join(scratch, `native-v0-${mode}`);
  const officialRoot = join(scratch, `official-v0-${mode}`);
  const id = 'v0-旧会话😀';
  const childId = 'v0-child';
  const rows = conversationV0(id);
  const count = rows.at(-1).seq + 1;
  const v0 = (id, extra) => header(id, { ...extra, version: 0 });
  let source, child;
  for (const root of [officialRoot, nativeRoot]) {
    source = await writeFixture(root, v0(id), rows, mode);
    const descriptor = { type: 'subagent/descriptor', seq: count, time,
      data: { version: 1, provider: 'fixture', label: 'v0 子会话' } };
    // The fork retains the parent's generation-local delivery marker and derives its own normalized message ids.
    const childRows = conversationV0(childId);
    childRows.at(-1).data.sessionId = id;
    child = await writeFixture(root, v0(childId, { origin: 'subagent', parentSession: id,
      delegationDepth: 1, isSeeded: true }), [...childRows, descriptor], mode, count);
  }

  const expected = await official(officialRoot, mode, id, 'write');
  const [{ path, sourceVersion: from, targetVersion }] = invoke(logExe, ['upgrade-v0', source.artifact]);
  assert.equal(dirname(path), dirname(source.artifact));
  assert.equal(from, 0);
  assert.equal(targetVersion, 4);
  assert.equal(path, source.artifact.replace('session.jsonl', 'session.v4.jsonl'));
  assert.match(invoke(logExe, ['upgrade-v0', source.artifact], 1), /competing session generation/);
  const before = await official(nativeRoot, mode, id, 'read');
  assert.deepEqual(before, expected);
  const pick = (type) => before.events.filter((event) => event.type === type);
  const initial = rows.find(({ type }) => type === 'user/message');
  assert.equal(pick('user/message')[0].data.id, `legacy-message:${id}:${initial.seq}`);
  assert.equal(pick('user/message').find(({ data }) => data.id === 'wrapped-steering').data.role, 'user');
  const [first, replaced] = pick('tool/result');
  assert.equal(first.data.message.id, replaced.data.message.id);
  assert.equal(replaced.surfaceOp.startSeq, first.seq);
  assert.equal(replaced.data.message.content[0].text, '修订结果');
  assert.equal(pick('assistant/message')[0].data.message.source.kind, 'model');
  assert.equal(pick('request/header')[0].data.header.messagePrefix, undefined);
  assert.deepEqual(pick('turn/end').map(({ data }) => data.reason), [
    { kind: 'aborted', reason: { kind: 'disposed' } },
    { kind: 'error', error: { code: 'UNKNOWN', message: '旧错误文本' } },
    { kind: 'error', error: { code: 'TIMEOUT', message: '旧结构化错误', status: 504 } },
    { kind: 'aborted', reason: { kind: 'legacy' } },
  ]);
  const start = pick('compaction/start')[0].data.compactionId;
  assert.equal(pick('compaction/summary')[0].data.compactionId, start);
  assert.equal(pick('compaction/end')[0].data.compactionId, start);
  assert.equal(pick('user/message').at(-1).data.source.compactionId, start);
  assert.deepEqual(pick('session-log-deepseek/delivery-accepted')[0].data, rows.at(-1).data);
  assert.equal(pick('subagent/catalog')[0].data.label, 'v0 子会话');

  const childExpected = await official(officialRoot, mode, childId, 'write');
  invoke(logExe, ['upgrade-v0', child.artifact]);
  assert.deepEqual(await official(nativeRoot, mode, childId, 'read'), childExpected);
  assert.equal(childExpected.events[childExpected.cut].data.inherited, true);

  const coreArgs = ['--data-dir', nativeRoot, '--workspace', workspace, '--session', id];
  const output = invoke(cliExe, ['run', ...coreArgs, '--script', script, '--allow-tool', 'count_chars', '--json', '--', 'v0 续跑']);
  assert.equal(output.at(-1).event.data.turn, 5);
  assert.equal(output.at(-1).event.data.reason.kind, 'completed');
  const after = await official(nativeRoot, mode, id, 'read');
  const [history] = invoke(cliExe, ['history', ...coreArgs]);
  assert.deepEqual(after.events, history.events);
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  for (const file of [source, child]) {
    assert.deepEqual(await readFile(file.artifact), file.bytes);
    for (const generation of [1, 2, 3]) {
      await assert.rejects(access(file.artifact.replace('session.jsonl', `session.v${generation}.jsonl`)), { code: 'ENOENT' });
    }
  }
  const invalidEvents = [
    ['header-delta', [{ type: 'request/header-delta', data: {} }], /unsupported V0 event/],
    ['mode-set', [{ type: 'mode/set', data: {} }], /unsupported V0 event/],
    ['fallback', [{ type: 'request/header', data: { reason: 'fallback', header: {} } }], /fallback reason/],
    ['prefix', [{ type: 'request/header', data: { reason: 'initial', header: { messagePrefix: 'invalid' } } }], /malformed .*messagePrefix/],
    ['tool-source', [{ type: 'turn/start', data: { turn: 1 } },
      { type: 'tool/result', data: { turn: 1, step: 1, callId: 'missing', isError: false, content: [] },
        surfaceOp: { op: 'replace', start: 0, end: 0 }, sourceEventSeqs: [0] }], /cites a message without identity/],
    ['foreign-delivery', [{ type: 'turn/start', data: { turn: 1 } },
      { type: 'session-log-deepseek/delivery-accepted', data: { sessionId: 'other', throughSeq: 0 } }], /invalid ownership or coordinate/],
    ['unknown', [{ type: 'fixture/extension', data: {}, ignorable: true }], /unclassified V1 event type/],
  ];
  for (const [name, events, diagnosis] of invalidEvents) {
    const badId = `v0-invalid-${name}`;
    const invalid = await writeFixture(nativeRoot, v0(badId), events.map((event, seq) => ({ ...event, seq, time })), mode);
    assert.match(invoke(logExe, ['upgrade-v0', invalid.artifact], 1), diagnosis);
    assert.deepEqual(await readFile(invalid.artifact), invalid.bytes);
    await assert.rejects(access(invalid.artifact.replace('session.jsonl', 'session.v4.jsonl')), { code: 'ENOENT' });
    await assert.rejects(official(nativeRoot, mode, badId, 'write'));
  }
  const replacementId = 'v0-invalid-replacement';
  const badReplacement = conversationV0(replacementId);
  badReplacement.find(({ type, surfaceOp }) => type === 'tool/result' && surfaceOp.op === 'replace').data.turn = 2;
  const replacementFile = await writeFixture(nativeRoot, v0(replacementId), badReplacement, mode);
  assert.match(invoke(logExe, ['upgrade-v0', replacementFile.artifact], 1), /replacement may change only content/);
  assert.deepEqual(await readFile(replacementFile.artifact), replacementFile.bytes);
  await assert.rejects(access(replacementFile.artifact.replace('session.jsonl', 'session.v4.jsonl')), { code: 'ENOENT' });
  await assert.rejects(official(nativeRoot, mode, replacementId, 'write'));
  results.push({ mode, physicalRows: rows.length, sourceEvents: count, migratedEvents: before.events.length,
    continuedTurn: 5, afterResumeEvents: after.events.length, seededChildCut: childExpected.cut,
    originalParity: true, originalBytesRetained: true, legacyToolReplacementKeepsId: true,
    generationLocalDeliveryRetained: true, refusals: [...invalidEvents.map(([name]) => name), 'replacement'] });
}

const benchmarks = [];
const pairs = workerId === undefined ? 0 : Number(workerId);
assert.ok(Number.isInteger(pairs) && pairs >= 0);
for (const mode of pairs === 0 ? [] : ['none', 'zstd']) {
  const samplesMs = { rust: [], officialNode: [] };
  const id = 'benchmark';
  const benchVersion = sourceVersion ?? 0;
  const events = fixtureEvents(benchVersion, id);
  for (let sample = -1; sample < pairs; sample++) {
    const roots = Object.fromEntries(['rust', 'officialNode'].map((engine) =>
      [engine, join(scratch, `bench-${mode}-${engine}-${sample}`)]));
    let source;
    for (const engine of ['officialNode', 'rust']) {
      source = await writeFixture(roots[engine], header(id, { version: benchVersion }), events, mode);
    }
    let native, upstream;
    for (const engine of sample % 2 === 0 ? ['rust', 'officialNode'] : ['officialNode', 'rust']) {
      const start = performance.now();
      if (engine === 'rust') {
        [native] = automatic ? invoke(cliExe, ['history', ...location(roots.rust, id)])
          : invoke(logExe, [`upgrade-v${benchVersion}`, source.artifact]);
      } else {
        [upstream] = invoke(process.execPath, [fileURLToPath(import.meta.url), install,
          automatic ? '--read-official' : '--migrate-official', roots[engine], id, mode]);
      }
      if (sample >= 0) samplesMs[engine].push(performance.now() - start);
    }
    if (automatic) {
      assert.deepEqual(native, upstream);
      await assert.rejects(access(source.artifact.replace('session.jsonl', 'session.v4.jsonl')), { code: 'ENOENT' });
    } else {
      assert.equal(native.events, upstream.events);
      assert.deepEqual(await official(roots.rust, mode, id, 'read'), await official(roots.officialNode, mode, id, 'read'));
    }
  }
  const summary = Object.fromEntries(Object.entries(samplesMs).map(([engine, values]) => {
    const sorted = [...values].sort((left, right) => left - right);
    const middle = Math.floor(sorted.length / 2);
    return [engine, { median: sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2 }];
  }));
  benchmarks.push({ mode, cases: pairs, sourceVersion: benchVersion, sourceEvents: events.at(-1).seq + 1, samplesMs, summary });
}

console.log(JSON.stringify({ baseline: version, platform: process.platform, node: process.version,
  ...(automatic ? { automatic: true, ...(torn ? { historicalPhysicalTailRecovery: true } : {}),
    generationRefusals: automaticResults.generationRefusals,
    titleReadWithoutPublication: automaticResults.titleReadWithoutPublication, titleRenamePublished: automaticResults.titleRenamePublished }
    : sourceVersion < 3 ? { sourceVersion } : {}), results,
  ...(pairs === 0 ? {} : { benchmarkScope: automatic
    ? 'cold process launch to exit, historical read and JSON output'
    : 'cold process launch to exit, migration and file publication', benchmarks }) }, null, 2));
