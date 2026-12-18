import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import assert from 'node:assert/strict';

export const root = fileURLToPath(new URL('../../', import.meta.url));
export const cache = join(root, 'target', 'uc');
export const repo = join(cache, 'upstream.git');
export const registry = JSON.parse(readFileSync(new URL('registry.json', import.meta.url)));
export const versions = [registry.active, registry.candidate, registry.previous].filter(Boolean);
if (registry.candidate) assert.notEqual(registry.active.commit, registry.candidate.commit);
export const digest = data => createHash('sha256').update(data).digest('hex');
export const git = (args, input) => execFileSync('git', ['-C', repo, ...args],
  { input, maxBuffer: 256 * 1024 * 1024, windowsHide: true });

export function verifySource(pin) {
  assert.match(pin.tag, /^dsh-v\d+\.\d+\.\d+[-.\w]*$/);
  assert.match(pin.commit, /^[0-9a-f]{40}$/);
  assert.equal(git(['rev-parse', 'refs/tags/' + pin.tag + '^{commit}']).toString().trim(), pin.commit);
}

export function artifact(pin) {
  const name = 'deepseek-ai-dsh-' + pin.tag.slice(5) + '.tgz';
  const path = join(cache, name);
  if (!existsSync(path)) return false;
  const actual = 'sha512-' + createHash('sha512').update(readFileSync(path)).digest('base64');
  assert.equal(actual, pin.integrity, name + ' integrity mismatch');
  return true;
}

export function fetchSources() {
  mkdirSync(cache, { recursive: true });
  if (!existsSync(repo)) execFileSync('git', ['init', '--bare', repo]);
  for (const pin of versions) {
    const ref = 'refs/tags/' + pin.tag;
    git(['fetch', '--no-tags', '--depth=1', 'https://github.com/deepseek-ai/deepseek-harness.git', ref + ':' + ref]);
    verifySource(pin);
  }
}

// Read only regular Git blobs. Never check out or import upstream code.
export function* blobs(pin) {
  verifySource(pin);
  const files = git(['ls-tree', '-rz', pin.commit]).toString().split('\0')
    .map(line => /^100\d+ blob ([a-f0-9]+)\t(.+)$/.exec(line)).filter(Boolean)
    .filter(([, , p]) => /^(packages|apps|vendor\/cordis)\/.*(package\.json|cordis\.patch\.yml|\/src\/.*\.[cm]?tsx?)$/.test(p)
      || /^docs\/upgrade-guide\/.*\/guide\.zh\.md$/.test(p));
  for (let i = 0; i < files.length; i += 512) {
    const block = files.slice(i, i + 512);
    const data = git(['cat-file', '--batch'], block.map(([, id]) => id + '\n').join(''));
    let start = 0;
    for (const [, id, path] of block) {
      const end = data.indexOf(10, start);
      const [actual, kind, size] = data.toString('ascii', start, end).split(' ');
      assert.equal(actual, id);
      assert.equal(kind, 'blob');
      start = end + 1 + Number(size);
      assert.equal(data[start], 10);
      yield [path, id, data.toString('utf8', end + 1, start++)];
    }
  }
}
