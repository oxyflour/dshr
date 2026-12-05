import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';

const [desktopArg, cliArg, reportArg, mode] = process.argv.slice(2);
assert.ok(desktopArg && cliArg, 'Pass the desktop executable, CLI executable, and optional report path');
assert.ok(mode === undefined || mode === '--official-picker' || mode === '--default-model');
const verifyDefault = mode === '--default-model';
const useOfficialPicker = mode === '--official-picker' || verifyDefault;
const official = process.env.DSHR_DESKTOP_DSH;
assert.ok(!useOfficialPicker || official, 'Set DSHR_DESKTOP_DSH to the locked official executable');
const desktop = resolve(desktopArg);
const cli = resolve(cliArg);
const root = mkdtempSync(join(resolve('target'), 'm1-model-workflow-'));
const workspace = join(root, 'workspace');
const home = join(root, 'data');
const sessions = join(home, 'sessions');
mkdirSync(workspace);

const requests = [];
const errors = [];
const key = 'dshr-model-workflow-fixture';
const frame = (type, data = {}) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], key);
    request.setEncoding('utf8');
    let raw = '';
    for await (const chunk of request) raw += chunk;
    const body = JSON.parse(raw);
    requests.push({
      model: body.model,
      thinking: body.thinking?.type,
      effort: body.output_config?.effort ?? null,
      prompt: body.messages.at(-1).content.find(block => block.type === 'text')?.text,
    });
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' });
    reply.write(frame('message_start', { message: { usage: { input_tokens: 12, output_tokens: 0 } } }));
    reply.write(frame('content_block_start', { index: 0, content_block: { type: 'text', text: '' } }));
    reply.write(frame('content_block_delta', { index: 0, delta: { type: 'text_delta', text: '桌面模型' } }));
    await setTimeout(180);
    reply.end(frame('content_block_delta', { index: 0, delta: { type: 'text_delta', text: '验证成功。' } })
      + frame('content_block_stop', { index: 0 })
      + frame('message_delta', { delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 8 } })
      + frame('message_stop'));
  } catch (error) {
    errors.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});

server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const provider = {
  ...env,
  DSHR_DESKTOP_HOME: home,
  ...(useOfficialPicker ? { DSHR_DESKTOP_DSH: official } : {}),
  DEEPSEEK_API_KEY: key,
  DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}`,
};

async function launch(instruction) {
  const child = spawn(desktop, [], { cwd: workspace, env: provider, stdio: 'inherit' });
  console.log(`[${child.pid}] ${instruction}`);
  const [status, signal] = await once(child, 'close');
  assert.equal(status, 0, `Desktop exited with ${status ?? signal}`);
  assert.deepEqual(errors, []);
}

function read(...args) {
  const result = spawnSync(cli, [...args, '--data-dir', sessions], { cwd: workspace, env, encoding: 'utf8' });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

try {
  await launch('选择 DeepSeek-V4-Pro 和高推理。发送 m1 或用中文输入法输入「吗」，看到完整回复后关闭窗口。');
  assert.equal(requests.length, 1);
  const changeModel = useOfficialPicker
    ? '打开「会话插件」，用官方选择器切到 Flash 并关闭推理，核对主窗口已同步。'
    : '切换 Flash 并关闭推理。';
  await launch(`确认原会话恢复为 DeepSeek-V4-Pro 和高推理。发送 m2。${changeModel}用主窗口发送 m3，看到完整回复后关闭。`);
  assert.ok(['m1', '吗'].includes(requests[0].prompt));
  assert.deepEqual(requests, [
    { model: 'deepseek-v4-pro', thinking: 'enabled', effort: 'high', prompt: requests[0].prompt },
    { model: 'deepseek-v4-pro', thinking: 'enabled', effort: 'high', prompt: 'm2' },
    { model: 'deepseek-flash', thinking: 'disabled', effort: null, prompt: 'm3' },
  ]);
  let catalog = read('list');
  assert.equal(catalog.length, 1);
  const original = catalog[0].header.id;
  const history = read('history', '--session', original);
  const configurations = history.events.filter(event => event.type === 'request/header')
    .map(event => {
      const { provider, model, reasoningEffort } = event.data.header.config;
      return { provider, model, reasoningEffort };
    });
  assert.deepEqual(configurations, [
    { provider: 'deepseek-official', model: 'deepseek-v4-pro', reasoningEffort: 'high' },
    { provider: 'deepseek-official', model: 'deepseek-v4-pro', reasoningEffort: 'high' },
    { provider: 'deepseek-official', model: 'deepseek-flash', reasoningEffort: 'off' },
  ]);
  const selected = history.events.filter(event => event.type === 'model/selection').map(event => event.data);
  assert.equal(selected.at(-1).reasoningEffort, 'off');
  assert.equal(history.events.filter(event => event.type === 'turn/end').length, 3);
  const report = { desktopLaunches: 2, sessions: catalog.length, useOfficialPicker, requests, configurations, completedTurns: 3 };
  if (verifyDefault) {
    const readDefault = () => JSON.parse(readFileSync(join(home, 'default-model.json'), 'utf8'));
    const inheritedFromOfficial = readDefault();
    assert.deepEqual(inheritedFromOfficial, {
      provider: 'deepseek-official', model: 'deepseek-flash', reasoningEffort: 'off',
    });
    await launch('重启后新建会话，保持继承的 Flash 和关闭推理，发送 m4。在这次新会话选择 Pro 和低推理。打开最早的会话，确认仍是 Flash 和关闭推理并发送 m5。再新建会话，保持继承的 Pro 和低推理，发送 m6 并关闭。');
    assert.deepEqual(requests.slice(3), [
      { model: 'deepseek-flash', thinking: 'disabled', effort: null, prompt: 'm4' },
      { model: 'deepseek-flash', thinking: 'disabled', effort: null, prompt: 'm5' },
      { model: 'deepseek-v4-pro', thinking: 'enabled', effort: 'low', prompt: 'm6' },
    ]);
    catalog = read('list');
    assert.equal(catalog.length, 3);
    const persisted = catalog.map(({ header: { id } }) => {
      const { events } = read('history', '--session', id);
      const prompts = events.filter(({ type, data }) => type === 'user/message' && data.source.kind === 'user')
        .map(({ data }) => data.content[0].text);
      assert.equal(events.filter(({ type }) => type === 'turn/end').length, prompts.length);
      return { original: id === original, prompts };
    });
    persisted.sort((a, b) => a.prompts.at(-1).localeCompare(b.prompts.at(-1)));
    assert.deepEqual(persisted, [
      { original: false, prompts: ['m4'] },
      { original: true, prompts: [requests[0].prompt, 'm2', 'm3', 'm5'] },
      { original: false, prompts: ['m6'] },
    ]);
    const inheritedFromNative = readDefault();
    assert.deepEqual(inheritedFromNative, {
      provider: 'deepseek-official', model: 'deepseek-v4-pro', reasoningEffort: 'low',
    });
    Object.assign(report, { desktopLaunches: 3, sessions: 3, completedTurns: 6,
      inheritedFromOfficial, inheritedFromNative, persisted });
  }
  const json = JSON.stringify(report, null, 2) + '\n';
  if (reportArg) writeFileSync(resolve(reportArg), json);
  console.log(json);
} finally {
  server.close();
}
