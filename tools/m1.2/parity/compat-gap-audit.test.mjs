import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const AUDIT_SCRIPT = join(ROOT, 'tools/m1.2/parity/compat-gap-audit.mjs');

test('compat gap audit upgrade gate stays clean for locked 0.3.0-rc.1', { timeout: 60000 }, () => {
  const exe = process.env.DSHR_DESKTOP_DSH || join(ROOT, 'target/debug/dsh-0.3.0-rc.1/DeepSeek Harness.exe');
  if (!existsSync(join(dirname(exe), 'resources', 'app.asar'))) return;

  const stdout = execFileSync(process.execPath, [AUDIT_SCRIPT], {
    cwd: ROOT,
    env: process.env,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });
  const report = JSON.parse(stdout);
  assert.equal(report.runtimeAudit.runtimeError, null, 'workspace runtime audit threw an error');
  assert.deepEqual(report.runtimeAudit.missingPrimitives, [], 'missing primitives in mounted workspace');
  assert.deepEqual(report.runtimeAudit.stubPrimitives, [], 'silent stub primitives in mounted workspace');
  assert.deepEqual(report.runtimeAudit.missingDomApis, [], 'missing document APIs in mounted workspace');
  assert.deepEqual(report.runtimeAudit.missingWindowApis, [], 'missing window APIs in mounted workspace');

  const budgets = {
    'react-sidebar-right.mjs': 10,
    'react-sidebar-settings.mjs': 6,
    'react-shortcut-reference.mjs': 3,
    'react-sidebar-navigation.mjs': 7,
    'react-workspace.mjs': 10,
  };
  for (const [file, max] of Object.entries(budgets)) {
    const items = report.compatOverrides.hashedOverrides.filter(item => item.file === file);
    assert.ok(
      items.length <= max,
      `${file} hashed overrides regressed to ${items.length} (budget ${max}): ${JSON.stringify(items)}`,
    );
  }
  assert.ok(
    report.compatOverrides.hashedOverrideCount <= 60,
    `total hashed overrides regressed to ${report.compatOverrides.hashedOverrideCount} (budget 60)`,
  );
});
