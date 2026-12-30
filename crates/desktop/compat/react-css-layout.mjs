// Generic, React/DOM-free CSS layout normalization and Taffy LayoutStyle IR builder.
// Mirrors `crates/css-layout` (`dshr-css-layout`) schema (`S-0004 CL-02 / CL-05`).

export const GRID_AUTO_FULL_WIDTH = Symbol('dshr.gridAutoFullWidth');

const TABLE_CONTAINER_TAGS = new Set(['table', 'thead', 'tbody', 'tfoot']);
const LIST_TAGS = new Set(['ul', 'ol', 'li']);
const BLOCK_STRETCH_TAGS = new Set(['div', 'section', 'ul', 'form', 'article', 'main', 'input']);

function splitTopLevel(value, separator) {
  const parts = [];
  let paren = 0;
  let bracket = 0;
  let start = 0;
  const n = value.length;
  for (let i = 0; i < n; i++) {
    const ch = value[i];
    if (ch === '\'' || ch === '"') {
      const quote = ch;
      i++;
      while (i < n) {
        if (value[i] === '\\') i += 2;
        else if (value[i] === quote) break;
        else i++;
      }
      continue;
    }
    if (ch === '(') paren++;
    else if (ch === ')') paren = Math.max(0, paren - 1);
    else if (ch === '[') bracket++;
    else if (ch === ']') bracket = Math.max(0, bracket - 1);
    else if (paren === 0 && bracket === 0 && (separator === ' ' ? /\s/.test(ch) : ch === separator)) {
      const part = value.slice(start, i).trim();
      if (part) parts.push(part);
      start = i + 1;
    }
  }
  const tail = value.slice(start).trim();
  if (tail) parts.push(tail);
  return parts;
}

/**
 * Parse a reduced CSS length or linear `calc(a% ± bpx)` expression into `dshr_css_layout::LengthSpec`.
 * Returns `undefined` when the value cannot be represented linearly.
 */
export function parseLinearLengthSpec(raw, fontSize = 14) {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw === 'number') return Number.isFinite(raw) ? { kind: 'px', value: raw } : undefined;
  const fs = Number.isFinite(fontSize) && fontSize > 0 ? fontSize : 14;
  const trimmed = String(raw).trim();
  if (!trimmed) return undefined;
  if (trimmed === 'auto') return { kind: 'auto' };
  if (trimmed === '0') return { kind: 'px', value: 0 };
  const pct = /^(-?[\d.]+)%$/.exec(trimmed);
  if (pct) return { kind: 'percent', value: Number.parseFloat(pct[1]) / 100 };
  const px = /^(-?[\d.]+)px$/i.exec(trimmed);
  if (px) return { kind: 'px', value: Number.parseFloat(px[1]) };
  const rem = /^(-?[\d.]+)rem$/i.exec(trimmed);
  if (rem) return { kind: 'px', value: Number.parseFloat(rem[1]) * 16 };
  const em = /^(-?[\d.]+)em$/i.exec(trimmed);
  if (em) return { kind: 'px', value: Number.parseFloat(em[1]) * fs };
  const ch = /^(-?[\d.]+)ch$/i.exec(trimmed);
  if (ch) return { kind: 'px', value: Number.parseFloat(ch[1]) * fs * 0.6 };
  const lh = /^(-?[\d.]+)lh$/i.exec(trimmed);
  if (lh) return { kind: 'px', value: Number.parseFloat(lh[1]) * fs * 1.4 };
  if (/^calc\(/i.test(trimmed) && trimmed.endsWith(')')) {
    const expr = trimmed.slice(5, -1).trim();
    const reduced = evalLinearCalc(expr, fs);
    if (!reduced) return undefined;
    const { percent, px: pxVal } = reduced;
    if (Math.abs(percent) < 1e-6) return { kind: 'px', value: pxVal };
    if (Math.abs(pxVal) < 1e-6) return { kind: 'percent', value: percent };
    return { kind: 'calc', percent, px: pxVal };
  }
  return undefined;
}

function evalLinearCalc(src, fontSize = 14) {
  const fs = Number.isFinite(fontSize) && fontSize > 0 ? fontSize : 14;
  let pos = 0;
  const skipWs = () => { while (pos < src.length && /\s/.test(src[pos])) pos++; };
  const add = (a, b, sign) => {
    if (a.num && b.num) return { p: 0, x: a.x + sign * b.x, num: true };
    if (a.num && a.x === 0) return { p: sign * b.p, x: sign * b.x, num: false };
    if (b.num && b.x === 0) return { p: a.p, x: a.x, num: false };
    if (a.num !== b.num) return null;
    return { p: a.p + sign * b.p, x: a.x + sign * b.x, num: false };
  };
  const mul = (a, b) => {
    if (a.num && b.num) return { p: 0, x: a.x * b.x, num: true };
    if (a.num) return { p: b.p * a.x, x: b.x * a.x, num: false };
    if (b.num) return { p: a.p * b.x, x: a.x * b.x, num: false };
    return null;
  };
  const div = (a, b) => {
    if (!b.num || b.x === 0 || !Number.isFinite(b.x)) return null;
    return { p: a.p / b.x, x: a.x / b.x, num: a.num };
  };
  function parseExpr() {
    let left = parseTerm();
    if (!left) return null;
    while (true) {
      skipWs();
      if (src[pos] === '+' || src[pos] === '-') {
        const sign = src[pos++] === '+' ? 1 : -1;
        const right = parseTerm();
        if (!right) return null;
        left = add(left, right, sign);
        if (!left) return null;
      } else break;
    }
    return left;
  }
  function parseTerm() {
    let left = parseFactor();
    if (!left) return null;
    while (true) {
      skipWs();
      if (src[pos] === '*') {
        pos++;
        const right = parseFactor();
        if (!right) return null;
        left = mul(left, right);
        if (!left) return null;
      } else if (src[pos] === '/') {
        pos++;
        const right = parseFactor();
        if (!right) return null;
        left = div(left, right);
        if (!left) return null;
      } else break;
    }
    return left;
  }
  function parseFactor() {
    skipWs();
    if (src[pos] === '+') { pos++; return parseFactor(); }
    if (src[pos] === '-' && /[\d.(c]/i.test(src[pos + 1] ?? '')) {
      pos++;
      const inner = parseFactor();
      return inner ? { p: -inner.p, x: -inner.x, num: inner.num } : null;
    }
    if (src[pos] === '(') {
      pos++;
      const inner = parseExpr();
      skipWs();
      if (!inner || src[pos] !== ')') return null;
      pos++;
      return inner;
    }
    if (/^calc\(/i.test(src.slice(pos))) {
      pos += 5;
      const inner = parseExpr();
      skipWs();
      if (!inner || src[pos] !== ')') return null;
      pos++;
      return inner;
    }
    const m = /^(\d+(?:\.\d+)?)(%|px|rem|em|ch|lh)?/i.exec(src.slice(pos));
    if (!m) return null;
    pos += m[0].length;
    const val = Number.parseFloat(m[1]);
    if (!Number.isFinite(val)) return null;
    const unit = (m[2] ?? '').toLowerCase();
    if (unit === '%') return { p: val / 100, x: 0, num: false };
    if (unit === 'px') return { p: 0, x: val, num: false };
    if (unit === 'rem') return { p: 0, x: val * 16, num: false };
    if (unit === 'em') return { p: 0, x: val * fs, num: false };
    if (unit === 'ch') return { p: 0, x: val * fs * 0.6, num: false };
    if (unit === 'lh') return { p: 0, x: val * fs * 1.4, num: false };
    return { p: 0, x: val, num: true };
  }
  const result = parseExpr();
  skipWs();
  if (!result || pos !== src.length || !Number.isFinite(result.p) || !Number.isFinite(result.x)) {
    return null;
  }
  if (result.num && result.x !== 0) return null;
  return { percent: result.p, px: result.x };
}

/**
 * Normalize UA default layout semantics for HTML structural tags (`ul`/`ol`/`li`, `table`/`tr`/`th`/`td`/`colgroup`).
 */
export function normalizeNodeLayout(tag, merged) {
  if (!merged) return merged;
  if (LIST_TAGS.has(tag)) {
    merged.flexDirection ??= 'column';
    if (merged.width === undefined && merged.widthFraction === undefined && merged.fullWidth === undefined) {
      merged.fullWidth = true;
    }
    merged.minWidth ??= 0;
  } else if (tag === 'colgroup' || tag === 'col') {
    merged.hidden ??= true;
  } else if (TABLE_CONTAINER_TAGS.has(tag)) {
    merged.flexDirection ??= 'column';
    if (merged.width === undefined && merged.widthFraction === undefined && merged.fullWidth === undefined) {
      merged.fullWidth = true;
    }
    merged.minWidth ??= 0;
  } else if (tag === 'tr') {
    merged.flexDirection ??= 'row';
    if (merged.width === undefined && merged.widthFraction === undefined && merged.fullWidth === undefined) {
      merged.fullWidth = true;
    }
    merged.flexNone ??= true;
  } else if (tag === 'th' || tag === 'td') {
    merged.minWidth ??= 0;
  } else if (tag === 'form') {
    if (merged.width === undefined && merged.widthFraction === undefined && merged.fullWidth === undefined && !merged.flexGrow) {
      merged.fullWidth = true;
    }
    merged.minWidth ??= 0;
  }
  return merged;
}

function mapEdgesToSpec(style, shorthandKey, topKey, rightKey, bottomKey, leftKey, autoLeftKey, autoRightKey) {
  const arr = style[shorthandKey];
  let top = arr?.[0];
  let right = arr?.[1] ?? top;
  let bottom = arr?.[2] ?? top;
  let left = arr?.[3] ?? right;
  if (style[topKey] !== undefined) top = style[topKey];
  if (style[rightKey] !== undefined) right = style[rightKey];
  if (style[bottomKey] !== undefined) bottom = style[bottomKey];
  if (style[leftKey] !== undefined) left = style[leftKey];
  const conv = (v, isAuto) => isAuto ? { kind: 'auto' } : ({ kind: 'px', value: Number.isFinite(v) ? v : 0 });
  const leftAuto = autoLeftKey && style[autoLeftKey];
  const rightAuto = autoRightKey && style[autoRightKey];
  if (top === undefined && right === undefined && bottom === undefined && left === undefined && !leftAuto && !rightAuto) {
    return undefined;
  }
  return {
    top: conv(top, false),
    right: conv(right, rightAuto),
    bottom: conv(bottom, false),
    left: conv(left, leftAuto),
  };
}

function mapAlign(value) {
  if (!value) return undefined;
  if (['start', 'flex-start', 'end', 'flex-end', 'center', 'baseline', 'stretch'].includes(value)) return value;
  return undefined;
}

function mapJustify(value) {
  if (!value) return undefined;
  if (['start', 'flex-start', 'end', 'flex-end', 'center', 'stretch', 'space-between', 'space-around', 'space-evenly'].includes(value)) {
    return value;
  }
  return undefined;
}

function isCalcLength(value) {
  return value && typeof value === 'object' && value.kind === 'calc';
}

function styleLengthToSpec(style, pxKey, fracKey, calcKey) {
  if (style[calcKey] && isCalcLength(style[calcKey])) return style[calcKey];
  if (Number.isFinite(style[pxKey])) return { kind: 'px', value: style[pxKey] };
  if (Number.isFinite(style[fracKey])) return { kind: 'percent', value: style[fracKey] };
  return undefined;
}

/**
 * Determine whether a node requires the standalone Rust `dshr-css-layout` solver
 * rather than the zero-overhead GPUI `Div` flex fast path.
 */
export function needsCssLayoutSolver(style, children = []) {
  if (!style) return false;
  if (style.gridTemplateRows || style.gridTemplateAreas || style.gridTemplateColumnsRaw || style.gridAutoColumns || style.gridAutoRows) return true;
  if (style.boxSizing === 'content-box') return true;
  if (style.widthCalc || style.heightCalc || style.minWidthCalc || style.maxWidthCalc || style.minHeightCalc || style.maxHeightCalc) {
    return true;
  }
  if (style.displayMode === 'grid' && children.some(c => c.style?.gridColumn || c.style?.gridRow || c.style?.gridArea)) {
    return true;
  }
  if (children.some(c => c.style?.widthCalc || c.style?.heightCalc || c.style?.minWidthCalc || c.style?.maxWidthCalc)) {
    return true;
  }
  return false;
}

/**
 * Build a `dshr_css_layout::CssLayoutStyle` object from a resolved compat style.
 */
export function buildCssLayoutSpec(style, tag, { isLeaf = false } = {}) {
  if (!style) return undefined;
  const spec = {};
  if (tag) spec.tag = tag;
  if (isLeaf) spec.isLeaf = true;

  if (style.hidden) spec.display = 'none';
  else if (style.contents) spec.display = 'contents';
  else if (style.gridTemplateColumnsRaw || style.gridTemplateRows || style.gridTemplateAreas || style.displayMode === 'grid' || style.gridColumns) {
    spec.display = 'grid';
  } else if (style.displayMode === 'block') {
    spec.display = 'block';
  } else if (style.flexDirection) {
    spec.display = 'flex';
  }

  if (style.boxSizing === 'content-box' || style.boxSizing === 'border-box') {
    spec.boxSizing = style.boxSizing;
  }
  if (style.position === 'absolute' || style.position === 'relative') {
    spec.position = style.position;
  }
  if (style.scroll) spec.overflowY = 'scroll';
  else if (style.clip) spec.overflowY = 'hidden';
  if (style.horizontalScroll) spec.overflowX = 'scroll';
  else if (style.clip) spec.overflowX = 'hidden';

  if (style.flexDirection) spec.flexDirection = style.flexDirection;
  if (style.flexWrap === 'wrap' || style.flexWrap === 'nowrap' || style.flexWrap === 'wrap-reverse') {
    spec.flexWrap = style.flexWrap;
  }
  const alignItems = mapAlign(style.alignItems);
  if (alignItems) spec.alignItems = alignItems;
  const alignSelf = mapAlign(style.alignSelf);
  if (alignSelf) spec.alignSelf = alignSelf;
  const justifyContent = mapJustify(style.justifyContent);
  if (justifyContent) spec.justifyContent = justifyContent;
  const justifyItems = mapAlign(style.justifyItems);
  if (justifyItems) spec.justifyItems = justifyItems;
  const justifySelf = mapAlign(style.justifySelf);
  if (justifySelf) spec.justifySelf = justifySelf;
  const alignContent = mapJustify(style.alignContent);
  if (alignContent) spec.alignContent = alignContent;

  if (style.flexGrow === true) spec.flexGrow = 1;
  else if (typeof style.flexGrow === 'number' && Number.isFinite(style.flexGrow)) spec.flexGrow = style.flexGrow;
  if (Number.isFinite(style.flexShrink)) spec.flexShrink = style.flexShrink;
  else if (style.flexNone) spec.flexShrink = 0;
  if (Number.isInteger(style.order) && style.order !== 0) spec.order = style.order;
  if (Number.isFinite(style.aspectRatio) && style.aspectRatio > 0) spec.aspectRatio = style.aspectRatio;
  if (Number.isFinite(style.fontSize) && style.fontSize > 0) spec.fontSize = style.fontSize;

  const width = styleLengthToSpec(style, 'width', 'widthFraction', 'widthCalc')
    ?? (style.fullWidth ? { kind: 'percent', value: 1 } : undefined);
  if (width) spec.width = width;
  const height = styleLengthToSpec(style, 'height', 'heightFraction', 'heightCalc');
  if (height) spec.height = height;
  const minWidth = styleLengthToSpec(style, 'minWidth', 'minWidthFraction', 'minWidthCalc');
  if (minWidth) spec.minWidth = minWidth;
  const maxWidth = styleLengthToSpec(style, 'maxWidth', 'maxWidthFraction', 'maxWidthCalc');
  if (maxWidth) spec.maxWidth = maxWidth;
  const minHeight = styleLengthToSpec(style, 'minHeight', 'minHeightFraction', 'minHeightCalc');
  if (minHeight) spec.minHeight = minHeight;
  const maxHeight = styleLengthToSpec(style, 'maxHeight', 'maxHeightFraction', 'maxHeightCalc');
  if (maxHeight) spec.maxHeight = maxHeight;

  const margin = mapEdgesToSpec(style, 'margin', 'marginTop', 'marginRight', 'marginBottom', 'marginLeft', 'marginLeftAuto', 'marginRightAuto');
  if (margin) spec.margin = margin;
  const padding = mapEdgesToSpec(style, 'padding', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft');
  if (padding) spec.padding = padding;
  if (Number.isFinite(style.borderWidth) || Number.isFinite(style.topBorderWidth) || Number.isFinite(style.rightBorderWidth) ||
      Number.isFinite(style.bottomBorderWidth) || Number.isFinite(style.leftBorderWidth)) {
    const base = Number.isFinite(style.borderWidth) ? style.borderWidth : 0;
    spec.border = {
      top: style.topBorderWidth ?? base,
      right: style.rightBorderWidth ?? base,
      bottom: style.bottomBorderWidth ?? base,
      left: style.leftBorderWidth ?? base,
    };
  }
  if (style.fill) {
    spec.inset = {
      top: { kind: 'px', value: 0 },
      right: { kind: 'px', value: 0 },
      bottom: { kind: 'px', value: 0 },
      left: { kind: 'px', value: 0 },
    };
  } else if (style.top !== undefined || style.right !== undefined || style.bottom !== undefined || style.left !== undefined) {
    spec.inset = {
      top: Number.isFinite(style.top) ? { kind: 'px', value: style.top } : { kind: 'auto' },
      right: Number.isFinite(style.right) ? { kind: 'px', value: style.right } : { kind: 'auto' },
      bottom: Number.isFinite(style.bottom) ? { kind: 'px', value: style.bottom } : { kind: 'auto' },
      left: Number.isFinite(style.left) ? { kind: 'px', value: style.left } : { kind: 'auto' },
    };
  }

  if (Number.isFinite(style.rowGap ?? style.gap)) spec.gapRow = { kind: 'px', value: style.rowGap ?? style.gap };
  if (Number.isFinite(style.columnGap ?? style.gap)) spec.gapColumn = { kind: 'px', value: style.columnGap ?? style.gap };

  if (style.gridTemplateColumnsRaw) spec.gridTemplateColumns = style.gridTemplateColumnsRaw;
  else if (Number.isInteger(style.gridColumns) && style.gridColumns > 0) {
    spec.gridTemplateColumns = `repeat(${style.gridColumns}, 1fr)`;
  }
  if (style.gridTemplateRows) spec.gridTemplateRows = style.gridTemplateRows;
  if (style.gridTemplateAreas) spec.gridTemplateAreas = style.gridTemplateAreas;
  if (style.gridAutoColumns) spec.gridAutoColumns = style.gridAutoColumns;
  if (style.gridAutoRows) spec.gridAutoRows = style.gridAutoRows;
  if (style.gridAutoFlow) spec.gridAutoFlow = style.gridAutoFlow;
  if (style.gridColumn) spec.gridColumn = String(style.gridColumn);
  if (style.gridRow) spec.gridRow = String(style.gridRow);
  if (style.gridArea) spec.gridArea = String(style.gridArea);
  return spec;
}

/**
 * Parse CSS `grid-template` shorthand into `{ gridTemplateAreas, gridTemplateRows, gridTemplateColumnsRaw }`.
 * Handles both named-area templates (with optional row sizes and tight quoting) and `<rows> / <columns>` track lists.
 */
export function parseGridTemplateShorthand(raw) {
  if (!raw || typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  if (!trimmed || trimmed === 'none') return undefined;
  const slashParts = splitTopLevel(trimmed, '/');
  if (slashParts.length !== 2) return undefined;
  const [rowsPart, colsPart] = slashParts.map(p => p.trim());
  if (!colsPart) return undefined;
  if (!rowsPart.includes('"') && !rowsPart.includes('\'')) {
    return {
      gridTemplateRows: rowsPart || undefined,
      gridTemplateColumnsRaw: colsPart,
    };
  }
  const areas = [];
  const rowTracks = [];
  let i = 0;
  const n = rowsPart.length;
  while (i < n) {
    while (i < n && /\s/.test(rowsPart[i])) i++;
    if (i >= n) break;
    // Skip optional [line-name] bracket block
    if (rowsPart[i] === '[') {
      const end = rowsPart.indexOf(']', i + 1);
      if (end < 0) return undefined;
      i = end + 1;
      continue;
    }
    const ch = rowsPart[i];
    if (ch === '"' || ch === '\'') {
      const quote = ch;
      let j = i + 1;
      while (j < n && rowsPart[j] !== quote) {
        if (rowsPart[j] === '\\') j += 2;
        else j++;
      }
      if (j >= n) return undefined;
      areas.push(rowsPart.slice(i, j + 1));
      i = j + 1;
      while (i < n && /\s/.test(rowsPart[i])) i++;
      if (i < n && rowsPart[i] === '[') {
        const end = rowsPart.indexOf(']', i + 1);
        if (end < 0) return undefined;
        i = end + 1;
        while (i < n && /\s/.test(rowsPart[i])) i++;
      }
      // Optional row track size immediately after quoted row string
      if (i < n && rowsPart[i] !== '"' && rowsPart[i] !== '\'' && rowsPart[i] !== '[') {
        const start = i;
        let paren = 0;
        while (i < n) {
          const c = rowsPart[i];
          if (c === '(') paren++;
          else if (c === ')') paren = Math.max(0, paren - 1);
          else if (paren === 0 && (/\s/.test(c) || c === '"' || c === '\'' || c === '[')) break;
          i++;
        }
        const track = rowsPart.slice(start, i).trim();
        rowTracks.push(track || 'auto');
      } else {
        rowTracks.push('auto');
      }
    } else {
      return undefined;
    }
  }
  if (!areas.length) return undefined;
  return {
    gridTemplateAreas: areas.join(' '),
    gridTemplateRows: rowTracks.length ? rowTracks.join(' ') : undefined,
    gridTemplateColumnsRaw: colsPart,
  };
}

/**
 * Factory encapsulating tree-level layout normalization extracted from `react-css.mjs`.
 */
export function createLayoutNormalizer({
  css,
  cascade,
  gridTrackClasses,
  matchRulesWithVars,
  resolveColors,
}) {
  // DSH-CSS[scroll-columns] Give anchored fixed-width scroll containers column widths and remaining space.
  function constrainColumns(style, children, mutated) {
    const row = style.flexDirection === 'row';
    if (!row && style.alignItems && style.alignItems !== 'stretch') return;
    for (const child of children) {
      const box = child.style;
      if (!box?.flexDirection || box.width != null || box.widthFraction != null ||
          box.position === 'absolute' || box.alignSelf && box.alignSelf !== 'stretch') continue;
      if (row) {
        if (box.minWidth !== 0 || box.flexDirection !== 'column' || box.flexNone ||
            !children.every(item => item === child || item.style?.flexNone)) continue;
        child.style = { ...box, flexGrow: true };
        mutated?.push(child);
      } else {
        child.style = { ...box, fullWidth: true };
        mutated?.push(child);
      }
      constrainColumns(child.style, child.children, mutated);
    }
  }

  function mixedGridTracks(cssClasses) {
    if (!cssClasses?.some(name => gridTrackClasses.has(name))) return undefined;
    const layers = cssClasses.flatMap(name => cascade.get(name) ?? [])
      .filter(entry => !entry.enabled || entry.enabled())
      .sort((a, b) => a.specificity - b.specificity || a.order - b.order);
    let raw;
    let rows;
    for (const entry of layers) {
      if (entry.layer['grid-template-columns']) raw = entry.layer['grid-template-columns'];
      if (entry.layer['grid-template-rows']) rows = entry.layer['grid-template-rows'];
    }
    if (rows || !raw || /^repeat\(/.test(raw)) return undefined;
    const tracks = splitTopLevel(raw, ' ');
    if (tracks.length < 2 || tracks.every(track => /^(?:minmax\([^()]+\)|1fr)$/.test(track)) ||
        !tracks.some(track => /fr\)?$/.test(track)) ||
        !tracks.every(track => track === 'auto' || /fr\)?$/.test(track))) return undefined;
    return tracks;
  }

  function hasHorizontalMargin(style) {
    if (!style) return false;
    if (style.marginLeft || style.marginRight || style.marginInline) return true;
    const m = style.margin;
    if (Array.isArray(m)) {
      if (m.length === 1) return Boolean(m[0]);
      if (m.length === 2 || m.length === 3) return Boolean(m[1]);
      if (m.length >= 4) return Boolean(m[1] || m[3]);
    }
    return false;
  }

  function applyChildren(cssClasses, children, classesFor, ancestors = [], parentStyle, variables, mutated, options) {
    if (parentStyle?.scroll && parentStyle.positionAnchor && parentStyle.width != null) {
      constrainColumns(parentStyle, children, mutated);
    }
    const preMatched = Boolean(options?.preMatched);
    if (!preMatched && matchRulesWithVars) {
      // Standalone callers (e.g. unit tests) rely on the unified structured matcher
      // rather than duplicate regex-indexed post-hoc selector tables.
      const parentChain = ancestors.length
        ? ancestors.map(a => (typeof a === 'string' ? { classes: [a] } : a))
        : (cssClasses?.length ? [{ classes: cssClasses }] : []);
      const siblings = children.map(item => ({
        tag: item.tag,
        classes: classesFor(item.id) ?? [],
        attrs: item.attrs,
      }));
      for (let index = 0; index < children.length; index++) {
        const child = children[index];
        const rawMatched = matchRulesWithVars(
          siblings[index],
          parentChain,
          siblings,
          index,
          children.length,
          variables,
        ).style;
        const matched = rawMatched && resolveColors ? resolveColors(rawMatched) : rawMatched;
        if (matched && Object.keys(matched).length) {
          const next = { ...child.style, ...matched };
          if (matched.flexGrow && !matched.flexNone) delete next.flexNone;
          if (matched.maxWidth === undefined && 'maxWidth' in matched) {
            delete next.maxWidth;
            delete next.maxWidthFraction;
          }
          if (matched.borderWidth === 0 && matched.borderColor === undefined) {
            next.borderWidth = 0;
            delete next.borderColor;
          }
          child.style = next;
          mutated?.push(child);
        }
      }
    }
    if (parentStyle?.gridTrackSizes?.length && children.some(c => c.style?.gridColumnIndex != null)) {
      const tracks = parentStyle.gridTrackSizes;
      const frTotal = tracks.reduce((sum, track) => {
        const match = /([\d.]+)fr\)?$/.exec(track);
        return sum + (match ? Number(match[1]) : 0);
      }, 0);
      children.sort((a, b) => (a.style?.gridColumnIndex ?? 999) - (b.style?.gridColumnIndex ?? 999));
      for (const child of children) {
        if (child.style?.hidden || child.portal || child.style?.position === 'absolute') continue;
        const colIdx = (child.style?.gridColumnIndex ?? 1) - 1;
        const track = tracks[Math.min(Math.max(0, colIdx), tracks.length - 1)] ?? 'minmax(0, 1fr)';
        const fr = /([\d.]+)fr\)?$/.exec(track);
        const px = /^([\d.]+)px$/.exec(track);
        if (px) {
          child.style = { ...child.style, flexNone: true, width: Number(px[1]) };
        } else if (fr && frTotal > 0 && tracks.length > 1) {
          child.style = { ...child.style, flexGrow: true, minWidth: 0, widthFraction: Number(fr[1]) / frTotal };
        } else if (fr) {
          child.style = { ...child.style, flexGrow: true, minWidth: 0 };
        }
        delete child.style.gridColumnIndex;
      }
      parentStyle.flexDirection = 'row';
      delete parentStyle.gridTrackSizes;
    }
    const rowTracks = parentStyle?.flexDirection === 'row' && !parentStyle.gridColumns
      ? mixedGridTracks(cssClasses) : undefined;
    const stretchScrollColumn = parentStyle?.scroll && parentStyle.fullWidth &&
      parentStyle.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch');
    const stretchColumn = parentStyle?.gridColumns ||
      (parentStyle?.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch'));
    const flowCount = children.filter(item => !item.portal && item.style?.position !== 'absolute').length;

    // Resolve relationships after reconciliation, including children returned
    // by a separate React component. Do not mutate their cached base style.
    const isRowFlex = parentStyle?.flexDirection === 'row' && !parentStyle.gridColumns;
    const isRawGrid = parentStyle?.displayMode === 'grid' && Boolean(parentStyle?.gridTemplateColumnsRaw);
    for (let index = 0; index < children.length; index++) {
      const child = children[index];
      if (isRowFlex && !child.portal && child.style?.position !== 'absolute' &&
          child.style?.[GRID_AUTO_FULL_WIDTH] && !child.style.flexGrow) {
        const nextStyle = { ...child.style };
        delete nextStyle.fullWidth;
        delete nextStyle[GRID_AUTO_FULL_WIDTH];
        if (nextStyle.cssLayout?.width?.kind === 'percent' && nextStyle.cssLayout.width.value === 1) {
          const nextLayout = { ...nextStyle.cssLayout };
          delete nextLayout.width;
          nextStyle.cssLayout = nextLayout;
        }
        child.style = nextStyle;
        mutated?.push(child);
      }
      const childHasHMargin = hasHorizontalMargin(child.style);
      if (stretchScrollColumn && !childHasHMargin && BLOCK_STRETCH_TAGS.has(child.tag) &&
          !child.portal && child.style?.width == null && child.style?.widthFraction == null &&
          !child.style?.flexNone && child.style?.position !== 'absolute' &&
          (!child.style?.alignSelf || child.style.alignSelf === 'stretch')) {
        child.style = { fullWidth: true, ...child.style };
      }
      if (parentStyle?.scroll && parentStyle.flexDirection === 'column' && !child.portal &&
          child.style?.position !== 'absolute' && !child.style?.flexGrow && !child.style?.flexNone &&
          child.style?.heightFraction == null) {
        child.style = { minWidth: 0, ...child.style, flexNone: true };
      }
      if (stretchColumn && child.tag === 'li' && !child.style?.flexDirection &&
          child.style?.width == null && child.style?.widthFraction == null && child.style?.position !== 'absolute') {
        child.style = { flexDirection: 'column', fullWidth: true, minWidth: 0, ...child.style };
      }
      const blockFullWidth = !parentStyle?.flexDirection && parentStyle?.fullWidth === true;
      if (!isRawGrid && parentStyle?.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch') &&
          (child.tag === 'div' || child.tag === 'input') && !child.style?.flexDirection && !child.style?.contents && !child.style?.hidden &&
          !child.portal && child.style?.width == null && child.style?.widthFraction == null &&
          child.style?.position !== 'absolute' && (!child.style?.alignSelf || child.style.alignSelf === 'stretch')) {
        if (!child.style?.fullWidth && !childHasHMargin) {
          child.style = { fullWidth: true, ...child.style };
        }
        for (const grand of child.children ?? []) {
          if (grand.tag === 'div' && (grand.style?.flexDirection === 'row' || grand.style?.flexDirection === 'column') &&
              !grand.portal && grand.style?.width == null && grand.style?.widthFraction == null &&
              grand.style?.position !== 'absolute' && (!grand.style?.alignSelf || grand.style.alignSelf === 'stretch') &&
              !grand.style?.fullWidth && !hasHorizontalMargin(grand.style)) {
            grand.style = { fullWidth: true, ...grand.style };
            mutated?.push(grand);
          }
        }
      }
      if (!isRawGrid &&
          ((parentStyle?.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch') && ['div', 'span', 'button'].includes(child.tag)) ||
          (blockFullWidth && child.tag === 'div')) &&
          !childHasHMargin &&
          (child.style?.flexDirection === 'row' || child.style?.flexDirection === 'column') &&
          !child.portal && child.style?.width == null && child.style?.widthFraction == null &&
          (!child.style?.flexNone || (parentStyle?.flexDirection === 'column' && child.tag === 'div')) && child.style?.position !== 'absolute' &&
          (!child.style?.alignSelf || child.style.alignSelf === 'stretch')) {
        child.style = { fullWidth: true, ...child.style };
      }
      if (parentStyle?.flexDirection === 'row' && !parentStyle.gridColumns &&
          !child.style?.flexNone && child.style?.width == null && child.style?.widthFraction == null &&
          !child.style?.position &&
          ((children.length >= 2 && ((child.text != null && !child.tag) || ['h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p'].includes(child.tag))) ||
            (child.tag === 'div' && parentStyle.flexWrap === 'wrap')) &&
          children.every(item => item === child || item.style?.flexNone || item.style?.width != null)) {
        child.style = {
          ...(children.length === 1 ? { fullWidth: true } : {}),
          flexGrow: true,
          minWidth: 0,
          ...child.style,
        };
      }
      if (rowTracks && child.style?.position !== 'absolute') {
        const track = rowTracks[Math.min(index, rowTracks.length - 1)];
        if (track === 'auto') child.style = { flexNone: true, ...child.style };
        else if (/fr\)?$/.test(track)) child.style = { flexGrow: true, minWidth: 0, ...child.style };
        else if (/^[\d.]+px$/.test(track)) child.style = { flexNone: true, width: Number.parseFloat(track), ...child.style };
      }
      if (child.style?.flexBasisFraction != null) {
        const axis = parentStyle?.flexDirection === 'column' ? 'heightFraction' : 'widthFraction';
        child.style = { ...child.style, [axis]: child.style.flexBasisFraction };
      }
      if (child.style?.flexBasisPx != null) {
        const axis = parentStyle?.flexDirection === 'column' ? 'height' : 'width';
        const next = { ...child.style, [axis]: child.style.flexBasisPx };
        delete next.flexBasisPx;
        child.style = next;
      }
      if (parentStyle?.flexDirection === 'row' && parentStyle.justifyContent === 'space-between' &&
          children.length === 2 && children[1 - index].style?.flexNone &&
          child.tag === 'div' && !child.style?.flexDirection && !child.style?.flexNone &&
          child.style?.width == null && child.style?.widthFraction == null && !child.style?.position &&
          child.children?.length && child.children.every(block => block.tag === 'div' &&
            block.children?.length && block.children.every(part => part.text != null))) {
        child.style = { flexDirection: 'column', flexGrow: true, minWidth: 0, ...child.style };
      }
      // DSH-CSS[wrap-span] Under flex-wrap, un-grown single-text span/button wraps as a whole.
      if (parentStyle?.flexWrap === 'wrap' && ['span', 'button'].includes(child.tag) &&
          !child.style?.flexGrow && child.style?.width == null &&
          child.children?.length === 1 && child.children[0].text != null) {
        child.style = { noWrap: true, flexNone: true, ...child.style };
      }
      // DSH-CSS[column-span] In a stretched column, simple inline text spans take full width.
      if (parentStyle?.flexDirection === 'column' && (!parentStyle.alignItems || parentStyle.alignItems === 'stretch')
          && child.tag === 'span' && !child.style?.flexDirection && child.style?.width == null
          && child.children?.some(part => part.text != null)
          && child.children.every(part => part.text != null || ['span', 'time'].includes(part.tag))) {
        child.style = { fullWidth: true, flattenText: true, ...child.style };
      }
      // Generic negative horizontal margin bleed compensation (e.g. `margin-inline: calc(-1 * var(--inset))`).
      if ((child.style?.marginLeft < 0 || child.style?.marginRight < 0) && parentStyle) {
        const hasParentHPad = (parentStyle.padding?.[1] > 0) || (parentStyle.paddingLeft > 0) ||
          (parentStyle.paddingInline > 0);
        if (child.style.flexGrow && child.style.scroll && flowCount === 1) {
          if (parentStyle.padding) {
            const [top = 0, , bottom = top] = parentStyle.padding;
            parentStyle.padding = [top, 0, bottom, 0];
          }
          delete parentStyle.paddingInline;
          delete parentStyle.paddingLeft;
          delete parentStyle.paddingRight;
        } else if (hasParentHPad) {
          const next = { ...child.style };
          if (next.padding) {
            const [top = 0, , bottom = top] = next.padding;
            next.padding = [top, 0, bottom, 0];
          }
          delete next.paddingInline;
          delete next.paddingLeft;
          delete next.paddingRight;
          child.style = next;
          mutated?.push(child);
        }
      }
    }
  }

  return { applyChildren, constrainColumns, mixedGridTracks };
}
