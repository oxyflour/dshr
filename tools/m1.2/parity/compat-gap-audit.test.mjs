import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { scanCompatOverrideLines } from './compat-gap-audit.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const AUDIT_SCRIPT = join(ROOT, 'tools/m1.2/parity/compat-gap-audit.mjs');

test('scanCompatOverrideLines detects lowercase CSS hashes and prefix slices without false positives', () => {
  const res = scanCompatOverrideLines('sample.mjs', [
    "if (classes.includes('xeixwq_overviewPreview')) return;",
    "if (classes.includes('xeixwq_split')) return;",
    "if (props.className?.startsWith('SNx2jG_')) return;",
    "const prefix = 'V4vHZW_';",
    "if (props.className?.startsWith('BE0jCW_')) return;",
    "const names = new Set(['cordis_define', 'cordis_run', 'cordis_stop']);",
    "const ok = 'button_label';",
    "// 'Ab12Cd_ignoredComment' 'XY98zQ_'",
  ]);
  assert.deepEqual(
    res.hashedOverrides.map(item => item.selector),
    ['xeixwq_overviewPreview', 'xeixwq_split'],
  );
  assert.deepEqual(
    res.hashedPrefixOverrides.map(item => item.selector),
    ['SNx2jG_', 'V4vHZW_', 'BE0jCW_'],
  );
});

test('compat gap audit upgrade gate stays clean for locked 0.4.0-rc.2', { timeout: 60000 }, () => {
  const exe = process.env.DSHR_DESKTOP_DSH || join(ROOT, 'target/debug/dsh-0.4.0-rc.2/DeepSeek Harness.exe');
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

  const allHashed = [
    ...report.compatOverrides.hashedOverrides,
    ...(report.compatOverrides.hashedPrefixOverrides ?? []),
  ];
  const budgets = {
    'react-sidebar-right.mjs': 8,
    'react-sidebar-settings.mjs': 4,
    'react-shortcut-reference.mjs': 3,
    'react-sidebar-navigation.mjs': 5,
    'react-workspace.mjs': 8,
    'react-trajectory.mjs': 6,
    'react-turn-navigation.mjs': 5,
    'react-running-status.mjs': 1,
    'react-process-groups.mjs': 0,
    'react-host.mjs': 0,
  };
  for (const [file, max] of Object.entries(budgets)) {
    const items = allHashed.filter(item => item.file === file);
    assert.ok(
      items.length <= max,
      `${file} hashed overrides regressed to ${items.length} (budget ${max}): ${JSON.stringify(items)}`,
    );
  }
  assert.ok(
    report.compatOverrides.hashedOverrideCount <= 53,
    `total hashed overrides regressed to ${report.compatOverrides.hashedOverrideCount} (budget 53)`,
  );

  // Full-archive CSS & grid-track regression gates (locked 0.4.0-rc.2 baseline)
  assert.ok(
    report.staticAudit.stylesheetCount >= 248,
    `expected full-client CSS scan (>=248 sheets), got ${report.staticAudit.stylesheetCount}`,
  );
  assert.deepEqual(
    report.staticAudit.gridTrackAudit.nonSubgridUnparsed,
    [],
    `unexpected unparsed non-subgrid grid tracks: ${JSON.stringify(report.staticAudit.gridTrackAudit.nonSubgridUnparsed)}`,
  );
  assert.ok(
    report.staticAudit.gridTrackAudit.subgridCount <= 6,
    `subgrid count regressed to ${report.staticAudit.gridTrackAudit.subgridCount} (budget 6)`,
  );
  assert.ok(
    report.staticAudit.droppedLayoutProps <= 5,
    `dropped layout props regressed to ${report.staticAudit.droppedLayoutProps} (budget 5)`,
  );
  assert.ok(
    report.staticAudit.unparsedLayoutValues <= 32,
    `unparsed layout values regressed to ${report.staticAudit.unparsedLayoutValues} (budget 32)`,
  );
});
