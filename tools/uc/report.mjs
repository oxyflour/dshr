import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { artifact, cache, digest, git, registry, root, versions } from './source.mjs';
import { patch, snapshot } from './snapshot.mjs';
import { changes, matrix } from './impact.mjs';
import { binding, evaluate, scenarios } from './gates.mjs';
import { dataCheck } from './data.mjs';
import { hostname, release } from 'node:os';

function local(...args) {
  return execFileSync('git', ['-c', 'core.fsmonitor=false', ...args], { cwd: root, windowsHide: true }).toString();
}
function fingerprint() {
  const hash = createHash('sha256');
  const files = local('ls-files', '--cached', '--others', '--exclude-standard', '-z', '--',
    'Cargo.toml', 'Cargo.lock', 'crates', 'tools').split('\0').filter(Boolean).sort();
  for (const path of files) {
    const file = join(root, path);
    hash.update(JSON.stringify([path, existsSync(file) ? digest(readFileSync(file)) : null]));
  }
  return hash.digest('hex');
}

function evidenceFor(key) {
  const path = join(cache, key + '.json');
  if (!existsSync(path)) return {};
  const records = JSON.parse(readFileSync(path));
  // An attestation is only useful with its content-addressed raw report.
  if (records.binding !== key) return {};
  const verified = new Map();
  function validate(id) {
    assert.match(id, /^[0-9a-f]{64}$/);
    if (!verified.has(id)) {
      const raw = readFileSync(join(cache, 'reports', id));
      assert.equal(digest(raw), id);
      const proof = JSON.parse(raw);
      assert.equal(proof.binding, key);
      verified.set(id, proof);
    }
    return verified.get(id);
  }
  for (const [gate, group] of Object.entries(records)) {
    if (/^G[1-8]$/.test(gate)) for (const [check, item] of Object.entries(group)) {
      const { report, ...result } = item;
      assert.deepEqual(validate(report)[gate]?.[check], result);
    }
  }
  for (const [subject, id] of Object.entries(records.reviews ?? {})) {
    const review = validate(id).reviews?.[subject];
    assert.ok(typeof review === 'string' && review.trim().length);
  }
  return records;
}

const save = (name, obj) => writeFileSync(join(cache, name + '.json'), JSON.stringify(obj, null, 2) + '\n');
const [a, b] = versions.map(pin => {
  const s = snapshot(pin);
  save(pin.tag, s);
  return s;
});
const product = readFileSync(join(root, 'crates/plugin-host/src/profile.rs'), 'utf8');
assert.equal(registry.active.tag, 'dsh-v' + /const DSH_VERSION: &str = "([^"]+)"/.exec(product)?.[1]);
const reference = join(root, 'docs/progress/evidence/m0.1/');
const baseline = JSON.parse(readFileSync(join(reference, 'baseline.json')));
if (a.pin.tag === baseline.tag) {
  assert.equal(a.pin.commit, baseline.tagCommit);
  assert.equal(a.pin.integrity, baseline.npmPackages['@deepseek-ai/dsh'].integrity);
  assert.deepEqual(Object.values(a.profiles.headless), patch(readFileSync(join(reference, 'headless-default.yml'), 'utf8')));
}
const rows = changes(a, b);
const domains = matrix(rows);
for (const item of domains) for (const path of [item.test, item.implementation]) assert.ok(existsSync(join(root, path)), path);
const inventory = git(['diff', '--name-only', '--no-renames', '-z', a.pin.commit, b.pin.commit])
  .toString().split('\0').filter(Boolean);
const outside = inventory.filter(p => ![a, b].some(s => p in s.files || p in s.packages || p in s.guides));
const data = dataCheck([a.pin, b.pin]);
const context = { registry, commit: local('rev-parse', 'HEAD').trim(), worktree: fingerprint(),
  node: process.version, platform: process.platform, arch: process.arch, machine: digest(hostname() + release()), binary: data.binary,
  snapshots: [a, b].map(s => digest(JSON.stringify(s))) };
const key = binding(context);
const cli = [artifact(a.pin), artifact(b.pin)];
const status = evaluate(context, evidenceFor(key), rows, data, cli);
const count = kind => rows.filter(r => r.subject.startsWith(kind + ':')).length;
const profiles = s => Object.fromEntries(Object.entries(s.profiles).map(([name, entries]) => [name, Object.keys(entries).length]));
const summary = { context, binding: key, cli, runtime: [a.runtime, b.runtime], profiles: [profiles(a), profiles(b)],
  guidesAdded: rows.filter(r => r.subject.startsWith('guides:') && r.op === 'add').length,
  pathsOutsideExtraction: outside.length, counts: Object.fromEntries(['packages', 'api', 'files', 'base', 'headless', 'web'].map(k => [k, count(k)])),
  risk: Object.fromEntries(['P0', 'P1', 'P2', 'Unknown'].map(k => [k, rows.filter(r => r.risk === k).length])),
  domains, data, ...status };
save('changes', rows);
save('outside', outside);
save('review', rows.filter(r => r.risk !== 'P2').map(({ subject, op, risk, direct }) => ({ subject, op, risk, direct })));
save('matrix', summary);
save('scenarios', scenarios);
const report = [
  '# DSH 上游兼容性对照', '',
  ...[a, b].map((s, i) => '- ' + s.pin.tag + ' · ' + s.pin.commit + ' · CLI SHA-512 ' + (cli[i] ? '通过' : '缺失')),
  '', '## 静态结果', '',
  '|项目|当前|候选|', '|---|---|---|',
  ...['runtime', 'profiles'].flatMap(group => Object.keys(summary[group][0]).map(k =>
    '| ' + k + ' | ' + summary[group].map(s => String(s[k]).replaceAll('|', '&#124;')).join(' | ') + ' |')),
  '', '配置数量含禁用和条件行。新增升级指南 ' + summary.guidesAdded + ' 篇。未做语义提取的变更路径 ' + outside.length + ' 条。',
  '', '## Base 变化', '', '|插件 ID|操作|原包|候选包|', '|---|---|---|---|',
  ...rows.filter(r => r.subject.startsWith('base:')).map(r =>
    [r.subject.slice(5), r.op, r.old?.name ?? '—', r.value?.name ?? '—'].join(' | ')),
  '', '## 会话编解码', '',
  ...(data.results?.map(r => '- ' + r.tag + '　' + (r.ok ? r.records + ' 条记录往返一致' : '失败')) ?? ['缺少 Rust 工具']),
  '', '使用官方 Headless 快照，补齐缺失的 seq 和 time。未验证跨版本写入与恢复。',
  '', '## 影响范围', '', '|能力|直接命中|含依赖传播|本地实现|建议测试|', '|---|---:|---:|---|---|',
  ...domains.map(d => [d.name, d.direct, d.affected, d.implementation, d.test].join(' | ')),
  '', '按路径和名称推断，需复核。影响数包含多种观察，同一变更可能关联多个能力。',
  '', '## 升级检查', '', status.readyForReview ? '可提交评审' : '阻止升级', '',
  ...Object.entries(status.gates).map(([gate, missing]) => '- ' + gate + '　' + (missing.join('、') || '通过')),
  '', '详细清单见 changes.json、outside.json 和 matrix.json。', '',
].join('\n');
writeFileSync(join(cache, 'report.md'), report);
console.log(report);
if (!status.readyForReview) process.exitCode = 2;
