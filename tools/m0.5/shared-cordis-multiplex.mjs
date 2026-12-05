import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and DSHR executable');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/cordis/package.json').version, '4.1.0');
const moduleUrl = name => pathToFileURL(require.resolve('@deepseek-ai/' + name)).href;
const { initProfile } = await import(moduleUrl('dsh-app-boot'));
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const root = await mkdtemp(join(parent, 'dshr-shared-multiplex-'));
const exec = promisify(execFile);
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));

const probe = trace => `
  import assert from 'node:assert/strict';
  import { appendFileSync } from 'node:fs';
  import { defineTool } from ${JSON.stringify(moduleUrl('dsh-tools'))};
  export const inject = ['tools', 'sessions'];
  export function apply(ctx) {
    const both = Promise.withResolvers();
    const fastFlushed = Promise.withResolvers();
    const slowFlushed = Promise.withResolvers();
    const fastFinished = Promise.withResolvers();
    const slowCancelled = Promise.withResolvers();
    let active = 0;
    for (const [index, name] of ['mux_wait', 'mux_finish'].entries()) {
      const slow = index === 0;
      ctx.tools.register(defineTool({
        name, description: 'Observe concurrent shared Cordis execution and host callbacks.',
        parameters: { mode: {type:'string', enum:['cancel', 'out-of-order', 'serial'], required:true} },
        timeoutMs: slow ? 1500 : 6000,
        isConcurrencySafe: ({ mode }) => mode !== 'serial',
        output: { schema: {type:'object', additionalProperties:false, properties:{text:{type:'string', required:true}}},
          render: (_args, result) => [{type:'text', text:result.text}] },
        async execute({ mode }, { agent, signal }) {
          const session = agent.session;
          assert.equal(ctx.sessions.get(session.id), session);
          const log = mark => appendFileSync(${JSON.stringify(trace)},
            JSON.stringify({ name, mark, pid:process.pid, sessionId:session.id }) + '\\n');
          const flush = async mark => {
            assert.equal(await ctx.sessions.flush(session), true);
            log(mark);
          };
          const aborted = new Promise(resolve => signal.addEventListener('abort', resolve, {once:true}));
          active++;
          log('started');
          try {
            if (mode === 'serial') {
              assert.equal(active, 1);
              await flush('only-checkpoint');
              log('returned');
              return {text:name + ':serial'};
            }
            if (active === 2) both.resolve();
            await both.promise;
            if (slow) {
              await fastFlushed.promise;
              await flush('own-checkpoint');
              slowFlushed.resolve();
              if (mode === 'cancel') {
                await aborted;
                assert.equal(signal.aborted, true);
                log('aborted');
                await assert.rejects(ctx.sessions.flush(session), /cancelled|outside its active shared request/);
                log('late-checkpoint-rejected');
                slowCancelled.resolve();
                return {text:'discard this late result'};
              }
              await fastFinished.promise;
              await flush('second-checkpoint');
            } else {
              await flush('own-checkpoint');
              fastFlushed.resolve();
              if (mode === 'cancel') {
                await slowCancelled.promise;
                assert.equal(signal.aborted, false);
                await flush('checkpoint-after-other-cancelled');
              } else {
                await slowFlushed.promise;
              }
              fastFinished.resolve();
            }
            log('returned');
            return {text:name + ':ok'};
          } finally {
            active--;
          }
        },
      }));
    }
  }
`;

async function run(mode) {
  const directory = join(root, mode);
  const home = join(directory, 'home');
  const data = join(directory, 'sessions');
  const workspace = join(directory, 'workspace');
  const profileDir = join(home, 'profiles', 'headless');
  const trace = join(directory, 'trace.jsonl');
  await mkdir(workspace, { recursive: true });
  initProfile(profileDir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(join(profileDir, 'cordis.yml'), '[]\n');
  await writeFile(join(profileDir, 'probe.mjs'), probe(trace));
  await writeFile(join(profileDir, 'cordis.patch.yml'), JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    // Use the Rust transport's deadline and per-request cancel frame.
    { id: 'timeout-policy', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'none' } },
    { insert: [{ id: 'mux-probe', name: './probe.mjs' }] },
  ]));
  const profile = join(directory, 'profile.json');
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home } }));
  const model = join(directory, 'model.json');
  const names = ['mux_wait', 'mux_finish'];
  await writeFile(model, JSON.stringify([
    { calls: names.map(name => ({ name, arguments: { mode } })) }, { text: ['Finished.'] },
  ]));
  const result = await exec(cli, ['headless', '--profile', profile, '--script', model, '--json',
    ...names.flatMap(name => ['--allow-tool', name]), '--', 'Exercise shared Cordis requests.'], {
    cwd: workspace, env: { ...env, DSH_HOME: home, DSH_TELEMETRY_MODE: 'DISABLED' },
    maxBuffer: 4 * 1024 * 1024, timeout: 40_000,
  }).catch(error => { throw Error(`${mode}: ${error.stdout}\n${error.stderr}`, { cause: error }); });
  const rows = result.stdout.trim().split('\n').map(line => JSON.parse(line));
  const id = rows.find(row => row.type === 'session').sessionId;
  assert.equal(rows.at(-1).reason.kind, 'completed');
  assert.equal(rows.at(-1).text, 'Finished.');
  const entries = (await readFile(trace, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.equal(new Set(entries.map(entry => entry.pid)).size, 1);
  assert.deepEqual([...new Set(entries.map(entry => entry.sessionId))], [id]);
  const traceOrder = entries.map(({ name, mark }) => name + ':' + mark);
  const history = await exec(cli, ['history', '--data-dir', data, '--session', id], { cwd: workspace, env });
  const { events } = JSON.parse(history.stdout);
  assert.ok(events.every((event, index) => event.seq === index));
  const calls = events.filter(event => event.type === 'tool/call');
  const results = events.filter(event => event.type === 'tool/result');
  assert.deepEqual(calls.map(event => event.data.name), names);
  assert.deepEqual(results.map(event => event.data.message.toolCallId), calls.map(event => event.data.callId));
  assert.deepEqual(results.map(event => event.sourceEventSeqs), calls.map(event => [event.seq]));
  if (mode === 'serial') {
    assert.deepEqual(traceOrder, names.flatMap(name => ['started', 'only-checkpoint', 'returned'].map(mark => name + ':' + mark)));
    assert.ok(calls[1].seq > results[0].seq);
  } else {
    assert.deepEqual(traceOrder.slice(0, 4), ['mux_wait:started', 'mux_finish:started',
      'mux_finish:own-checkpoint', 'mux_wait:own-checkpoint']);
    assert.ok(calls[1].seq < results[0].seq);
  }
  if (mode === 'cancel') {
    assert.deepEqual(traceOrder.slice(4), ['mux_wait:aborted', 'mux_wait:late-checkpoint-rejected',
      'mux_finish:checkpoint-after-other-cancelled', 'mux_finish:returned']);
    assert.equal(results[0].data.error.code, 'TOOL_TIMEOUT');
    assert.equal(results[1].data.message.isError, false);
    assert.equal(results[1].data.message.content[0].text, 'mux_finish:ok');
  } else {
    assert.equal(results.every(event => event.data.message.isError === false), true);
    if (mode === 'out-of-order') {
      assert.deepEqual(traceOrder.slice(-3), ['mux_finish:returned', 'mux_wait:second-checkpoint', 'mux_wait:returned']);
    }
  }
  return { mode, traceOrder, workerCount: 1, callSeqs: calls.map(event => event.seq),
    resultSeqs: results.map(event => event.seq), resultCodes: results.map(event => event.data.error?.code ?? 'completed') };
}

const cases = [];
for (const mode of ['out-of-order', 'cancel', 'serial']) cases.push(await run(mode));
const evidence = { upstreamVersion: '0.2.2-rc.5', upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', cordis: '4.1.0', ipcProtocol: 2,
  platform: process.platform, arch: process.arch, node: process.version,
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), cases };
const output = JSON.stringify(evidence, null, 2) + '\n';
if (report) await writeFile(resolve(report), output);
process.stdout.write(output);
