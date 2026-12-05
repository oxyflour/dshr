import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, cliArg, report, mode = 'spawn'] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and DSHR executable');
assert.ok(['spawn', 'fork'].includes(mode));
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/cordis/package.json').version, '4.1.0');
const moduleUrl = name => pathToFileURL(require.resolve('@deepseek-ai/' + name)).href;
const { initProfile } = await import(moduleUrl('dsh-app-boot'));
const root = await mkdtemp(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'dshr-shared-sessions-'));
const [home, workspace, data, trace, profile] = ['home', 'workspace', 'sessions', 'trace.jsonl', 'profile.json']
  .map(name => join(root, name));
const task = 'Run the shared host parent.';
const delegate = 'Run the shared host child.';
const seed = 'Finish a turn before making a seeded fork.';
const userTool = { name: 'session_probe', id: 'root_probe', args: {} };
const childTool = { ...userTool, id: 'child_probe' };
const afterChild = { ...userTool, id: 'after_child', args: { afterChild:true } };
const spawn = { name: mode === 'fork' ? 'subagent_fork' : 'subagent', id: 'shared_spawn', args: {
  name: 'reviewer', description: 'Check the shared worker on a separate session', prompt: delegate,
} };

let failure;
let parentRequests = 0, childRequests = 0, childMessages = 0;
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const bytes = [];
    for await (const chunk of request) bytes.push(chunk);
    const input = JSON.parse(Buffer.concat(bytes));
    const content = input.messages.flatMap(message => message.content);
    const sees = text => content.some(block => block.type === 'text' && block.text.includes(text));
    const isChild = sees(delegate);
    const isParent = !isChild && sees(task);
    const next = isParent ? [spawn, userTool, afterChild][parentRequests++] : isChild ? [childTool][childRequests++] : undefined;
    const visible = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    if (content.some(block => block.type === 'tool_result' && block.tool_use_id === childTool.id)) childMessages++;
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(messagesAnswer(visible, next ? [next] : 'text', workspace, false, isParent ? task : isChild ? delegate : seed));
  } catch (error) {
    failure = error;
    response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');

try {
  await once(server, 'listening');
  await mkdir(workspace);
  const profileDir = join(home, 'profiles', 'headless');
  initProfile(profileDir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(join(profileDir, 'cordis.yml'), '[]\n');
  await writeFile(join(profileDir, 'probe.mjs'), `
    import assert from 'node:assert/strict';
    import { appendFileSync } from 'node:fs';
    import { defineTool } from ${JSON.stringify(moduleUrl('dsh-tools'))};
    export const inject = ['tools', 'sessions', 'agents'];
    export function apply(ctx) {
      const both = Promise.withResolvers();
      const childClosed = Promise.withResolvers();
      const log = (mark, session) => appendFileSync(${JSON.stringify(trace)},
        JSON.stringify({ mark, session:session.id, parent:session.header.parentSession, pid:process.pid }) + '\\n');
      const present = new Set();
      ctx.on('agent/pre-step', ({agent}, next) => {
        assert.equal(ctx.sessions.get(agent.session.id), agent.session);
        log('pre-step', agent.session);
        return next();
      });
      ctx.on('session/disposed', session => {
        if (session.header.parentSession) {
          log('child-closed', session);
          childClosed.resolve(session.id);
        }
      }, {global:true});
      ctx.tools.register(defineTool({
        name:'session_probe', description:'Verify both sessions are live in the same shared Worker.',
        parameters:{ afterChild:{type:'boolean'} }, timeoutMs:10000,
        output:{ schema:{type:'object', additionalProperties:false, properties:{session:{type:'string', required:true}}},
          render:(_args, result) => [{type:'text', text:result.session}] },
        async execute({afterChild}, {agent}) {
          const session = agent.session;
          assert.equal(ctx.sessions.get(session.id), session);
          if (afterChild) {
            const childId = await childClosed.promise;
            assert.equal(ctx.sessions.get(childId), undefined);
            assert.equal(await ctx.sessions.flush(session), true);
            log('after-child-flush', session);
            return {session:session.id};
          }
          present.add(session.id);
          log('started', session);
          if (present.size === 2) both.resolve();
          await both.promise;
          for (const id of present) assert.ok(ctx.sessions.get(id));
          assert.equal(await ctx.sessions.flush(session), true);
          log('flushed', session);
          return {session:session.id};
        },
      }));
    }
  `);
  await writeFile(join(profileDir, 'cordis.patch.yml'), JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'none' } },
    { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${server.address().port}`, reasoningEffort: 'off' } },
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-retry', disabled: true },
    { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
    { insert: [{ id: 'session-probe', name: './probe.mjs' }] },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home } }));
  const exec = promisify(execFile);
  const inherited = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
      .includes(name.toLowerCase())));
  const options = { cwd: workspace, timeout: 35_000, maxBuffer: 4 * 1024 * 1024,
    env: { ...inherited, DSH_HOME: home, DSH_TELEMETRY_DISABLED: '1', DEEPSEEK_API_KEY: fixtureKey } };
  const run = (prompt, resume) => exec(cli, ['headless', '--profile', profile, '--permission-mode', 'read-only',
    '--allow-tool', spawn.name, '--allow-tool', 'send_message', '--allow-tool', 'session_probe', '--json',
    ...(resume ? ['--session-id', resume] : []), '--', prompt], options)
      .then(({stdout}) => stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)))
      .catch(error => { throw failure ?? Error(`${error.stdout}\n${error.stderr}`, { cause: error }); });
  let resume;
  if (mode === 'fork') {
    const seedRows = await run(seed);
    assert.equal(seedRows.at(-1).reason.kind, 'completed');
    resume = seedRows.find(row => row.type === 'session').sessionId;
    await writeFile(trace, '');
  }
  const rows = await run(task, resume);
  if (failure) throw failure;
  assert.equal(rows.at(-1).reason.kind, 'completed');
  const parent = rows.find(row => row.type === 'session').sessionId;
  const entries = (await readFile(trace, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  const child = entries.find(entry => entry.session !== parent)?.session;
  assert.ok(child);
  assert.equal(new Set(entries.map(entry => entry.pid)).size, 1);
  assert.equal(entries.find(entry => entry.session === child).parent, parent);
  const tools = entries.filter(entry => entry.mark !== 'pre-step');
  assert.deepEqual(tools.map(entry => entry.mark), ['started', 'started', 'flushed', 'flushed', 'child-closed', 'after-child-flush']);
  assert.deepEqual(new Set(tools.map(entry => entry.session)), new Set([parent, child]));
  async function history(session, id) {
    const { stdout } = await exec(cli, ['history', '--data-dir', data, '--session', session], options);
    const { header, events } = JSON.parse(stdout);
    assert.ok(events.every(({seq}, index) => seq === index));
    const call = events.find(event => event.type === 'tool/call' && event.data.callId === id);
    const result = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === id);
    assert.equal(result?.data.message.isError, false);
    assert.deepEqual(result.sourceEventSeqs, [call.seq]);
    assert.equal(result.data.message.content[0].text, session);
    assert.equal(header.isSeeded, session === child && mode === 'fork');
    const inherited = events.filter(event => event.type === 'session/end-seed' && event.data.inherited);
    assert.equal(inherited.length, Number(header.isSeeded));
    return { callSeq:call.seq, resultSeq:result.seq, ...(header.isSeeded && { inheritedCount:inherited[0].seq }) };
  }
  assert.equal(childMessages, 1);
  const evidence = { dsh:'0.2.2-rc.5', tag:'dsh-v0.2.2-rc.5',
    commit:'9c2670d3bce5275e0d1610272958121af87787bb', cordis:'4.1.0',
    cliSha256:createHash('sha256').update(await readFile(cli)).digest('hex'), workerCount:1, mode,
    toolTrace:tools.map(entry => [entry.session === parent ? 'root' : 'child', entry.mark]),
    root:await history(parent, userTool.id), child:await history(child, childTool.id), rootAfterChild:await history(parent, afterChild.id) };
  if (report) await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence));
} catch (error) {
  console.error('Fixture retained at ' + root);
  throw error;
} finally {
  await new Promise(resolve => server.close(resolve));
}
