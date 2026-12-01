import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { constants, zstdCompressSync } from 'node:zlib';

const [install, cli] = process.argv.slice(2);
assert.ok(install && cli, 'pass the locked DSH installation and dshr');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const upstream = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  upstream('cordis'), upstream('dsh-session'), upstream('dsh-session-persistence-jsonl'),
]);

const scratch = await mkdtemp(join(tmpdir(), 'dshr-v4-admission-'));
const workspace = join(scratch, '恢复规则工作区');
await mkdir(workspace);
const time = 1795924800000;
const script = fileURLToPath(new URL('../m0.2/scripted-model.json', import.meta.url));
const encode = (value) => value.split('').map((unit) => /^[a-zA-Z0-9_.-]$/.test(unit) ? unit
  : `~${unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`).join('');
const project = `--${encode(workspace.replace(/[\\/:]+/g, '-').replace(/^-+/, '')).slice(0, 251)}--`;
const frame = (bytes) => zstdCompressSync(bytes, { params: { [constants.ZSTD_c_checksumFlag]: 1 } });
const rows = (values) => Buffer.from(values.map((value) => JSON.stringify(value) + '\n').join(''));

const append = { surfaceOp: 'append' };
const text = (text) => ({ type: 'text', text });
const message = (id, role, source, content) => ({ id, role, source, content });
const toolDefinition = { name: 'search', description: 'fixture', parameters: { type: 'object' }, deferLoading: true };
const step = { turn: 1, step: 1 };
const toolCall = { id: 'call-1', name: 'search', arguments: '{}' };
const recordedCall = { ...step, callId: toolCall.id, name: toolCall.name, arguments: toolCall.arguments };
const toolResult = { ...message('result', 'tool', { kind: 'tool', callId: toolCall.id }, [text('found')]), toolCallId: toolCall.id };

function conversation(id) {
  const events = [];
  const at = {};
  const push = (label, type, data, fields = {}) => {
    at[label] = events.length;
    events.push({ type, seq: events.length, time: time + events.length, data, ...fields });
  };
  push('turn', 'turn/start', { turn: 1 });
  push('step', 'step/start', step);
  push('system', 'system/message', { ...step, message: message('system', 'system', { kind: 'system-prompt' },
    [text('policy'), { type: 'image', attachment: { attachmentId: 'asset', mediaType: 'image/png', bytes: 4,
      width: 1, height: 1, originalDimensions: { width: 2, height: 2 } } }]) }, append);
  push('human', 'user/message', message('human', 'user', { kind: 'user' }, [text('查询')]), append);
  push('header', 'request/header', { reason: 'initial', header: { config: { provider: 'fixture', model: 'sample' }, tools: [toolDefinition] } });
  push('developer', 'developer/message', { ...step, headerSeq: at.header,
    message: message('developer', 'developer', { kind: 'lifecycle' }, [{ type: 'tool-addition', toolName: 'search' }]) }, append);
  const retry = { ...step, provider: 'fixture', retry: 1, retryId: 'retry-1', policyKey: 'policy' };
  push('retry', 'llm/retry', retry);
  push('start-retry', 'llm/retry-started', retry);
  push('assistant', 'assistant/message', { ...step, stream: [],
    message: message('assistant', 'assistant', { kind: 'model', provider: 'fixture', model: 'sample' },
      [{ type: 'tool-call', ...toolCall }]) }, append);
  push('dispatch', 'tool/call', recordedCall);
  push('result', 'tool/result', { ...step, message: toolResult }, { ...append, sourceEventSeqs: [at.dispatch] });
  push('step-end', 'step/end', step);
  push('end', 'turn/end', { turn: 1, reason: { kind: 'completed' } });
  const compact = { turn: null, compactionId: 'compact-1' };
  const pruning = { ...compact, shadowedRange: { start: at.human, end: at.developer }, shadowedSeqs: [at.human, at.developer] };
  push('compact', 'compaction/start', compact);
  push('prune', 'compaction/prune', pruning);
  push('summary', 'compaction/summary', { ...pruning, summary: [text('摘要')] });
  push('checkpoint', 'user/message', message('checkpoint', 'user', { kind: 'compact-checkpoint', compactionId: compact.compactionId },
    [text('摘要')]), { surfaceOp: { op: 'replace', startSeq: at.human, endSeq: at.developer }, sourceEventSeqs: [at.human, at.header, at.developer] });
  push('compact-end', 'compaction/end', compact);
  push('command', 'command/run', { commandId: 'command-1' });
  push('command-end', 'command/done', { commandId: 'command-1', kind: 'success', sourceEventSeq: at.checkpoint });
  push('title-request', 'session/title-llm-request', { messageSeqs: [at.human],
    messages: [message('title-report', 'user', { kind: 'dsh-session-title-llm' }, [text('标题')])] });
  push('title', 'session/title', { title: '标题', source: { kind: 'assistant' }, messageSeqs: [at.human] });
  push('catalog-a', 'subagent/catalog', { version: 3, childId: 'child-1', childCreatedAt: time, name: 'lookup', mode: 'continuable', label: 'search' });
  push('catalog-b', 'subagent/catalog', { version: 3, childId: 'child-2', childCreatedAt: time, name: 'worker-2', mode: 'external' });
  push('delivery', 'session-log-deepseek/delivery-accepted', { sessionFormatVersion: 4, sessionId: id, throughSeq: at.title });
  push('extension', 'fixture/opaque', { content: [{ type: 'tool-result', source: { kind: 'plugin' } }] },
    { ignorable: true, surfaceOp: { unknown: true }, sourceEventSeqs: [1, 2] });
  return { events: events.map((event) => structuredClone(event)), at };
}

const mutations = {
  'role-identity': (event) => { delete event.human.data.id; },
  'model-source': (event) => { delete event.assistant.data.message.source.model; },
  'system-image': (event) => { event.system.data.message.content[1].attachment.width = 0; },
  'system-source': (event) => { event.system.data.message.source.kind = 'fixture'; },
  'log-surface': (event) => { event.turn.surfaceOp = 'append'; },
  'surface-shape': (event) => { event.checkpoint.surfaceOp.additional = true; },
  'surface-shadowed': (event) => { event.checkpoint.sourceEventSeqs = [event.human.seq]; },
  'tool-call-mismatch': (event) => { event.dispatch.data.name = 'wrong'; },
  'surface-assistant-sources': (event) => { event.assistant.sourceEventSeqs = [0]; },
  'empty-request-tools': (event) => { event.header.data.header.tools = []; delete event.developer.data.headerSeq; event.developer.data.message.content = [text('no tool change')]; },
  'empty-request-defaults': (event) => { event.header.data.header.adapterDefaults = {}; },
  'retired-request-fallback': (event) => { event.header.data.reason = 'fallback'; },
  'deferred-flag': (event) => { event.header.data.header.tools[0].deferLoading = false; },
  'developer-header': (event) => { event.developer.data.headerSeq = event.human.seq; },
  'developer-inline-tool': (event) => { event.developer.data.message.content[0].tool = toolDefinition; },
  'developer-duplicate-tool': (event) => { event.header.data.header.tools.push(toolDefinition); },
  'retry-sequence': (event) => { event.retry.data.retry = 2; },
  'retry-provider': (event) => { event.retry.data.provider = 'other'; },
  'retry-pairing': (event) => { event['start-retry'].data.retryId = 'absent'; },
  'current-step': (event) => { event['step-end'].data.step = 2; },
  'compaction-span': (event) => { event.summary.data.shadowedSeqs.reverse(); },
  'compaction-owner': (event) => { event.checkpoint.data.source.compactionId = 'other'; },
  'compaction-protected': (event) => { event.prune.data.shadowedRange.start = event.system.seq; event.prune.data.shadowedSeqs.unshift(event.system.seq); },
  'compaction-unsettled': (event) => { event.summary.type = 'feedback/record'; },
  'title-payload': (event) => { event['title-request'].data.messages[0].source.kind = 'fixture'; },
  'title-duplicate-reference': (event) => { event.title.data.messageSeqs.push(event.human.seq); },
  'command-result': (event) => { event['command-end'].data.sourceEventSeq = event.command.seq; },
  'catalog-name': (event) => { event['catalog-b'].data.name = event['catalog-a'].data.name; },
  'catalog-child': (event) => { event['catalog-b'].data.childId = event['catalog-a'].data.childId; },
  'catalog-mode': (event) => { event['catalog-b'].data.mode = 'unknown'; },
  'delivery-coordinate': (event) => { event.delivery.data.throughSeq = event.delivery.seq; },
  'delivery-owner': (event) => { event.delivery.data.sessionId = 'other'; },
  'fork-repair-identity': (event) => {
    Object.assign(event.result.data.message, { id: 'forked-tool-result-call-1-0', isError: true });
    event.result.data.error = { code: 'TOOL_NOT_STARTED', name: 'ToolNotStartedError' };
    delete event.result.sourceEventSeqs;
  },
  'required-extension': (event) => { delete event.extension.ignorable; },
};

async function fixture(root, mode, id, events, finalRows = Buffer.alloc(0)) {
  const suffix = mode === 'zstd' ? '.jsonl.zstd' : '.jsonl';
  const file = join(root, project, encode(id), 'session.v4' + suffix);
  const head = rows([{ type: 'session', version: 4, id, cwd: workspace, createdAt: time, delegationDepth: 0, isSeeded: false }]);
  const body = Buffer.concat([rows(events), finalRows]);
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, mode === 'zstd' ? Buffer.concat([frame(head), frame(body)]) : Buffer.concat([head, body]));
  return file;
}

function rust(command, root, id, ...args) {
  const result = spawnSync(resolve(cli), [command, '--data-dir', root, '--session', id, ...args], {
    cwd: workspace, encoding: 'utf8', timeout: 20_000,
  });
  assert.ifError(result.error);
  return result;
}

async function withOriginal(root, mode, fn) {
  const ctx = new Context();
  try {
    await ctx.plugin(SessionStore);
    await ctx.plugin(persistence, { root, compression: mode });
    return await fn(async (id) => {
      const handle = await ctx.sessionPersistence.open(SessionId(id), 'read');
      try {
        return (await handle.read()).events;
      } finally {
        await handle.close();
      }
    });
  } finally {
    await ctx.fiber.dispose();
  }
}

try {
  const results = [];
  for (const mode of ['none', 'zstd']) {
    const root = join(scratch, mode);
    const { events: good, at } = conversation('valid');
    const expected = structuredClone(good);
    good[at.checkpoint].sourceEventSeqs = [[at.human, at.developer]];
    await fixture(root, mode, 'valid', good);
    const { events: fork, at: f } = conversation('valid-fork-repair');
    fork[f.dispatch].type = 'feedback/record';
    const result = fork[f.result];
    Object.assign(result.data.message, { id: `forked-tool-result-call-1-${result.seq}`, isError: true });
    result.data.error = { code: 'TOOL_NOT_STARTED', name: 'ToolNotStartedError' };
    delete result.sourceEventSeqs;
    await fixture(root, mode, 'valid-fork-repair', fork);
    await withOriginal(root, mode, async (read) => {
      const parity = async (id, fields) => {
        const native = rust('history', root, id);
        assert.equal(native.status, 0, native.stderr);
        assert.deepEqual(JSON.parse(native.stdout).events, fields);
        assert.deepEqual(await read(id), fields);
      };
      await parity('valid', expected);
      await parity('valid-fork-repair', fork);

      const rejected = [];
      for (const [id, mutate] of Object.entries(mutations)) {
        const { events, at } = conversation(id);
        mutate(Object.fromEntries(Object.entries(at).map(([label, offset]) => [label, events[offset]])));
        const file = await fixture(root, mode, id, events);
        const originalBytes = await readFile(file);
        await assert.rejects(() => read(id), undefined, `original should reject ${id}`);
        const nativeRead = rust('history', root, id);
        assert.notEqual(nativeRead.status, 0, `native read should reject ${id}`);
        const nativeWrite = rust('run', root, id, '--script', script, '--', '不应续写');
        assert.notEqual(nativeWrite.status, 0, `native write-open should reject ${id}`);
        assert.deepEqual(await readFile(file), originalBytes);
        rejected.push({ id, native: nativeRead.stderr.trim() });
      }
      const next = rust('run', root, 'valid', '--script', script, '--', '校验后可继续');
      assert.equal(next.status, 0, next.stderr);
      const continued = await read('valid');
      assert.deepEqual(continued.slice(0, expected.length), expected);
      assert.equal(continued.at(-1).type, 'turn/end');
      assert.equal(continued.at(-1).data.turn, 2);
      results.push({ mode, verifiedIntactEvents: expected.length, forkRepair: true,
        originalReadsContinuedArtifact: true, rejected });
    });
  }

  const root = join(scratch, 'recovery');
  const broken = Buffer.from('malformed row\n');
  const trailing = (type) => Buffer.concat([broken, rows([{ type, seq: 1, time, data: {} }])]);
  await fixture(root, 'none', 'foreign-after-torn-row', [], trailing('fixture/future'));
  await fixture(root, 'none', 'retired-after-torn-row', [], trailing('tool/code-dispatch'));
  await withOriginal(root, 'none', async (read) => {
    assert.deepEqual(await read('foreign-after-torn-row'), []);
    const native = rust('history', root, 'foreign-after-torn-row');
    assert.equal(native.status, 0, native.stderr);
    assert.equal(JSON.parse(native.stdout).tail, 'invalid-final-records');
    await assert.rejects(() => read('retired-after-torn-row'));
    assert.match(rust('history', root, 'retired-after-torn-row').stderr, /retired V4 event/);
  });
  console.log(JSON.stringify({ baseline, node: process.version, platform: process.platform, results,
    foreignEventInDiscardedSuffix: true, retiredEventInDiscardedSuffixRejected: true }, null, 2));
} finally {
  await rm(scratch, { recursive: true, force: true });
}
