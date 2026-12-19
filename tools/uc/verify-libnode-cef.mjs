import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const exe = resolve(root, 'target/debug/dshr.exe');
assert.ok(existsSync(exe), `Missing ${exe}; build target/debug/dshr.exe first`);

async function runOrder(name, args, expectedOrder) {
  const child = spawn(exe, args, {
    cwd: root,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  child.stdout.on('data', chunk => { stdout += chunk; });
  child.stderr.on('data', chunk => { stderr += chunk; });
  const [code, signal] = await once(child, 'exit');
  assert.equal(signal, null, `${name} exited via signal ${signal}\n${stderr}`);
  assert.equal(code, 0, `${name} exited with ${code}\nstdout:\n${stdout}\nstderr:\n${stderr}`);
  assert.match(
    stdout,
    new RegExp(`LIBNODE_CEF_COEXISTENCE_OK order=${expectedOrder} checks=\\d+`),
    `${name} missing marker\nstdout:\n${stdout}\nstderr:\n${stderr}`,
  );
  // Confirm zero lingering child processes from this invocation.
  const leftover = execFileSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-Command',
      `@(Get-CimInstance Win32_Process -Filter "ParentProcessId = ${child.pid}").Count`,
    ],
    { encoding: 'utf8' },
  ).trim();
  assert.equal(Number(leftover), 0, `${name} left ${leftover} child process(es)`);
  console.log(`${name}: ${stdout.trim()}`);
}

await runOrder('Gate #1 (Node->CEF)', ['--libnode-cef-probe'], 'node-first');
await runOrder('Gate #1 (CEF->Node)', ['--libnode-cef-probe', 'reverse'], 'cef-first');
