import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  auditSingleSnapshot,
  compareBatchDirectory,
  compareSnapshots,
  computeBoxMetrics,
  matchBoxes,
  normalizeSnapshot,
  renderBboxReportHtml,
} from './bbox-parity.mjs';
import {
  buildDomBoundsExpression,
  classifyZLayer,
  inferSemanticKey,
  intersectRects,
} from './dom-bounds-extractor.mjs';

function makeSnapshot(engine, overrides = {}) {
  return {
    schemaVersion: 1,
    engine,
    case: overrides.case ?? '01',
    viewport: overrides.viewport ?? { width: 1280, height: 820, scale: 1 },
    boxes: overrides.boxes ?? [
      {
        key: 'region:window',
        role: 'window',
        label: '',
        rect: { x: 0, y: 0, width: 1280, height: 820 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'region:titlebar',
        role: 'region',
        label: '',
        rect: { x: 0, y: 0, width: 1280, height: 34 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'region:sidebar',
        role: 'region',
        label: 'Sidebar',
        rect: { x: 0, y: 34, width: 256, height: 786 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'region:main',
        role: 'region',
        label: '',
        rect: { x: 256, y: 34, width: 1024, height: 786 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'region:transcript',
        role: 'region',
        label: '',
        rect: { x: 256, y: 80, width: 1024, height: 560 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'region:composer',
        role: 'region',
        label: '',
        rect: { x: 378, y: 650, width: 780, height: 150 },
        visible: true,
        interactive: false,
        zLayer: 'base',
      },
      {
        key: 'control:composer.editor',
        role: 'textbox',
        label: 'Editor',
        rect: { x: 398, y: 666, width: 740, height: 64 },
        visible: true,
        interactive: true,
        zLayer: 'base',
      },
      {
        key: 'control:composer.send',
        role: 'button',
        label: '发送 · Enter',
        rect: { x: 1094, y: 748, width: 34, height: 34 },
        visible: true,
        interactive: true,
        zLayer: 'base',
      },
    ],
  };
}

test('computeBoxMetrics computes IoU and edge deltas accurately', () => {
  const a = { x: 100, y: 200, width: 80, height: 40 };
  const identical = computeBoxMetrics(a, a);
  assert.equal(identical.iou, 1);
  assert.equal(identical.maxEdgeDelta, 0);
  assert.equal(identical.centerDist, 0);

  const shifted = computeBoxMetrics(a, { x: 104, y: 196, width: 80, height: 50 });
  assert.equal(shifted.dx, 4);
  assert.equal(shifted.dy, -4);
  assert.equal(shifted.dBottom, 6);
  assert.equal(shifted.maxEdgeDelta, 6);

  const disjoint = computeBoxMetrics(a, { x: 400, y: 400, width: 50, height: 50 });
  assert.equal(disjoint.iou, 0);
  assert.equal(disjoint.intersectionArea, 0);
});

test('matchBoxes pairs by key first and falls back to same-layer role+label', () => {
  const orig = normalizeSnapshot(makeSnapshot('original', {
    boxes: [
      { key: 'button:dup', role: 'button', label: 'A', rect: { x: 10, y: 10, width: 40, height: 30 }, interactive: true },
      { key: 'button:dup', role: 'button', label: 'B', rect: { x: 100, y: 10, width: 40, height: 30 }, interactive: true },
      { key: '', role: 'button', label: '  Save   Now ', rect: { x: 200, y: 200, width: 60, height: 30 }, interactive: true, zLayer: 'dialog' },
    ],
  }));
  const nat = normalizeSnapshot(makeSnapshot('native', {
    boxes: [
      { key: 'button:dup', role: 'button', label: 'B', rect: { x: 101, y: 10, width: 40, height: 30 }, interactive: true },
      { key: 'button:dup', role: 'button', label: 'A', rect: { x: 11, y: 10, width: 40, height: 30 }, interactive: true },
      { key: '', role: 'button', label: 'Save Now', rect: { x: 201, y: 200, width: 60, height: 30 }, interactive: true, zLayer: 'dialog' },
    ],
  }));
  const { matched, missingOnNative, extraOnNative } = matchBoxes(orig.boxes, nat.boxes);
  assert.equal(missingOnNative.length, 0);
  assert.equal(extraOnNative.length, 0);
  assert.equal(matched.length, 3);
  const dupA = matched.find(m => m.original.label === 'A');
  assert.equal(dupA.native.label, 'A');
  assert.equal(dupA.matchBy, 'key');
  const fallback = matched.find(m => m.matchBy === 'role+label');
  assert.ok(fallback);
  assert.equal(fallback.original.zLayer, 'dialog');
});

test('auditSingleSnapshot detects overlaps, clipping, duplicates, and invariants without parent-child false positives', () => {
  const clean = auditSingleSnapshot(makeSnapshot('native'));
  assert.equal(clean.status, 'PASS');
  assert.equal(clean.violations.length, 0);

  // Parent container encloses child interactive control + popup overlaps base -> still PASS.
  const nestedAndPopup = makeSnapshot('native');
  nestedAndPopup.boxes.push(
    {
      key: 'row:workspace-group',
      role: 'treeitem',
      label: 'Workspace',
      rect: { x: 8, y: 50, width: 240, height: 36 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'button:row-action',
      role: 'button',
      label: 'New',
      rect: { x: 210, y: 56, width: 24, height: 24 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'popup:slash.menu',
      role: 'menu',
      label: 'Slash',
      rect: { x: 398, y: 480, width: 300, height: 190 },
      visible: true,
      interactive: true,
      zLayer: 'popup',
    },
  );
  assert.equal(auditSingleSnapshot(nestedAndPopup).status, 'PASS');

  // Sibling overlap, out-of-viewport, clipped button, duplicate sidebar, transcript overlapping composer.
  const broken = makeSnapshot('native');
  broken.boxes[4].rect.height = 590; // transcript bottom 670 > composer y 650
  broken.boxes.push(
    {
      key: 'region:sidebar',
      role: 'region',
      label: 'Dup Sidebar',
      rect: { x: 0, y: 34, width: 256, height: 786 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'button:sibling-a',
      role: 'button',
      label: 'Alpha',
      rect: { x: 400, y: 748, width: 80, height: 32 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'button:sibling-b',
      role: 'button',
      label: 'Beta',
      rect: { x: 450, y: 748, width: 80, height: 32 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'button:clipped',
      role: 'button',
      label: 'Clipped',
      rect: { x: 1240, y: 700, width: 80, height: 32 },
      clippedRect: { x: 1240, y: 700, width: 40, height: 32 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
  );
  const audit = auditSingleSnapshot(broken);
  assert.equal(audit.status, 'FAIL');
  const kinds = new Set(audit.violations.map(v => v.kind));
  assert.ok(kinds.has('duplicate-landmark'));
  assert.ok(kinds.has('landmark-invariant'));
  assert.ok(kinds.has('overlap'));
  assert.ok(kinds.has('out-of-viewport'));
  assert.ok(kinds.has('clipped'));
});

test('compareSnapshots validates DPI tolerance and flags displaced composer bottom inset', () => {
  const orig = makeSnapshot('original', { viewport: { width: 1280, height: 820, scale: 1.75 } });
  const closeNat = makeSnapshot('native', { viewport: { width: 1280, height: 820, scale: 1.75 } });
  closeNat.boxes[5].rect.y += 1.5; // within baseTol=2
  closeNat.boxes[5].rect.height -= 1.5;
  const passResult = compareSnapshots(orig, closeNat);
  assert.equal(passResult.status, 'PASS');
  assert.equal(passResult.summary.failCount, 0);

  const shiftedNat = makeSnapshot('native');
  shiftedNat.boxes[5].rect.y += 18; // dBottom = +18px > 8px
  shiftedNat.boxes.pop(); // remove control:composer.send
  const failResult = compareSnapshots(orig, shiftedNat);
  assert.equal(failResult.status, 'FAIL');
  assert.ok(failResult.summary.failCount >= 1);
  assert.equal(failResult.summary.missingCriticalCount, 1);

  const html = renderBboxReportHtml([failResult]);
  assert.match(html, /<svg viewBox="0 0 1280 820"/);
  assert.match(html, /region:composer/);
  const auditHtml = renderBboxReportHtml(failResult.nativeAudit);
  assert.match(auditHtml, /Audit: native/);
});

test('dom-bounds-extractor helpers and expression syntax stay valid', () => {
  assert.deepEqual(intersectRects({ x: 10, y: 10, width: 50, height: 50 }, { x: 40, y: 20, width: 40, height: 20 }), {
    x: 40,
    y: 20,
    width: 20,
    height: 20,
  });
  assert.equal(classifyZLayer({ role: 'menuitemradio' }), 'popup');
  assert.equal(classifyZLayer({ role: 'dialog' }), 'dialog');
  assert.equal(classifyZLayer({ role: 'button' }), 'base');
  assert.equal(inferSemanticKey({ className: 'GRgSLq_root', tag: 'div' }), 'region:composer');
  assert.equal(inferSemanticKey({ tag: 'button', label: '发送 · Enter' }), 'control:composer.send');

  const expr = buildDomBoundsExpression('04');
  // Verify generated browser expression parses cleanly as JS.
  const fn = new Function(`return (${expr})`);
  assert.equal(typeof fn, 'function');
  assert.match(expr, /schemaVersion: 1/);
  assert.match(expr, /case: "04"/);
});

test('compareBatchDirectory compares all paired bounds snapshots in a directory', () => {
  const dir = mkdtempSync(join(tmpdir(), 'dshr-bbox-batch-'));
  try {
    for (const caseId of ['01', '04']) {
      const orig = makeSnapshot('original', { case: caseId });
      const nat = makeSnapshot('native', { case: caseId });
      if (caseId === '04') {
        nat.boxes[5].rect.y += 14;
      }
      writeFileSync(join(dir, `original-${caseId}-bounds.json`), JSON.stringify(orig));
      writeFileSync(join(dir, `native-${caseId}-bounds.json`), JSON.stringify(nat));
    }
    const batch = compareBatchDirectory(dir);
    assert.equal(batch.status, 'FAIL');
    assert.equal(batch.cases['01'].status, 'PASS');
    assert.equal(batch.cases['04'].status, 'FAIL');
    assert.ok(existsSync(join(dir, 'bbox-summary.json')));
    assert.ok(existsSync(join(dir, 'bbox-report.html')));
    const html = readFileSync(join(dir, 'bbox-report.html'), 'utf8');
    assert.match(html, /Case 01/);
    assert.match(html, /Case 04/);
    const saved = JSON.parse(readFileSync(join(dir, 'bbox-summary.json'), 'utf8'));
    assert.equal(saved.cases['04'].status, 'FAIL');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('auditSingleSnapshot ignores 1px subpixel-touching controls and clipped scrollableChild rows', () => {
  const snap = makeSnapshot('native');
  snap.boxes.push(
    {
      key: 'button:turn-1',
      role: 'button',
      label: '跳转到第 1 轮',
      rect: { x: 12, y: 253.71, width: 28, height: 10.29 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'button:turn-2',
      role: 'button',
      label: '跳转到第 2 轮',
      // 0.57px subpixel rounding overlap at 1.75x DPI should not be flagged.
      rect: { x: 12, y: 263.43, width: 28, height: 9.71 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'menuitem:scrolled-item',
      role: 'menuitem',
      label: 'Scrollable Item',
      rect: { x: 150, y: 500, width: 200, height: 32 },
      clippedRect: { x: 150, y: 500, width: 200, height: 0 },
      visible: true,
      interactive: true,
      zLayer: 'popup',
      source: { scrollableChild: true },
    },
  );
  const audit = auditSingleSnapshot(snap);
  assert.equal(audit.status, 'PASS');
  assert.equal(audit.violations.length, 0);
});

test('auditSingleSnapshot and compareSnapshots cover dialog:settings and region:sidebar.right invariants', () => {
  const withRight = makeSnapshot('native', { case: '10' });
  withRight.boxes[3].rect.width = 624; // main right = 880
  withRight.boxes.push({
    key: 'region:sidebar.right',
    role: 'region',
    label: 'Right Sidebar',
    rect: { x: 880, y: 34, width: 400, height: 786 },
    visible: true,
    interactive: false,
    zLayer: 'base',
  });
  assert.equal(auditSingleSnapshot(withRight).status, 'PASS');

  const overlappingRight = makeSnapshot('native', { case: '10' });
  overlappingRight.boxes.push({
    key: 'region:sidebar.right',
    role: 'region',
    label: 'Right Sidebar',
    rect: { x: 880, y: 34, width: 400, height: 786 },
    visible: true,
    interactive: false,
    zLayer: 'base',
  });
  const overlapAudit = auditSingleSnapshot(overlappingRight);
  assert.equal(overlapAudit.status, 'FAIL');
  assert.ok(overlapAudit.violations.some(v => v.kind === 'landmark-invariant' && v.otherKey === 'region:sidebar.right'));

  const origSettings = makeSnapshot('original', { case: '09' });
  origSettings.boxes.push({
    key: 'dialog:settings',
    role: 'dialog',
    label: '设置',
    rect: { x: 200, y: 80, width: 880, height: 640 },
    visible: true,
    interactive: false,
    zLayer: 'dialog',
  });
  const natWithoutSettings = makeSnapshot('native', { case: '09' });
  const missingDialog = compareSnapshots(origSettings, natWithoutSettings);
  assert.equal(missingDialog.status, 'FAIL');
  assert.equal(missingDialog.summary.missingCriticalCount, 1);

  const expr = buildDomBoundsExpression('09');
  assert.match(expr, /region:sidebar\.right/);
  assert.match(expr, /dialog:settings/);
  assert.match(expr, /\[role="tab"\]/);
});

test('auditSingleSnapshot detects collapsed elements, empty icons, vertical text collapse, and text overlap', () => {
  const snap = makeSnapshot('native', { case: '12' });
  snap.boxes.push(
    {
      key: 'slot:sidebar-document',
      role: 'region',
      label: 'README.md',
      rect: { x: 700, y: 120, width: 0, height: 400 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'icon:guide-files',
      role: 'icon',
      label: '工作区文件图标',
      rect: { x: 710, y: 180, width: 0, height: 0 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'icon:hidden-ok',
      role: 'icon',
      label: 'Hidden icon',
      rect: { x: 710, y: 180, width: 0, height: 0 },
      visible: false,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'region:sidebar.document',
      role: 'region',
      label: 'History Workspace Sample parity file.',
      rect: { x: 720, y: 160, width: 12, height: 320 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'button:close-tab',
      role: 'button',
      label: '关闭标签',
      rect: { x: 800, y: 60, width: 16, height: 16 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'button:对话',
      role: 'button',
      label: '对话',
      rect: { x: 300, y: 80, width: 48, height: 24 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
    {
      key: 'tab-label:对话',
      role: 'tab-label',
      label: '对话',
      rect: { x: 310, y: 84, width: 28, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
    {
      key: 'tab-label:readme',
      role: 'tab-label',
      label: 'README.md',
      rect: { x: 750, y: 56, width: 62, height: 24 },
      visible: true,
      interactive: false,
      zLayer: 'base',
    },
  );
  const audit = auditSingleSnapshot(snap);
  assert.equal(audit.status, 'FAIL');
  assert.ok(audit.violations.some(v => v.kind === 'collapsed-element' && v.key === 'slot:sidebar-document'));
  assert.ok(audit.violations.some(v => v.kind === 'empty-icon' && v.key === 'icon:guide-files'));
  assert.ok(!audit.violations.some(v => v.key === 'icon:hidden-ok'));
  assert.ok(audit.violations.some(v => v.kind === 'vertical-text-collapse' && v.key === 'region:sidebar.document'));
  assert.ok(audit.violations.some(v => v.kind === 'text-overlap' && v.key === 'button:close-tab' && v.otherKey === 'tab-label:readme'));
  assert.ok(!audit.violations.some(v => v.kind === 'text-overlap' && v.key === 'button:对话' && v.otherKey === 'tab-label:对话'));
});

test('auditSingleSnapshot uses clippedRect for scrollableChild overlap checks', () => {
  const snap = makeSnapshot('native', { case: '04' });
  snap.boxes.push(
    {
      key: 'button:复制',
      role: 'button',
      label: '复制',
      rect: { x: 438, y: 600, width: 28, height: 28 },
      clippedRect: { x: 438, y: 600, width: 28, height: 4 },
      visible: true,
      interactive: true,
      zLayer: 'base',
      source: { scrollableChild: true },
    },
    {
      key: 'control:composer.editor',
      role: 'textbox',
      label: 'Editor',
      rect: { x: 428, y: 618, width: 712, height: 36 },
      clippedRect: { x: 428, y: 618, width: 712, height: 36 },
      visible: true,
      interactive: true,
      zLayer: 'base',
    },
  );
  const cleanAudit = auditSingleSnapshot(snap);
  assert.equal(cleanAudit.violations.filter(v => v.kind === 'overlap').length, 0);

  snap.boxes.push({
    key: 'button:real-overlap',
    role: 'button',
    label: '冲突按钮',
    rect: { x: 440, y: 601, width: 20, height: 20 },
    clippedRect: { x: 440, y: 601, width: 20, height: 10 },
    visible: true,
    interactive: true,
    zLayer: 'base',
    source: { scrollableChild: true },
  });
  const conflictAudit = auditSingleSnapshot(snap);
  assert.ok(conflictAudit.violations.some(v => v.kind === 'overlap' && v.otherKey === 'button:real-overlap'));
});

test('auditSingleSnapshot detects collapsed-flex-gap and allows valid or expanded auto-margin gaps', () => {
  const collapsed = makeSnapshot('native', { case: '01' });
  collapsed.boxes.push(
    {
      key: 'icon:react-workspace:17',
      role: 'icon',
      label: '',
      rect: { x: 20, y: 156, width: 16, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 17, flexParentId: 22, flexRowGap: 6 },
    },
    {
      key: 'flex-item:react-workspace:22:18',
      role: 'flex-item',
      label: '插件',
      rect: { x: 36, y: 156, width: 28, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 18, flexParentId: 22, flexRowGap: 6 },
    },
  );
  const badAudit = auditSingleSnapshot(collapsed);
  assert.equal(badAudit.status, 'FAIL');
  assert.ok(badAudit.violations.some(v =>
    v.kind === 'collapsed-flex-gap' &&
    v.key === 'icon:react-workspace:17' &&
    v.otherKey === 'flex-item:react-workspace:22:18',
  ));

  const fixed = makeSnapshot('native', { case: '01' });
  fixed.boxes.push(
    {
      key: 'icon:react-workspace:17',
      role: 'icon',
      label: '',
      rect: { x: 20, y: 156, width: 16, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 17, flexParentId: 22, flexRowGap: 6 },
    },
    {
      key: 'flex-item:react-workspace:22:18',
      role: 'flex-item',
      label: '插件',
      rect: { x: 42, y: 156, width: 28, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 18, flexParentId: 22, flexRowGap: 6 },
    },
    {
      key: 'icon:react-workspace:30',
      role: 'icon',
      label: '',
      rect: { x: 248, y: 156, width: 14, height: 16 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 30, flexParentId: 22, flexRowGap: 6 },
    },
    {
      key: 'flex-item:react-workspace:22:21',
      role: 'flex-item',
      label: '',
      rect: { x: 268, y: 164, width: 0, height: 0 },
      visible: false,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 21, flexParentId: 22, flexRowGap: 6 },
    },
    {
      key: 'flex-item:react-workspace:99:100',
      role: 'flex-item',
      label: 'clipped',
      rect: { x: 1275, y: 100, width: 30, height: 20 },
      visible: true,
      interactive: false,
      zLayer: 'base',
      source: { namespace: 'react-workspace', nodeId: 100 },
    },
  );
  const goodAudit = auditSingleSnapshot(fixed);
  assert.equal(goodAudit.status, 'PASS');
  assert.equal(goodAudit.violations.length, 0);
});
