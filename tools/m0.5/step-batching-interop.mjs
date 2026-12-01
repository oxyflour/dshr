import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { completedTextHistory, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, oldArg, probeArg, report, count = '0', mode = 'cli', comparison = 'continuation'] = process.argv.slice(2);
assert.ok(installArg && cliArg && oldArg && probeArg, 'pass DSH installation, candidate, control and session-writer-probe');
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
assert.ok(['cli', 'writer'].includes(mode));
assert.ok(['continuation', 'dispatch'].includes(comparison));
const compareDispatch = comparison === 'dispatch';
const [install, cli, control, probe] = [installArg, cliArg, oldArg, probeArg].map(path => resolve(path));
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, version);
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-step-batching-'));
const workspace = join(root, 'workspace');
const nested = join(workspace, 'child');
const session = 'batch-fixture';
await mkdir(nested, { recursive: true });
await writeFile(join(nested, 'sample.txt'), 'tool reads the changed directory\n');
const directory = { calls: [{ name: 'working_directory', arguments: { cd: 'child' } }] };
const read = { calls: [{ name: 'read', arguments: { file_path: 'sample.txt' } }] };
const fixture = join(root, 'fixture.json');
const cancelFixture = join(root, 'cancel.json');
const resumeFixture = join(root, 'resume.json');
await writeFile(fixture, JSON.stringify([directory, read, { text: ['completed'] }]));
await writeFile(cancelFixture, JSON.stringify([directory, { text: ['still streaming', 'unreachable'],
  delay_ms: 8000, calls: read.calls }]));
await writeFile(resumeFixture, JSON.stringify([{ text: ['reopened'] }]));

function call(exe, args, status = 0, noPath = false, input) {
  const env = { ...process.env };
  if (noPath) {
    for (const key of Object.keys(env)) if (key.toLowerCase() === 'path') delete env[key];
    env.Path = '';
  }
  const child = spawnSync(exe, args, { cwd: workspace, env, input, encoding: 'utf8', timeout: 25_000 });
  assert.ifError(child.error);
  assert.equal(child.status, status, `${root}\n${child.stderr}\n${child.stdout}`);
  return child.stdout;
}

const options = data => ['--data-dir', data, '--session', session, '--workspace', workspace];
function run(exe, data, script, { extra = [], status = 0, noPath = true, tools = ['working_directory', 'read'] } = {}) {
  return call(exe, ['run', ...options(data), '--script', script, ...tools.flatMap(tool => ['--allow-tool', tool]),
    ...extra, '--json', '--', 'Run the fixture tools.'], status, noPath)
    .trim().split(/\r?\n/).map(line => JSON.parse(line));
}
const history = data => JSON.parse(call(cli, ['history', ...options(data)]));

function canonical(events) {
  let added = 0;
  const ids = new Map();
  return JSON.parse(JSON.stringify(events, (key, value) => {
    if (['time', 'time0', 'dt'].includes(key)) return undefined;
    if (typeof value !== 'string' || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(value)) return value;
    if (!ids.has(value)) ids.set(value, 'id-' + added++);
    return ids.get(value);
  }));
}

async function originalRead(data, compression = 'zstd') {
  return withDshHistory(install, data, compression, async store => {
    const snapshot = await store.stat(session);
    assert.ok(snapshot);
    const reader = await store.open(session, 'read');
    try {
      return { file: snapshot.location.path, events: (await reader.read()).events };
    } finally {
      await reader.close();
    }
  });
}

const rows = stream => stream.filter(row => row.type === 'committed').map(row => row.event);
const data = join(root, 'candidate');
const oldData = join(root, 'control');
const next = rows(run(cli, data, fixture));
const old = rows(run(control, oldData, fixture));
assert.deepEqual(canonical(next), canonical(old));
assert.equal(next.find(event => event.type === 'tool/result').data.message.content[0].text, nested);
assert.ok(next.filter(event => event.type === 'tool/result')[1].data.message.content[0].text.includes('tool reads the changed directory'));
const recorded = history(data);
assert.equal(recorded.tail, 'complete');
assert.deepEqual(recorded.events, next);
const original = await originalRead(data);
const before = await originalRead(oldData);
assert.deepEqual(original.events, next);
assert.deepEqual(before.events, old);

const frames = path => JSON.parse(call(probe, ['frames', path]));
const oldFrames = frames(before.file);
const newFrames = frames(original.file);
const of = (layout, seq) => layout.find(frame => frame.firstSeq !== null && frame.firstSeq <= seq && frame.lastSeq >= seq);
const starts = next.filter(event => event.type === 'step/start' && event.data.step > 1);
assert.equal(starts.length, 2);
for (const start of starts) {
  const stepEnd = next.find(event => event.type === 'step/end' && event.data.step === start.data.step - 1);
  const result = next.find(event => event.type === 'tool/result' && event.data.step === stepEnd.data.step);
  assert.equal(of(oldFrames, stepEnd.seq) === of(oldFrames, start.seq), compareDispatch);
  assert.equal(of(newFrames, stepEnd.seq), of(newFrames, start.seq));
  assert.notEqual(of(newFrames, result.seq), of(newFrames, start.seq));
  assert.equal(of(newFrames, stepEnd.seq).firstSeq, stepEnd.seq);
}
const firstStart = starts[0];
const firstFrame = of(newFrames, firstStart.seq);
assert.deepEqual(next.slice(firstFrame.firstSeq, firstFrame.lastSeq + 1).map(event => event.type),
  ['step/end', 'agent/inbox/spliced', 'step/start', 'user/message']);
assert.equal(next[firstStart.seq + 1].data.source.kind, 'working-directory');
const firstCalls = next.filter(event => event.type === 'tool/call' && next[event.seq - 1].type === 'assistant/message');
assert.equal(firstCalls.length, 2);
const groupedDispatches = firstCalls.filter(call => of(newFrames, call.seq) === of(newFrames, call.seq - 1));
assert.ok(groupedDispatches.length === 0 || groupedDispatches.length === firstCalls.length);
if (compareDispatch) {
  assert.deepEqual(groupedDispatches, firstCalls);
  for (const call of firstCalls) assert.notEqual(of(oldFrames, call.seq), of(oldFrames, call.seq - 1));
}
const savedContinuations = compareDispatch ? 0 : starts.length;
assert.equal(oldFrames.length - newFrames.length, savedContinuations + groupedDispatches.length);

const bytes = await readFile(original.file);
const fileName = relative(data, original.file);
for (const [kind, cut, recoveredStep] of [
  ['partial-magic', firstFrame.offset + 3, 1],
  ['partial-checksum', firstFrame.end - 2, 2],
]) {
  const damaged = join(root, kind);
  await cp(data, damaged, { recursive: true });
  await writeFile(join(damaged, fileName), bytes.subarray(0, cut));
  const truncated = history(damaged);
  assert.notEqual(truncated.tail, 'complete');
  const resumed = rows(run(cli, damaged, resumeFixture));
  assert.equal(resumed[0].type, 'step/end');
  assert.equal(resumed[0].data.step, recoveredStep);
  assert.equal(resumed[1].data.reason.kind, 'interrupted');
  assert.equal(resumed.filter(event => event.type === 'tool/call' || event.type === 'tool/result').length, 0);
  const after = history(damaged);
  assert.equal(after.tail, 'complete');
  assert.deepEqual(after.events.slice(0, truncated.events.length), truncated.events);
  assert.equal(after.events.filter(event => event.type === 'user/message' && event.data.source.kind === 'working-directory').length, 1);
  assert.deepEqual((await originalRead(damaged)).events, after.events);
}

const cancelledData = join(root, 'cancelled');
const cancelled = rows(run(cli, cancelledData, cancelFixture, { extra: ['--cancel-after-ms', '2000'], status: 130 }));
assert.equal(cancelled.filter(event => event.type === 'tool/call').length, 1);
assert.equal(cancelled.filter(event => event.type === 'tool/result').length, 1);
assert.equal(cancelled.findLast(event => event.type === 'step/end').data.step, 2);
assert.equal(cancelled.at(-1).data.reason.kind, 'aborted');
assert.deepEqual((await originalRead(cancelledData)).events, cancelled);

const mixedData = join(root, 'node-persistence');
const mixed = rows(run(cli, mixedData, fixture, { noPath: false, extra: ['--dsh-install', install, '--persistence', 'dsh'] }));
assert.deepEqual(canonical(mixed), canonical(next));
assert.deepEqual((await originalRead(mixedData)).events, mixed);

const jsonlSeed = completedTextHistory(1);
const jsonlEvents = [];
let candidateJsonl;
for (const [role, exe] of [['control', control], ['candidate', cli]]) {
  const data = join(root, 'jsonl-' + role);
  await withDshHistory(install, data, 'none', store => writeHistory(store, session, workspace, jsonlSeed));
  const added = rows(run(exe, data, fixture));
  const saved = await originalRead(data, 'none');
  assert.ok(saved.file.endsWith('.jsonl'));
  assert.deepEqual(saved.events, [...jsonlSeed, ...added]);
  if (role === 'candidate') candidateJsonl = { data, ...saved };
  jsonlEvents.push(added);
}
assert.deepEqual(canonical(jsonlEvents[0]), canonical(jsonlEvents[1]));

if (compareDispatch) {
  const first = firstCalls[0];
  const dispatchFrame = of(newFrames, first.seq);
  assert.deepEqual(next.slice(dispatchFrame.firstSeq, dispatchFrame.lastSeq + 1).map(event => event.type),
    ['assistant/message', 'tool/call']);

  async function recoverDispatch(label, source, file, prefix, compression, expectedCode) {
    const damaged = join(root, label);
    await cp(source, damaged, { recursive: true });
    await writeFile(join(damaged, relative(source, file)), prefix);
    const before = history(damaged);
    assert.equal(before.events.filter(event => event.type === 'tool/call').length, Number(expectedCode === 'TOOL_OUTCOME_UNKNOWN'));
    assert.ok(!before.events.some(event => event.type === 'tool/result' || event.type === 'working-directory/change'));
    const resumed = rows(run(cli, damaged, resumeFixture));
    const recovery = resumed.filter(event => event.type === 'tool/result');
    assert.deepEqual(recovery.map(event => event.data.error.code), expectedCode ? [expectedCode] : []);
    assert.equal(resumed.find(event => event.type === 'turn/end').data.reason.kind, 'interrupted');
    assert.ok(!resumed.some(event => event.type === 'tool/call' || event.type === 'working-directory/change'));
    if (expectedCode === 'TOOL_OUTCOME_UNKNOWN') {
      assert.deepEqual(recovery[0].sourceEventSeqs, [before.events.find(event => event.type === 'tool/call').seq]);
    } else if (expectedCode) {
      assert.equal(recovery[0].sourceEventSeqs, undefined);
    }
    const after = history(damaged);
    assert.equal(after.tail, 'complete');
    assert.deepEqual(after.events.slice(0, before.events.length), before.events);
    assert.deepEqual((await originalRead(damaged, compression)).events, after.events);
  }

  await recoverDispatch('dispatch-partial-magic', data, original.file, bytes.subarray(0, dispatchFrame.offset + 3), 'zstd');
  await recoverDispatch('dispatch-partial-checksum', data, original.file,
    bytes.subarray(0, dispatchFrame.end - 2), 'zstd', 'TOOL_OUTCOME_UNKNOWN');
  const jsonlAssistant = candidateJsonl.events.find(event => event.type === 'tool/call').seq - 1;
  const lines = (await readFile(candidateJsonl.file, 'utf8')).split('\n');
  for (const [offset, code] of [[0, 'TOOL_NOT_STARTED'], [1, 'TOOL_OUTCOME_UNKNOWN']]) {
    await recoverDispatch(`dispatch-jsonl-${offset}`, candidateJsonl.data, candidateJsonl.file,
      lines.slice(0, jsonlAssistant + 2 + offset).join('\n') + '\n{"seq":', 'none', code);
  }

  const multi = join(root, 'multi-dispatch.json');
  const multiData = join(root, 'multi-dispatch');
  await writeFile(multi, JSON.stringify([{ calls: [{ name: 'count_chars', arguments: { text: 'denied' } }, ...directory.calls] },
    { text: ['completed'] }]));
  const multiLog = rows(run(cli, multiData, multi, { tools: ['working_directory'] }));
  assert.deepEqual(multiLog.filter(event => event.type === 'tool/call').map(event => event.data.name), ['count_chars', 'working_directory']);
  const [firstCall, firstResult, secondCall, secondResult] = multiLog.filter(event => ['tool/call', 'tool/result'].includes(event.type));
  assert.equal(firstResult.data.error.code, 'TOOL_DENIED');
  assert.equal(secondResult.data.message.content[0].text, nested);
  assert.deepEqual([firstResult.sourceEventSeqs, secondResult.sourceEventSeqs], [[firstCall.seq], [secondCall.seq]]);
  const multiSaved = await originalRead(multiData);
  assert.deepEqual(multiSaved.events, multiLog);
  const multiFrames = frames(multiSaved.file);
  assert.equal(of(multiFrames, firstCall.seq), of(multiFrames, firstCall.seq - 1));
  assert.notEqual(of(multiFrames, firstResult.seq), of(multiFrames, secondCall.seq));
}

const tools = 32;
const savedFramesPerTool = Number(!compareDispatch) + Number(groupedDispatches.length > 0);
const warmups = trials > 1 ? 2 : 0;
const delay = 125;
const script = join(root, 'benchmark-model.json');
if (trials > 0) {
  await writeFile(script, JSON.stringify([
    ...Array.from({ length: tools }, () => ({ calls: [{ name: 'count_chars', arguments: { text: '文字a' } }] })),
    { text: ['completed'] },
  ]));
}
const summarize = values => {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(sorted.length * 0.5) - 1], p95: sorted[Math.ceil(sorted.length * 0.95) - 1] };
};
const summarizePairs = (samples, metrics) => Object.fromEntries(metrics.map(metric => [metric, Object.fromEntries(
  ['control', 'candidate'].map(role => [role, summarize(samples.map(sample => sample[role][metric]))]))]));

async function localBenchmark() {
  const priorTurns = 1000;
  const seed = join(root, 'benchmark-seed');
  const seedEvents = completedTextHistory(priorTurns);
  await withDshHistory(install, seed, 'zstd', store => writeHistory(store, session, workspace, seedEvents));
  const samples = [];
  for (let index = 0; index < trials + warmups; index += 1) {
    const pair = {};
    const tails = {};
    for (const role of index % 2 ? ['candidate', 'control'] : ['control', 'candidate']) {
      const target = join(root, `benchmark-${index}-${role}`);
      await cp(seed, target, { recursive: true });
      await setTimeout(delay);
      const started = performance.now();
      const output = run(role === 'candidate' ? cli : control, target, script, { tools: ['count_chars'] });
      const totalMs = performance.now() - started;
      const events = rows(output);
      const starts = events.filter(event => event.type === 'step/start');
      const answers = events.filter(event => event.type === 'tool/result');
      assert.equal(starts.length, tools + 1);
      assert.deepEqual(answers.map(event => event.data.message.content[0].text), Array(tools).fill('3'));
      assert.equal(output.find(row => row.type === 'text').text, 'completed');
      const saved = await originalRead(target);
      assert.deepEqual(saved.events.slice(0, seedEvents.length), seedEvents);
      assert.deepEqual(saved.events.slice(seedEvents.length), events);
      const tailFrames = frames(saved.file).filter(frame => frame.firstSeq !== null && frame.firstSeq >= seedEvents.length).length;
      pair[role] = { totalMs, betweenFirstAndFinalStepMs: starts.at(-1).time - starts[0].time, appendedFrames: tailFrames };
      tails[role] = events;
    }
    assert.deepEqual(canonical(tails.candidate), canonical(tails.control));
    assert.equal(pair.control.appendedFrames - pair.candidate.appendedFrames, tools * savedFramesPerTool);
    if (index >= warmups) samples.push(pair);
  }
  const metrics = ['totalMs', 'betweenFirstAndFinalStepMs', 'appendedFrames'];
  return { priorTurns, tools, trials, warmups, delay, identicalLogicalLogs: true, samples, summaries: summarizePairs(samples, metrics) };
}

async function writerBenchmark() {
  const beforePath = join(root, 'writer-source-control');
  const afterPath = join(root, 'writer-source-candidate');
  const before = rows(run(control, beforePath, script, { tools: ['count_chars'] }));
  const events = rows(run(cli, afterPath, script, { tools: ['count_chars'] }));
  assert.deepEqual(canonical(before), canonical(events));
  const header = history(afterPath).header;
  const inputs = {};
  const batches = {};
  for (const [role, path] of [['control', beforePath], ['candidate', afterPath]]) {
    const saved = await originalRead(path);
    const layout = frames(saved.file);
    const split = layout.slice(1).map(frame => events.slice(frame.firstSeq, frame.lastSeq + 1));
    assert.deepEqual(split.flat(), events);
    batches[role] = split.length;
    inputs[role] = JSON.stringify([header, split]);
  }
  assert.equal(batches.control - batches.candidate, tools * savedFramesPerTool);
  const samples = [];
  for (let index = 0; index < trials + warmups; index += 1) {
    const pair = {};
    for (const role of index % 2 ? ['candidate', 'control'] : ['control', 'candidate']) {
      const target = join(root, `writer-${index}-${role}`);
      await mkdir(target);
      await setTimeout(delay);
      const output = JSON.parse(call(probe, ['create', target, 'zstd'], 0, true, inputs[role]));
      const saved = await originalRead(target);
      assert.deepEqual(saved.events, events);
      pair[role] = { writeMs: output.milliseconds };
    }
    if (index >= warmups) samples.push(pair);
  }
  return { tools, batches, trials, warmups, delay, identicalEventPayloads: true, officialReadsAllFiles: true,
    scope: 'Rust writer create, encode, append and sync; input parsing and process startup excluded',
    samples, summaries: summarizePairs(samples, ['writeMs']) };
}

const sha = async path => createHash('sha256').update(await readFile(path)).digest('hex');
const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
  cliSha256: await sha(cli), controlCliSha256: await sha(control), probeSha256: await sha(probe),
  endAndNextStartShareFrame: true, sideEffectsAndResultsStillCommittedFirst: true, queuedDirectoryNoticeInOrder: true,
  sameLogicalEventsAndOriginalRead: true, nodePersistenceRoundTrip: true, originalJsonlReadBack: true,
  tornFrameBeforeAndAfterDecodedRowsRecoversWithoutToolReplay: true, nextStepCancellationReadBack: true,
  frameCounts: { candidate: newFrames.length, control: oldFrames.length, savedContinuations, groupedDispatches: groupedDispatches.length },
  ...(compareDispatch && { firstDispatchAndAssistantShareFrame: true, interruptedDispatchRecoveredInBothEncodings: true,
    sequentialMultipleCallsAndDenialReadBack: true }),
  ...(trials > 0 && { hardware: { arch: arch(), os: release(), cpu: cpus()[0]?.model },
    ...(mode === 'cli' ? { localBenchmark: await localBenchmark() } : { writerBenchmark: await writerBenchmark() }) }) };
const output = JSON.stringify(result, null, 2) + '\n';
if (report) await writeFile(report, output);
else process.stdout.write(output);
