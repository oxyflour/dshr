import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp } from 'node:fs/promises';
import { promisify } from 'node:util';

export const exec = promisify(execFile);

export async function privateShellRoot(prefix) {
  const root = await mkdtemp(prefix);
  const { stdout: identity } = await exec('whoami.exe', ['/user', '/fo', 'csv', '/nh']);
  const sid = identity.match(/S-1-(?:\d+-)*\d+/)?.[0];
  assert.ok(sid, 'cannot determine the fixture owner SID');
  // Some Windows task hosts give the shared temp directory inherited Everyone
  // writes. These fixtures grant only the owner and system access to the root.
  await exec('icacls.exe', [root, '/grant:r', `*${sid}:(OI)(CI)F`, '*S-1-5-18:(OI)(CI)F']);
  await exec('icacls.exe', [root, '/inheritance:r']);
  return root;
}
