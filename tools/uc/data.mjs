import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { cache, digest, git, root, verifySource } from './source.mjs';

const fixture = 'apps/cli/tests/profiles/headless/tests/expected/headless-profile/session.expected.jsonl';
export function dataCheck(pins) {
  const exe = join(root, 'target/debug/dshr-session-log' + (process.platform === 'win32' ? '.exe' : ''));
  if (!existsSync(exe)) return { status: 'missing' };
  const binary = digest(readFileSync(exe));
  const dir = mkdtempSync(join(cache, 'fixture-'));
  const results = [];
  for (const pin of pins) {
    verifySource(pin);
    const source = git(['show', pin.commit + ':' + fixture]);
    const rows = source.toString().trim().split('\n').map(line => JSON.parse(line));
    const input = join(dir, pin.tag + '.jsonl');
    // CLI golden snapshots omit seq and time. Restore only those envelope fields.
    for (const [seq, event] of rows.slice(1).entries()) {
      event.seq ??= seq;
      event.time ??= seq;
    }
    writeFileSync(input, rows.map(row => JSON.stringify(row)).join('\n') + '\n');
    try {
      const run = (...args) => execFileSync(exe, args, { windowsHide: true, stdio: 'pipe' });
      const inspect = path => JSON.parse(run('inspect', path));
      const first = inspect(input);
      const compressed = input + '.zstd';
      writeFileSync(compressed, run('transcode', 'zstd', input));
      const second = inspect(compressed);
      const restored = run('transcode', 'jsonl', compressed).toString().trim().split('\n').map(line => JSON.parse(line));
      const ok = isDeepStrictEqual(first, second) && isDeepStrictEqual(rows, restored)
        && isDeepStrictEqual([first.header, ...first.events], rows);
      results.push({ tag: pin.tag, input: digest(source), records: rows.length, ok });
    } catch (error) {
      results.push({ tag: pin.tag, input: digest(source), ok: false, error: error.stderr?.toString().trim().slice(0, 300) || error.code });
    }
  }
  return { binary, fixture, results };
}
