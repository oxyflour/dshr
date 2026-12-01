import childProcess from 'node:child_process';
import { EventEmitter } from 'node:events';
import { syncBuiltinESMExports } from 'node:module';
import { isAbsolute } from 'node:path';

const MAX_FRAME = 1024 * 1024;

// Limit substitution to the exact locked Windows Job bootstrap. The originating
// provider keeps selecting and preparing the ACL launch, collecting tool output,
// and owning the original subprocess handle and cancellation policy.
export function installWindowsJob(executable, upstreamRunner, observe, upstreamAclRunner, nativeWriteAcl = false) {
  if (process.platform !== 'win32' || !isAbsolute(executable) || !isAbsolute(upstreamRunner)) {
    throw Error('the Windows Job bridge requires absolute runner paths on Windows');
  }
  if (upstreamAclRunner !== undefined && !isAbsolute(upstreamAclRunner)) {
    throw Error('the Windows ACL bridge requires an absolute runner path');
  }
  const spawn = childProcess.spawn;
  function launch(file, args, options) {
    if (file !== process.execPath || args?.[0] !== upstreamRunner || args[1] !== '--'
      || options?.env?.DSH_SUBPROCESS_RUNNER !== 'windows' || options.stdio?.length !== 7
      || !isAbsolute(args[2] ?? '')) {
      return Reflect.apply(spawn, this, arguments);
    }
    let argv = args.slice(2);
    let sandbox;
    let sandboxMode;
    if (upstreamAclRunner && argv[0] === process.execPath && argv[1] === upstreamAclRunner
      && argv[2] === '--workspace' && isAbsolute(argv[3] ?? '')
      && argv[4] === '--temp' && isAbsolute(argv[5] ?? '')
      && argv[6] === '--mode') {
      const workspace = argv[3];
      const temp = argv[5];
      if (argv[7] === 'read-only' && argv[8] === '--' && isAbsolute(argv[9] ?? '')) {
        sandboxMode = 'read-only';
        sandbox = { readOnlySandbox: { workspace, temp } };
        argv = argv.slice(9);
      } else if (nativeWriteAcl && argv[7] === 'workspace-write'
        && argv[8] === '--write-sid' && argv[10] === '--temp-write-sid' && argv[12] === '--'
        && isAbsolute(argv[13] ?? '')) {
        sandboxMode = 'workspace-write';
        sandbox = { workspaceWriteSandbox: { workspace, temp, writeSid: argv[9], tempWriteSid: argv[11] } };
        argv = argv.slice(13);
      }
    }
    const child = Reflect.apply(spawn, this, [executable, ['--internal-windows-job'], {
      cwd: options.cwd,
      env: { SystemRoot: options.env.SystemRoot ?? process.env.SystemRoot },
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'inherit', 'ignore', ...options.stdio.slice(4)],
    }]);
    observe?.(sandbox !== undefined, sandboxMode);
    return jobChannel(child, argv, sandbox);
  }
  childProcess.spawn = launch;
  syncBuiltinESMExports();
  return () => {
    if (childProcess.spawn !== launch) throw Error('Windows Job bridge ownership changed');
    childProcess.spawn = spawn;
    syncBuiltinESMExports();
  };
}

function jobChannel(child, argv, sandbox) {
  const channel = new EventEmitter();
  channel.stdio = child.stdio;
  channel.connected = true;
  channel.kill = (...args) => child.kill(...args);
  let failed = false;
  let reported = false;
  const closedPipe = error => ['EPIPE', 'ECONNRESET', 'ERR_STREAM_DESTROYED', 'ERR_STREAM_WRITE_AFTER_END'].includes(error?.code);
  function fail(error) {
    if (failed || !channel.connected) return;
    failed = true;
    child.kill();
    channel.emit('error', error);
  }
  channel.send = (message, callback) => {
    const frame = message?.type === 'start' && message.control === undefined
      ? { type: 'start', application: argv[0], argv, cwd: message.cwd, env: message.env, ...sandbox }
      : message?.type === 'terminate' ? { type: 'terminate' } : undefined;
    if (frame?.type === 'terminate' && reported && (!channel.connected || child.stdin.destroyed)) {
      queueMicrotask(() => callback(null));
      return false;
    }
    if (frame === undefined || !channel.connected || child.stdin.destroyed) {
      queueMicrotask(() => callback(Error('invalid or closed Windows Job control channel')));
      return false;
    }
    const payload = JSON.stringify(frame) + '\n';
    if (Buffer.byteLength(payload) > MAX_FRAME) {
      queueMicrotask(() => callback(Error('Windows Job control frame exceeds limit')));
      return false;
    }
    return child.stdin.write(payload, error => {
      // The provider may request one final terminate while the completed
      // runner is closing its pipes. The helper exit still owns range proof.
      callback(frame.type === 'terminate' && reported && closedPipe(error) ? null : error ?? null);
    });
  };
  child.stdin.on('error', error => {
    if (!reported || !closedPipe(error)) fail(error);
  });
  child.stdout.on('error', fail);
  child.stdout.setEncoding('utf8');
  let result = '';
  child.stdout.on('data', part => {
    if (failed) return;
    result += part;
    if (result.length > MAX_FRAME) return fail(Error('Windows Job result exceeds limit'));
    const end = result.indexOf('\n');
    if (end < 0) return;
    if (reported || result.length !== end + 1) return fail(Error('unexpected Windows Job result frame'));
    let value;
    try { value = JSON.parse(result.slice(0, end)); } catch (error) { return fail(error); }
    result = '';
    reported = true;
    channel.emit('message', value);
  });
  child.once('spawn', () => channel.emit('spawn'));
  child.once('error', fail);
  child.once('exit', (code, signal) => {
    channel.connected = false;
    channel.emit('exit', code, signal);
  });
  // Keep the disconnect boundary after protocol stdout EOF. The original
  // provider can wait for a buffered terminal result after OS exit.
  child.once('close', () => {
    channel.connected = false;
    channel.emit('disconnect');
  });
  return channel;
}
