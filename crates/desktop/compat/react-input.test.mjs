import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';

import { nodes as flatten, startHostedWorker } from './react-test-worker.mjs';

const entries = [
  '@deepseek-ai/dsh-client-input-trigger',
  '@deepseek-ai/dsh-client-commands',
  ...['input-trigger', 'commands', 'skill', 'reference', 'model-selection', 'permission-presets', 'agent-preset', 'agent-team'].map(name => '@deepseek-ai/dsh-client-ui-' + name),
].map(id => ({ id }));

test('stock skill completion uses the selected Host catalog and inserts a plain slash token', { timeout: 15000 }, async t => {
  const pending = Promise.withResolvers();
  const started = Promise.withResolvers();
  t.after(pending.resolve);
  const calls = [];
  const server = createServer(async (request, response) => {
    if (request.url === '/start') {
      response.writeHead(302, { location: '/desktop', 'Set-Cookie': 'test=skill; HttpOnly' }).end();
      return;
    }
    assert.equal(request.headers.cookie, 'test=skill');
    if (request.url === '/desktop') {
      response.end('<script>globalThis["__DSH_BOOT__"] = ' + JSON.stringify({ entries }) + '</script>');
      return;
    }
    let body = '';
    for await (const bytes of request) body += bytes;
    const { method, payload: { args } } = JSON.parse(body);
    calls.push({ method, args });
    assert.equal(method, 'skills/list');
    const name = args.request.sessionId === 'first' ? 'guide-old' : 'guide-current';
    if (args.request.sessionId === 'first') {
      started.resolve();
      await pending.promise;
    }
    response.end(JSON.stringify({ result: { ok: true, value: { skills: [
      { name, description: 'Fixture guide', path: 'guides/SKILL.md', modelInvocable: false },
    ] } } }));
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  const url = 'http://127.0.0.1:' + server.address().port + '/start';
  const { send, next, close } = startHostedWorker(t, 'input');
  const show = (serial, session, skills = true) => send({ kind: 'show', serial, session, url, skills, height: 320 });
  const track = (serial, revision, draft) => send({ kind: 'track', serial, revision, draft, caret: draft.length, children: [] });
  const has = (frame, text) => flatten(frame.tree).some(node => node.text === text);
  show(1, 'first');
  track(1, 1, '/guide');
  await started.promise;
  show(2, 'selected');
  track(2, 2, '🙂 /guide');
  let frame = await next(frame => frame.serial === 2 && frame.revision === 2 && has(frame, 'guide-current'));
  pending.resolve();
  assert(!has(frame, 'guide-old'));
  assert(flatten(frame.tree).some(node => /Fixture guide/.test(node.text ?? '')));
  send({ kind: 'key', serial: 1, revision: 1, key: 'enter', request: 1 });
  send({ kind: 'key', serial: 2, revision: 2, key: 'enter', request: 2 });
  const edit = await next(frame => frame.kind === 'invoke' && frame.service === 'input' && frame.method === 'edit');
  assert.equal(edit.serial, 2);
  assert.equal(edit.params.event, 'slash/input-insert-text');
  assert.deepEqual([edit.params.start, edit.params.end, edit.params.text], [3, 9, '/guide-current ']);
  assert.equal(edit.params.reference, undefined);
  show(3, 'disabled', false);
  track(3, 3, '/guide');
  frame = await next(frame => frame.serial === 3 && frame.revision === 3);
  assert.equal(frame.open, false);
  assert.deepEqual(calls.map(({ args }) => args.request.sessionId), ['first', 'selected']);
  await close();
});

test('unchanged input Clients render, pick and drill in the GPUI renderer seat', { timeout: 15000 }, async t => {
  const calls = [];
  let rejectFirstDisable = true;
  const initialCommands = Promise.withResolvers();
  t.after(initialCommands.resolve);
  const server = createServer(async (request, response) => {
    if (request.url === '/start') {
      response.writeHead(302, { location: '/desktop', 'Set-Cookie': 'test=bound; HttpOnly' }).end();
      return;
    }
    assert.equal(request.headers.cookie, 'test=bound');
    if (request.url === '/desktop') {
      response.end('<script>globalThis["__DSH_BOOT__"] = ' + JSON.stringify({ entries }) + '</script>');
      return;
    }
    let body = '';
    for await (const bytes of request) body += bytes;
    const { method, payload: { args } } = JSON.parse(body);
    calls.push({ method, ...args });
    let value;
    if (method === 'commands/list') {
      if (args.agentId === 'first') await initialCommands.promise;
      value = [{ name: 'compact', description: 'Compress' }];
    }
    if (method === 'commands/execute') value = { result: { kind: 'success' } };
    if (method === 'session/modelCatalog') value = {
      default: { provider: 'fixture', model: 'm1' },
      groups: [{ id: 'fixture', name: 'Fixture', models: [1, 2, 3, 4, 5].map(i => ({
        id: 'm' + i, name: 'Fixture Model ' + i,
        reasoning: { defaultEffort: 'low', efforts: [{ id: 'low', name: 'Low' }, { id: 'high', name: 'High' }] },
      })) }],
      failures: [],
    };
    if (method === 'session/selectModel') {
      const { sessionId, ...selected } = args.request;
      assert.equal(sessionId, 'controls');
      value = { selected };
    }
    if (method === 'permissionPresets/catalog') value = {
      options: [
        { value: 'read-only', name: 'Read Only' },
        { value: 'workspace-write', name: 'Workspace Write' },
        { value: 'danger-full-access', name: 'Full access' },
      ], defaultOptions: [],
    };
    if (method === 'agentPresets/list') value = {
      presets: [{ id: 'standard', isDefault: true }, { id: 'ptc' }, { id: 'minimal' }],
    };
    if (method === 'agentPresets/select') {
      assert.equal(args.agentId, 'preset-a');
      value = args.agentPreset;
    }
    if (method === 'agentTeams/setEnabled' && !args.enabled && rejectFirstDisable) {
      rejectFirstDisable = false;
      response.end(JSON.stringify({ result: { ok: false, error: { message: 'Fixture writer held' } } }));
      return;
    }
    if (method === 'fileReferences/list') value = args.query === 'notes/'
      ? [{ path: 'notes/read me.md', kind: 'file' }]
      : [{ path: 'notes', kind: 'directory' }];
    if (method === 'sessionReferenceResolver/candidates') value = [];
    response.end(JSON.stringify({ result: { ok: true, value } }));
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  const url = 'http://127.0.0.1:' + server.address().port + '/start';
  const { send, next, close } = startHostedWorker(t, 'input');
  const show = (serial, session, commands = true) => send({
    kind: 'show', serial, session, url, dark: false, height: 320, commands,
    references: true, files: true, sessions: true,
  });
  const track = (serial, revision, draft, frozen = false) => send({
    kind: 'track', serial, revision, draft, caret: draft.length, children: [], frozen,
  });
  const row = async (serial, revision, text) => {
    const option = node => node.events.includes('mouseDown') && flatten(node).some(child => child.text === text);
    const frame = await next(frame => frame.serial === serial && frame.revision === revision
      && flatten(frame.tree).some(option));
    return flatten(frame.tree).find(option);
  };
  const icons = node => flatten(node).filter(child => child.tag === 'svg');
  const press = (serial, revision, key) => send({ kind: 'key', serial, revision, key, request: 0 });
  show(1, 'first');
  track(1, 1, '/comp');
  await next(frame => frame.serial === 1 && flatten(frame.tree).some(node => node.style?.widthFraction === 0.32));
  initialCommands.resolve();
  const command = await row(1, 1, 'compact');
  t.diagnostic('Original slash row rendered');
  send({ kind: 'pointer', serial: 1, revision: 1, event: 'mouseDown', id: command.id });
  const consumed = await next(frame => frame.kind === 'invoke' && frame.service === 'input' && frame.method === 'edit');
  t.diagnostic('Original slash row handled the pointer');
  assert.equal(consumed.params.event, 'slash/input-consume-token');
  assert.deepEqual([consumed.params.start, consumed.params.end], [0, 5]);
  const run = await next(frame => frame.kind === 'invoke' && frame.service === 'input' && frame.method === 'run');
  assert.equal(run.params.line, '/compact');
  send({ kind: 'reply', serial: 1, request: run.request, result: { allowed: true } });
  track(1, 2, '🙂 @');
  const folder = await row(1, 2, 'notes/');
  assert.equal(folder.selected, true);
  assert.match(icons(folder)[0].svg, /<path\b/);
  press(1, 2, 'tab');
  const drill = await next(frame => frame.kind === 'invoke' && frame.service === 'input' && frame.method === 'edit');
  assert.deepEqual([drill.params.start, drill.params.end, drill.params.text], [3, 4, '@notes/']);
  track(1, 3, '🙂 @notes/');
  const file = await row(1, 3, 'read me.md');
  assert.equal(file.selected, true);
  press(1, 3, 'enter');
  const reference = await next(frame => frame.kind === 'invoke' && frame.service === 'input' && frame.method === 'edit');
  t.diagnostic('Original reference inserted');
  assert.deepEqual(reference.params.reference, {
    source: 'reference', appearance: 'file', label: 'read me.md',
    ref: '@"notes/read me.md"', clipboardText: '@"notes/read me.md"',
  });
  show(2, 'second');
  track(2, 4, '@', true);
  press(1, 3, 'enter');
  await next(frame => frame.serial === 2 && frame.revision === 4 && frame.open === false);
  show(3, 'disabled', false);
  track(3, 5, '/');
  await next(frame => frame.serial === 3 && frame.revision === 5 && frame.open === false);
  assert.ok(calls.some(call => call.agentId === 'first' && call.method === 'commands/execute'));
  assert.ok(calls.some(call => call.agentId === 'first' && call.query === 'notes/'));
  assert.ok(!calls.some(call => call.agentId === 'second' && call.method === 'fileReferences/list'));
  assert.ok(!calls.some(call => call.agentId === 'disabled' && call.method === 'commands/list'));
  const controls = { model: { provider: 'fixture', model: 'm1' }, permission: 'workspace-write', locked: false, blank: false };
  send({ kind: 'show', serial: 4, session: 'controls', url, dark: true, height: 320,
    commands: true, models: true, permissions: true, controls });
  track(4, 6, '');
  const button = async (seat, label, inPortal = false) => {
    const target = frame => {
      const portal = flatten(frame[seat]).find(node => node.portal);
      const root = inPortal ? portal : portal ? undefined : frame[seat];
      return flatten(root).find(node => node.tag === 'button' && !node.disabled && flatten(node).some(child => child.text === label));
    };
    const frame = await next(frame => frame.serial === 4 && target(frame));
    return target(frame);
  };
  const click = id => send({ kind: 'seat', serial: 4, event: 'click', id });
  const modelTrigger = await button('model', 'Fixture Model 1');
  assert.equal(modelTrigger.style.height, 28);
  assert.deepEqual(icons(modelTrigger).map(icon => icon.style.width), [14]);
  assert.ok(icons(modelTrigger).every(icon => /^<svg\b[^>]*viewBox=/.test(icon.svg)));
  click(modelTrigger.id);
  t.diagnostic('Original model seat loaded');
  const modelCell = await button('model', '模型', true);
  assert.equal(modelCell.style.height, 34);
  assert.equal(modelCell.style.alignItems, 'center');
  assert.equal(modelCell.style.lineHeight, 20);
  assert.ok(flatten(modelCell).some(node => node.style?.flexGrow && node.style.textRight));
  assert.deepEqual(icons(modelCell).map(icon => icon.style.height), [14]);
  send({ kind: 'seat', serial: 4, event: 'key', id: modelTrigger.id, key: 'ArrowDown' });
  await next(frame => frame.kind === 'focus' && frame.serial === 4 && frame.id === modelCell.id);
  send({ kind: 'seat', serial: 4, event: 'key', id: modelCell.id, key: 'Enter' });
  const search = await next(frame => frame.serial === 4 && flatten(frame.model).some(node => node.input));
  const results = flatten(search.model).find(node => node.domRole === 'menu');
  assert.equal(results.style.flexDirection, 'column');
  assert.equal(results.style.scroll, true);
  assert.equal(results.style.fullWidth, true);
  const modelRows = results.children.filter(row => row.domRole === 'menuitemradio');
  assert.equal(modelRows.length, 5);
  assert(results.children.every(row => row.style.flexNone && row.style.fullWidth));
  assert(modelRows.every(row => row.style.minHeight === 34));
  const modelPanel = flatten(search.model).find(node => node.domRole === 'group');
  assert.equal(modelPanel.style.backgroundColor & 255, 255);
  t.diagnostic('Original model search shown');
  const input = flatten(search.model).find(node => node.input);
  send({ kind: 'seat', serial: 4, event: 'change', id: input.id, value: 'Fixture Model 5' });
  await button('model', 'Fixture Model 5', true);
  send({ kind: 'seat', serial: 4, event: 'key', id: input.id, key: 'Enter' });
  const selectedModel = await button('model', 'Fixture Model 5');
  t.diagnostic('Original model choice committed');
  click(selectedModel.id);
  click((await button('model', '推理等级', true)).id);
  t.diagnostic('Original effort menu shown');
  click((await button('model', 'High', true)).id);
  const modelEffort = await next(frame => frame.serial === 4
    && !flatten(frame.model).some(node => node.portal)
    && flatten(frame.model).some(node => node.text === 'High'));
  assert.ok(modelEffort.model);
  t.diagnostic('Original effort choice committed');
  const permissionTrigger = flatten(modelEffort.permission).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '工作区内修改'));
  assert.ok(permissionTrigger);
  assert.equal(permissionTrigger.style.height, 28);
  assert.deepEqual(icons(permissionTrigger).map(icon => icon.style.width), [16, 14]);
  click(permissionTrigger.id);
  const permissionOpen = await next(frame => frame.serial === 4 && flatten(frame.permission).some(node => node.portal));
  const permissionPortal = flatten(permissionOpen.permission).find(node => node.portal);
  assert.equal(permissionPortal.style.backgroundColor & 255, 255);
  assert.equal(permissionPortal.style.boxShadow?.length, 3, 'permission menu portal should carry DSH prominent elevation shadow');
  assert.ok(permissionPortal.style.boxShadow.some(s => s.blur === 0 && s.spread === 0.5));
  assert.equal(permissionPortal.style.boxShadow.filter(s => s.blur > 0).length, 2);
  const option = flatten(permissionOpen.permission).find(node => node.domRole === 'menuitemradio'
    && flatten(node).some(child => child.text === '仅可查看'));
  const fullAccessOption = flatten(permissionOpen.permission).find(node => node.domRole === 'menuitemradio'
    && flatten(node).some(child => child.text === '完全权限'));
  assert.ok(fullAccessOption, 'expected danger-full-access option in permission menu');
  assert.equal(option.style.minHeight, 34);
  assert.equal(option.style.lineHeight, 20);
  assert.equal(option.style.alignItems, 'center');
  assert.match(icons(option)[0].svg, /<path\b/);
  const openTrigger = flatten(permissionOpen.permission).find(node => node.id === permissionTrigger.id);
  assert.deepEqual(icons(openTrigger).map(icon => icon.style.width), [16, 14]);
  assert.equal(icons(openTrigger)[1].style.rotateIcon, true);
  t.diagnostic('Original permission menu shown');
  click(option.id);
  const readOnlyTrigger = await button('permission', '仅可查看');
  assert.ok(calls.some(call => call.method === 'session/selectModel' && call.request?.model === 'm5'));
  assert.ok(calls.some(call => call.method === 'session/selectModel' && call.request?.reasoningEffort === 'high'));
  assert.ok(calls.some(call => call.method === 'commands/execute' && call.agentId === 'controls'
    && call.line === '/permission read-only'));

  // Selecting danger-full-access opens RiskConfirmation inside teamDialog instead of leaving the trigger stuck disabled.
  click(readOnlyTrigger.id);
  t.diagnostic('Re-opened permission menu click sent');
  const fullMenu = await next(frame => frame.serial === 4 && flatten(frame.permission).some(node => node.portal));
  t.diagnostic('Re-opened permission menu shown');
  const fullChoice = flatten(fullMenu.permission).find(node => node.domRole === 'menuitemradio'
    && flatten(node).some(child => child.text === '完全权限'));
  assert.ok(fullChoice);
  click(fullChoice.id);
  const riskOpen = await next(frame => frame.serial === 4 && frame.teamDialog?.domRole === 'dialog');
  t.diagnostic('RiskConfirmation opened');
  assert.equal(riskOpen.teamDialog.style.boxShadow?.length, 3, 'RiskConfirmation modal should carry DSH prominent elevation shadow');
  assert.ok(riskOpen.teamDialog.style.boxShadow.some(s => s.blur === 0 && s.spread === 0.5));
  assert.equal(riskOpen.teamDialog.style.boxShadow.filter(s => s.blur > 0).length, 2);
  assert.ok(flatten(riskOpen.teamDialog).some(node => node.text === '确认启用完全权限？'));
  const riskAck = flatten(riskOpen.teamDialog).find(node => node.domRole === 'checkbox'
    && flatten(node).some(child => child.text === '我已了解风险，并愿意继续'));
  const riskCancel = flatten(riskOpen.teamDialog).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '取消'));
  const riskConfirm = flatten(riskOpen.teamDialog).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '启用完全权限'));
  assert.ok(riskAck && riskCancel && riskConfirm);
  assert.equal(riskConfirm.disabled, true);
  assert.equal(flatten(riskOpen.permission).find(node => node.id === permissionTrigger.id)?.disabled, true);

  // Escape closes the modal and re-enables the permission trigger without changing permission.
  send({ kind: 'seat', serial: 4, event: 'key', id: riskOpen.teamDialog.id, key: 'Escape' });
  const riskCanceled = await next(frame => frame.serial === 4 && !frame.teamDialog
    && flatten(frame.permission).some(node => node.id === permissionTrigger.id && !node.disabled));
  t.diagnostic('RiskConfirmation canceled via Escape');
  assert.ok(flatten(riskCanceled.permission).some(node => node.text === '仅可查看'));

  // Acknowledging and confirming commits /permission danger-full-access and re-enables the trigger.
  const canceledTrigger = flatten(riskCanceled.permission).find(node => node.id === permissionTrigger.id);
  click(canceledTrigger.id);
  const fullMenu2 = await next(frame => frame.serial === 4 && flatten(frame.permission).some(node => node.portal));
  const fullChoice2 = flatten(fullMenu2.permission).find(node => node.domRole === 'menuitemradio'
    && flatten(node).some(child => child.text === '完全权限'));
  assert.ok(fullChoice2);
  click(fullChoice2.id);
  const riskOpen2 = await next(frame => frame.serial === 4 && frame.teamDialog?.domRole === 'dialog');
  const riskAck2 = flatten(riskOpen2.teamDialog).find(node => node.domRole === 'checkbox'
    && flatten(node).some(child => child.text === '我已了解风险，并愿意继续'));
  assert.ok(riskAck2);
  click(riskAck2.id);
  const riskReady = await next(frame => frame.serial === 4 && frame.teamDialog
    && flatten(frame.teamDialog).some(node => node.tag === 'button' && !node.disabled
      && flatten(node).some(child => child.text === '启用完全权限')));
  const riskConfirm2 = flatten(riskReady.teamDialog).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '启用完全权限'));
  click(riskConfirm2.id);
  const fullCommitted = await next(frame => frame.serial === 4 && !frame.teamDialog
    && flatten(frame.permission).some(node => node.tag === 'button' && !node.disabled
      && flatten(node).some(child => child.text === '完全权限')));
  assert.ok(fullCommitted.permission);
  assert.ok(calls.some(call => call.method === 'commands/execute' && call.agentId === 'controls'
    && call.line === '/permission danger-full-access'));
  t.diagnostic('Original danger-full-access RiskConfirmation verified');
  track(4, 7, '/model');
  await row(4, 7, '模型');
  press(4, 7, 'enter');
  await next(frame => frame.serial === 4 && frame.popup
    && flatten(frame.tree).some(node => node.text === 'Fixture Model 5'));
  send({ kind: 'outside', serial: 4 });
  await next(frame => frame.serial === 4 && frame.kind === 'frame' && frame.popup === false);
  send({ kind: 'controls', serial: 4, controls: {
    ...controls, locked: true, permission: 'read-only',
    model: { provider: 'fixture', model: 'm5', reasoningEffort: 'high' },
  } });
  await next(frame => frame.serial === 4
    && flatten(frame.model).some(node => node.tag === 'button' && node.disabled)
    && flatten(frame.permission).some(node => node.tag === 'button' && node.disabled));

  // Running turn: model is locked while permission remains interactive (matching DSH 0.3.0-rc.1).
  send({ kind: 'controls', serial: 4, controls: {
    ...controls, locked: true, permissionLocked: false, permission: 'read-only',
    model: { provider: 'fixture', model: 'm5', reasoningEffort: 'high' },
  } });
  const runningFrame = await next(frame => frame.serial === 4
    && flatten(frame.model).some(node => node.tag === 'button' && node.disabled)
    && flatten(frame.permission).some(node => node.tag === 'button' && !node.disabled
      && flatten(node).some(child => child.text === '仅可查看')));
  const runningPermTrigger = flatten(runningFrame.permission).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '仅可查看'));
  click(runningPermTrigger.id);
  const runningMenu = await next(frame => frame.serial === 4 && flatten(frame.permission).some(node => node.portal));
  const runningFullChoice = flatten(runningMenu.permission).find(node => node.domRole === 'menuitemradio'
    && flatten(node).some(child => child.text === '完全权限'));
  assert.ok(runningFullChoice);
  click(runningFullChoice.id);
  const runningRisk = await next(frame => frame.serial === 4 && frame.teamDialog?.domRole === 'dialog');
  const runningAck = flatten(runningRisk.teamDialog).find(node => node.domRole === 'checkbox'
    && flatten(node).some(child => child.text === '我已了解风险，并愿意继续'));
  assert.ok(runningAck);
  click(runningAck.id);
  const runningRiskReady = await next(frame => frame.serial === 4 && frame.teamDialog
    && flatten(frame.teamDialog).some(node => node.tag === 'button' && !node.disabled
      && flatten(node).some(child => child.text === '启用完全权限')));
  const runningConfirm = flatten(runningRiskReady.teamDialog).find(node => node.tag === 'button'
    && flatten(node).some(child => child.text === '启用完全权限'));
  const prevExecCount = calls.filter(call => call.method === 'commands/execute'
    && call.agentId === 'controls' && call.line === '/permission danger-full-access').length;
  click(runningConfirm.id);
  await next(frame => frame.serial === 4 && !frame.teamDialog
    && flatten(frame.permission).some(node => node.tag === 'button' && !node.disabled
      && flatten(node).some(child => child.text === '完全权限')));
  const nextExecCount = calls.filter(call => call.method === 'commands/execute'
    && call.agentId === 'controls' && call.line === '/permission danger-full-access').length;
  assert.equal(nextExecCount, prevExecCount + 1);
  t.diagnostic('Mid-turn permission switching verified while locked=true, permissionLocked=false');
  const presetControls = { blank: true, locked: false, agentPresetEditable: true, codingTools: true };
  send({ kind: 'show', serial: 5, session: 'preset-a', url, height: 320,
    agentPreset: true, controls: presetControls });
  track(5, 8, '', true);
  const agentTrigger = text => node => node.tag === 'button' && flatten(node).some(child => child.text === text);
  const standard = agentTrigger('标准模式');
  const initial = await next(frame => frame.serial === 5 && flatten(frame.agentPreset).some(standard));
  assert.equal(initial.agentLabel, null);
  const anchor = flatten(initial.agentPreset).find(standard);
  send({ kind: 'seat', serial: 5, event: 'click', id: anchor.id });
  const expanded = await next(frame => frame.serial === 5 && flatten(frame.agentPreset).some(node => node.portal));
  assert.equal(flatten(expanded.agentPreset).find(node => node.portal).style.fullWidth, true);
  const ptc = flatten(expanded.agentPreset).find(agentTrigger('PTC 模式'));
  assert.equal(ptc.domRole, 'menuitemradio');
  send({ kind: 'seat', serial: 5, event: 'key', id: anchor.id, key: 'ArrowDown' });
  const focused = await next(frame => frame.serial === 5 && frame.kind === 'focus');
  assert.ok(flatten(expanded.agentPreset).some(node => node.id === focused.id && node.domRole === 'menuitemradio'));
  send({ kind: 'seat', serial: 5, event: 'click', id: ptc.id });
  const picked = await next(frame => frame.serial === 5
    && flatten(frame.agentPreset).some(node => agentTrigger('PTC 模式')(node) && !node.disabled)
    && !flatten(frame.agentPreset).some(node => node.portal));
  assert.equal(picked.agentLabel, null);
  assert.deepEqual(calls.filter(call => call.method === 'agentPresets/select'),
    [{ method: 'agentPresets/select', agentId: 'preset-a', agentPreset: 'ptc' }]);
  send({ kind: 'controls', serial: 5, controls: { ...presetControls, agentPreset: 'ptc',
    agentPresetLocked: true, agentPresetEditable: false } });
  await next(frame => frame.serial === 5 && !frame.agentPreset
    && flatten(frame.agentLabel).some(node => node.text === 'PTC 模式'));

  send({ kind: 'show', serial: 6, session: 'preset-b', url, height: 320,
    agentPreset: true, controls: { ...presetControls, codingTools: false } });
  track(6, 9, '', true);
  const other = await next(frame => frame.serial === 6 && flatten(frame.agentPreset).some(standard));
  send({ kind: 'seat', serial: 5, event: 'click', id: ptc.id });
  send({ kind: 'seat', serial: 6, event: 'click', id: flatten(other.agentPreset).find(standard).id });
  const withoutCodingTools = await next(frame => frame.serial === 6 && flatten(frame.agentPreset).some(node => node.portal));
  assert.ok(!flatten(withoutCodingTools.agentPreset).some(agentTrigger('PTC 模式')));
  assert.equal(calls.filter(call => call.method === 'agentPresets/select').length, 1);
  show(7, 'manual-command-launcher');
  track(7, 10, '');
  await next(frame => frame.serial === 7 && !frame.open && frame.revision === 10);
  send({ kind: 'toggleCommands', serial: 7, revision: 10 });
  const manual = await next(frame => frame.serial === 7 && frame.open && flatten(frame.tree).some(node => node.text === '文件'));
  assert.equal(manual.tree.children[0].style.position, 'relative');
  send({ kind: 'toggleCommands', serial: 7, revision: 10 });
  await next(frame => frame.serial === 7 && !frame.open);

  const teamActions = () => calls.filter(call => call.method === 'agentTeams/setEnabled');
  const openTeamView = (serial, session) => send({ kind: 'show', serial, session, url, height: 320, models: true,
    controls: { ...controls, teamEnabled: false, modelUsed: true } });
  const inTeamView = (serial, predicate) => next(frame => frame.kind === 'frame' && frame.serial === serial && predicate(frame));
  const teamSwitch = frame => flatten(frame.model).find(node => node.domRole === 'switch');
  const seatEvent = (node, serial = 8, event = 'click', fields) => send({ kind: 'seat', serial, event, id: node.id, ...fields });
  const openTeamMenu = async (serial = 8, shown) => {
    const frame = shown ?? await inTeamView(serial, frame =>
      flatten(frame.model).some(node => node.tag === 'button' && node.label?.includes('Fixture Model 1')) && !teamSwitch(frame));
    seatEvent(flatten(frame.model).find(node => node.tag === 'button'), serial);
    const isTeamItem = node => node.domRole === 'menuitem' && flatten(node).some(child => child.text === '智能体团队协作');
    const menu = await inTeamView(serial, frame => flatten(frame.model).find(isTeamItem));
    seatEvent(flatten(menu.model).find(isTeamItem), serial);
    return inTeamView(serial, teamSwitch);
  };
  const dialogButton = (frame, label) => flatten(frame.teamDialog)
    .find(node => node.tag === 'button' && flatten(node).some(child => child.text === label));
  openTeamView(8, 'team-a');
  const disabledTeam = await openTeamMenu();
  t.diagnostic('Original team switch rendered');
  assert.equal(teamSwitch(disabledTeam).selected, false);
  assert.equal(teamSwitch(disabledTeam).style.height, 20);
  const teamPopup = flatten(disabledTeam.model).find(node => node.portal);
  assert(!teamPopup.style.position && teamPopup.children.every(node => node.style.position !== 'fixed'));
  const teamRow = flatten(teamPopup).find(node => node.children.includes(teamSwitch(disabledTeam)));
  const teamLabel = teamRow.children.find(node => node.tag === 'span');
  assert.equal(teamRow.style.fullWidth, true);
  assert.equal(teamRow.style.justifyContent, 'space-between');
  assert.ok(flatten(teamLabel).some(child => child.text === '开启智能体团队协作'));
  assert.ok(flatten(teamPopup).some(child => child.text?.includes('通过共享任务板协调多个智能体')));
  seatEvent(teamSwitch(disabledTeam), 8, 'key', { key: ' ' });
  const enabledTeam = await inTeamView(8, frame => teamSwitch(frame)?.selected);
  t.diagnostic('Original team switch handled keyboard activation');
  assert.deepEqual(teamActions(), [{ method: 'agentTeams/setEnabled', agentId: 'team-a', enabled: true }]);
  seatEvent(teamSwitch(enabledTeam));
  const firstDialog = await inTeamView(8, frame => frame.teamDialog);
  t.diagnostic('Original confirmation rendered');
  assert.equal(firstDialog.teamDialog.domRole, 'dialog');
  assert.equal(dialogButton(firstDialog, '取消').nativeSlot, 'modal-autofocus');
  assert.equal(teamActions().length, 1);
  seatEvent(firstDialog.teamDialog, 8, 'key', { key: 'Escape' });
  const canceled = await inTeamView(8, frame => !frame.teamDialog && !teamSwitch(frame));
  t.diagnostic('Original confirmation canceled');
  seatEvent(teamSwitch(await openTeamMenu(8, canceled)));
  let confirmation = await inTeamView(8, frame => dialogButton(frame, '确认关闭'));
  seatEvent(dialogButton(confirmation, '确认关闭'));
  confirmation = await inTeamView(8, frame =>
    flatten(frame.teamDialog).some(node => node.text?.includes('Fixture writer held')));
  t.diagnostic('Original confirmation displayed a failed request');
  seatEvent(dialogButton(confirmation, '确认关闭'));
  const closed = await inTeamView(8, frame => !frame.teamDialog && !teamSwitch(frame));
  const savedTeam = await openTeamMenu(8, closed);
  assert.equal(teamSwitch(savedTeam).selected, false);
  openTeamView(9, 'team-b');
  seatEvent(teamSwitch(savedTeam), 8);
  const otherTeam = await openTeamMenu(9);
  assert.equal(teamSwitch(otherTeam).selected, false);
  assert.deepEqual(teamActions().map(call => [call.agentId, call.enabled]), [
    ['team-a', true], ['team-a', false], ['team-a', false],
  ]);
  send({ kind: 'hide' });
  send({ kind: 'seat', serial: 6, event: 'click', id: option.id });
  await close();
});
