import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(process.argv[2] ?? '.');
const version = '0.2.2-rc.5';
const chain = [
  ['dsh-session'], ['dsh-session-projection'], ['dsh-system-prompt', { personaPrefix: '' }], ['dsh-tools'],
  ['dsh-tool-executor-native'], ['dsh-tool-call-timeout-policy'], ['dsh-tool-todo', { allowParallelInProgress: true }],
];
const upstream = createRequire(join(root, 'package.json'));
assert.equal(upstream('@deepseek-ai/dsh/package.json').version, version);
assert.equal(upstream('@deepseek-ai/cordis/package.json').version, '4.1.0');
const load = name => import(pathToFileURL(upstream.resolve(`@deepseek-ai/${name}`)));

async function withUpstream(activate, allowParallelInProgress = true) {
  const { Context } = await load('cordis');
  const context = new Context();
  const fibers = [];
  try {
    for (const [name, config] of chain) {
      assert.equal(upstream(`@deepseek-ai/${name}/package.json`).version, version);
      const module = await load(name);
      const settings = name === 'dsh-tool-todo' ? { allowParallelInProgress } : config;
      const fiber = context.plugin(module.default ?? module, settings);
      fibers.push(fiber);
      await fiber;
    }
    const { schemas } = context.tools.selectExecutor().describe(context.tools.definitions());
    assert.deepEqual(schemas.map(schema => schema.name), ['todo_write']);
    return await activate(context, schemas[0]);
  } finally {
    for (const fiber of fibers.reverse()) await fiber.dispose();
    assert.equal(context.get('tools'), undefined);
    await context.fiber.dispose();
  }
}

async function withLoader(configFile, activate) {
  const { boot } = await load('dsh-app-boot');
  const expectedNames = chain.map(([name]) => `@deepseek-ai/${name}`);
  for (const name of expectedNames) assert.equal(upstream(`${name}/package.json`).version, version);
  const entries = chain.map(([name, config]) => ({ id: name.slice(4), name: `@deepseek-ai/${name}`, config }));
  const context = await boot('dshr-tool-benchmark', configFile, [{ insert: entries }], undefined,
    pathToFileURL(join(root, 'package.json')).href);
  try {
    const mounted = [...context.loader.entries()].filter(entry => entry.options.name !== 'cordis:include');
    assert.deepEqual(mounted.map(entry => entry.options.name), expectedNames);
    assert.ok(mounted.every(entry => entry.fiber?.state === 2));
    const { schemas } = context.tools.selectExecutor().describe(context.tools.definitions());
    assert.deepEqual(schemas.map(schema => schema.name), ['todo_write']);
    return await activate(context, schemas[0]);
  } finally {
    await context.fiber.dispose();
    assert.equal(context.get('tools'), undefined);
  }
}

if (process.argv[3] === '--write-schema') {
  const extract = (_, schema) => schema;
  const parallel = await withUpstream(extract, true);
  const single = await withUpstream(extract, false);
  writeFileSync(resolve(process.argv[4]), JSON.stringify({ version, parallel, single }, null, 2) + '\n');
  process.exit(0);
}

if (['--official', '--official-loader'].includes(process.argv[3])) {
  const printSchema = (_, schema) => new Promise((done, reject) => {
    process.stdout.write(`${JSON.stringify(schema)}\n`, error => error ? reject(error) : done());
  });
  if (process.argv[3] === '--official') await withUpstream(printSchema);
  else await withLoader(resolve(process.argv[4]), printSchema);
  process.exit(0);
}

const cli = resolve(process.argv[3] ?? 'target/release/dshr.exe');
const trials = Number(process.argv[4] ?? 0);
const report = process.argv[5];
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const script = fileURLToPath(import.meta.url);
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(base, { recursive: true });
const scratch = mkdtempSync(join(base, 'dshr-tool-chain-'));
const env = { ...process.env, DSH_HOME: join(scratch, 'dsh-home') };
const emptyProfile = join(scratch, 'empty-profile.yml');
writeFileSync(emptyProfile, '[]\n');

function launch(binary, args, input) {
  const start = process.hrtime.bigint();
  const result = spawnSync(binary, args, { cwd: scratch, env, input, encoding: 'utf8', timeout: 30_000 });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return { stdout: result.stdout, elapsedMs: Number(process.hrtime.bigint() - start) / 1e6 };
}

const mount = { operation: 'mount-tools' };
const connect = { operation: 'connect' };
const schema = { operation: 'tool-schema' };
const status = { operation: 'status' };
const unmount = { operation: 'unmount-tools' };
const dep = (service, enabled = true) => ({ operation: 'set-dependency', service, enabled });
const dependencies = [dep('sessions'), dep('sessionProjections')];
const controlSequence = [mount, ...dependencies, connect, schema, unmount];

function requests(sequence) {
  return `${sequence.map((request, index) => JSON.stringify({ id: index, ...request })).join('\n')}\n`;
}

function control(sequence) {
  const { stdout, elapsedMs } = launch(cli, ['plugins', root], requests(sequence));
  const states = stdout.trim().split('\n').map(line => JSON.parse(line));
  assert.equal(states.length, sequence.length);
  states.forEach((state, index) => {
    assert.equal(state.id, index);
    assert.equal(state.ok, true, state.error);
  });
  return { states: states.map(state => state.result), elapsedMs };
}

const fixtureTodos = [{ content: '核对工具回填', status: 'in_progress' }, { content: '  完成持久化  ', status: 'pending' }];
const canonical = fixtureTodos.map(todo => ({ ...todo, content: todo.content.trim() }));
async function confirmTodo(ctx, schema) {
  const session = ctx.sessions.prepare('todo-direct');
  const detach = ctx.sessions.enter(session);
  try {
    ctx.sessions.announce(session);
    const batch = await ctx.tools.execute({ agent: { id: session.id, session }, signal: new AbortController().signal,
      calls: [{ id: 'native', type: 'tool-call', name: 'todo_write', arguments: JSON.stringify({ todos: fixtureTodos }) }] });
    assert.equal(batch.results[0].result.isError, false);
    assert.deepEqual(session.eventAt(0).data.todos, canonical);
    return { schema, text: batch.results[0].result.content[0].text };
  } finally {
    detach();
  }
}

const direct = await withUpstream(confirmTodo);
assert.deepEqual(await withLoader(emptyProfile, confirmTodo), direct);

const states = control([mount, dep('sessions'), connect, status, dep('sessionProjections'), schema,
  dep('sessionProjections', false), status, dep('sessionProjections'), schema, unmount]).states;
assert.equal(states[3].toolsPublished, false);
assert.equal(states[4].toolsPublished, true);
assert.deepEqual(states[5], direct.schema);
assert.deepEqual(states[4].worker.toolNames, ['todo_write']);
assert.equal(states[7].toolsPublished, false);
assert.deepEqual(states[7].worker.toolPlugins, []);
assert.deepEqual(states[9], direct.schema);
assert.equal(states[10].toolsPublished, false);
assert.deepEqual(states[10].worker.toolNames, []);

function file(name, text) {
  const path = join(scratch, name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  return path;
}

const model = (name, calls) => file(name, JSON.stringify([
  { text: ['更新清单'], calls: calls.map(todos => ({ name: 'todo_write', arguments: { todos } })) },
  { text: ['工具已回填'] },
 ]));
const normal = model('normal.json', [fixtureTodos]);
const invalid = model('invalid.json', [[...fixtureTodos, { content: 'parallel', status: 'in_progress' }]]);
const sequence = model('sequence.json', [fixtureTodos, [{ content: '核对工具回填', status: 'completed' }]]);
const profileName = 'headless';
file('tool.patch.yml', '- id: tool-todo\n  config: { allowParallelInProgress: false }\n');
const profile = file('dshr.json', JSON.stringify({ dataDir: 'data', dshInstall: root,
  dshProfile: { name: profileName, home: 'dsh-home', patches: ['tool.patch.yml'] } }));

function session(command, id, args = []) {
  return launch(cli, [command, '--profile', profile, '--session', id, ...args]).stdout;
}

function run(id, model, enabled, args = []) {
  const stdout = session('run', id, ['--dsh-tools', ...(enabled ? ['--allow-tool', 'todo_write'] : []),
    ...args, '--script', model, '--json', '--', '记录工作进度']);
  return stdout.trim().split('\n').map(line => JSON.parse(line)).filter(message => message.type === 'committed').map(message => message.event);
}

const selected = events => events.filter(event => ['tool/call', 'todo/write', 'tool/result'].includes(event.type));
const records = selected(run('allowed', normal, true));
assert.deepEqual(records.map(event => event.type), ['tool/call', 'todo/write', 'tool/result']);
assert.deepEqual(records[1].data.todos, canonical);
assert.equal(records[2].data.message.content[0].text, direct.text);
assert.equal(records[2].data.message.isError, false);
assert.deepEqual(records[2].sourceEventSeqs, [records[0].seq]);
assert.equal(records[1].seq, records[0].seq + 1);
assert.equal(records[2].seq, records[1].seq + 1);
assert.deepEqual(selected(JSON.parse(session('history', 'allowed')).events), records);
assert.deepEqual(selected(JSON.parse(session('history', 'allowed', ['--persistence', 'dsh'])).events), records);

const denied = selected(run('denied', normal, false));
assert.deepEqual(denied.map(event => event.type), ['tool/call', 'tool/result']);
assert.equal(denied[1].data.error.code, 'TOOL_DENIED');
const rejected = selected(run('rejected', invalid, true));
assert.deepEqual(rejected.map(event => event.type), ['tool/call', 'tool/result']);
assert.equal(rejected[1].data.message.isError, true);
assert.match(rejected[1].data.message.content[0].text, /at most one task may be in_progress/);
const ordered = selected(run('multiple', sequence, true));
assert.deepEqual(ordered.map(event => event.type), ['tool/call', 'todo/write', 'tool/result', 'tool/call', 'todo/write', 'tool/result']);
assert.deepEqual(ordered[4].data.todos, [{ content: '核对工具回填', status: 'completed' }]);
const originalWritten = selected(run('original-writer', sequence, true, ['--persistence', 'dsh']));
assert.deepEqual(originalWritten.map(event => event.type), ordered.map(event => event.type));
assert.deepEqual(selected(JSON.parse(session('history', 'original-writer')).events), originalWritten);
assert.deepEqual(selected(JSON.parse(session('history', 'original-writer', ['--persistence', 'dsh'])).events), originalWritten);

const comparisons = [];
const warmups = trials ? 2 : 0;
async function measure(program, args, input, inspect) {
  const start = process.hrtime.bigint();
  const sinceStart = () => Number(process.hrtime.bigint() - start) / 1e6;
  const child = spawn(program, args, { cwd: scratch, env, stdio: ['pipe', 'pipe', 'pipe'], timeout: 30_000 });
  const done = once(child, 'close');
  child.stdin.end(input);
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', data => { stderr += data; });
  const lines = createInterface({ input: child.stdout });
  let ready;
  let index = 0;
  for await (const line of lines) {
    const elapsed = sinceStart();
    if (inspect(JSON.parse(line), index++)) ready = elapsed;
  }
  const [code] = await done;
  const exit = sinceStart();
  assert.equal(code, 0, stderr);
  assert.ok(ready > 0 && exit >= ready);
  return { ready, exit };
}

function rust() {
  return measure(cli, ['plugins', root], requests(controlSequence), (state, index) => {
    assert.equal(state.id, index);
    assert.equal(state.ok, true, state.error);
    if (index === 3) assert.equal(state.result.toolsPublished, true);
    if (index === 5) assert.equal(state.result.toolsPublished, false);
    if (index !== 4) return false;
    assert.deepEqual(state.result, direct.schema);
    return true;
  });
}

function official() {
  return measure(process.execPath, [script, root, '--official'], undefined, received => {
    assert.deepEqual(received, direct.schema);
    return true;
  });
}

function officialLoader() {
  return measure(process.execPath, [script, root, '--official-loader', emptyProfile], undefined, received => {
    assert.deepEqual(received, direct.schema);
    return true;
  });
}

const variants = [['rustHostMs', rust], ['officialNodeMs', official], ['officialLoaderMs', officialLoader]];
for (let index = 0; index < trials + warmups; index += 1) {
  const pair = {};
  for (let variant = 0; variant < variants.length; variant++) {
    const [name, run] = variants[(index + variant) % variants.length];
    pair[name] = await run();
  }
  if (index >= warmups) comparisons.push(pair);
}
function quantile(key, stage, proportion) {
  const ordered = comparisons.map(row => row[key][stage]).toSorted((a, b) => a - b);
  return ordered[Math.ceil(ordered.length * proportion) - 1];
}
const summary = proportion => Object.fromEntries(variants.map(([key]) =>
  [key, { ready: quantile(key, 'ready', proportion), exit: quantile(key, 'exit', proportion) }]));

const evidence = {
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  platform: process.platform, arch: process.arch, node: process.version, chain: chain.map(([name]) => name),
  scope: 'same tool package group under direct Node Cordis, the published DSH Loader and the Rust host with one Node executor',
  runtime: { upstreamToolDefinition: true, upstreamTextEqual: true, blockedWithoutGrant: true,
    configuredSingleInProgress: true, multipleCallsKeepEventOrder: true,
    bothPersistenceImplementationsReadSameEvents: true, bothPersistenceImplementationsAcceptToolWrites: true,
    retractAndRepublish: true, officialLoaderActivePackageSetAndTodoResultVerified: true },
  ...(trials ? { warmups, trials, workload: 'cold process, activate same seven packages, get same tool schema, dispose, exit', comparisons,
    p50Ms: summary(.50), p95Ms: summary(.95),
  } : {}),
};
const output = `${JSON.stringify(evidence, null, 2)}\n`;
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
