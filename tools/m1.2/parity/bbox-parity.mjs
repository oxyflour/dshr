import { mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const BBOX_SCHEMA_VERSION = 1;

const LANDMARK_PREFIXES = ['region:', 'control:', 'popup:', 'dialog:'];

function num(value, fallback = 0) {
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

export function normalizeRect(raw) {
  const x = num(raw?.x);
  const y = num(raw?.y);
  const width = Math.max(0, num(raw?.width));
  const height = Math.max(0, num(raw?.height));
  return {
    x,
    y,
    width,
    height,
    right: x + width,
    bottom: y + height,
    area: width * height,
  };
}

export function intersectRects(a, b) {
  const x1 = Math.max(a.x, b.x);
  const y1 = Math.max(a.y, b.y);
  const x2 = Math.min(a.x + a.width, b.x + b.width);
  const y2 = Math.min(a.y + a.height, b.y + b.height);
  const width = Math.max(0, x2 - x1);
  const height = Math.max(0, y2 - y1);
  return normalizeRect({ x: x1, y: y1, width, height });
}

export function normalizeLabel(label) {
  if (typeof label !== 'string') return '';
  return label.trim().replace(/\s+/g, ' ');
}

function normalizeBox(raw, viewportRect) {
  const rect = normalizeRect(raw?.rect ?? raw);
  const clippedRect = raw?.clippedRect
    ? normalizeRect(raw.clippedRect)
    : intersectRects(rect, viewportRect);
  const key = typeof raw?.key === 'string' ? raw.key : '';
  const role = typeof raw?.role === 'string' && raw.role ? raw.role : 'container';
  const label = typeof raw?.label === 'string' ? raw.label : '';
  const zLayer = raw?.zLayer === 'popup' || raw?.zLayer === 'dialog' ? raw.zLayer : 'base';
  const visible = raw?.visible !== false && rect.width > 0 && rect.height > 0;
  return {
    key,
    role,
    label,
    normalizedLabel: normalizeLabel(label),
    rect,
    clippedRect,
    visible,
    explicitlyHidden: raw?.visible === false,
    interactive: Boolean(raw?.interactive),
    zLayer,
    source: raw?.source && typeof raw.source === 'object' ? { ...raw.source } : {},
  };
}

export function normalizeSnapshot(raw) {
  if (!raw || typeof raw !== 'object') {
    throw new Error('Bounding box snapshot must be an object');
  }
  const version = raw.schemaVersion ?? BBOX_SCHEMA_VERSION;
  if (version !== BBOX_SCHEMA_VERSION) {
    throw new Error(`Unsupported schemaVersion ${version}; expected ${BBOX_SCHEMA_VERSION}`);
  }
  const engine = raw.engine === 'original' || raw.engine === 'native' ? raw.engine : 'native';
  const vpWidth = Math.max(1, num(raw.viewport?.width, 960));
  const vpHeight = Math.max(1, num(raw.viewport?.height, 640));
  const scale = Math.max(0.5, num(raw.viewport?.scale, 1));
  const viewport = { width: vpWidth, height: vpHeight, scale };
  const viewportRect = normalizeRect({ x: 0, y: 0, width: vpWidth, height: vpHeight });
  const boxes = Array.isArray(raw.boxes) ? raw.boxes.map((box, index) => ({
    ...normalizeBox(box, viewportRect),
    index,
  })) : [];
  return {
    schemaVersion: BBOX_SCHEMA_VERSION,
    engine,
    case: typeof raw.case === 'string' ? raw.case : '',
    viewport,
    boxes,
  };
}

export function computeBoxMetrics(boxA, boxB) {
  const a = boxA.rect ?? normalizeRect(boxA);
  const b = boxB.rect ?? normalizeRect(boxB);
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const dw = b.width - a.width;
  const dh = b.height - a.height;
  const dRight = (b.x + b.width) - (a.x + a.width);
  const dBottom = (b.y + b.height) - (a.y + a.height);
  const maxEdgeDelta = Math.max(Math.abs(dx), Math.abs(dy), Math.abs(dRight), Math.abs(dBottom));
  const cxA = a.x + a.width / 2;
  const cyA = a.y + a.height / 2;
  const cxB = b.x + b.width / 2;
  const cyB = b.y + b.height / 2;
  const centerDist = Math.hypot(cxB - cxA, cyB - cyA);
  const intersectionArea = intersectRects(a, b).area;
  const unionArea = a.area + b.area - intersectionArea;
  const iou = unionArea > 0 ? intersectionArea / unionArea : (maxEdgeDelta === 0 ? 1 : 0);
  return {
    dx,
    dy,
    dw,
    dh,
    dRight,
    dBottom,
    maxEdgeDelta,
    centerDist,
    iou,
    intersectionArea,
  };
}

function pairScore(a, b) {
  const rolePenalty = a.role === b.role ? 0 : 10000;
  const labelPenalty = a.normalizedLabel === b.normalizedLabel ? 0 : 1000;
  const metrics = computeBoxMetrics(a, b);
  return rolePenalty + labelPenalty + metrics.centerDist;
}

export function matchBoxes(origBoxes, natBoxes) {
  const origVisible = origBoxes.filter(box => box.visible);
  const natVisible = natBoxes.filter(box => box.visible);
  const usedOrig = new Set();
  const usedNat = new Set();
  const matched = [];

  // Pass 1: exact key groups with greedy closest match for duplicate keys.
  const origByKey = new Map();
  const natByKey = new Map();
  for (let i = 0; i < origVisible.length; i++) {
    const key = origVisible[i].key;
    if (!key) continue;
    let group = origByKey.get(key);
    if (!group) { group = []; origByKey.set(key, group); }
    group.push(i);
  }
  for (let j = 0; j < natVisible.length; j++) {
    const key = natVisible[j].key;
    if (!key) continue;
    let group = natByKey.get(key);
    if (!group) { group = []; natByKey.set(key, group); }
    group.push(j);
  }

  for (const [key, origIdxList] of origByKey.entries()) {
    const natIdxList = natByKey.get(key);
    if (!natIdxList?.length) continue;
    const candidates = [];
    for (const oi of origIdxList) {
      for (const ni of natIdxList) {
        candidates.push({ oi, ni, score: pairScore(origVisible[oi], natVisible[ni]) });
      }
    }
    candidates.sort((a, b) => a.score - b.score || a.oi - b.oi || a.ni - b.ni);
    for (const cand of candidates) {
      if (usedOrig.has(cand.oi) || usedNat.has(cand.ni)) continue;
      usedOrig.add(cand.oi);
      usedNat.add(cand.ni);
      matched.push({
        original: origVisible[cand.oi],
        native: natVisible[cand.ni],
        matchBy: 'key',
      });
    }
  }

  // Pass 2: fallback match by zLayer + role + non-empty normalizedLabel.
  const fallbackCandidates = [];
  for (let oi = 0; oi < origVisible.length; oi++) {
    if (usedOrig.has(oi)) continue;
    const o = origVisible[oi];
    if (!o.normalizedLabel) continue;
    for (let ni = 0; ni < natVisible.length; ni++) {
      if (usedNat.has(ni)) continue;
      const n = natVisible[ni];
      if (!n.normalizedLabel) continue;
      if (o.zLayer === n.zLayer && o.role === n.role && o.normalizedLabel === n.normalizedLabel) {
        fallbackCandidates.push({ oi, ni, dist: computeBoxMetrics(o, n).centerDist });
      }
    }
  }
  fallbackCandidates.sort((a, b) => a.dist - b.dist || a.oi - b.oi || a.ni - b.ni);
  for (const cand of fallbackCandidates) {
    if (usedOrig.has(cand.oi) || usedNat.has(cand.ni)) continue;
    usedOrig.add(cand.oi);
    usedNat.add(cand.ni);
    matched.push({
      original: origVisible[cand.oi],
      native: natVisible[cand.ni],
      matchBy: 'role+label',
    });
  }

  const missingOnNative = origVisible.filter((_, i) => !usedOrig.has(i));
  const extraOnNative = natVisible.filter((_, j) => !usedNat.has(j));
  return { matched, missingOnNative, extraOnNative };
}

function isLandmarkKey(key) {
  return LANDMARK_PREFIXES.some(prefix => key.startsWith(prefix));
}

function isContainmentPair(a, b, intersectionArea) {
  const minArea = Math.min(a.area, b.area);
  const maxArea = Math.max(a.area, b.area);
  if (minArea <= 0) return true;
  return (intersectionArea / minArea) >= 0.85 && maxArea > 1.35 * minArea;
}

export function auditSingleSnapshot(rawSnapshot, options = {}) {
  const snapshot = rawSnapshot.normalizedLabel !== undefined ? rawSnapshot : normalizeSnapshot(rawSnapshot);
  const tol = num(options.tolerance, 2);
  const clipRatioMin = num(options.clipRatioMin, 0.80);
  const violations = [];
  const visibleBoxes = snapshot.boxes.filter(box => box.visible);
  const { width: vw, height: vh } = snapshot.viewport;

  // Universal collapsed-element and empty-icon checks (including boxes whose rect shrunk to 0/1px).
  for (const box of snapshot.boxes) {
    if (box.explicitlyHidden) continue;
    const r = box.rect;
    const isCollapsed = r.width <= 1 || r.height <= 1;
    if (!isCollapsed) continue;
    if (box.role === 'img' || box.role === 'icon' || box.key.startsWith('icon:')) {
      violations.push({
        kind: 'empty-icon',
        severity: 'FAIL',
        key: box.key,
        role: box.role,
        label: box.label,
        zLayer: box.zLayer,
        rect: r,
        message: `${box.key || box.label || box.role} rendered as empty icon (${r.width}x${r.height})`,
      });
    } else if (/^(region|control|button|tab|slot|icon|dialog|popup):/.test(box.key)) {
      violations.push({
        kind: 'collapsed-element',
        severity: 'FAIL',
        key: box.key,
        role: box.role,
        label: box.label,
        zLayer: box.zLayer,
        rect: r,
        message: `${box.key || box.label || box.role} collapsed to ${r.width}x${r.height}`,
      });
    }
  }

  for (const box of visibleBoxes) {
    const r = box.rect;
    if (
      (box.role === 'text' || box.role === 'heading' || box.key.startsWith('region:sidebar.document')) &&
      box.normalizedLabel.length >= 6 &&
      r.width > 0 && r.width < 24 && r.height > r.width * 4
    ) {
      violations.push({
        kind: 'vertical-text-collapse',
        severity: 'FAIL',
        key: box.key,
        role: box.role,
        label: box.label,
        zLayer: box.zLayer,
        rect: r,
        message: `${box.key || box.label || box.role} collapsed vertically (${r.width}x${r.height})`,
      });
    }
    if (box.role !== 'flex-item' && !box.source?.scrollableChild) {
      if (r.x < -tol || r.y < -tol || r.right > vw + tol || r.bottom > vh + tol) {
        violations.push({
          kind: 'out-of-viewport',
          severity: 'FAIL',
          key: box.key,
          role: box.role,
          label: box.label,
          zLayer: box.zLayer,
          rect: r,
          message: `${box.key || box.role} extends outside viewport (${vw}x${vh})`,
        });
      }
    }
    if (!box.source?.scrollableChild && (box.interactive || box.key.startsWith('control:')) && r.area > 0) {
      const clipRatio = box.clippedRect.area / r.area;
      if (clipRatio < clipRatioMin) {
        violations.push({
          kind: 'clipped',
          severity: 'FAIL',
          key: box.key,
          role: box.role,
          label: box.label,
          zLayer: box.zLayer,
          rect: r,
          clippedRect: box.clippedRect,
          clipRatio,
          message: `${box.key || box.role} clipped to ${(clipRatio * 100).toFixed(1)}% of its area`,
        });
      }
    }
  }

  // Same-layer sibling interactive overlap check.
  const interactives = visibleBoxes.filter(box => box.interactive);
  for (let i = 0; i < interactives.length; i++) {
    for (let j = i + 1; j < interactives.length; j++) {
      const a = interactives[i];
      const b = interactives[j];
      if (a.zLayer !== b.zLayer) continue;
      if (a.key && b.key && a.key === b.key) continue;
      const ra = a.source?.scrollableChild ? a.clippedRect : a.rect;
      const rb = b.source?.scrollableChild ? b.clippedRect : b.rect;
      const inter = intersectRects(ra, rb);
      if (inter.width <= 1.0 || inter.height <= 1.0 || inter.area <= 4) continue;
      const minArea = Math.min(ra.area, rb.area);
      if (minArea <= 0 || inter.area / minArea <= 0.05) continue;
      if (isContainmentPair(ra, rb, inter.area)) continue;
      violations.push({
        kind: 'overlap',
        severity: 'FAIL',
        key: a.key || a.role,
        otherKey: b.key || b.role,
        zLayer: a.zLayer,
        rect: inter,
        message: `${a.key || a.label || a.role} overlaps ${b.key || b.label || b.role} in ${a.zLayer} layer`,
      });
    }
  }

  // Same-layer button-vs-text overlap check (catches close × buttons overlapping tab titles).
  const buttons = visibleBoxes.filter(box => box.role === 'button');
  const textBoxes = visibleBoxes.filter(box => box.role === 'text' || box.role === 'heading' || box.role === 'tab-label');
  for (const btn of buttons) {
    for (const txt of textBoxes) {
      if (btn.zLayer !== txt.zLayer) continue;
      if (btn.key && txt.key && btn.key === txt.key) continue;
      const rBtn = btn.source?.scrollableChild ? btn.clippedRect : btn.rect;
      const rTxt = txt.source?.scrollableChild ? txt.clippedRect : txt.rect;
      const inter = intersectRects(rBtn, rTxt);
      if (inter.width <= 1.0 || inter.height <= 1.0 || inter.area <= 4) continue;
      if (
        txt.role === 'tab-label' &&
        isContainmentPair(rBtn, rTxt, inter.area) &&
        btn.normalizedLabel &&
        txt.normalizedLabel &&
        btn.normalizedLabel.includes(txt.normalizedLabel)
      ) continue;
      violations.push({
        kind: 'text-overlap',
        severity: 'FAIL',
        key: btn.key || btn.role,
        otherKey: txt.key || txt.role,
        zLayer: btn.zLayer,
        rect: inter,
        message: `${btn.key || btn.label || btn.role} overlaps text ${txt.key || txt.label || txt.role} in ${btn.zLayer} layer`,
      });
    }
  }

  // Same-parent single-line flex-row gap invariant (catches collapsed gaps such as
  // Taffy 0.9.0 dropping `gap` when a sibling carries `margin-left/right: auto`).
  const flexRowGroups = new Map();
  for (const box of visibleBoxes) {
    const pid = box.source?.flexParentId;
    const gap = box.source?.flexRowGap;
    if (pid == null || !Number.isFinite(gap) || gap < 2) continue;
    const groupKey = `${box.source?.namespace ?? ''}:${pid}:${box.zLayer}`;
    let group = flexRowGroups.get(groupKey);
    if (!group) { group = []; flexRowGroups.set(groupKey, group); }
    group.push(box);
  }
  for (const items of flexRowGroups.values()) {
    if (items.length < 2) continue;
    items.sort((a, b) => a.rect.x - b.rect.x || a.rect.y - b.rect.y);
    for (let i = 1; i < items.length; i++) {
      const prev = items[i - 1];
      const next = items[i];
      const vOverlap = Math.min(prev.rect.bottom, next.rect.bottom) - Math.max(prev.rect.y, next.rect.y);
      if (vOverlap <= 1) continue;
      const expectedGap = Math.min(prev.source.flexRowGap, next.source.flexRowGap);
      const actualGap = next.rect.x - prev.rect.right;
      const minAllowed = expectedGap - Math.min(2.0, Math.max(1.5, expectedGap * 0.35));
      if (actualGap < minAllowed) {
        const y = Math.max(prev.rect.y, next.rect.y);
        const x = Math.min(prev.rect.right, next.rect.x);
        const width = Math.max(1, Math.abs(actualGap));
        const height = Math.max(1, vOverlap);
        violations.push({
          kind: 'collapsed-flex-gap',
          severity: 'FAIL',
          key: prev.key || prev.role,
          otherKey: next.key || next.role,
          zLayer: prev.zLayer,
          expectedGap,
          actualGap: Number(actualGap.toFixed(2)),
          rect: { x, y, width, height, right: x + width, bottom: y + height, area: width * height },
          message: `flex row gap collapsed between ${prev.key || prev.label || prev.role} and ${next.key || next.label || next.role} (expected >= ${minAllowed.toFixed(2)}px from ${expectedGap}px, got ${actualGap.toFixed(2)}px)`,
        });
      }
    }
  }

  // Whole-window landmark invariants.
  const byKey = new Map();
  for (const box of visibleBoxes) {
    if (!box.key) continue;
    let list = byKey.get(box.key);
    if (!list) { list = []; byKey.set(box.key, list); }
    list.push(box);
  }
  for (const uniqueKey of ['region:sidebar', 'region:composer']) {
    const matches = byKey.get(uniqueKey) ?? [];
    if (matches.length > 1) {
      violations.push({
        kind: 'duplicate-landmark',
        severity: 'FAIL',
        key: uniqueKey,
        count: matches.length,
        rect: matches[1].rect,
        message: `Duplicate landmark ${uniqueKey} (${matches.length} instances)`,
      });
    }
  }

  const first = key => byKey.get(key)?.[0];
  const titlebar = first('region:titlebar');
  const main = first('region:main');
  const sidebar = first('region:sidebar');
  const sidebarRight = first('region:sidebar.right');
  const transcript = first('region:transcript');
  const composer = first('region:composer');
  const sendButton = first('control:composer.send');

  if (titlebar) {
    if (titlebar.rect.y > 1) {
      violations.push({
        kind: 'landmark-invariant',
        severity: 'FAIL',
        key: 'region:titlebar',
        rect: titlebar.rect,
        message: `region:titlebar expected at top (y <= 1), got y=${titlebar.rect.y}`,
      });
    }
    if (main && titlebar.rect.bottom > main.rect.y + 1) {
      violations.push({
        kind: 'landmark-invariant',
        severity: 'FAIL',
        key: 'region:titlebar',
        otherKey: 'region:main',
        rect: titlebar.rect,
        message: `region:titlebar bottom (${titlebar.rect.bottom}) overlaps region:main y (${main.rect.y})`,
      });
    }
  }
  if (sidebar && main && sidebar.rect.right > main.rect.x + 1) {
    violations.push({
      kind: 'landmark-invariant',
      severity: 'FAIL',
      key: 'region:sidebar',
      otherKey: 'region:main',
      rect: sidebar.rect,
      message: `region:sidebar right (${sidebar.rect.right}) overlaps region:main x (${main.rect.x})`,
    });
  }
  if (main && sidebarRight && main.rect.right > sidebarRight.rect.x + 1) {
    violations.push({
      kind: 'landmark-invariant',
      severity: 'FAIL',
      key: 'region:main',
      otherKey: 'region:sidebar.right',
      rect: intersectRects(main.rect, sidebarRight.rect),
      message: `region:main right (${main.rect.right}) overlaps region:sidebar.right x (${sidebarRight.rect.x})`,
    });
  }
  if (transcript && composer && transcript.rect.bottom > composer.rect.y + 1) {
    violations.push({
      kind: 'landmark-invariant',
      severity: 'FAIL',
      key: 'region:transcript',
      otherKey: 'region:composer',
      rect: intersectRects(transcript.rect, composer.rect),
      message: `region:transcript bottom (${transcript.rect.bottom}) overlaps region:composer y (${composer.rect.y})`,
    });
  }
  if (sendButton && composer) {
    const s = sendButton.rect;
    const c = composer.rect;
    if (s.x < c.x - 2 || s.y < c.y - 2 || s.right > c.right + 2 || s.bottom > c.bottom + 2) {
      violations.push({
        kind: 'landmark-invariant',
        severity: 'FAIL',
        key: 'control:composer.send',
        otherKey: 'region:composer',
        rect: s,
        message: `control:composer.send lies outside region:composer`,
      });
    }
  }

  return {
    engine: snapshot.engine,
    case: snapshot.case,
    viewport: snapshot.viewport,
    status: violations.length > 0 ? 'FAIL' : 'PASS',
    boxCount: snapshot.boxes.length,
    visibleCount: visibleBoxes.length,
    violations,
    snapshot,
  };
}

export function compareSnapshots(rawOriginal, rawNative, options = {}) {
  const original = normalizeSnapshot(rawOriginal);
  const native = normalizeSnapshot(rawNative);
  const originalAudit = auditSingleSnapshot(original, options);
  const nativeAudit = auditSingleSnapshot(native, options);

  const minScale = Math.min(original.viewport.scale, native.viewport.scale);
  const baseTol = Math.max(2, Math.ceil(1 / minScale));
  const warnTol = num(options.warnTol, 8);
  const { matched, missingOnNative, extraOnNative } = matchBoxes(original.boxes, native.boxes);

  let passCount = 0;
  let warnCount = 0;
  let failCount = 0;
  let iouSum = 0;
  let minIoU = matched.length ? 1 : 0;
  let maxEdgeDelta = 0;

  const pairs = matched.map(({ original: origBox, native: natBox, matchBy }) => {
    const metrics = computeBoxMetrics(origBox, natBox);
    const isLandmark = isLandmarkKey(origBox.key) || isLandmarkKey(natBox.key);
    const edgeTol = isLandmark ? baseTol : baseTol + 2;
    const minDim = Math.min(
      origBox.rect.width,
      origBox.rect.height,
      natBox.rect.width,
      natBox.rect.height,
    );
    let status;
    if (
      metrics.maxEdgeDelta <= edgeTol &&
      (metrics.iou >= 0.80 || (minDim < 24 && metrics.maxEdgeDelta <= baseTol + 1))
    ) {
      status = 'PASS';
      passCount++;
    } else if (metrics.maxEdgeDelta <= warnTol && metrics.iou >= 0.55) {
      status = 'WARN';
      warnCount++;
    } else {
      status = 'FAIL';
      failCount++;
    }
    iouSum += metrics.iou;
    if (metrics.iou < minIoU) minIoU = metrics.iou;
    if (metrics.maxEdgeDelta > maxEdgeDelta) maxEdgeDelta = metrics.maxEdgeDelta;
    return {
      key: origBox.key || natBox.key,
      role: origBox.role,
      label: origBox.label || natBox.label,
      zLayer: origBox.zLayer,
      matchBy,
      original: origBox.rect,
      native: natBox.rect,
      metrics,
      status,
    };
  });

  const missingCritical = missingOnNative.filter(box => isLandmarkKey(box.key));
  const hasViolationFail = nativeAudit.violations.length > 0;
  let status = 'PASS';
  if (failCount > 0 || missingCritical.length > 0 || hasViolationFail) {
    status = 'FAIL';
  } else if (warnCount > 0 || missingOnNative.length > 0) {
    status = 'WARN';
  }

  return {
    status,
    case: original.case || native.case,
    viewportOriginal: original.viewport,
    viewportNative: native.viewport,
    tolerances: { baseTol, warnTol },
    summary: {
      matchedCount: pairs.length,
      missingCount: missingOnNative.length,
      missingCriticalCount: missingCritical.length,
      extraCount: extraOnNative.length,
      passCount,
      warnCount,
      failCount,
      meanIoU: pairs.length ? iouSum / pairs.length : 1,
      minIoU,
      maxEdgeDelta,
      nativeViolations: nativeAudit.violations.length,
      originalViolations: originalAudit.violations.length,
    },
    pairs,
    missingOnNative,
    extraOnNative,
    nativeAudit,
    originalAudit,
  };
}

function escapeHtml(text) {
  return String(text ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function fmtNum(n) {
  return Number.isFinite(n) ? Number(n.toFixed(1)) : '0';
}

function fmtRect(r) {
  return `${fmtNum(r.x)}, ${fmtNum(r.y)} (${fmtNum(r.width)}x${fmtNum(r.height)})`;
}

function renderAuditSection(audit) {
  const vw = audit.viewport.width;
  const vh = audit.viewport.height;
  const shapes = [];
  for (const box of audit.snapshot.boxes) {
    if (!box.visible || box.role === 'flex-item') continue;
    const r = box.rect;
    const stroke = box.zLayer === 'popup' ? '#7c3aed' : box.zLayer === 'dialog' ? '#db2777' : '#2563eb';
    const dash = box.key.startsWith('region:') ? ' stroke-dasharray="4 3"' : '';
    shapes.push(
      `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" fill="rgba(37,99,235,0.04)" stroke="${stroke}" stroke-width="1"${dash}><title>${escapeHtml(`${box.key || box.role} ${box.label} ${fmtRect(r)}`)}</title></rect>`,
    );
  }
  for (const v of audit.violations) {
    if (!v.rect) continue;
    const r = v.rect;
    shapes.push(
      `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" fill="rgba(220,38,38,0.28)" stroke="#dc2626" stroke-width="2"><title>${escapeHtml(v.message)}</title></rect>`,
    );
  }
  const violationRows = audit.violations.length
    ? `<ul>${audit.violations.map(v => `<li><strong>${escapeHtml(v.kind)}</strong>: ${escapeHtml(v.message)}</li>`).join('')}</ul>`
    : '<p class="ok">No structural layout violations detected.</p>';
  const rows = audit.snapshot.boxes.filter(b => b.visible).map(box => `<tr>
    <td><code>${escapeHtml(box.key || '-')}</code></td>
    <td>${escapeHtml(box.role)}</td>
    <td>${escapeHtml(box.zLayer)}</td>
    <td>${escapeHtml(box.label)}</td>
    <td>${fmtRect(box.rect)}</td>
    <td>${box.interactive ? 'yes' : 'no'}</td>
  </tr>`).join('');
  return `<section class="card">
    <h2>Audit: ${escapeHtml(audit.engine)} · Case ${escapeHtml(audit.case || 'unknown')} · <span class="badge ${audit.status.toLowerCase()}">${audit.status}</span></h2>
    <p>Viewport: ${vw}×${vh} @ ${audit.viewport.scale}x · Boxes: ${audit.visibleCount}/${audit.boxCount} · Violations: ${audit.violations.length}</p>
    ${violationRows}
    <svg viewBox="0 0 ${vw} ${vh}" class="wireframe">${shapes.join('')}</svg>
    <table><thead><tr><th>Key</th><th>Role</th><th>Layer</th><th>Label</th><th>Rect</th><th>Interactive</th></tr></thead><tbody>${rows}</tbody></table>
  </section>`;
}

function renderCompareSection(result) {
  const vw = Math.max(result.viewportOriginal.width, result.viewportNative.width);
  const vh = Math.max(result.viewportOriginal.height, result.viewportNative.height);
  const shapes = [];
  for (const pair of result.pairs) {
    const o = pair.original;
    const n = pair.native;
    const failed = pair.status === 'FAIL';
    const warn = pair.status === 'WARN';
    shapes.push(
      `<rect x="${fmtNum(o.x)}" y="${fmtNum(o.y)}" width="${fmtNum(o.width)}" height="${fmtNum(o.height)}" fill="none" stroke="#16a34a" stroke-width="1" stroke-dasharray="4 3"><title>Original: ${escapeHtml(pair.key || pair.label)} ${fmtRect(o)}</title></rect>`,
      `<rect x="${fmtNum(n.x)}" y="${fmtNum(n.y)}" width="${fmtNum(n.width)}" height="${fmtNum(n.height)}" fill="${failed ? 'rgba(220,38,38,0.12)' : 'none'}" stroke="${failed ? '#dc2626' : warn ? '#d97706' : '#2563eb'}" stroke-width="${failed ? 2 : 1}"><title>Native: ${escapeHtml(pair.key || pair.label)} ${fmtRect(n)} IoU=${pair.metrics.iou.toFixed(2)}</title></rect>`,
    );
    if (failed || warn) {
      const ocx = o.x + o.width / 2;
      const ocy = o.y + o.height / 2;
      const ncx = n.x + n.width / 2;
      const ncy = n.y + n.height / 2;
      shapes.push(
        `<line x1="${fmtNum(ocx)}" y1="${fmtNum(ocy)}" x2="${fmtNum(ncx)}" y2="${fmtNum(ncy)}" stroke="#dc2626" stroke-width="1.5"/>`,
      );
    }
  }
  for (const missing of result.missingOnNative) {
    const r = missing.rect;
    shapes.push(
      `<rect x="${fmtNum(r.x)}" y="${fmtNum(r.y)}" width="${fmtNum(r.width)}" height="${fmtNum(r.height)}" fill="rgba(217,119,6,0.2)" stroke="#d97706" stroke-width="1.5" stroke-dasharray="2 2"><title>Missing on native: ${escapeHtml(missing.key || missing.label)}</title></rect>`,
    );
  }
  for (const v of result.nativeAudit.violations) {
    if (!v.rect) continue;
    shapes.push(
      `<rect x="${fmtNum(v.rect.x)}" y="${fmtNum(v.rect.y)}" width="${fmtNum(v.rect.width)}" height="${fmtNum(v.rect.height)}" fill="rgba(220,38,38,0.28)" stroke="#dc2626" stroke-width="2"><title>${escapeHtml(v.message)}</title></rect>`,
    );
  }
  const s = result.summary;
  const pairRows = result.pairs.map(p => `<tr>
    <td><code>${escapeHtml(p.key || '-')}</code></td>
    <td>${escapeHtml(p.role)}</td>
    <td>${escapeHtml(p.label)}</td>
    <td>${fmtRect(p.original)}</td>
    <td>${fmtRect(p.native)}</td>
    <td>${fmtNum(p.metrics.dx)}, ${fmtNum(p.metrics.dy)}, ${fmtNum(p.metrics.dw)}, ${fmtNum(p.metrics.dh)}</td>
    <td>${(p.metrics.iou * 100).toFixed(1)}%</td>
    <td><span class="badge ${p.status.toLowerCase()}">${p.status}</span></td>
  </tr>`).join('');
  const missingHtml = result.missingOnNative.length
    ? `<p>Missing on native (${result.missingOnNative.length}): ${result.missingOnNative.map(m => `<code>${escapeHtml(m.key || m.label || m.role)}</code>`).join(', ')}</p>`
    : '';
  const violHtml = result.nativeAudit.violations.length
    ? `<ul>${result.nativeAudit.violations.map(v => `<li><strong>native ${escapeHtml(v.kind)}</strong>: ${escapeHtml(v.message)}</li>`).join('')}</ul>`
    : '';
  return `<section class="card">
    <h2>Case ${escapeHtml(result.case || 'unknown')} · <span class="badge ${result.status.toLowerCase()}">${result.status}</span></h2>
    <p>Matched: ${s.matchedCount} (PASS ${s.passCount} / WARN ${s.warnCount} / FAIL ${s.failCount}) · Missing: ${s.missingCount} · Extra: ${s.extraCount} · Mean IoU: ${(s.meanIoU * 100).toFixed(1)}% · Max Edge Delta: ${fmtNum(s.maxEdgeDelta)}px</p>
    <p class="legend"><span style="color:#16a34a">--- Original</span> · <span style="color:#2563eb">─── Native GPUI</span> · <span style="color:#dc2626">─── Shifted / Violation</span></p>
    ${missingHtml}${violHtml}
    <svg viewBox="0 0 ${vw} ${vh}" class="wireframe">${shapes.join('')}</svg>
    <table><thead><tr><th>Key</th><th>Role</th><th>Label</th><th>Original</th><th>Native</th><th>dx, dy, dw, dh</th><th>IoU</th><th>Status</th></tr></thead><tbody>${pairRows}</tbody></table>
  </section>`;
}

export function renderBboxReportHtml(items, options = {}) {
  const list = Array.isArray(items) ? items : [items];
  const title = options.title ?? 'Whole-Window Bounding Box Parity Report';
  const sections = list.map(item => (item.pairs ? renderCompareSection(item) : renderAuditSection(item))).join('\n');
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>${escapeHtml(title)}</title>
<style>
  body { font-family: system-ui, -apple-system, sans-serif; margin: 24px; color: #0f172a; background: #f8fafc; }
  h1 { margin: 0 0 16px; font-size: 22px; }
  .card { background: #fff; border: 1px solid #cbd5e1; border-radius: 10px; padding: 16px; margin-bottom: 20px; }
  .wireframe { width: 100%; max-width: 1120px; height: auto; border: 1px solid #94a3b8; background: #fff; display: block; margin: 12px 0; }
  .badge { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 12px; font-weight: 600; }
  .badge.pass { background: #dcfce7; color: #166534; }
  .badge.warn { background: #fef3c7; color: #92400e; }
  .badge.fail { background: #fee2e2; color: #991b1b; }
  .ok { color: #166534; }
  .legend { font-size: 13px; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; margin-top: 12px; }
  th, td { border: 1px solid #e2e8f0; padding: 6px 8px; text-align: left; }
  th { background: #f1f5f9; }
</style>
</head>
<body>
<h1>${escapeHtml(title)}</h1>
${sections}
</body>
</html>`;
}

function parseArgs(argv) {
  const positionals = [];
  let outDir = null;
  let strict = false;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--out') {
      outDir = argv[++i] ?? null;
    } else if (arg === '--strict') {
      strict = true;
    } else {
      positionals.push(arg);
    }
  }
  return { command: positionals[0], files: positionals.slice(1), outDir, strict };
}

function aggregateStatus(statuses) {
  if (statuses.includes('FAIL')) return 'FAIL';
  if (statuses.includes('WARN')) return 'WARN';
  return 'PASS';
}

export function compareBatchDirectory(dir, options = {}) {
  const absDir = resolve(dir);
  const files = readdirSync(absDir);
  const caseIds = new Set();
  for (const name of files) {
    const match = /^(?:original|native)-(.+)-bounds\.json$/.exec(name);
    if (match) caseIds.add(match[1]);
  }
  const sortedCases = [...caseIds].sort();
  const reportItems = [];
  const summaryCases = {};
  for (const caseId of sortedCases) {
    const origPath = join(absDir, `original-${caseId}-bounds.json`);
    const natPath = join(absDir, `native-${caseId}-bounds.json`);
    const hasOrig = files.includes(`original-${caseId}-bounds.json`);
    const hasNat = files.includes(`native-${caseId}-bounds.json`);
    if (hasOrig && hasNat) {
      const orig = JSON.parse(readFileSync(origPath, 'utf8'));
      const nat = JSON.parse(readFileSync(natPath, 'utf8'));
      const item = compareSnapshots(orig, nat, options);
      item.case = item.case || caseId;
      reportItems.push(item);
      summaryCases[caseId] = {
        mode: 'compare',
        status: item.status,
        summary: item.summary,
        topShifts: item.pairs
          .slice()
          .sort((a, b) => b.metrics.maxEdgeDelta - a.metrics.maxEdgeDelta)
          .slice(0, 8)
          .map(p => ({
            key: p.key,
            label: p.label,
            status: p.status,
            maxEdgeDelta: Number(p.metrics.maxEdgeDelta.toFixed(2)),
            dx: Number(p.metrics.dx.toFixed(2)),
            dy: Number(p.metrics.dy.toFixed(2)),
            dw: Number(p.metrics.dw.toFixed(2)),
            dh: Number(p.metrics.dh.toFixed(2)),
            iou: Number(p.metrics.iou.toFixed(3)),
          })),
        missingCritical: item.missingOnNative
          .filter(b => isLandmarkKey(b.key))
          .map(b => b.key),
        nativeViolations: item.nativeAudit.violations.map(v => ({
          kind: v.kind,
          key: v.key,
          otherKey: v.otherKey,
          message: v.message,
        })),
      };
    } else {
      const snap = JSON.parse(readFileSync(hasNat ? natPath : origPath, 'utf8'));
      const audit = auditSingleSnapshot(snap, options);
      audit.case = audit.case || caseId;
      reportItems.push(audit);
      summaryCases[caseId] = {
        mode: `audit-${audit.engine}`,
        status: audit.status,
        boxCount: audit.boxCount,
        visibleCount: audit.visibleCount,
        violations: audit.violations.map(v => ({
          kind: v.kind,
          key: v.key,
          otherKey: v.otherKey,
          message: v.message,
        })),
      };
    }
  }
  const status = sortedCases.length
    ? aggregateStatus(Object.values(summaryCases).map(c => c.status))
    : 'PASS';
  const batchSummary = { status, dir: absDir, cases: summaryCases };
  writeFileSync(join(absDir, 'bbox-summary.json'), JSON.stringify(batchSummary, null, 2));
  writeFileSync(join(absDir, 'bbox-report.html'), renderBboxReportHtml(reportItems));
  return batchSummary;
}

function runCli(argv) {
  const { command, files, outDir, strict } = parseArgs(argv);
  if (command !== 'compare' && command !== 'audit' && command !== 'batch') {
    console.error('Usage: node bbox-parity.mjs <compare <orig.json> <native.json> | audit <snapshot.json> | batch <dir>> [--out <dir>] [--strict]');
    return 2;
  }
  if (command === 'batch') {
    if (files.length < 1) {
      console.error('batch requires <dir>');
      return 2;
    }
    const batch = compareBatchDirectory(files[0]);
    console.log(JSON.stringify(batch, null, 2));
    if (batch.status === 'FAIL' || (strict && batch.status === 'WARN')) {
      return 1;
    }
    return 0;
  }
  let result;
  if (command === 'compare') {
    if (files.length < 2) {
      console.error('compare requires <orig.json> and <native.json>');
      return 2;
    }
    const orig = JSON.parse(readFileSync(resolve(files[0]), 'utf8'));
    const nat = JSON.parse(readFileSync(resolve(files[1]), 'utf8'));
    result = compareSnapshots(orig, nat);
  } else {
    if (files.length < 1) {
      console.error('audit requires <snapshot.json>');
      return 2;
    }
    const snap = JSON.parse(readFileSync(resolve(files[0]), 'utf8'));
    result = auditSingleSnapshot(snap);
  }
  if (outDir) {
    const absOut = resolve(outDir);
    mkdirSync(absOut, { recursive: true });
    writeFileSync(join(absOut, 'bbox-summary.json'), JSON.stringify(result, null, 2));
    writeFileSync(join(absOut, 'bbox-report.html'), renderBboxReportHtml(result));
  }
  const compact = command === 'compare'
    ? { status: result.status, case: result.case, summary: result.summary, outDir }
    : { status: result.status, engine: result.engine, case: result.case, boxCount: result.boxCount, visibleCount: result.visibleCount, violations: result.violations, outDir };
  console.log(JSON.stringify(compact, null, 2));
  if (result.status === 'FAIL' || (strict && result.status === 'WARN')) {
    return 1;
  }
  return 0;
}

const isDirectRun = process.argv[1] && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url));
if (isDirectRun) {
  process.exitCode = runCli(process.argv.slice(2));
}
