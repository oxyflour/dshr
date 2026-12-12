import { fork } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { mkdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const version = '0.2.2-rc.5';
const build = '3f85d888b1297107937d9bd5b853f7e733e179a4';

function writeFrame(message, dshrScope) {
  process.stdout.write(JSON.stringify(dshrScope === undefined ? message : { ...message, dshrScope }) + '\n');
}

async function boot() {
  const resources = join(dirname(process.execPath), 'resources');
  const archive = join(resources, 'app.asar');
  const runtime = join(archive, 'dsh');
  const support = join(resources, 'runtime');
  const primary = join(support, 'primary-runtime');
  const json = (path) => JSON.parse(readFileSync(path, 'utf8'));
  const desktop = json(join(archive, 'package.json'));
  const metadata = json(join(runtime, 'desktop-runtime.json'));
  const anchor = join(runtime, 'node_modules', '@deepseek-ai', 'dsh', 'package.json');
  const cli = json(anchor);
  if (desktop.name !== '@deepseek-ai/dsh-desktop' || desktop.version !== version
    || desktop.dshBuildCommit !== build || cli.version !== version
    || metadata.release?.version !== version || metadata.release.hostProtocolVersion !== 4
    || metadata.platform !== 'win32' || metadata.arch !== 'x64'
    || process.versions.node !== metadata.release.nodeVersion) {
    throw new Error(`需要 DeepSeek Harness Desktop ${version} 的 Windows x64 正式分发包`);
  }

  const home = process.argv[2];
  // The embedded sidebar owns its runtime home but uses the managed Desktop profile.
  const profile = process.argv[3] ?? join(home, 'profiles', 'desktop');
  const resolve = createRequire(anchor).resolve;
  const { initProfile } = await import(pathToFileURL(resolve('@deepseek-ai/dsh-app-boot')));
  const { withFileLock } = await import(pathToFileURL(resolve('@deepseek-ai/dsh-atomic-write')));
  await mkdir(profile, { recursive: true });
  await withFileLock(join(profile, 'package.json'), async () => {
    initProfile(profile, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app']);
  });
  const host = fork(join(runtime, 'node_modules', '@deepseek-ai', 'dsh-desktop-host', 'lib', 'index.js'), [
    runtime, profile, primary, join(primary, 'dependencies', 'pnpm', 'bin', 'pnpm.mjs'), join(support, 'bin'),
  ], {
    cwd: profile,
    env: { ...process.env, DSH_HOME: home, DSH_AGENTS_HOME: join(home, 'agents'),
      DSHR_COMPAT_SCOPE_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-scope')).href,
      DSHR_COMPAT_FEEDBACK_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-command-feedback')).href,
      DSHR_COMPAT_FILE_REFERENCE_SEARCH_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-file-reference-local/search')).href,
      DSHR_COMPAT_SESSION_PERSISTENCE_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-session-persistence')).href,
      DSHR_COMPAT_MCP_PIPELINE_MODULE: pathToFileURL(resolve('@deepseek-ai/dsh-tools/pipeline')).href },
    execPath: process.execPath,
    execArgv: ['--expose-internals'],
    silent: true,
  });
  host.stdout.pipe(process.stderr, { end: false });
  host.stderr.pipe(process.stderr, { end: false });

  let stopping = false;
  function stop() {
    if (stopping) return;
    stopping = true;
    if (host.connected) host.send({ type: 'shutdown' }, (error) => { if (error) host.kill(); });
    setTimeout(() => { if (host.exitCode === null && host.signalCode === null) host.kill(); }, 3000).unref();
  }

  const input = createInterface({ input: process.stdin });
  input.on('close', stop);
  input.on('line', (line) => {
    try {
      const reply = JSON.parse(line);
      if (['dshr:permission-result', 'dshr:model-result', 'dshr:agent-preset-result', 'dshr:team-mode-result', 'dshr:title-result',
        'dshr:fork-result', 'dshr:fork-open',
        'dshr:journal', 'dshr:assistant', 'dshr:turn-result', 'dshr:export-sync-result', 'dshr:export-command-result',
        'dshr:message-feedback-result', 'dshr:reference-candidates-result',
        'dshr:turn-activity', 'dshr:approval', 'dshr:approval-closed',
        'dshr:workspace-flags', 'dshr:subagent-open', 'dshr:goal-activation', 'dshr:plan-review', 'dshr:plan-review-closed',
        'dshr:question', 'dshr:question-closed', 'dshr:job-result', 'dshr:mcp-request', 'dshr:mcp-cancel',
        'dshr:sidebar-activate', 'dshr:compat-attach', 'dshr:compat-detach'].includes(reply.type)
        && !stopping && host.connected) {
        host.send(reply, (error) => { if (error) stop(); });
      }
    } catch {
      stop();
    }
  });
  host.on('message', (message) => {
    if (stopping) return;
    const send = frame => writeFrame(frame, message.dshrScope);
    if (message.type === 'ready') send({ type: 'ready', url: message.url });
    else if (message.type === 'dshr:sidebar-online') send({ type: 'sidebarOnline' });
    else if (message.type === 'dshr:sidebar-activated') {
      const { id, sessionId, error } = message;
      send({ type: 'sidebarActivated', id, sessionId, error });
    }
    else if (message.type === 'dshr:compat-attached') {
      send({ type: 'bridgeAttached', id: message.id, error: message.error });
    }
    else if (message.type === 'dshr:permission') {
      const { id, sessionId, preset } = message;
      send({ type: 'permission', id, sessionId, preset });
    } else if (message.type === 'dshr:model') {
      const { id, sessionId, provider, model, reasoningEffort } = message;
      send({ type: 'model', id, sessionId, provider, model, reasoningEffort });
    } else if (message.type === 'dshr:agent-preset') {
      const { id, sessionId, agentPreset } = message;
      send({ type: 'agentPreset', id, sessionId, agentPreset });
    } else if (message.type === 'dshr:team-mode') {
      const { id, sessionId, enabled } = message;
      send({ type: 'teamMode', id, sessionId, enabled });
    } else if (message.type === 'dshr:preset-catalog-changed') {
      send({ type: 'presetCatalogChanged' });
    } else if (message.type === 'dshr:title') {
      const { id, sessionId, title } = message;
      send({ type: 'title', id, sessionId, title });
    } else if (message.type === 'dshr:fork') {
      const { id, sessionId, atSeq, allowMigration } = message;
      send({ type: 'fork', id, sessionId, atSeq, allowMigration });
    } else if (message.type === 'dshr:open-fork') {
      const { sessionId, forkId } = message;
      send({ type: 'openFork', sessionId, forkId });
    } else if (message.type === 'dshr:job') {
      const { id, sessionId, command } = message;
      send({ type: 'job', id, sessionId, command });
    } else if (message.type === 'dshr:export-sync') {
      const { id, sessionId } = message;
      send({ type: 'exportSync', id, sessionId });
    } else if (message.type === 'dshr:export-command') {
      const { id, sessionId, execution, rawInput, hasAttachments } = message;
      send({ type: 'exportCommand', id, sessionId, execution, rawInput, hasAttachments });
    } else if (message.type === 'dshr:message-feedback') {
      const { id, sessionId, targetSessionId, write } = message;
      send({ type: 'messageFeedback', id, sessionId, targetSessionId, write });
    } else if (message.type === 'dshr:reference-candidates') {
      const { id, sessionId, query, limit } = message;
      send({ type: 'referenceCandidates', id, sessionId, query, limit });
    } else if (message.type === 'dshr:turn') {
      const { operation, id, sessionId, submitted, placement, item, action, approvalId, decision } = message;
      if (operation === 'prompt') send({ type: 'prompt', id, sessionId, submitted, placement });
      if (operation === 'schedule') send({ type: 'schedule', id, sessionId: message.targetSessionId, request: message.request });
      if (operation === 'goal') send({ type: 'goal', id, sessionId, action });
      if (operation === 'goalCommand') send({ type: 'goalCommand', id, sessionId, command: message.command });
      if (operation === 'planCommand') send({ type: 'planCommand', id, sessionId, command: message.command });
      if (operation === 'decidePlan') send({ type: 'decidePlan', id, sessionId, callId: message.callId, decision });
      if (operation === 'decideQuestion') send({ type: 'decideQuestion', id, sessionId, callId: message.callId, decision });
      if (operation === 'answerQuestion') send({ type: 'answerQuestion', id, sessionId, callId: message.callId, answers: message.answers });
      if (operation === 'questionClaim') send({ type: 'questionClaim', id, sessionId, callId: message.callId, claimId: message.claimId, hold: message.hold });
      if (operation === 'compactCommand') send({ type: 'compactCommand', id, sessionId,
        rawInput: message.rawInput, hasAttachments: message.hasAttachments });
      if (operation === 'updateQueue') send({ type: 'updateQueue', id, sessionId, item, action });
      if (operation === 'decideApproval') send({ type: 'decideApproval', id, sessionId, approvalId, decision });
      if (operation === 'cancel') send({ type: 'cancel', id, sessionId });
      if (operation === 'childPrompt') send({ type: 'childPrompt', id, sessionId,
        childSessionId: message.childSessionId, submitted, placement });
      if (operation === 'childInterrupt') send({ type: 'childInterrupt', id, sessionId, childSessionId: message.childSessionId });
      if (operation === 'workspaceAction') {
        send({ type: 'workspaceAction', id, sessionId, action, stopActivity: message.stopActivity });
      }
    } else if (message.type === 'dshr:schedule-active') {
      send({ type: 'scheduleActive', active: message.active });
    } else if (message.type === 'dshr:schedule-changed') {
      send({ type: 'scheduleChanged' });
    } else if (message.type === 'dshr:mcp-result') {
      send({ type: 'mcpResult', id: message.id, part: message.part, more: message.more });
    } else if (message.type === 'dshr:ui-settings-changed') {
      send({ type: 'uiSettingsChanged' });
    } else if (message.type === 'fatal') {
      send({ type: 'fatal', message: String(message.message).slice(0, 512) });
      stop();
    }
  });
  host.on('error', () => {
    writeFrame({ type: 'fatal', message: '无法启动官方插件 Host' });
    stop();
  });
  host.once('close', (code) => {
    if (!stopping) writeFrame({ type: 'fatal', message: '官方插件 Host 已退出' });
    input.close();
    process.stdin.pause();
    process.stdin.unref?.();
    process.exitCode = code === 0 ? 0 : 1;
  });
}

boot().catch((error) => {
  writeFrame({ type: 'fatal', message: String(error.message).slice(0, 512) });
  process.exitCode = 1;
});
