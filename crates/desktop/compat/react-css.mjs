import {
  GRID_AUTO_FULL_WIDTH,
  createLayoutNormalizer,
  parseGridTemplateShorthand,
  parseLinearLengthSpec,
} from './react-css-layout.mjs';

function stripComments(css) {
  let out = '';
  let i = 0;
  const n = css.length;
  while (i < n) {
    const ch = css[i];
    if (ch === '\'' || ch === '"') {
      const quote = ch;
      out += ch;
      i++;
      while (i < n) {
        const c = css[i];
        out += c;
        i++;
        if (c === '\\' && i < n) {
          out += css[i];
          i++;
        } else if (c === quote) {
          break;
        }
      }
      continue;
    }
    if (ch === '/' && css[i + 1] === '*') {
      const end = css.indexOf('*/', i + 2);
      if (end === -1) break;
      out += ' ';
      i = end + 2;
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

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

function findMatchingBrace(text, openIdx) {
  let depth = 0;
  const n = text.length;
  for (let i = openIdx; i < n; i++) {
    const ch = text[i];
    if (ch === '\'' || ch === '"') {
      const quote = ch;
      i++;
      while (i < n) {
        if (text[i] === '\\') i += 2;
        else if (text[i] === quote) break;
        else i++;
      }
      continue;
    }
    if (ch === '{') depth++;
    else if (ch === '}') {
      depth--;
      if (depth === 0) return i;
    }
  }
  return n;
}

function scanHeader(text, startIdx) {
  let paren = 0;
  let bracket = 0;
  const n = text.length;
  for (let i = startIdx; i < n; i++) {
    const ch = text[i];
    if (ch === '\'' || ch === '"') {
      const quote = ch;
      i++;
      while (i < n) {
        if (text[i] === '\\') i += 2;
        else if (text[i] === quote) break;
        else i++;
      }
      continue;
    }
    if (ch === '(') paren++;
    else if (ch === ')') paren = Math.max(0, paren - 1);
    else if (ch === '[') bracket++;
    else if (ch === ']') bracket = Math.max(0, bracket - 1);
    else if (paren === 0 && bracket === 0) {
      if (ch === '{') return { kind: 'block', index: i };
      if (ch === ';') return { kind: 'semi', index: i };
    }
  }
  return { kind: 'eof', index: n };
}

function declarations(block) {
  const clean = stripComments(block);
  const result = {};
  let i = 0;
  const n = clean.length;
  while (i < n) {
    while (i < n && /[\s;]/.test(clean[i])) i++;
    if (i >= n) break;
    const term = scanHeader(clean, i);
    if (term.kind === 'block') {
      i = findMatchingBrace(clean, term.index) + 1;
      continue;
    }
    const raw = clean.slice(i, term.index).trim();
    i = term.index + 1;
    const colon = raw.indexOf(':');
    if (colon <= 0) continue;
    const rawKey = raw.slice(0, colon).trim();
    const key = rawKey.startsWith('--') ? rawKey : rawKey.toLowerCase();
    let val = raw.slice(colon + 1).trim();
    val = val.replace(/\s*!important\s*$/i, '').trim();
    result[key] = val;
  }
  return result;
}

function evalColorMixParts(expr, resolveColorString) {
  const match = /^color-mix\(([\s\S]+)\)$/i.exec(expr.trim());
  if (!match) return undefined;
  const parts = splitTopLevel(match[1], ',');
  if (parts.length !== 3 || !/^in\s+srgb$/i.test(parts[0].trim())) return undefined;
  const parseSide = side => {
    const tokens = splitTopLevel(side.trim(), ' ');
    let pct;
    const colorTokens = [];
    for (const tok of tokens) {
      if (/^[\d.]+%$/.test(tok)) pct = Number.parseFloat(tok);
      else colorTokens.push(tok);
    }
    return { raw: colorTokens.join(' '), pct };
  };
  const left = parseSide(parts[1]);
  const right = parseSide(parts[2]);
  if (!left.raw || !right.raw) return undefined;
  let p1 = left.pct;
  let p2 = right.pct;
  if (p1 === undefined && p2 === undefined) { p1 = 50; p2 = 50; }
  else if (p1 === undefined) p1 = 100 - p2;
  else if (p2 === undefined) p2 = 100 - p1;
  const sum = p1 + p2;
  if (sum <= 0) return undefined;
  const f1 = p1 / sum;
  const f2 = p2 / sum;
  const resolve = raw => color(resolveColorString ? resolveColorString(raw) : raw);
  const first = resolve(left.raw);
  const second = resolve(right.raw);
  if (first === undefined || second === undefined) return undefined;
  const firstAlpha = (first & 255) * f1;
  const secondAlpha = (second & 255) * f2;
  const alpha = firstAlpha + secondAlpha;
  const channels = [24, 16, 8].map(shift => alpha === 0 ? 0
    : Math.round((((first >>> shift) & 255) * firstAlpha + ((second >>> shift) & 255) * secondAlpha) / alpha));
  return `rgba(${channels.join(',')},${Number((alpha / 255).toFixed(4))})`;
}

export function color(value) {
  if (value === undefined || value === null || value === '') return;
  if (typeof value === 'number') return value;
  const trimmed = String(value).trim();
  if (trimmed === 'transparent') return 0;
  if (trimmed === 'white') return 0xffffffff;
  if (trimmed === 'black') return 0x000000ff;
  if (/^color-mix\(/i.test(trimmed)) {
    const mixed = evalColorMixParts(trimmed);
    if (mixed) return color(mixed);
    return;
  }
  const hex = /^#([0-9a-f]+)$/i.exec(trimmed)?.[1];
  if (hex) {
    if (hex.length === 3 || hex.length === 4) {
      const [r, g, b, a = 255] = [...hex].map(ch => Number.parseInt(ch + ch, 16));
      return (((r * 256 + g) * 256 + b) * 256) + a;
    }
    if (hex.length === 6) return Number.parseInt(hex, 16) * 256 + 255;
    if (hex.length === 8) return Number.parseInt(hex, 16);
    return;
  }
  const rgb = /^rgba?\(([^)]+)\)$/i.exec(trimmed);
  if (!rgb) return;
  const body = rgb[1].trim();
  let channels;
  let alpha = 1;
  if (body.includes(',')) {
    const parts = body.split(',').map(part => part.trim());
    if (parts.length < 3 || parts.length > 4) return;
    channels = parts.slice(0, 3).map(Number);
    if (parts[3] !== undefined) alpha = parts[3].endsWith('%') ? Number.parseFloat(parts[3]) / 100 : Number(parts[3]);
  } else {
    const [left, right] = body.split('/').map(part => part.trim());
    const parts = left.split(/\s+/);
    if (parts.length !== 3) return;
    channels = parts.map(Number);
    if (right !== undefined) alpha = right.endsWith('%') ? Number.parseFloat(right) / 100 : Number(right);
  }
  if (channels.some(n => !Number.isFinite(n)) || !Number.isFinite(alpha)) return;
  const [r, g, b] = channels.map(n => Math.max(0, Math.min(255, Math.round(n))));
  const a = Math.max(0, Math.min(255, Math.round(alpha * 255)));
  return (((r * 256 + g) * 256 + b) * 256) + a;
}

function parseBoxShadow(value) {
  if (value === 'none') return { layers: [], insetStroke: undefined };
  const layers = [];
  let insetStroke;
  for (const rawLayer of splitTopLevel(value, ',')) {
    const tokens = splitTopLevel(rawLayer, ' ');
    const isInset = tokens.includes('inset');
    const lengths = [];
    let shadowColor;
    for (const tok of tokens) {
      if (tok === 'inset') continue;
      if (/^-?[\d.]+(?:px)?$/.test(tok)) {
        lengths.push(Number.parseFloat(tok));
      } else {
        const parsed = color(tok);
        if (parsed !== undefined) shadowColor = parsed;
      }
    }
    if (lengths.length < 2 || shadowColor === undefined || shadowColor === 0) continue;
    if (isInset) {
      if (lengths[0] === 0 && lengths[1] === 0 && (lengths[2] ?? 0) === 0 && (lengths[3] ?? 0) > 0) {
        insetStroke = { width: lengths[3], color: shadowColor };
      }
      continue;
    }
    layers.push({
      x: lengths[0],
      y: lengths[1],
      blur: lengths[2] ?? 0,
      spread: lengths[3] ?? 0,
      color: shadowColor,
    });
  }
  return { layers, insetStroke };
}

// Evaluate only CSS lengths that can be reduced without a containing block.
// Leave 100vw and percentage-minus-px constraints to the layout adapter.
function replaceVarCalls(input, resolve) {
  let out = '';
  let i = 0;
  while (i < input.length) {
    const start = input.indexOf('var(', i);
    if (start < 0) {
      out += input.slice(i);
      break;
    }
    out += input.slice(i, start);
    let depth = 1;
    let j = start + 4;
    while (j < input.length && depth > 0) {
      if (input[j] === '(') depth++;
      else if (input[j] === ')') depth--;
      j++;
    }
    if (depth !== 0) {
      out += input.slice(start);
      break;
    }
    const inner = input.slice(start + 4, j - 1);
    let comma = -1;
    let innerDepth = 0;
    for (let k = 0; k < inner.length; k++) {
      if (inner[k] === '(') innerDepth++;
      else if (inner[k] === ')') innerDepth--;
      else if (inner[k] === ',' && innerDepth === 0) {
        comma = k;
        break;
      }
    }
    const name = (comma < 0 ? inner : inner.slice(0, comma)).trim();
    if (!/^--[\w-]+$/.test(name)) {
      out += input.slice(start, j);
    } else {
      const fallback = comma < 0 ? undefined : inner.slice(comma + 1).trim();
      out += resolve(input.slice(start, j), name, fallback);
    }
    i = j;
  }
  return out;
}

function reduceLengths(value, viewportWidth = 960, viewportHeight, fontSize = 14, lineHeight, containerWidth) {
  if (!value.includes('(') && !/[\d.](?:vw|vh|dvh|svh|lvh|cqw|rem|em|ch|lh)\b/i.test(value)) return value;
  const fs = Number.isFinite(fontSize) && fontSize > 0 ? fontSize : 14;
  const lh = Number.isFinite(lineHeight) && lineHeight > 0 ? lineHeight : fs * 1.4;
  const evalCalc = expr => {
    const trimmed = expr.trim();
    if (!trimmed) return undefined;
    // Handle pure-percent cancellation like `100% - 100%` or `50% - 50%`
    const pctOnly = /^(-?[\d.]+%)(?:\s*([+-])\s*(-?[\d.]+%))+$/.exec(trimmed);
    if (pctOnly) {
      const ptokens = trimmed.match(/-?[\d.]+%|(?<=\s)[+-](?=\s)/g);
      if (ptokens && ptokens.join(' ').replace(/\s+/g, '') === trimmed.replace(/\s+/g, '')) {
        let sum = Number.parseFloat(ptokens[0]);
        for (let i = 1; i < ptokens.length; i += 2) {
          const rhs = Number.parseFloat(ptokens[i + 1]);
          sum = ptokens[i] === '+' ? sum + rhs : sum - rhs;
        }
        if (Math.abs(sum) < 1e-6) return '0px';
      }
    }
    const tokens = trimmed.match(/-?[\d.]+(?:px)?|[*/]|(?<=\s)[+-](?=\s)/g);
    if (!tokens || tokens.length % 2 === 0 || tokens.join(' ').replace(/\s+/g, '') !== trimmed.replace(/\s+/g, '')) {
      return undefined;
    }
    const items = tokens.map((tok, i) => i % 2 === 1 ? tok
      : { n: Number.parseFloat(tok), px: tok.endsWith('px') });
    for (const opSet of [['*', '/'], ['+', '-']]) {
      for (let i = 1; i < items.length; i += 2) {
        if (!opSet.includes(items[i])) continue;
        const left = items[i - 1], op = items[i], right = items[i + 1];
        let n, px;
        if (op === '*') {
          if (left.px && right.px) return undefined;
          n = left.n * right.n;
          px = left.px || right.px;
        } else if (op === '/') {
          if (right.px || right.n === 0) return undefined;
          n = left.n / right.n;
          px = left.px;
        } else {
          if (left.px !== right.px) return undefined;
          n = op === '+' ? left.n + right.n : left.n - right.n;
          px = left.px;
        }
        if (!Number.isFinite(n)) return undefined;
        items.splice(i - 1, 3, { n, px });
        i -= 2;
      }
    }
    if (items.length !== 1 || !Number.isFinite(items[0].n)) return undefined;
    return items[0].n + (items[0].px ? 'px' : '');
  };
  const replaceUnitOutsideNoOp = (str, re, fn) => str.replace(re, fn);
  const convertMathUnits = str => {
    let out = str.replace(/(^|[^\d.])(\d+(?:\.\d+)?)vw\b/gi, (_, prefix, count) =>
      `${prefix}${(Number(count) * viewportWidth) / 100}px`);
    if (Number.isFinite(containerWidth) && containerWidth > 0) {
      out = out.replace(/(^|[^\d.])(\d+(?:\.\d+)?)cqw\b/gi, (_, prefix, count) =>
        `${prefix}${(Number(count) * containerWidth) / 100}px`);
    }
    return out;
  };
  for (let depth = 0; depth < 8; depth++) {
    let next = replaceUnitOutsideNoOp(value, /(^|[^\d.])(\d+(?:\.\d+)?)rem\b/gi, (_, prefix, count) => `${prefix}${Number(count) * 16}px`)
      .replace(/(^|[^\d.a-zA-Z])(\d+(?:\.\d+)?)em\b/gi, (_, prefix, count) => `${prefix}${Number(count) * fs}px`)
      .replace(/(^|[^\d.a-zA-Z])(\d+(?:\.\d+)?)ch\b/gi, (_, prefix, count) => `${prefix}${Number(count) * fs * 0.6}px`)
      .replace(/(^|[^\d.a-zA-Z])(\d+(?:\.\d+)?)lh\b/gi, (_, prefix, count) => `${prefix}${Number(count) * lh}px`)
      .replace(/(^|[^\d.])(\d+(?:\.\d+)?)vw\b/gi, (match, prefix, count) =>
        Number(count) === 100 ? match : `${prefix}${(Number(count) * viewportWidth) / 100}px`);
    if (Number.isFinite(viewportHeight)) {
      next = next.replace(/(^|[^\d.])(\d+(?:\.\d+)?)(?:d|s|l)?vh\b/gi, (_, prefix, count) =>
        `${prefix}${(Number(count) * viewportHeight) / 100}px`);
    }
    if (Number.isFinite(containerWidth) && containerWidth > 0) {
      next = next.replace(/(^|[^\d.])(\d+(?:\.\d+)?)cqw\b/gi, (match, prefix, count) =>
        Number(count) === 100 ? match : `${prefix}${(Number(count) * containerWidth) / 100}px`);
    }
    // Fold innermost non-function parenthesized groups inside math expressions.
    next = next.replace(/([a-zA-Z-]*)\(([^()]+)\)/g, (expr, fn, inner) => {
      const lowerFn = fn.toLowerCase();
      if (lowerFn === 'calc') {
        const folded = evalCalc(convertMathUnits(inner));
        return folded ?? expr;
      }
      if (lowerFn === 'min' || lowerFn === 'max' || lowerFn === 'clamp') {
        const parts = inner.split(',').map(v => {
          const t = convertMathUnits(v.trim());
          return /^-?[\d.]+px$/.test(t) ? t : (evalCalc(t) ?? t);
        });
        if (parts.some(v => !/^-?[\d.]+px$/.test(v)) || lowerFn === 'clamp' && parts.length !== 3) return expr;
        const ns = parts.map(Number.parseFloat);
        return (lowerFn === 'clamp' ? Math.max(ns[0], Math.min(ns[1], ns[2])) : Math[lowerFn](...ns)) + 'px';
      }
      if (fn === '' && /^[\s\d.%px+\-*/]+$/i.test(inner)) {
        const folded = evalCalc(convertMathUnits(inner));
        if (folded && /^-?[\d.]+px$/.test(folded)) return folded;
      }
      return expr;
    });
    if (next === value) break;
    value = next;
  }
  return value;
}

function unwrapGlobal(selector) {
  let out = '';
  let i = 0;
  while (i < selector.length) {
    if (selector.startsWith(':global(', i)) {
      let depth = 1;
      let j = i + 8;
      while (j < selector.length && depth > 0) {
        if (selector[j] === '(') depth++;
        else if (selector[j] === ')') depth--;
        j++;
      }
      out += selector.slice(i + 8, j - 1);
      i = j;
    } else {
      out += selector[i++];
    }
  }
  return out;
}

const SUPPORTED_PSEUDOS = new Set([
  'first-child', 'last-child', 'only-child', 'empty', 'disabled', 'hover', 'focus-visible', 'before', 'after',
]);

function parseCompound(raw) {
  const compound = {
    tag: null, id: null, classes: [], attrs: [], pseudos: [],
    nots: [], anyOf: [], has: [], unsupported: false, specificity: 0,
  };
  let i = 0;
  const n = raw.length;
  if (i < n && (raw[i] === '*' || /[a-zA-Z]/.test(raw[i]))) {
    const start = i;
    if (raw[i] === '*') i++;
    else while (i < n && /[\w-]/.test(raw[i])) i++;
    const tag = raw.slice(start, i).toLowerCase();
    compound.tag = tag;
    if (tag !== '*') compound.specificity += 1;
  }
  while (i < n) {
    const ch = raw[i];
    if (ch === '.') {
      i++;
      const start = i;
      let cls = '';
      while (i < n) {
        if (raw[i] === '\\' && i + 1 < n) {
          i++;
          const hex = /^[0-9a-fA-F]{1,6}/.exec(raw.slice(i));
          if (hex) {
            const code = parseInt(hex[0], 16);
            if (code >= 0 && code <= 0x10ffff) cls += String.fromCodePoint(code);
            i += hex[0].length;
            if (i < n && (raw[i] === ' ' || raw[i] === '\t')) i++;
          } else {
            cls += raw[i++];
          }
        } else if (/[\w-]/.test(raw[i])) {
          cls += raw[i++];
        } else {
          break;
        }
      }
      if (i === start || !cls) { compound.unsupported = true; break; }
      compound.classes.push(cls);
      compound.specificity += 1024;
    } else if (ch === '#') {
      i++;
      const start = i;
      while (i < n && /[\w-]/.test(raw[i])) i++;
      if (i === start) { compound.unsupported = true; break; }
      compound.id = raw.slice(start, i);
      compound.specificity += 1048576;
    } else if (ch === '[') {
      const start = i + 1;
      let j = start;
      while (j < n && raw[j] !== ']') {
        if (raw[j] === '\'' || raw[j] === '"') {
          const q = raw[j++];
          while (j < n && raw[j] !== q) j += raw[j] === '\\' ? 2 : 1;
        }
        j++;
      }
      if (j >= n) { compound.unsupported = true; break; }
      const inner = raw.slice(start, j).trim();
      i = j + 1;
      const m = /^([\w-]+)\s*(?:([*^$|~]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\s\]]+)))?$/.exec(inner);
      if (!m) { compound.unsupported = true; continue; }
      compound.attrs.push({ name: m[1].toLowerCase(), op: m[2] ?? null, value: m[3] ?? m[4] ?? m[5] ?? '' });
      compound.specificity += 1024;
    } else if (ch === ':') {
      let colons = 1;
      if (raw[i + 1] === ':') colons = 2;
      i += colons;
      const start = i;
      while (i < n && /[\w-]/.test(raw[i])) i++;
      const name = raw.slice(start, i).toLowerCase();
      if (raw[i] === '(') {
        let depth = 1;
        let j = i + 1;
        while (j < n && depth > 0) {
          if (raw[j] === '\'' || raw[j] === '"') {
            const q = raw[j++];
            while (j < n && raw[j] !== q) j += raw[j] === '\\' ? 2 : 1;
          } else if (raw[j] === '(') depth++;
          else if (raw[j] === ')') depth--;
          j++;
        }
        const arg = raw.slice(i + 1, j - 1).trim();
        i = j;
        if (name === 'not' || name === 'is' || name === 'where') {
          const parsedList = splitTopLevel(arg, ',').map(parseSelector).filter(Boolean);
          if (!parsedList.length) { compound.unsupported = true; continue; }
          const maxSpec = Math.max(...parsedList.map(sel => sel.specificity));
          if (name === 'not') {
            compound.nots.push(...parsedList);
            compound.specificity += maxSpec;
          } else {
            compound.anyOf.push({ zeroSpecificity: name === 'where', selectors: parsedList });
            if (name === 'is') compound.specificity += maxSpec;
          }
        } else if (name === 'has') {
          const parsedList = splitTopLevel(arg, ',').map(item => {
            const trimmed = item.trim();
            if (!trimmed || trimmed.startsWith('+') || trimmed.startsWith('~')) return null;
            const direct = trimmed.startsWith('>');
            const sel = parseSelector(direct ? trimmed.slice(1).trim() : trimmed);
            return sel ? { direct, sel } : null;
          }).filter(Boolean);
          if (!parsedList.length) { compound.unsupported = true; continue; }
          compound.has.push({ selectors: parsedList });
          compound.specificity += Math.max(...parsedList.map(item => item.sel.specificity));
        } else {
          compound.unsupported = true;
        }
      } else {
        if (colons === 2 && name !== 'before' && name !== 'after') {
          compound.unsupported = true;
        } else if (!SUPPORTED_PSEUDOS.has(name)) {
          compound.unsupported = true;
        } else {
          compound.pseudos.push(name);
          compound.specificity += (name === 'before' || name === 'after') ? 1 : 1024;
        }
      }
    } else {
      compound.unsupported = true;
      break;
    }
  }
  return compound;
}

function parseSelector(rawSelector) {
  const cleaned = unwrapGlobal(rawSelector).trim();
  if (!cleaned) return null;
  const parts = [];
  let paren = 0;
  let bracket = 0;
  let start = 0;
  let pendingCombinator = null;
  const n = cleaned.length;

  const pushToken = end => {
    const token = cleaned.slice(start, end).trim();
    if (token) {
      parts.push({ combinator: pendingCombinator, compound: parseCompound(token) });
      pendingCombinator = null;
    }
  };

  for (let i = 0; i < n; i++) {
    const ch = cleaned[i];
    if (ch === '\\' && i + 1 < n) {
      i++;
      const hex = /^[0-9a-fA-F]{1,6}/.exec(cleaned.slice(i));
      if (hex) {
        i += hex[0].length - 1;
        if (i + 1 < n && (cleaned[i + 1] === ' ' || cleaned[i + 1] === '\t')) i++;
      }
      continue;
    }
    if (ch === '\'' || ch === '"') {
      const q = ch;
      i++;
      while (i < n && cleaned[i] !== q) i += cleaned[i] === '\\' ? 2 : 1;
      continue;
    }
    if (ch === '(') paren++;
    else if (ch === ')') paren = Math.max(0, paren - 1);
    else if (ch === '[') bracket++;
    else if (ch === ']') bracket = Math.max(0, bracket - 1);
    else if (paren === 0 && bracket === 0) {
      if (ch === '>' || ch === '+' || ch === '~') {
        pushToken(i);
        pendingCombinator = ch;
        while (i + 1 < n && /\s/.test(cleaned[i + 1])) i++;
        start = i + 1;
      } else if (/\s/.test(ch)) {
        pushToken(i);
        while (i + 1 < n && /\s/.test(cleaned[i + 1])) i++;
        if (i + 1 < n && (cleaned[i + 1] === '>' || cleaned[i + 1] === '+' || cleaned[i + 1] === '~')) {
          pendingCombinator = cleaned[++i];
          while (i + 1 < n && /\s/.test(cleaned[i + 1])) i++;
        } else if (parts.length && !pendingCombinator) {
          pendingCombinator = ' ';
        }
        start = i + 1;
      }
    }
  }
  pushToken(n);
  if (!parts.length || pendingCombinator) return null;
  const unsupported = parts.some(p => p.compound.unsupported);
  if (unsupported) return null;
  const specificity = parts.reduce((sum, p) => sum + p.compound.specificity, 0);
  return { parts, specificity, raw: cleaned };
}

function matchAttr(attrs, cond) {
  if (!attrs || !Object.hasOwn(attrs, cond.name)) return false;
  if (!cond.op) return true;
  const actual = String(attrs[cond.name]);
  const expected = cond.value;
  switch (cond.op) {
    case '=': return actual === expected;
    case '^=': return expected !== '' && actual.startsWith(expected);
    case '$=': return expected !== '' && actual.endsWith(expected);
    case '*=': return expected !== '' && actual.includes(expected);
    case '~=': return expected !== '' && actual.split(/\s+/).includes(expected);
    case '|=': return actual === expected || actual.startsWith(expected + '-');
    default: return false;
  }
}

function matchCompound(compound, el, ctx, ignoreSubjectPseudos = false) {
  if (compound.tag && compound.tag !== '*' && el.tag !== compound.tag) return false;
  if (compound.id && el.domId !== compound.id) return false;
  if (compound.classes.length) {
    if (!el.classes?.length) return false;
    for (const c of compound.classes) if (!el.classes.includes(c)) return false;
  }
  for (const attr of compound.attrs) {
    if (!matchAttr(el.attrs, attr)) return false;
  }
  for (const pseudo of compound.pseudos) {
    if (pseudo === 'first-child' && ctx.index !== 0) return false;
    if (pseudo === 'last-child' && ctx.index !== ctx.count - 1) return false;
    if (pseudo === 'only-child' && ctx.count !== 1) return false;
    if (pseudo === 'empty' && !el.empty) return false;
    if (pseudo === 'disabled' && !el.disabled) return false;
    if (pseudo === 'hover') {
      if (ignoreSubjectPseudos === 'hover') continue;
      if (!el.hovered) return false;
    }
    if (pseudo === 'focus-visible' || pseudo === 'before' || pseudo === 'after') return false;
  }
  for (const notSel of compound.nots) {
    if (notSel.parts.length === 1) {
      if (matchCompound(notSel.parts[0].compound, el, ctx, ignoreSubjectPseudos === 'hover' ? false : ignoreSubjectPseudos)) {
        return false;
      }
    } else if (matchSelectorChain(notSel.parts, el, ctx.ancestors, ctx.siblings, ctx.index, ctx.count, ignoreSubjectPseudos)) {
      return false;
    }
  }
  for (const group of compound.anyOf) {
    const matched = group.selectors.some(sel => sel.parts.length === 1
      ? matchCompound(sel.parts[0].compound, el, ctx, ignoreSubjectPseudos)
      : matchSelectorChain(sel.parts, el, ctx.ancestors, ctx.siblings, ctx.index, ctx.count, ignoreSubjectPseudos));
    if (!matched) return false;
  }
  if (compound.has.length) {
    const getKids = node => (typeof node.getChildren === 'function' ? node.getChildren() : (node.children ?? []));
    const kids = getKids(el);
    if (!kids.length) return false;
    const matchFrom = (parts, partIdx, node, anc, sibs, idx, cnt) => {
      if (!matchCompound(parts[partIdx].compound, node, { index: idx, count: cnt, ancestors: anc, siblings: sibs }, false)) return false;
      if (partIdx === parts.length - 1) return true;
      const nextComb = parts[partIdx + 1].combinator;
      const nextKids = getKids(node);
      const nextAnc = anc.concat([node]);
      if (nextComb === '>') {
        for (let i = 0; i < nextKids.length; i++) {
          if (matchFrom(parts, partIdx + 1, nextKids[i], nextAnc, nextKids, i, nextKids.length)) return true;
        }
        return false;
      }
      if (nextComb === ' ') {
        return matchSubtree(parts, partIdx + 1, nextKids, nextAnc);
      }
      if (nextComb === '+') {
        return idx + 1 < sibs.length && matchFrom(parts, partIdx + 1, sibs[idx + 1], anc, sibs, idx + 1, sibs.length);
      }
      if (nextComb === '~') {
        for (let s = idx + 1; s < sibs.length; s++) {
          if (matchFrom(parts, partIdx + 1, sibs[s], anc, sibs, s, sibs.length)) return true;
        }
        return false;
      }
      return false;
    };
    const matchSubtree = (parts, partIdx, nodes, anc) => {
      for (let i = 0; i < nodes.length; i++) {
        const node = nodes[i];
        if (matchFrom(parts, partIdx, node, anc, nodes, i, nodes.length)) return true;
        const sub = getKids(node);
        if (sub.length && matchSubtree(parts, partIdx, sub, anc.concat([node]))) return true;
      }
      return false;
    };
    const baseAnc = ctx.ancestors.concat([el]);
    for (const group of compound.has) {
      const matched = group.selectors.some(entry => {
        if (entry.direct) {
          for (let i = 0; i < kids.length; i++) {
            if (matchFrom(entry.sel.parts, 0, kids[i], baseAnc, kids, i, kids.length)) return true;
          }
          return false;
        }
        return matchSubtree(entry.sel.parts, 0, kids, baseAnc);
      });
      if (!matched) return false;
    }
  }
  return true;
}

function matchSelectorChain(parts, el, ancestors, siblings, index, count, subjectPseudoMode = false) {
  const step = (partIdx, curEl, ancEnd, sibs, sibIdx, sibCount, isSubject) => {
    const { compound, combinator } = parts[partIdx];
    const ctx = {
      index: sibIdx,
      count: sibCount,
      ancestors: ancestors.slice(0, ancEnd),
      siblings: sibs,
    };
    if (!matchCompound(compound, curEl, ctx, isSubject ? subjectPseudoMode : false)) return false;
    if (partIdx === 0) return true;
    if (combinator === '>') {
      if (ancEnd <= 0) return false;
      const parent = ancestors[ancEnd - 1];
      return step(partIdx - 1, parent, ancEnd - 1, parent.siblings ?? [], parent.index ?? 0, parent.count ?? 1, false);
    }
    if (combinator === ' ') {
      for (let a = ancEnd - 1; a >= 0; a--) {
        const anc = ancestors[a];
        if (step(partIdx - 1, anc, a, anc.siblings ?? [], anc.index ?? 0, anc.count ?? 1, false)) return true;
      }
      return false;
    }
    if (combinator === '+') {
      if (sibIdx <= 0) return false;
      const prev = sibs[sibIdx - 1];
      return prev ? step(partIdx - 1, prev, ancEnd, sibs, sibIdx - 1, sibCount, false) : false;
    }
    if (combinator === '~') {
      for (let s = sibIdx - 1; s >= 0; s--) {
        const prev = sibs[s];
        if (prev && step(partIdx - 1, prev, ancEnd, sibs, s, sibCount, false)) return true;
      }
      return false;
    }
    return false;
  };
  return step(parts.length - 1, el, ancestors.length, siblings, index, count, true);
}

const baseTokensCache = new Map();
const parsedSheetCache = new Map();
const parsedSelectorCache = new Map();

function cachedParseSelector(raw) {
  let parsed = parsedSelectorCache.get(raw);
  if (parsed === undefined) {
    parsed = parseSelector(raw);
    parsedSelectorCache.set(raw, parsed);
  }
  return parsed;
}

function getBaseThemeTokens(themeSheets) {
  if (!themeSheets.length) return { lightTokens: {}, darkTokens: {} };
  const key = themeSheets.join('\0');
  let cached = baseTokensCache.get(key);
  if (cached) return cached;
  const lightTokens = {};
  const darkTokens = {};
  for (const sheet of themeSheets) {
    for (const rule of sheet.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      if (!/:root|\bbody\b/.test(rule[1]) || /darwin|\[data-menu-material\]/.test(rule[1])) continue;
      const tokens = Object.fromEntries(Object.entries(declarations(rule[2]))
        .filter(([k]) => k.startsWith('--')));
      Object.assign(/dark/.test(rule[1]) ? darkTokens : lightTokens, tokens);
    }
  }
  cached = { lightTokens, darkTokens };
  baseTokensCache.set(key, cached);
  return cached;
}

function compileSheetBlocks(sheet) {
  const cleaned = stripComments(sheet);
  const blocks = [];
  let i = 0;
  const n = cleaned.length;
  while (i < n) {
    while (i < n && /[\s;]/.test(cleaned[i])) i++;
    if (i >= n) break;
    const term = scanHeader(cleaned, i);
    if (term.kind !== 'block') {
      i = term.index + 1;
      continue;
    }
    const selectors = cleaned.slice(i, term.index).trim();
    const close = findMatchingBrace(cleaned, term.index);
    const body = cleaned.slice(term.index + 1, close);
    i = close + 1;
    if (/^@media\s*\(hover:\s*hover\)(?: and \(prefers-reduced-motion:\s*no-preference\))?$/.test(selectors)) {
      blocks.push({ kind: 'group', selectors: null, children: compileSheetBlocks(body) });
      continue;
    }
    if (selectors.startsWith('@')) {
      blocks.push({ kind: 'group', selectors, children: compileSheetBlocks(body) });
      continue;
    }
    blocks.push({
      kind: 'rule',
      rawSelectors: splitTopLevel(selectors, ','),
      layer: declarations(body),
    });
  }
  return blocks;
}

function getParsedSheet(sheet) {
  let cached = parsedSheetCache.get(sheet);
  if (cached) return cached;
  const pulses = [];
  for (const [, name, start, middle] of sheet.matchAll(
    /@keyframes\s+([\w-]+)\s*\{0%,to\{opacity:([\d.]+)\}50%\{opacity:([\d.]+)\}\}/g,
  )) {
    pulses.push([name, { start: Number(start), middle: Number(middle) }]);
  }
  const keyframeTransforms = [];
  for (const [, name, rules] of sheet.matchAll(/@keyframes\s+([\w-]+)\s*\{((?:[^{}]*\{[^{}]*\})+)\}/g)) {
    const frames = [];
    for (const [, offsets, body] of rules.matchAll(/([^{}]+)\{([^{}]+)\}/g)) {
      const transform = declarations(body).transform;
      const values = transform === 'none' ? [0, 0, 0] : /^rotate\(([-\d.]+)deg\)\s*translate\(([-\d.]+)px,\s*([-\d.]+)px\)$/.exec(transform)?.slice(1).map(Number);
      if (!values?.every(Number.isFinite)) continue;
      for (const part of offsets.split(',').map(value => value.trim())) {
        const at = part === 'from' ? 0 : part === 'to' ? 1 : /^\d+(?:\.\d+)?%$/.test(part) ? Number.parseFloat(part) / 100 : NaN;
        if (Number.isFinite(at)) frames.push({ at, angle: values[0], x: values[1], y: values[2] });
      }
    }
    if (frames.length >= 2) keyframeTransforms.push([name, frames.sort((a, b) => a.at - b.at)]);
  }
  cached = { pulses, keyframeTransforms, blocks: compileSheetBlocks(sheet) };
  parsedSheetCache.set(sheet, cached);
  return cached;
}

const AUDIT_LAYOUT_PROPS = new Set([
  'position', 'inset', 'inset-inline', 'inset-inline-start', 'inset-inline-end',
  'inset-block', 'inset-block-start', 'inset-block-end',
  'top', 'right', 'bottom', 'left',
  'width', 'min-width', 'max-width', 'height', 'min-height', 'max-height',
  'flex', 'flex-grow', 'flex-shrink', 'flex-basis', 'flex-direction', 'flex-wrap', 'flex-flow',
  'grid', 'grid-template', 'grid-template-columns', 'grid-template-rows', 'grid-template-areas',
  'grid-auto-flow', 'grid-auto-columns', 'grid-auto-rows',
  'grid-column', 'grid-column-start', 'grid-column-end', 'grid-row', 'grid-row-start', 'grid-row-end', 'grid-area',
  'padding', 'padding-inline', 'padding-inline-start', 'padding-inline-end',
  'padding-block', 'padding-block-start', 'padding-block-end',
  'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
  'margin', 'margin-inline', 'margin-inline-start', 'margin-inline-end',
  'margin-block', 'margin-block-start', 'margin-block-end',
  'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
  'gap', 'row-gap', 'column-gap',
  'overflow', 'overflow-x', 'overflow-y', 'text-overflow', 'white-space', 'display',
  'align-items', 'align-self', 'align-content', 'justify-content', 'justify-items', 'justify-self', 'place-items', 'place-content', 'place-self',
  'aspect-ratio', 'box-sizing', 'order', 'transform', 'transform-origin',
  'word-break', 'word-wrap', 'overflow-wrap', 'vertical-align', 'float', 'clear',
  'line-clamp', '-webkit-line-clamp', '-webkit-box-orient', 'object-fit', 'object-position',
]);

const AUDIT_BENIGN_PROPS = new Set([
  'cursor', 'user-select', '-webkit-user-select',
  'transition', 'transition-property', 'transition-duration', 'transition-timing-function', 'transition-delay',
  'will-change', '-webkit-font-smoothing', '-moz-osx-font-smoothing', 'pointer-events',
  'appearance', '-webkit-appearance', 'resize',
  'scrollbar-width', 'scrollbar-color', 'scrollbar-gutter',
  'touch-action', 'isolation', 'contain', 'tab-size', 'outline-offset', 'caret-color',
  'scroll-behavior', 'overscroll-behavior', 'overscroll-behavior-x', 'overscroll-behavior-y',
  '-webkit-tap-highlight-color', 'content', 'list-style', 'list-style-type', 'list-style-position',
  'text-rendering', 'font-feature-settings', 'font-variant-numeric', 'font-variant-ligatures',
  'animation-fill-mode', 'animation-timing-function', 'animation-delay', 'animation-duration',
  'animation-iteration-count', 'animation-name', 'animation-direction', 'animation-play-state',
  'color-scheme', 'speak', 'hyphens', 'forced-color-adjust',
]);

function classifyAuditProperty(prop) {
  if (AUDIT_LAYOUT_PROPS.has(prop)) return 'layout';
  if (AUDIT_BENIGN_PROPS.has(prop)) return 'benign';
  if (prop.startsWith('transition-') || prop.startsWith('scrollbar-') || prop.startsWith('overscroll-behavior')) return 'benign';
  if (prop.startsWith('flex-') || prop.startsWith('grid-') || prop.startsWith('padding-') || prop.startsWith('margin-') || prop.startsWith('inset-')) return 'layout';
  return 'visual';
}

const AUDIT_NOOP_VALUES = new Set([
  'auto', 'normal', 'none', 'inherit', 'initial', 'unset', 'visible', 'static',
  'currentColor', 'transparent', 'solid', 'clip', 'ellipsis', 'break-word',
]);

const AUDIT_HANDLED_VALUE_PROPS = new Set([
  'width', 'min-width', 'max-width', 'height', 'min-height', 'max-height',
  'padding', 'padding-inline', 'padding-inline-start', 'padding-inline-end',
  'padding-block', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
  'margin', 'margin-inline', 'margin-inline-start', 'margin-inline-end',
  'margin-block', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
  'inset', 'top', 'right', 'bottom', 'left',
  'flex', 'flex-basis', 'flex-grow', 'flex-shrink',
  'grid-template-columns', 'border', 'border-top', 'border-bottom', 'border-left', 'border-right', 'border-inline',
  'border-radius', 'border-top-left-radius', 'border-top-right-radius', 'border-bottom-right-radius', 'border-bottom-left-radius',
  'overflow', 'overflow-x', 'overflow-y', 'transform', 'background', 'background-color',
  'text-overflow', 'white-space', 'gap', 'row-gap', 'column-gap',
]);

// No React, DOM or Client dependencies. One engine per host, with the
// current theme and typography resolved when a style is requested.
export function createStyleEngine(themeSheets = [], context = () => ({}), { audit = false } = {}) {
  const auditState = audit ? {
    skippedSelectors: new Map(),
    droppedProperties: new Map(),
    unparsedValues: new Map(),
    unresolvedVars: new Map(),
    staticRulesScanned: 0,
    sheetsScanned: 0,
  } : null;
  const recordAudit = (map, key, meta, sample, maxSamples = 6) => {
    if (!auditState) return;
    let entry = map.get(key);
    if (!entry) {
      entry = { key, count: 0, samples: new Set(), ...meta };
      map.set(key, entry);
    }
    entry.count++;
    if (sample && entry.samples.size < maxSamples) entry.samples.add(sample);
  };
  const css = new Map();
  const cascade = new Map();
  let order = 0;
  const ancestorClasses = new Set();
  const compoundRules = new Map();
  const hoverAnimations = new Map();
  const hoverGroups = new Set();
  const hoverSources = new Set();
  const hoverDescendants = new Map();
  const hoverIgnoredProps = new Set([
    'display', 'opacity', 'text-overflow', 'mask-image', '-webkit-mask-image', 'pointer-events',
  ]);
  let sheetGeneration = 0;
  let lastEnvKey = '';
  let inFrame = false;
  let frameEnvSheetGen = -1;
  let frameEnvKey = '';
  let evalCacheNoOverrides = new Map();
  let evalCacheByVarSig = new Map();
  let overrideSigByObj = new WeakMap();
  const ruleVarMeta = new Map();

  // General compiled rule index for structured selector matching.
  const compiledByClass = new Map();
  const compiledByAttr = new Map();
  const compiledByTag = new Map();
  const compiledUniversal = [];

  function indexCompiled(selector, layer, enabled) {
    const parsed = cachedParseSelector(selector);
    if (!parsed) {
      recordAudit(auditState?.skippedSelectors, 'unparsed', { reason: 'unparsed' }, selector, 8);
      return;
    }
    const tail = parsed.parts.at(-1).compound;
    if (tail.pseudos.includes('before') || tail.pseudos.includes('after')) {
      recordAudit(auditState?.skippedSelectors, 'pseudo-element', { reason: 'pseudo-element' }, selector, 8);
      return;
    }
    if (tail.pseudos.includes('focus-visible') && parsed.parts.length === 1) {
      recordAudit(auditState?.skippedSelectors, 'focus-visible-only', { reason: 'focus-visible-only' }, selector, 8);
      return;
    }

    const hasSubjectHover = tail.pseudos.includes('hover');
    const needsJsAncestorHover = !hasSubjectHover && Object.keys(layer).some(
      key => !key.startsWith('--') && !hoverIgnoredProps.has(key),
    );
    for (let i = 0; i < parsed.parts.length - 1; i++) {
      const c = parsed.parts[i].compound;
      for (const cls of c.classes) ancestorClasses.add(cls);
      if (c.pseudos.includes('hover') && needsJsAncestorHover) {
        for (const cls of c.classes) hoverSources.add(cls);
      }
    }

    const selectorUsesHas = sel => Boolean(sel?.parts?.some(part => {
      const c = part.compound;
      return c.has.length > 0
        || c.nots.some(selectorUsesHas)
        || c.anyOf.some(group => group.selectors.some(selectorUsesHas));
    }));
    const entry = {
      parsed,
      specificity: parsed.specificity,
      order: order++,
      layer,
      enabled,
      hasSubjectHover,
      hasRelationalHas: selectorUsesHas(parsed),
      isSimpleLegacy: parsed.parts.length === 1 && !tail.attrs.length && !tail.nots.length &&
        !tail.anyOf.length && !tail.has.length && !tail.tag && !tail.id && tail.classes.length >= 1 &&
        tail.pseudos.every(p => p === 'hover' || p === 'disabled' || p === 'first-child'),
    };

    if (tail.classes.length) {
      const key = tail.classes[0];
      if (!compiledByClass.has(key)) compiledByClass.set(key, []);
      compiledByClass.get(key).push(entry);
    } else if (tail.attrs.length) {
      const key = tail.attrs[0].name;
      if (!compiledByAttr.has(key)) compiledByAttr.set(key, []);
      compiledByAttr.get(key).push(entry);
    } else if (tail.tag && tail.tag !== '*') {
      if (!compiledByTag.has(tail.tag)) compiledByTag.set(tail.tag, []);
      compiledByTag.get(tail.tag).push(entry);
    } else {
      compiledUniversal.push(entry);
    }
  }

  function resolveHover(classes, children, classesFor, variables, style) {
    if (!classes) return style;
    for (const name of classes) {
      const rules = hoverDescendants.get(name);
      if (!rules) continue;
      for (const { target, layer, enabled } of rules) {
        if (enabled && !enabled()) continue;
        const matches = node => classesFor(node.id)?.includes(target) || node.children?.some(matches);
        if (!children.some(matches)) continue;
        const background = layer['background-color'] ?? layer.background;
        const custom = { ...variables, ...layer };
        style = { ...style };
        if (background) style.hoverColor = color(paintValue(background, custom));
        if (layer.color) style.hoverTextColor = color(paintValue(layer.color, custom));
      }
    }
    return style;
  }

  const displaySources = new Set();
  const displayTargets = new Set();
  const displayRules = [];

  function descendantDisplay(classes, hovered, inherited, sourceId) {
    if (!classes?.some(name => displaySources.has(name))) return inherited;
    let result;
    for (const rule of displayRules) {
      if (rule.hover && !hovered || !rule.parents.every(name => classes.includes(name)) ||
          rule.enabled && !rule.enabled()) continue;
      result ??= new Map(inherited);
      const previous = result.get(rule.target);
      if (!previous || previous.rank < rule.rank || previous.rank === rule.rank && previous.order < rule.order) {
        result.set(rule.target, sourceId !== undefined && rule.hover ? { ...rule, sourceId } : rule);
      }
    }
    return result ?? inherited;
  }

  function winningDisplayRule(classes, inherited) {
    if (!inherited || !classes) return undefined;
    let best;
    for (const name of classes) {
      const rule = inherited.get(name);
      if (rule && (!best || rule.rank > best.rank || rule.rank === best.rank && rule.order > best.order)) best = rule;
    }
    return best;
  }

  function resolveDisplay(classes, inherited, style) {
    const best = winningDisplayRule(classes, inherited);
    if (!best) return style;
    const display = best.display;
    return { ...style, hidden: display === 'none', contents: display === 'contents',
      ...(/flex$/.test(display) && !style.flexDirection ? { flexDirection: 'row' } : {}) };
  }

  function resolveHoverDisplay(classes, restDisplays, hoverDisplays, style) {
    const rest = resolveDisplay(classes, restDisplays, style);
    if (!hoverDisplays || hoverDisplays === restDisplays) return rest;
    const hov = resolveDisplay(classes, hoverDisplays, style);
    if (Boolean(rest.hidden) === Boolean(hov.hidden)) return rest;
    const bestHover = winningDisplayRule(classes, hoverDisplays);
    const source = bestHover?.sourceId;
    if (source == null) return rest;
    if (rest.hidden && !hov.hidden) {
      return { ...hov, hidden: false, hoverDisplay: { source, showWhenHovered: true } };
    }
    return { ...rest, hidden: false, hoverDisplay: { source, showWhenHovered: false } };
  }
  const hoverOpacity = new Map();
  const opacityPulses = new Map();
  const transforms = new Map();
  const gridTrackClasses = new Set();

  function breakpoint(selector) {
    const motion = /^@media\s*\(\s*prefers-reduced-motion\s*:\s*(reduce|no-preference)\s*\)$/.exec(selector);
    if (motion) {
      const wantReduced = motion[1] === 'reduce';
      return () => Boolean(context()?.reducedMotion) === wantReduced;
    }
    const query = /^@(media|container)(?:\s+([\w-]+))?\s*\(\s*(?:width\s*(<=|>=|<|>)|(min|max)-width\s*:)\s*([\d.]+)px\s*\)$/.exec(selector);
    if (!query) return;
    const [, kind, name, op, bound, px] = query;
    return () => {
      const view = context();
      const actual = kind === 'media' ? view?.viewportWidth
        : view?.containerWidths?.[name] ?? view?.containerWidth;
      if (!Number.isFinite(actual)) return false;
      const limit = Number(px);
      if (op === '<') return actual < limit;
      if (op === '>') return actual > limit;
      return op === '<=' || bound === 'max' ? actual <= limit : actual >= limit;
    };
  }
  function registerBlocks(blocks, enabled) {
    for (const block of blocks) {
      if (block.kind === 'group') {
        if (!block.selectors) {
          registerBlocks(block.children, enabled);
        } else {
          const matches = breakpoint(block.selectors);
          if (matches) registerBlocks(block.children, enabled ? () => enabled() && matches() : matches);
          else recordAudit(auditState?.skippedSelectors, 'unsupported-at-rule', { reason: 'unsupported-at-rule' }, block.selectors, 8);
        }
        continue;
      }
      const layer = block.layer;
      for (const raw of block.rawSelectors) {
        indexCompiled(raw, layer, enabled);
        if (!enabled && /^\s*(?::root|body)(?:\.(?:dark|light)|\[[^\]]*\])*\s*$/.test(raw) && !/darwin|\[data-menu-material\]/.test(raw)) {
          const targetTokens = /dark/.test(raw) ? sheetDarkTokens : sheetLightTokens;
          for (const [prop, val] of Object.entries(layer)) {
            if (prop.startsWith('--')) targetTokens[prop] = val;
          }
        }
        const selector = raw.trim()
          .replace(/\\([0-9a-fA-F]{1,6})[ \t]?/g, (_, hex) => {
            const code = parseInt(hex, 16);
            return code >= 0 && code <= 0x10ffff ? String.fromCodePoint(code) : _;
          })
          .replace(/:hover:not\(:disabled\)$/, ':hover');
        // DSH-CSS[disabled] 仅提取禁用透明度，额外识别提交按钮的 [data-sending]:disabled。
        const disabled = /^\.([\w-]+(?:\[data-sending\])?):disabled$/.exec(selector);
        if (disabled && !enabled && layer.opacity !== undefined) css.set(disabled[1] + ':disabled', layer);
        const display = /^\.([\w-]+(?:\.[\w-]+)*)(:hover)?\s+\.([\w-]+)$/.exec(selector);
        const has = /^\.([\w-]+):has\(\.([\w-]+)\):hover$/.exec(selector);
        if (has) {
          if (!hoverDescendants.has(has[1])) hoverDescendants.set(has[1], []);
          hoverDescendants.get(has[1]).push({ target: has[2], layer, enabled });
        }
        if (display && layer.display) {
          const parents = display[1].split('.');
          displaySources.add(parents[0]);
          displayTargets.add(display[3]);
          displayRules.push({ parents, hover: !!display[2], target: display[3], display: layer.display,
            enabled, rank: parents.length + Number(!!display[2]), order: displayRules.length });
        }
        const siblings = /^\.([\w-]+)\s*>\s*\*\s*\+\s*\*$/.exec(selector);
        if (siblings && !enabled) css.set(siblings[1] + '>*+*', layer);
        const group = /^\.([\w-]+):hover\s+\.([\w-]+)$/.exec(selector);
        if (group && !enabled && layer.animation) hoverAnimations.set(group[2], layer.animation.split(/\s+/).at(-1));
        if (group && !enabled && layer.opacity !== undefined) {
          hoverGroups.add(group[1]);
          hoverOpacity.set(group[2], { group: group[1], value: Number(layer.opacity) });
        }
        const match = /^\.([\w-]+(?:\.[\w-]+)*(?:\[data-(?:(?:align|variant)=[\w-]+|open|error)\])?(?: svg| img| dt| dd| \.[\w-]+|:before|:after|:focus-visible|:first-child|:hover)?)$/.exec(selector);
        if (!match) continue;
        if (!cascade.has(match[1])) cascade.set(match[1], []);
        cascade.get(match[1]).push({ order: order++, layer, enabled, specificity: match[1].split('.').length });
        if (!enabled) css.set(match[1], { ...css.get(match[1]), ...layer });
        if (layer['grid-template-columns']) gridTrackClasses.add(match[1]);
        const compound = /^([\w-]+(?:\.[\w-]+)+)(?::hover|:focus-visible)?$/.exec(match[1])?.[1];
        if (compound) {
          const parts = compound.split('.');
          if (!compoundRules.has(parts[0])) compoundRules.set(parts[0], new Map());
          compoundRules.get(parts[0]).set(compound, parts);
        }
      }
    }
  }

  const seenSheets = new Set();

  function addSheet(sheet) {
    if (!sheet || seenSheets.has(sheet)) return;
    seenSheets.add(sheet);
    sheetGeneration++;
    evalCacheNoOverrides.clear();
    evalCacheByVarSig.clear();
    overrideSigByObj = new WeakMap();
    ruleVarMeta.clear();
    lastEnvKey = '';
    frameEnvSheetGen = -1;
    const parsed = getParsedSheet(sheet);
    for (const [name, pulse] of parsed.pulses) opacityPulses.set(name, pulse);
    for (const [name, frames] of parsed.keyframeTransforms) transforms.set(name, frames);
    // Project top-level rules and supported pointer styles. GPUI owns the
    // responsive layout and system preferences.
    registerBlocks(parsed.blocks);
    if (auditState) {
      auditState.sheetsScanned++;
      const scanBlocks = blocks => {
        for (const block of blocks) {
          if (block.kind === 'group') {
            scanBlocks(block.children);
          } else {
            auditState.staticRulesScanned++;
            evaluateLayers([block.layer]);
          }
        }
      };
      scanBlocks(parsed.blocks);
    }
  }

  const { lightTokens, darkTokens } = getBaseThemeTokens(themeSheets);
  const sheetLightTokens = {};
  const sheetDarkTokens = {};

  function token(key, limit = 8, overrides) {
    const dark = context()?.dark;
    const value = overrides?.[key]
      ?? (dark ? (sheetDarkTokens[key] ?? darkTokens[key]) : undefined)
      ?? sheetLightTokens[key]
      ?? lightTokens[key];
    if (!value || !limit) return undefined;
    // DSH-ADAPT[menu-fill] 当前宿主未绘制背景模糊。使用这两个变量的所有菜单均去掉透明度，防止正文透出。
    if (key === '--dsw-menu-surface-fill' || key === '--dsw-specific-menu') {
      const tint = color(value);
      if (tint !== undefined) return '#' + (tint >>> 8).toString(16).padStart(6, '0');
    }
    const ref = /^var\((--[\w-]+)\)$/.exec(value);
    return ref ? token(ref[1], limit - 1, overrides) : value;
  }

  function mixedToken(key) {
    const value = token(key);
    if (!value) return value;
    return evalColorMixParts(value, raw => {
      const ref = /^var\((--[\w-]+)\)$/.exec(raw.trim());
      return ref ? token(ref[1]) : raw;
    }) ?? value;
  }

  function paintValue(value, overrides) {
    if (typeof value === 'string' && /color-mix\(/i.test(value)) {
      const mixed = evalColorMixParts(value, raw => paintValue(raw.trim(), overrides));
      if (mixed) return mixed;
    }
    const ref = /^var\((--[\w-]+)(?:,\s*([^()]+))?\)$/.exec(value);
    if (!ref) return value;
    // A container variable may be provided by the surrounding GPUI layout.
    // Only use a fallback here for theme tokens or a complete scoped sheet.
    const fallback = overrides || ref[1].startsWith('--dsw-') ? ref[2]?.trim() : undefined;
    return token(ref[1], 8, overrides) ?? fallback;
  }

  function contentMetrics(value) {
    if (!value.includes('--dsh-content-font-')) return value;
    const size = context()?.fontSize ?? 14;
    return value.replace(/var\(--dsh-content-font-(size|delta)(-secondary)?(?:\s*,\s*[^()]+)?\)/g,
      (_, metric, secondary) => {
        if (metric === 'delta') return (size - 14) + 'px';
        return (secondary ? Math.max(12, size - 1) : size) + 'px';
      }).replace(/calc\(\s*(-?[\d.]+)px\s*([+-])\s*(-?[\d.]+)px\s*\)/g,
      (_, base, op, delta) => (Number(base) + (op === '+' ? 1 : -1) * Number(delta)) + 'px');
  }

  function parseFontShorthand(rawValue) {
    if (!rawValue || typeof rawValue !== 'string') return undefined;
    const tokens = splitTopLevel(rawValue.trim(), ' ');
    if (!tokens.length) return undefined;
    let italic;
    let weight;
    let sizeIdx = -1;
    let fontSize;
    let lineHeightRaw;
    for (let i = 0; i < tokens.length; i++) {
      const tok = tokens[i];
      const lower = tok.toLowerCase();
      if (lower === 'italic' || lower === 'oblique') {
        italic = true;
        continue;
      }
      if (lower === 'bold') {
        weight = 700;
        continue;
      }
      if (lower === 'normal') {
        continue;
      }
      if (/^[1-9]00$/.test(tok) && sizeIdx < 0) {
        weight = Number.parseInt(tok, 10);
        continue;
      }
      const sizeMatch = /^([\d.]+(?:px|rem|em))(?:\/([\d.]+(?:px|rem|em|%)?))?$/i.exec(tok);
      if (sizeMatch) {
        fontSize = sizeMatch[1];
        lineHeightRaw = sizeMatch[2];
        sizeIdx = i;
        if (!lineHeightRaw && tokens[i + 1] === '/' && tokens[i + 2]) {
          lineHeightRaw = tokens[i + 2];
          sizeIdx = i + 2;
        }
        break;
      }
    }
    if (!fontSize) return undefined;
    const family = tokens.slice(sizeIdx + 1).join(' ');
    return { italic, weight, fontSize, lineHeightRaw, family };
  }

  function evalDimensionWithCalc(key, raw, value, style, pxKey, fracKey, calcKey, fontSize) {
    if (typeof value === 'string' && /^calc\(/i.test(value.trim()) && value.includes('%')) {
      const parsed = parseLinearLengthSpec(value, fontSize);
      if (parsed?.kind === 'calc') {
        delete style[pxKey];
        delete style[fracKey];
        style[calcKey] = parsed;
        return true;
      }
    }
    delete style[calcKey];
    return false;
  }

  function evaluateLayers(layers, overrides) {
    const style = {};
    const custom = Object.assign({}, ...layers);
    const resolveVarExpr = (raw, extra = {}) => {
      let val = contentMetrics(raw);
      for (let pass = 0; pass < 8 && val.includes('var('); pass++) {
        const next = replaceVarCalls(val, (expr, name, fallback) =>
          extra[name] ?? custom[name] ?? overrides?.[name] ?? context()?.cssVariables?.[name] ?? token(name) ?? (fallback !== undefined ? fallback : expr));
        if (next === val || next.length > 8192) break;
        val = next;
      }
      if (/color-mix\(/i.test(val)) {
        val = evalColorMixParts(val, rawColor => resolveVarExpr(rawColor)) ?? val;
      }
      if (auditState && val.includes('var(--')) {
        for (const match of val.matchAll(/var\((--[\w-]+)/g)) {
          recordAudit(auditState.unresolvedVars, match[1], { name: match[1] }, `${match[1]} <= ${raw}`, 5);
        }
      }
      return val;
    };

    let resolvedTextColor = overrides?.$currentColor;
    let hasMaxWidth100 = false;
    let explicitWidth = false;
    const inferGridFullWidth = () => {
      if (!explicitWidth) {
        style.fullWidth = true;
        style[GRID_AUTO_FULL_WIDTH] = true;
      }
    };
    const clearAutoGridFullWidth = () => {
      if (style[GRID_AUTO_FULL_WIDTH]) {
        delete style.fullWidth;
        delete style[GRID_AUTO_FULL_WIDTH];
      }
    };
    const parentFontSize = Number.isFinite(overrides?.$fontSize) && overrides.$fontSize > 0
      ? overrides.$fontSize
      : (context()?.fontSize ?? 14);
    let effectiveFontSize = parentFontSize;
    if (custom['font-size']) {
      const fsVal = reduceLengths(resolveVarExpr(custom['font-size']), context()?.viewportWidth ?? 960, context()?.viewportHeight, parentFontSize, undefined, context()?.containerWidth);
      if (/^[\d.]+px$/i.test(fsVal)) effectiveFontSize = Number.parseFloat(fsVal);
    } else if (custom.font) {
      const parsedFont = parseFontShorthand(resolveVarExpr(custom.font));
      if (parsedFont?.fontSize) {
        const fsVal = reduceLengths(parsedFont.fontSize, context()?.viewportWidth ?? 960, context()?.viewportHeight, parentFontSize, undefined, context()?.containerWidth);
        if (/^[\d.]+px$/i.test(fsVal)) effectiveFontSize = Number.parseFloat(fsVal);
      }
    }
    let effectiveLineHeight;
    if (custom['line-height']) {
      const lhVal = reduceLengths(resolveVarExpr(custom['line-height']), context()?.viewportWidth ?? 960, context()?.viewportHeight, effectiveFontSize, undefined, context()?.containerWidth);
      if (/^[\d.]+px$/i.test(lhVal)) effectiveLineHeight = Number.parseFloat(lhVal);
    }
    if (custom.color) {
      const c = resolveVarExpr(custom.color);
      if (c && c !== 'inherit' && c !== 'currentColor') resolvedTextColor = c;
    }

    for (const rules of layers) {
      for (const [key, raw] of Object.entries(rules)) {
        if (key.startsWith('--')) continue;
        let value = resolveVarExpr(raw);
        if (key === 'max-width' || key === 'max-height') {
          const limit = value.match(/100d?v([wh])\s*-\s*([\d.]+)px/);
          if (limit?.[1] === 'w' && key === 'max-width') style.viewportInsetX = Number(limit[2]);
          if (limit?.[1] === 'h' && key === 'max-height') style.viewportInsetY = Number(limit[2]);
        }
        value = reduceLengths(
          value,
          context()?.viewportWidth ?? 960,
          context()?.viewportHeight,
          key === 'font-size' ? parentFontSize : effectiveFontSize,
          effectiveLineHeight,
          context()?.containerWidth,
        );
        if (value === 'currentColor' && resolvedTextColor) value = resolvedTextColor;
        const auditBefore = auditState && AUDIT_HANDLED_VALUE_PROPS.has(key)
          ? JSON.stringify(style)
          : undefined;
        let auditDropped = false;
        switch (key) {
          case 'display':
            if (value === 'grid' || value === 'inline-grid') {
              style.displayMode = 'grid';
              // Without tracks, CSS places each item in a new implicit row.
              // Keep intrinsic row heights instead of dividing the space evenly.
              const colsRaw = custom['grid-template-columns'];
              const repeat = colsRaw && /^repeat\((\d+|auto-(?:fit|fill)),/i.exec(colsRaw);
              const cols = repeat
                ? (repeat[1].toLowerCase().startsWith('auto') ? 2 : Number(repeat[1]))
                : (colsRaw ? splitTopLevel(colsRaw, ' ').length : 0);
              style.flexDirection = cols >= 2 || custom['grid-auto-flow'] === 'column'
                ? 'row' : 'column';
            } else if (value === 'flex' || value === 'inline-flex') {
              style.displayMode = 'flex';
              style.flexDirection ??= 'row';
              if (value === 'inline-flex' && !style.flexGrow) style.flexNone ??= true;
            } else if (value === '-webkit-box') {
              style.displayMode = 'flex';
              style.flexDirection ??= 'column';
            } else if (value === 'block' || value === 'flow-root' || value === 'list-item') {
              style.displayMode = 'block';
            }
            if (value === 'initial') {
              style.hidden = false;
              style.contents = false;
            } else {
              style.hidden = value === 'none';
              style.contents = value === 'contents';
            }
            break;
          case 'box-sizing':
            if (value === 'content-box' || value === 'border-box') style.boxSizing = value;
            break;
          case 'order': {
            const ord = Number.parseInt(value, 10);
            if (Number.isFinite(ord)) style.order = ord;
            break;
          }
          case 'aspect-ratio': {
            if (value === 'auto') {
              delete style.aspectRatio;
            } else if (value.includes('/')) {
              const [num, den] = value.split('/').map(s => Number.parseFloat(s.trim()));
              if (Number.isFinite(num) && Number.isFinite(den) && num > 0 && den > 0) style.aspectRatio = num / den;
            } else {
              const ratio = Number.parseFloat(value);
              if (Number.isFinite(ratio) && ratio > 0) style.aspectRatio = ratio;
            }
            break;
          }
          case 'grid-template': {
            const parsedTemplate = parseGridTemplateShorthand(value);
            if (parsedTemplate) {
              if (parsedTemplate.gridTemplateAreas) style.gridTemplateAreas = parsedTemplate.gridTemplateAreas;
              if (parsedTemplate.gridTemplateRows) style.gridTemplateRows = parsedTemplate.gridTemplateRows;
              if (parsedTemplate.gridTemplateColumnsRaw) {
                delete style.gridColumns;
                style.gridTemplateColumnsRaw = parsedTemplate.gridTemplateColumnsRaw;
              }
            }
            break;
          }
          case 'grid-template-rows':
            if (value && value !== 'none') style.gridTemplateRows = value;
            else delete style.gridTemplateRows;
            break;
          case 'grid-template-areas':
            if (value && value !== 'none') style.gridTemplateAreas = value;
            else delete style.gridTemplateAreas;
            break;
          case 'grid-auto-columns':
            if (value && value !== 'auto' && value !== 'none') style.gridAutoColumns = value;
            else delete style.gridAutoColumns;
            break;
          case 'grid-auto-rows':
            if (value && value !== 'auto' && value !== 'none') style.gridAutoRows = value;
            else delete style.gridAutoRows;
            break;
          case 'grid-auto-flow':
            if (value) style.gridAutoFlow = value;
            break;
          case 'grid-column':
            if (value && value !== 'auto') style.gridColumn = value;
            else delete style.gridColumn;
            break;
          case 'grid-row':
            if (value && value !== 'auto') style.gridRow = value;
            else delete style.gridRow;
            break;
          case 'grid-area':
            if (value && value !== 'auto') style.gridArea = value;
            else delete style.gridArea;
            break;
          case 'align-content':
            if (value) style.alignContent = value;
            break;
          case 'justify-items':
            if (value) style.justifyItems = value;
            break;
          case 'visibility': style.hidden = value === 'hidden'; break;
          case 'opacity': {
            const num = Number(value);
            if (Number.isFinite(num)) style.opacity = num;
            break;
          }
          case 'flex-direction': style.flexDirection = value; break;
          case 'align-items': style.alignItems = value; break;
          case 'align-self': style.alignSelf = value; break;
          case 'place-items':
            if (value === 'center') {
              style.alignItems = 'center';
              style.justifyContent = 'center';
            }
            break;
          case 'justify-content': style.justifyContent = value; break;
          case 'flex-wrap': style.flexWrap = value; break;
          case 'flex-flow': {
            for (const tok of splitTopLevel(value, ' ')) {
              if (tok === 'row' || tok === 'row-reverse' || tok === 'column' || tok === 'column-reverse') {
                style.flexDirection = tok;
              } else if (tok === 'wrap' || tok === 'nowrap' || tok === 'wrap-reverse') {
                style.flexWrap = tok;
              }
            }
            break;
          }
          case 'grid-template-columns': {
            const autoRepeat = /^repeat\((auto-fill|auto-fit),\s*minmax\(([\d.]+)px,\s*1fr\)\)$/.exec(value);
            const columns = /^repeat\((\d+),\s*(?:minmax\(|1fr\))/.exec(value);
            if (autoRepeat) {
              const available = Math.min(620, Math.max(280, (context()?.viewportWidth ?? 960) - 260));
              style.gridColumns = Math.max(1, Math.floor(available / Math.max(1, Number(autoRepeat[2]))));
              style.gridTemplateColumnsRaw = value;
              inferGridFullWidth();
            } else if (/^repeat\((?:auto-fill|auto-fit)\b/i.test(value)) {
              delete style.gridColumns;
              style.gridTemplateColumnsRaw = value;
              inferGridFullWidth();
            } else if (columns) {
              style.gridColumns = Number(columns[1]);
              delete style.gridTemplateColumnsRaw;
              inferGridFullWidth();
            } else {
              const tracks = splitTopLevel(value, ' ');
              if (tracks.length === 1 && /^minmax\(0,\s*(?:1fr|100%)\)$/.test(tracks[0])) {
                delete style.gridColumns;
                style.gridTemplateColumnsRaw = value;
                style.flexDirection = 'column';
                inferGridFullWidth();
              } else if (tracks.length === 1 && /^minmax\(max-content,\s*(?:1fr|100%)\)$/.test(tracks[0])) {
                delete style.gridColumns;
                style.gridTemplateColumnsRaw = value;
                style.flexDirection = 'column';
                inferGridFullWidth();
              } else if (tracks.length === 1 && /^(?:1fr|100%)$/.test(tracks[0])) {
                delete style.gridColumns;
                style.gridTemplateColumnsRaw = value;
                style.flexDirection = 'column';
                inferGridFullWidth();
              } else if (tracks.length >= 2 && tracks.every(track => /^(?:minmax\([^()]+\)|1fr)$/.test(track))) {
                style.gridColumns = tracks.length;
                delete style.gridTemplateColumnsRaw;
                clearAutoGridFullWidth();
              } else if (tracks.length >= 2 && tracks.some(track => /fr\)?$/.test(track))) {
                delete style.gridColumns;
                style.gridTemplateColumnsRaw = value;
                inferGridFullWidth();
              } else if (value && value !== 'none') {
                style.gridTemplateColumnsRaw = value;
                clearAutoGridFullWidth();
              }
            }
            break;
          }
          case 'width': {
            explicitWidth = true;
            delete style[GRID_AUTO_FULL_WIDTH];
            const cap = /^min\(([\d.]+)px,\s*100(?:%|cqw)\)$|^min\(100(?:%|cqw),\s*([\d.]+)px\)$/.exec(value);
            const clampRange = /^clamp\(([\d.]+)px,\s*([\d.]+)%,\s*([\d.]+)px\)$/.exec(value);
            if (value === 'auto' || value === 'max-content' || value === 'fit-content' || value === 'min-content') {
              style.width = undefined;
              style.fullWidth = undefined;
              style.widthFraction = undefined;
              delete style.widthCalc;
            } else if (clampRange) {
              delete style.width;
              delete style.fullWidth;
              delete style.widthCalc;
              style.minWidth = Number.parseFloat(clampRange[1]);
              style.widthFraction = Number.parseFloat(clampRange[2]) / 100;
              style.maxWidth = Number.parseFloat(clampRange[3]);
            } else if (cap) {
              delete style.width;
              delete style.widthFraction;
              delete style.widthCalc;
              style.fullWidth = true;
              style.maxWidth = Number.parseFloat(cap[1] ?? cap[2]);
            } else if (value === '100%' || value === '100cqw' || /^calc\((?:100%|100vw|100cqw)\s*\+/.test(value) || value === '100vw') {
              delete style.widthCalc;
              style.fullWidth = true;
            } else if (evalDimensionWithCalc(key, raw, value, style, 'width', 'widthFraction', 'widthCalc', effectiveFontSize)) {
              delete style.fullWidth;
            } else if (value?.endsWith('px')) style.width = Number.parseFloat(value);
            else if (value?.endsWith('em') && !value.endsWith('rem')) style.width = Number.parseFloat(value) * effectiveFontSize;
            else if (value?.endsWith('%')) style.widthFraction = Number.parseFloat(value) / 100;
            else if (/^min\([\d.]+px,\s*(?:calc\()?100vw/.test(value)) style.width = Number.parseFloat(value.slice(4));
            break;
          }
          case 'min-width': {
            const cap = /^min\(([\d.]+)px,\s*100%\)$|^min\(100%,\s*([\d.]+)px\)$/.exec(value);
            if (cap) {
              delete style.minWidthCalc;
              delete style.minWidthFraction;
              style.minWidth = Number.parseFloat(cap[1] ?? cap[2]);
            } else if (evalDimensionWithCalc(key, raw, value, style, 'minWidth', 'minWidthFraction', 'minWidthCalc', effectiveFontSize)) {
              // preserved as linear calc
            } else if (value === '0' || value.endsWith('px')) {
              delete style.minWidthFraction;
              style.minWidth = Number.parseFloat(value);
            } else if (value.endsWith('%')) {
              delete style.minWidth;
              style.minWidthFraction = Number.parseFloat(value) / 100;
            } else if (/^min\([\d.]+px,\s*100vw/.test(value)) style.viewportMinWidth = Number.parseFloat(value.slice(4));
            break;
          }
          case 'max-width': {
            const cap = /^min\(100%,\s*([\d.]+)px\)$|^min\(([\d.]+)px,\s*100%\)$/.exec(value);
            if (cap || value.endsWith('px') || value === '0') {
              hasMaxWidth100 = false;
              delete style.maxWidthFraction;
              delete style.maxWidthCalc;
              style.maxWidth = Number.parseFloat(cap?.[1] ?? cap?.[2] ?? value);
            } else if (evalDimensionWithCalc(key, raw, value, style, 'maxWidth', 'maxWidthFraction', 'maxWidthCalc', effectiveFontSize)) {
              hasMaxWidth100 = false;
            } else if (value.endsWith('%')) {
              const fraction = Number.parseFloat(value) / 100;
              delete style.maxWidth;
              if (fraction > 0 && fraction < 1) {
                hasMaxWidth100 = false;
                style.maxWidthFraction = fraction;
              } else {
                hasMaxWidth100 = value === '100%';
                delete style.maxWidthFraction;
              }
            } else if (value === 'none') {
              hasMaxWidth100 = false;
              delete style.maxWidth;
              delete style.maxWidthFraction;
              delete style.maxWidthCalc;
            }
            const fraction = /^min\((?:calc\(var\(--dsh-chat-content-width,\s*[\d.]+px\)\s*\*\s*([\d.]+)\)|var\(--dsh-chat-bubble-max-width,\s*calc\([\d.]+px\s*\*\s*([\d.]+)\)\)),\s*([\d.]+)%\)$/.exec(raw)
              ?? /^min\((?:calc\(var\(--dsh-chat-content-width,\s*[\d.]+px\)\s*\*\s*([\d.]+)\)|var\(--dsh-chat-bubble-max-width,\s*calc\([\d.]+px\s*\*\s*([\d.]+)\)\)),\s*([\d.]+)%\)$/.exec(value);
            if (fraction) {
              hasMaxWidth100 = false;
              delete style.maxWidth;
              delete style.maxWidthCalc;
              style.maxWidthFraction = Math.min(Number(fraction[1] ?? fraction[2]), Number(fraction[3]) / 100);
            }
            break;
          }
          case 'height': {
            const cap = /^min\(([\d.]+)px,\s*100%\)$|^min\(100%,\s*([\d.]+)px\)$/.exec(value);
            const clampRange = /^clamp\(([\d.]+)px,\s*([\d.]+)%,\s*([\d.]+)px\)$/.exec(value);
            if (value === 'auto' || value === 'fit-content' || value === 'max-content' || value === 'min-content') {
              style.height = undefined;
              style.heightFraction = undefined;
              delete style.heightCalc;
            } else if (cap) {
              delete style.height;
              delete style.heightCalc;
              style.heightFraction = 1;
              style.maxHeight = Number.parseFloat(cap[1] ?? cap[2]);
            } else if (clampRange) {
              delete style.height;
              delete style.heightCalc;
              style.minHeight = Number.parseFloat(clampRange[1]);
              style.heightFraction = Number.parseFloat(clampRange[2]) / 100;
              style.maxHeight = Number.parseFloat(clampRange[3]);
            } else if (value === '100%') {
              delete style.heightCalc;
              style.heightFraction = 1;
              style.minHeight ??= 0;
            } else if (evalDimensionWithCalc(key, raw, value, style, 'height', 'heightFraction', 'heightCalc', effectiveFontSize)) {
              // preserved as linear calc
            } else if (value?.endsWith('px')) style.height = Number.parseFloat(value);
            else if (value?.endsWith('em') && !value.endsWith('rem')) style.height = Number.parseFloat(value) * effectiveFontSize;
            else if (value?.endsWith('%')) {
              delete style.height;
              delete style.heightCalc;
              style.heightFraction = Number.parseFloat(value) / 100;
            }
            break;
          }
          case 'min-height':
            if (evalDimensionWithCalc(key, raw, value, style, 'minHeight', 'minHeightFraction', 'minHeightCalc', effectiveFontSize)) {
              // preserved as linear calc
            } else if (value === '0' || value?.endsWith('px')) style.minHeight = Number.parseFloat(value);
            break;
          case 'max-height': {
            const cap = /^min\(([\d.]+)px,\s*100%\)$|^min\(100%,\s*([\d.]+)px\)$/.exec(value);
            if (value === 'none') {
              delete style.maxHeight;
              delete style.maxHeightFraction;
              delete style.maxHeightCalc;
            } else if (cap) {
              delete style.maxHeightFraction;
              delete style.maxHeightCalc;
              style.maxHeight = Number.parseFloat(cap[1] ?? cap[2]);
            } else if (value?.endsWith('px')) {
              delete style.maxHeightFraction;
              delete style.maxHeightCalc;
              style.maxHeight = Number.parseFloat(value);
            } else if (evalDimensionWithCalc(key, raw, value, style, 'maxHeight', 'maxHeightFraction', 'maxHeightCalc', effectiveFontSize)) {
              // preserved as linear calc
            } else if (value?.endsWith('%')) {
              const fraction = Number.parseFloat(value) / 100;
              if (fraction > 0 && fraction <= 1) {
                delete style.maxHeight;
                style.maxHeightFraction = fraction;
              }
            } else if (/^min\(([\d.]+)px,\s*([\d.]+)d?vh\)/.test(value)) {
              const m = /^min\(([\d.]+)px,\s*([\d.]+)d?vh\)/.exec(value);
              const pxCap = Number.parseFloat(m[1]);
              const vhFrac = Number.parseFloat(m[2]) / 100;
              const vhPx = context()?.viewportHeight;
              delete style.maxHeightFraction;
              delete style.maxHeightCalc;
              style.maxHeight = Number.isFinite(vhPx) && vhPx > 0
                ? Math.min(pxCap, vhPx * vhFrac)
                : pxCap;
            } else if (/^min\([\d.]+px,\s*100d?vh/.test(value)) {
              delete style.maxHeightFraction;
              delete style.maxHeightCalc;
              style.maxHeight = Number.parseFloat(value.slice(4));
            }
            break;
          }
          case 'flex-basis':
            if (value === 'auto') {
              delete style.flexBasisFraction;
              delete style.flexBasisPx;
            } else if (value?.endsWith('%')) {
              delete style.flexBasisPx;
              style.flexBasisFraction = Number.parseFloat(value) / 100;
            } else if (value === '0' || /^-?[\d.]+px$/.test(value)) {
              delete style.flexBasisFraction;
              style.flexBasisPx = Number.parseFloat(value);
            }
            break;
          case 'flex-grow': {
            const grow = Number(value);
            if (Number.isFinite(grow) && grow > 0) style.flexGrow = grow === 1 ? true : grow;
            else if (grow === 0) delete style.flexGrow;
            break;
          }
          case 'flex-shrink': {
            const shrink = Number(value);
            if (Number.isFinite(shrink) && shrink >= 0) {
              style.flexShrink = shrink;
              if (shrink === 0) style.flexNone = true;
              else delete style.flexNone;
            }
            break;
          }
          case 'flex': {
            delete style.flexBasisFraction;
            delete style.flexBasisPx;
            if (value === '0 1 auto' || value === '0 auto') {
              delete style.flexGrow;
              delete style.flexNone;
            } else if (/^[\d.]+$/.test(value)) {
              const grow = Number(value);
              if (grow > 0) {
                style.flexGrow = grow === 1 ? true : grow;
                delete style.flexNone;
                style.minWidth ??= 0;
              } else {
                delete style.flexGrow;
              }
            } else if (/^[\d.]+px$/.test(value)) {
              style.flexGrow = true;
              style.minWidth ??= 0;
            } else if (/^[\d.]+%$/.test(value)) {
              style.flexBasisFraction = Number.parseFloat(value) / 100;
            } else if (/^0 (?:0 )?([\d.]+)px$/.test(value)) {
              style.flexNone = true;
              style.flexBasisPx = Number.parseFloat(/^0 (?:0 )?([\d.]+)px$/.exec(value)[1]);
            } else if (/^0 (?:0 )?([\d.]+)%$/.test(value)) {
              style.flexNone = true;
              style.flexBasisFraction = Number.parseFloat(/^0 (?:0 )?([\d.]+)%$/.exec(value)[1]) / 100;
            } else {
              if (value === 'auto' || value?.startsWith('1 ')) {
                style.flexGrow = true;
                delete style.flexNone;
              } else if (/^([\d.]+)\s/.test(value)) {
                const grow = Number(/^([\d.]+)\s/.exec(value)[1]);
                if (grow > 0) {
                  style.flexGrow = grow === 1 ? true : grow;
                  delete style.flexNone;
                }
              }
              if (value === 'none' || value === '0 0 auto') style.flexNone = true;
            }
            break;
          }
          case 'text-align':
            if (value === 'right') {
              style.textRight = true;
              delete style.textCenter;
            } else if (value === 'center') {
              style.textCenter = true;
              delete style.textRight;
            } else if (value === 'left' || value === 'start') {
              delete style.textRight;
              delete style.textCenter;
            }
            break;
          case 'cursor': {
            const keyword = String(value ?? '').replace(/\s*!important\s*$/i, '').trim().toLowerCase();
            if (keyword === 'auto') {
              delete style.cursor;
            } else if (
              keyword === 'default' || keyword === 'pointer' || keyword === 'text'
              || keyword === 'crosshair' || keyword === 'grab' || keyword === 'grabbing'
              || keyword === 'not-allowed' || keyword === 'col-resize' || keyword === 'row-resize'
              || keyword === 'ew-resize' || keyword === 'ns-resize' || keyword === 'nesw-resize'
              || keyword === 'nwse-resize' || keyword === 'move' || keyword === 'none'
            ) {
              style.cursor = keyword;
            }
            break;
          }
          case 'white-space':
            if (value === 'nowrap' || value === 'pre') style.noWrap = true;
            else if (value === 'normal' || value === 'pre-wrap' || value === 'pre-line') style.noWrap = false;
            break;
          case 'word-break':
            if (value === 'break-word' || value === 'break-all') style.flattenText = true;
            break;
          case 'place-self':
          case 'justify-self':
            if (value === 'center' || value === 'flex-start' || value === 'flex-end' || value === 'stretch') {
              style.alignSelf = value;
            } else if (value === 'start') {
              style.alignSelf = 'flex-start';
            } else if (value === 'end') {
              style.alignSelf = 'flex-end';
            }
            break;
          case 'line-clamp':
          case '-webkit-line-clamp': {
            const parsed = Number.parseInt(value, 10);
            if (Number.isFinite(parsed) && parsed > 0) style.lineClamp = parsed;
            break;
          }
          case 'anchor-name':
            if (value && value !== 'none') style.anchorName = value;
            break;
          case 'position-anchor':
            if (value && value !== 'auto') style.positionAnchor = value;
            break;
          case 'mask-image':
          case '-webkit-mask-image': {
            // Degrade horizontal right-edge fade masks into explicit right padding + clip
            // so overlaid right-corner controls (e.g. tab close × buttons) never overlap text.
            const twoStop = /linear-gradient\(\s*(?:90deg|to\s+right)[\s\S]*calc\(\s*100%\s*-\s*([\d.]+)px\s*\)[\s\S]*calc\(\s*100%\s*-\s*([\d.]+)px\s*\)/i.exec(value);
            const oneStop = !twoStop && /linear-gradient\(\s*(?:90deg|to\s+right)[\s\S]*calc\(\s*100%\s*-\s*([\d.]+)px\s*\)/i.exec(value);
            if (twoStop) {
              const reserve = Math.round((Number(twoStop[1]) + Number(twoStop[2])) / 2);
              style.paddingRight = Math.max(style.paddingRight ?? 0, reserve);
              style.clip = true;
            } else if (oneStop) {
              const reserve = Math.max(0, Math.round(Number(oneStop[1]) - 4));
              if (reserve > 0) style.paddingRight = Math.max(style.paddingRight ?? 0, reserve);
              style.clip = true;
            }
            break;
          }
          case 'object-fit': style.objectFit = value; break;
          case 'overflow-wrap': if (value === 'anywhere' || value === 'break-word') style.flattenText = true; break;
          case 'text-overflow':
            if (value === 'ellipsis') {
              // DSH-CSS[ellipsis] 既有降级。省略号改成单行裁剪，可能丢失末尾提示。
              // Windows GPUI 0.2.2 can split a UTF-8 run when shaping its
              // generated ellipsis during a narrow measurement pass.
              style.noWrap = true;
              style.clip = true;
            }
            break;
          case 'padding':
          case 'margin': {
            // Keep the known sides when a container supplies the remaining
            // clearance. Parentheses can contain spaces and nested variables.
            const rawEdges = splitTopLevel(value, ' ');
            if (key === 'margin' && rawEdges.length >= 2 && (
              (rawEdges.length <= 3 && rawEdges[1] === 'auto') ||
              (rawEdges.length === 4 && rawEdges[1] === 'auto' && rawEdges[3] === 'auto')
            )) {
              style.alignSelf ??= 'center';
              if (style.width == null && style.widthFraction == null) style.fullWidth ??= true;
            }
            const edges = rawEdges.map(tok => /^-?[\d.]+(?:px)?$/.test(tok) ? Number.parseFloat(tok) : null);
            if (edges.length <= 4 && edges.some(edge => edge != null)) {
              style[key] = edges.map(edge => edge ?? 0);
              if (key === 'padding') {
                delete style.paddingInline;
                delete style.paddingTop;
                delete style.paddingRight;
                delete style.paddingBottom;
                delete style.paddingLeft;
              }
            }
            break;
          }
          case 'padding-inline':
            if (value === '0' || /^[\d.]+px$/.test(value)) {
              const px = Number.parseFloat(value);
              style.paddingInline = px;
              style.paddingLeft = px;
              style.paddingRight = px;
            }
            break;
          case 'padding-inline-start':
          case 'padding-left':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.paddingLeft = Number.parseFloat(value);
            break;
          case 'padding-inline-end':
          case 'padding-right':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.paddingRight = Number.parseFloat(value);
            break;
          case 'padding-block': {
            const parts = splitTopLevel(value, ' ');
            if (parts.length >= 1 && parts.length <= 2 && parts.every(p => p === '0' || /^[\d.]+px$/.test(p))) {
              style.paddingTop = Number.parseFloat(parts[0]);
              style.paddingBottom = Number.parseFloat(parts[1] ?? parts[0]);
            }
            break;
          }
          case 'padding-top':
          case 'padding-block-start':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.paddingTop = Number.parseFloat(value);
            break;
          case 'padding-bottom':
          case 'padding-block-end':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.paddingBottom = Number.parseFloat(value);
            break;
          case 'margin-inline': {
            const parts = splitTopLevel(value, ' ');
            if (parts.length >= 1 && parts.length <= 2) {
              const [leftRaw, rightRaw = leftRaw] = parts;
              if (leftRaw === 'auto' && rightRaw === 'auto') {
                style.alignSelf ??= 'center';
                if (style.width == null && style.widthFraction == null) style.fullWidth ??= true;
              } else {
                if (leftRaw === 'auto') { style.marginLeftAuto = true; delete style.marginLeft; }
                else if (leftRaw === '0' || /^-?[\d.]+px$/.test(leftRaw)) { style.marginLeft = Number.parseFloat(leftRaw); delete style.marginLeftAuto; }
                if (rightRaw === 'auto') { style.marginRightAuto = true; delete style.marginRight; }
                else if (rightRaw === '0' || /^-?[\d.]+px$/.test(rightRaw)) { style.marginRight = Number.parseFloat(rightRaw); delete style.marginRightAuto; }
              }
            }
            break;
          }
          case 'margin-block': {
            const parts = splitTopLevel(value, ' ');
            if (parts.length >= 1 && parts.length <= 2 && parts.every(p => p === '0' || /^-?[\d.]+px$/.test(p))) {
              style.marginTop = Number.parseFloat(parts[0]);
              style.marginBottom = Number.parseFloat(parts[1] ?? parts[0]);
            }
            break;
          }
          case 'margin-top':
          case 'margin-block-start':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.marginTop = Number.parseFloat(value);
            break;
          case 'margin-inline-end':
          case 'margin-right':
            if (value === 'auto') {
              style.marginRightAuto = true;
              delete style.marginRight;
            } else if (value === '0' || /^-?[\d.]+px$/.test(value)) {
              style.marginRight = Number.parseFloat(value);
              delete style.marginRightAuto;
            }
            break;
          case 'margin-bottom':
          case 'margin-block-end':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.marginBottom = Number.parseFloat(value);
            break;
          case 'margin-inline-start':
          case 'margin-left':
            if (value === 'auto') {
              style.marginLeftAuto = true;
              delete style.marginLeft;
            } else if (value === '0' || /^-?[\d.]+px$/.test(value)) {
              style.marginLeft = Number.parseFloat(value);
              delete style.marginLeftAuto;
            }
            break;
          case 'border-radius': {
            if (value === '50%') {
              style.radius = 9999;
              delete style.corners;
            } else {
              const parts = splitTopLevel(value, ' ');
              if (parts.length >= 2 && parts.length <= 4 && parts.every(p => p === '0' || /^[\d.]+px$/.test(p))) {
                const ns = parts.map(Number.parseFloat);
                const [tl, tr = tl, br = tl, bl = tr] = ns;
                style.corners = [tl, tr, br, bl];
                delete style.radius;
              } else {
                const n = Number.parseFloat(value);
                if (Number.isFinite(n)) {
                  style.radius = n;
                  delete style.corners;
                }
              }
            }
            break;
          }
          case 'border-top-left-radius': case 'border-top-right-radius':
          case 'border-bottom-right-radius': case 'border-bottom-left-radius': {
            if (!/^(?:0|[\d.]+px)$/.test(value)) break;
            const index = ['top-left', 'top-right', 'bottom-right', 'bottom-left'].indexOf(key.slice(7, -7));
            style.corners ??= [null, null, null, null];
            style.corners[index] = Number.parseFloat(value);
            break;
          }
          case 'gap': {
            const [row, column] = value.split(/\s+/).map(Number.parseFloat);
            if (Number.isFinite(row)) style.gap = row;
            if (Number.isFinite(column)) style.columnGap = column;
            delete style.rowGap;
            break;
          }
          case 'column-gap':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.columnGap = Number.parseFloat(value);
            break;
          case 'row-gap':
            if (value === '0' || /^[\d.]+px$/.test(value)) style.rowGap = Number.parseFloat(value);
            break;
          case 'font': {
            const parsedFont = parseFontShorthand(value);
            if (parsedFont) {
              if (parsedFont.italic) style.italic = true;
              if (parsedFont.weight !== undefined) style.fontWeight = parsedFont.weight;
              const fsVal = reduceLengths(parsedFont.fontSize, context()?.viewportWidth ?? 960, context()?.viewportHeight, parentFontSize, undefined, context()?.containerWidth);
              if (/^[\d.]+px$/i.test(fsVal)) {
                style.fontSize = Number.parseFloat(fsVal);
                effectiveFontSize = style.fontSize;
              }
              if (parsedFont.lineHeightRaw) {
                const lhRaw = parsedFont.lineHeightRaw;
                if (lhRaw.endsWith('px')) {
                  style.lineHeight = Number.parseFloat(lhRaw);
                  delete style.lineHeightScale;
                } else {
                  const lhNum = Number.parseFloat(lhRaw);
                  if (Number.isFinite(lhNum)) {
                    style.lineHeightScale = lhRaw.endsWith('%') ? lhNum / 100 : lhNum;
                    delete style.lineHeight;
                  }
                }
              }
              if (/code|monospace|mono/i.test(parsedFont.family)) style.monospace = true;
            }
            break;
          }
          case 'font-size':
            if (value?.endsWith('em') && !value.endsWith('rem')) style.fontSize = Number.parseFloat(value) * parentFontSize;
            else {
              const parsedFs = Number.parseFloat(value);
              if (Number.isFinite(parsedFs)) style.fontSize = parsedFs;
            }
            break;
          case 'font-weight': {
            if (value === 'bold') style.fontWeight = 700;
            else if (value === 'normal') style.fontWeight = 400;
            else {
              const weight = Number.parseFloat(value);
              if (Number.isFinite(weight)) style.fontWeight = weight;
            }
            break;
          }
          case 'font-style':
            if (value === 'italic') style.italic = true;
            else if (value === 'normal') style.italic = false;
            break;
          case 'text-decoration':
          case 'text-decoration-line':
            if (value === 'none') {
              delete style.underline;
              delete style.lineThrough;
            } else {
              if (/\bunderline\b/.test(value)) style.underline = true;
              if (/\bline-through\b/.test(value)) style.lineThrough = true;
            }
            break;
          case 'line-height': {
            const number = Number.parseFloat(value);
            if (value?.endsWith('px')) {
              style.lineHeight = number;
              delete style.lineHeightScale;
            } else if (Number.isFinite(number) && /^(?:\d*\.)?\d+(?:e[+-]?\d+)?(?:em|%)?$/i.test(value)) {
              style.lineHeightScale = value.endsWith('%') ? number / 100 : number;
              delete style.lineHeight;
            }
            break;
          }
          case 'border': {
            if (value === 'none' || value === '0' || value === '0px') {
              style.borderWidth = 0;
              style.borderColor = undefined;
              break;
            }
            const width = /^([\d.]+)px\s+/.exec(value);
            if (width) style.borderWidth = Number(width[1]);
            const ref = /var\((--[\w-]+)\)/.exec(raw);
            const parts = splitTopLevel(value, ' ');
            const tail = parts.at(-1);
            let resolved = ref ? token(ref[1], 8, overrides) : (tail === 'currentColor' && resolvedTextColor ? resolvedTextColor : color(tail) !== undefined ? tail : undefined);
            if (resolved === 'currentColor' && resolvedTextColor) resolved = resolvedTextColor;
            style.borderColor = resolved;
            if (width && (resolved === 'transparent' || resolved === '#0000')) {
              style.borderWidth = Math.max(1, style.borderWidth);
            }
            break;
          }
          case 'background': style.backgroundColor = (value === '0 0' || value === 'none') ? 'transparent' : value; break;
          case 'background-color': style.backgroundColor = value; break;
          case 'box-shadow': {
            const { layers, insetStroke } = parseBoxShadow(value);
            if (layers.length) style.boxShadow = layers;
            else delete style.boxShadow;
            if (insetStroke && style.borderColor === undefined) {
              style.borderWidth ??= insetStroke.width;
              style.borderColor = insetStroke.color;
            }
            break;
          }
          case 'fill': style.svgFill = value; break;
          case 'stroke': style.svgStroke = value; break;
          case 'stroke-width': style.svgStrokeWidth = value; break;
          case 'stroke-linecap': style.svgStrokeLinecap = value; break;
          case 'border-color': style.borderColor = value; break;
          case 'border-top':
          case 'border-bottom':
          case 'border-left':
          case 'border-right':
          case 'border-inline': {
            const sides = key === 'border-inline' ? ['left', 'right'] : [key.slice(7)];
            if (value === 'none' || value === '0' || value === '0px') {
              for (const prefix of sides) {
                style[prefix + 'BorderWidth'] = 0;
                delete style[prefix + 'BorderColor'];
              }
              break;
            }
            const border = /^([\d.]+)px\s+(?:solid|dashed)\s+(.+)$/.exec(value);
            if (border) {
              const rawColor = splitTopLevel(raw, ' ').slice(2).join(' ').trim();
              const ref = /var\((--[\w-]+)\)/.exec(rawColor);
              let resolved = ref ? token(ref[1], 8, overrides) : (border[2] === 'currentColor' && resolvedTextColor ? resolvedTextColor : color(border[2]) !== undefined ? border[2] : undefined);
              if (resolved === 'currentColor' && resolvedTextColor) resolved = resolvedTextColor;
              if (resolved !== undefined) {
                for (const prefix of sides) {
                  style[prefix + 'BorderWidth'] = Number(border[1]);
                  style[prefix + 'BorderColor'] = resolved;
                }
              }
            }
            break;
          }
          case 'color':
            if (value !== 'inherit' && value !== 'currentColor') style.color = value;
            break;
          case 'overflow': {
            const [x, y = x] = value.split(/\s+/);
            if (y === 'auto' || y === 'scroll') {
              style.scroll = true;
              style.flexDirection ??= 'column';
              if (style.width == null && style.widthFraction == null) style.fullWidth ??= true;
            } else if (y === 'visible') {
              style.scroll = false;
            }
            if ((x === 'auto' || x === 'scroll') && y !== 'auto' && y !== 'scroll') style.horizontalScroll = true;
            else if (x === 'visible') style.horizontalScroll = false;
            if (x === 'hidden' || y === 'hidden' || x === 'clip' || y === 'clip') style.clip = true;
            else if (x === 'visible' && y === 'visible') style.clip = false;
            break;
          }
          case 'overflow-x':
            if (value === 'auto' || value === 'scroll') style.horizontalScroll = true;
            else if (value === 'visible') style.horizontalScroll = false;
            if (value === 'hidden' || value === 'clip') style.clip = true;
            else if (value === 'visible' && !style.scroll) style.clip = false;
            break;
          case 'overflow-y':
            if (value === 'auto' || value === 'scroll') {
              style.scroll = true;
              style.flexDirection ??= 'column';
              if (style.width == null && style.widthFraction == null) style.fullWidth ??= true;
            } else if (value === 'visible') {
              style.scroll = false;
            }
            if (value === 'hidden' || value === 'clip') style.clip = true;
            else if (value === 'visible' && !style.horizontalScroll) style.clip = false;
            break;
          case 'position': style.position = value; break;
          case 'inset': {
            if (value === '0' || value === '0px') {
              style.fill = true;
              break;
            }
            const parts = splitTopLevel(value, ' ');
            if (parts.length >= 1 && parts.length <= 4) {
              const [top, right = top, bottom = top, left = right] = parts;
              const applySide = (side, tok) => {
                if (tok === '0' || /^-?[\d.]+px$/.test(tok)) style[side] = Number.parseFloat(tok);
              };
              applySide('top', top);
              applySide('right', right);
              applySide('bottom', bottom);
              applySide('left', left);
            }
            break;
          }
          case 'inset-inline': {
            const parts = splitTopLevel(value, ' ');
            const [left, right = left] = parts;
            if (left === '0' || /^-?[\d.]+px$/.test(left)) style.left = Number.parseFloat(left);
            if (right === '0' || /^-?[\d.]+px$/.test(right)) style.right = Number.parseFloat(right);
            break;
          }
          case 'inset-inline-start':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.left = Number.parseFloat(value);
            break;
          case 'inset-inline-end':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.right = Number.parseFloat(value);
            break;
          case 'inset-block': {
            const parts = splitTopLevel(value, ' ');
            const [top, bottom = top] = parts;
            if (top === '0' || /^-?[\d.]+px$/.test(top)) style.top = Number.parseFloat(top);
            if (bottom === '0' || /^-?[\d.]+px$/.test(bottom)) style.bottom = Number.parseFloat(bottom);
            break;
          }
          case 'inset-block-start':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.top = Number.parseFloat(value);
            break;
          case 'inset-block-end':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style.bottom = Number.parseFloat(value);
            break;
          case 'top':
          case 'right':
          case 'bottom':
          case 'left':
            if (value === '0' || /^-?[\d.]+px$/.test(value)) style[key] = Number.parseFloat(value);
            if (key === 'top' && value === '50%') style.centerY = true;
            if (key === 'left' && /^-?[\d.]+%$/.test(value)) style.leftFraction = Number.parseFloat(value) / 100;
            break;
          case 'z-index': style.zIndex = Number.parseInt(value, 10); break;
          case 'transform':
            if (value === 'rotate(180deg)') style.rotateIcon = true;
            if (value === 'translateY(-50%)') style.translateHalfHeight = true;
            {
              const scale = /scaleX\((-?[\d.]+)\)/.exec(value);
              if (scale) style.scaleX = Number(scale[1]);
            }
            break;
          case 'animation': {
            const [duration, , repetition, name] = raw.split(/\s+/);
            const pulse = opacityPulses.get(name);
            if (pulse && repetition === 'infinite' && duration.endsWith('s')) {
              style.opacityPulse = { ...pulse, seconds: Number.parseFloat(duration) };
            }
            break;
          }
          case 'clip':
            if (/^rect\(\s*0(?:px)?[,\s]+0(?:px)?[,\s]+0(?:px)?[,\s]+0(?:px)?\s*\)$/.test(value)) {
              style.screenReaderOnly = true;
            }
            break;
          case 'clip-path':
            if (value === 'inset(50%)') style.screenReaderOnly = true;
            break;
          case 'font-family': if (/code|monospace/.test(raw)) style.monospace = true; break;
          default:
            if (auditState) {
              auditDropped = true;
              const category = classifyAuditProperty(key);
              recordAudit(auditState.droppedProperties, key, { property: key, category }, `${key}: ${raw}`, 5);
            }
            break;
        }
        if (auditState && !auditDropped && auditBefore !== undefined) {
          const unchanged = JSON.stringify(style) === auditBefore;
          const hasExpr = /(?:calc|min|max|clamp)\(|var\(--|%/.test(value);
          if (hasExpr || (unchanged && !AUDIT_NOOP_VALUES.has(value) && value !== '0' && value !== '0px' && value !== '0 0')) {
            if (hasExpr && !unchanged) continue;
            if (unchanged && !hasExpr && (key === 'overflow' || key === 'overflow-x' || key === 'overflow-y') && value === 'hidden') continue;
            if (unchanged && !hasExpr && key === 'text-overflow' && value === 'clip') continue;
            if (unchanged && key === 'white-space' && (value === 'nowrap' || value === 'pre' || value === 'normal' || value === 'pre-wrap' || value === 'pre-line')) continue;
            if (unchanged && key === 'max-width' && value === '100%') continue;
            if (unchanged && key === 'max-height' && value === '100%' && style.maxHeightFraction === 1) continue;
            if (unchanged && key === 'width' && (value === '100%' || value === '100cqw') && style.fullWidth === true) continue;
            if (unchanged && key === 'width' && (value === 'max-content' || value === 'fit-content' || value === 'min-content')) continue;
            if (unchanged && key === 'min-width' && value === '100%' && style.minWidthFraction === 1) continue;
            if (unchanged && key === 'height' && value === '100%' && style.heightFraction === 1) continue;
            if (unchanged && key === 'height' && (value === 'max-content' || value === 'fit-content' || value === 'min-content')) continue;
            if (unchanged && key === 'flex' && value === '0 auto') continue;
            if (unchanged && key === 'flex-basis' && value === 'auto') continue;
            if (unchanged && key === 'flex-shrink' && /^\d+(?:\.\d+)?$/.test(value) && style.flexShrink === Number(value)) continue;
            if (unchanged && (key === 'overflow' || key === 'overflow-x' || key === 'overflow-y') && value === 'scroll') continue;
            if (unchanged && key === 'left' && /^-?[\d.]+%$/.test(value) && style.leftFraction !== undefined) continue;
            if (unchanged && key === 'inset' && /^[\d.]+px|0|auto(?:\s+(?:[\d.]+px|0|auto))*$/.test(value)) continue;
            recordAudit(auditState.unparsedValues, key, { property: key, category: classifyAuditProperty(key) }, `${key}: ${raw} -> ${value}`, 5);
          }
        }
      }
    }
    if (hasMaxWidth100 && Number.isFinite(style.width) && style.maxWidth === undefined) {
      style.maxWidth = style.width;
      delete style.width;
      style.fullWidth = true;
    }
    // Screen-reader-only labels in the original CSS must not become an
    // extra text run or take up space in GPUI.
    if (custom.position === 'absolute' && /^rect\(0(?:[ ,]+0){3}\)$/.test(custom.clip)) {
      style.screenReaderOnly = true;
    }
    return { style, custom };
  }

  function styleFor(classes, suffix = '', stylesheet = css, overrides) {
    const names = classes?.split(/\s+/).filter(Boolean) ?? [];
    const selectors = [...names];
    if (stylesheet === css) {
      // Compound selector order is independent of the order in className.
      const matches = [];
      for (const name of names) {
        for (const [key, parts] of compoundRules.get(name) ?? []) {
          if (parts.every(part => names.includes(part))) matches.push([key, parts.length]);
        }
      }
      selectors.push(...matches.sort((a, b) => a[1] - b[1]).map(([key]) => key));
    } else {
      selectors.push(...names.flatMap((name, index) => names.slice(index + 1).map(next => name + '.' + next)));
    }
    const keys = [...new Set(selectors.map(name => name + suffix))];
    const layers = stylesheet === css && keys.some(key => cascade.has(key))
      ? keys.flatMap(key => cascade.get(key) ?? []).filter(entry => !entry.enabled || entry.enabled()).sort((a, b) => a.specificity - b.specificity || a.order - b.order)
        .map(entry => entry.layer)
      : keys.map(key => stylesheet.get(key)).filter(Boolean);
    const { style, custom } = evaluateLayers(layers, overrides);
    if (!suffix) {
      for (const selector of selectors) {
        const hover = stylesheet.get(selector + ':hover');
        if (!hover) continue;
        for (const [key, raw] of Object.entries(hover)) {
          const property = key === 'color' ? 'hoverTextColor'
            : key === 'background' || key === 'background-color' ? 'hoverColor' : undefined;
          if (property) style[property] = paintValue(raw, { ...overrides, ...custom, ...hover });
        }
      }
    }
    return style;
  }

  function computeEnvKey() {
    const c = context();
    const vars = c?.cssVariables;
    const varSig = vars ? Object.keys(vars).sort().map(k => `${k}=${vars[k]}`).join(';') : '';
    return `${sheetGeneration}|${c?.dark ? 1 : 0}|${c?.viewportWidth ?? ''}|${c?.viewportHeight ?? ''}|${c?.containerWidth ?? ''}|${c?.fontSize ?? ''}|${c?.reducedMotion ? 1 : 0}|${varSig}`;
  }

  function currentEnvKey() {
    if (inFrame && frameEnvSheetGen === sheetGeneration) return frameEnvKey;
    const key = computeEnvKey();
    if (inFrame) {
      frameEnvSheetGen = sheetGeneration;
      frameEnvKey = key;
    }
    return key;
  }

  function beginFrame() {
    inFrame = true;
    frameEnvSheetGen = sheetGeneration;
    frameEnvKey = computeEnvKey();
  }

  function endFrame() {
    inFrame = false;
  }

  function overrideSignature(overrides) {
    let sig = overrideSigByObj.get(overrides);
    if (sig !== undefined) return sig;
    const keys = Object.keys(overrides).sort();
    const parts = [];
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      const v = overrides[k];
      if (v !== undefined) parts.push(k, v);
    }
    sig = JSON.stringify(parts);
    overrideSigByObj.set(overrides, sig);
    return sig;
  }

  function matchRulesWithVars(element, ancestors = [], siblings = [], index = 0, count = 1, overrides) {
    const candidates = new Set();
    for (const cls of element.classes ?? []) {
      for (const entry of compiledByClass.get(cls) ?? []) candidates.add(entry);
    }
    if (element.attrs) {
      for (const attr of Object.keys(element.attrs)) {
        for (const entry of compiledByAttr.get(attr) ?? []) candidates.add(entry);
      }
    }
    if (element.tag) {
      for (const entry of compiledByTag.get(element.tag) ?? []) candidates.add(entry);
    }
    for (const entry of compiledUniversal) candidates.add(entry);
    if (!candidates.size) return { style: {}, customVars: {}, usedHas: false };

    const hasTreeKids = typeof element.getChildren === 'function' || element.children !== undefined;
    let usedHas = false;
    const normal = [];
    const hover = [];
    for (const entry of candidates) {
      if (entry.enabled && !entry.enabled()) continue;
      if (entry.hasRelationalHas) {
        usedHas = true;
        if (!hasTreeKids) continue;
      }
      if (entry.hasSubjectHover) {
        if (matchSelectorChain(entry.parsed.parts, element, ancestors, siblings, index, count, 'hover')) {
          hover.push(entry);
        }
      } else if (matchSelectorChain(entry.parsed.parts, element, ancestors, siblings, index, count, false)) {
        normal.push(entry);
      }
    }
    normal.sort((a, b) => a.specificity - b.specificity || a.order - b.order);
    if (hover.length) hover.sort((a, b) => a.specificity - b.specificity || a.order - b.order);

    const envKey = currentEnvKey();
    if (envKey !== lastEnvKey) {
      lastEnvKey = envKey;
      evalCacheNoOverrides.clear();
      evalCacheByVarSig.clear();
      overrideSigByObj = new WeakMap();
    }
    const orderKey = `${normal.map(e => e.order).join(',')}|${hover.map(e => e.order).join(',')}`;
    let cacheMap;
    if (overrides) {
      const varSig = overrideSignature(overrides);
      cacheMap = evalCacheByVarSig.get(varSig);
      if (!cacheMap) {
        if (evalCacheByVarSig.size >= 256) evalCacheByVarSig.clear();
        cacheMap = new Map();
        evalCacheByVarSig.set(varSig, cacheMap);
      }
    } else {
      cacheMap = evalCacheNoOverrides;
    }
    const cached = cacheMap.get(orderKey);
    if (cached) {
      return { style: { ...cached.style }, customVars: cached.customVars, usedHas };
    }

    const { style, custom } = evaluateLayers(normal.map(e => e.layer), overrides);

    if (hover.length) {
      for (const entry of hover) {
        const h = entry.layer;
        for (const [key, raw] of Object.entries(h)) {
          const property = key === 'color' ? 'hoverTextColor'
            : key === 'background' || key === 'background-color' ? 'hoverColor' : undefined;
          if (property) style[property] = paintValue(raw, { ...overrides, ...custom, ...h });
        }
      }
    }
    const customVars = {};
    for (const [k, v] of Object.entries(custom)) {
      if (k.startsWith('--')) customVars[k] = v;
    }
    if (cacheMap.size >= 2048) cacheMap.clear();
    cacheMap.set(orderKey, { style, customVars });
    return { style: { ...style }, customVars, usedHas };
  }

  function matchRules(element, ancestors = [], siblings = [], index = 0, count = 1, overrides) {
    return matchRulesWithVars(element, ancestors, siblings, index, count, overrides).style;
  }

  function scopedCss(sheets, overrides) {
    const stylesheet = new Map();
    for (const sheet of sheets) {
      for (const [, selectors, body] of sheet.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
        for (const selector of selectors.split(',').map(part => part.trim())) {
          if (/^(?:\.[\w-]+)+(?::hover)?$/.test(selector)) {
            const key = selector.slice(1);
            stylesheet.set(key, { ...stylesheet.get(key), ...declarations(body) });
          }
        }
      }
    }
    return (classes, inline) => {
      const pairs = Object.entries(inline ?? {}).filter(([, value]) => typeof value === 'string' || typeof value === 'number');
      stylesheet.set('$inline', Object.fromEntries(pairs.map(([key, value]) => [
        key.replace(/[A-Z]/g, letter => '-' + letter.toLowerCase()), String(value),
      ])));
      return styleFor(`${classes ?? ''} $inline`, '', stylesheet, overrides);
    };
  }
  function svgSway(animation, className) {
    const frames = transforms.get(animation);
    if (frames?.[0].at !== 0 || frames.at(-1).at !== 1 || frames.some((frame, i) => i > 0 && frame.at <= frames[i - 1].at)) return undefined;
    const origin = css.get(className)?.['transform-origin'];
    const y = /^50%\s+(\d+(?:\.\d+)?)%$/.exec(origin)?.[1];
    return { frames, originY: y === undefined ? 0.5 : Number(y) / 100 };
  }

  function computeStyle(tag, props, elementMeta) {
    const modifierStyles = ['data-align', 'data-variant'].map(name => {
      const value = props[name];
      return typeof value === 'string' && /^[\w-]+$/.test(value)
        ? styleFor(props.className, `[${name}=${value}]`) : {};
    });
    const baseStyle = elementMeta
      ? matchRules(elementMeta, [], [], 0, 1)
      : styleFor(props.className);
    const style = {
      ...(['svg', 'img'].includes(tag) ? { width: props.width, height: props.height, flexNone: true } : {}),
      ...baseStyle, ...Object.assign({}, ...modifierStyles),
      ...(props['data-error'] === true ? styleFor(props.className, '[data-error]') : {}),
      ...props.style,
    };
    if (props.style?.padding !== undefined) {
      for (const side of ['paddingInline', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft']) {
        if (props.style[side] === undefined) delete style[side];
      }
    }
    if (tag === 'button' && style.hoverTextColor && !style.hoverColor && props['aria-label'] && !props.disabled) {
      style.hoverColor = token('--dsw-alias-interactive-bg-hover');
    }
    const classes = props.className?.split(/\s+/) ?? [];
    // DSH-CSS[disabled] 所有禁用按钮共用。发送中的提交按钮优先采用专用透明度。
    if (tag === 'button' && props.disabled) {
      for (const name of classes) {
        const sending = props['data-sending'] != null ? css.get(name + '[data-sending]:disabled') : undefined;
        const opacity = (sending ?? css.get(name + ':disabled'))?.opacity;
        if (opacity !== undefined) style.opacity = Number(opacity);
      }
    }
    style.hoverGroup ??= classes.find(name => hoverGroups.has(name));
    for (const name of classes) {
      const group = hoverOpacity.get(name);
      if (!group) continue;
      style.groupOpacity = group;
      style.opacity ??= Number(css.get(name)?.opacity ?? 1);
      const focused = css.get(name + ':focus-visible')?.opacity;
      if (focused !== undefined) style.focusOpacity = Number(focused);
    }
    if (tag === 'svg') {
      for (const name of classes) {
        const animation = hoverAnimations.get(name);
        if (animation) style.svgSway = svgSway(animation, name);
      }
    }
    return style;
  }

  function getRuleVarMeta(name) {
    let meta = ruleVarMeta.get(name);
    if (meta !== undefined) return meta;
    const rule = css.get(name);
    if (!rule) {
      ruleVarMeta.set(name, null);
      return null;
    }
    const varDeps = [];
    const customEntries = [];
    for (const [k, v] of Object.entries(rule)) {
      if (k.startsWith('--')) customEntries.push([k, v]);
      else if (typeof v === 'string' && v.includes('var(--')) {
        for (const [, dep] of v.matchAll(/var\((--[\w-]+)/g)) {
          if (!varDeps.includes(dep)) varDeps.push(dep);
        }
      }
    }
    meta = { varDeps, customEntries };
    ruleVarMeta.set(name, meta);
    return meta;
  }

  function inherit(cssClasses, style, inherited) {
    let variables = inherited;
    if (cssClasses?.length) {
      for (const name of cssClasses) {
        const meta = getRuleVarMeta(name);
        if (!meta) continue;
        if (inherited && meta.varDeps.some(key => Object.hasOwn(inherited, key))) {
          const resolved = styleFor(name, '', css, inherited);
          const base = styleFor(name);
          for (const [property, value] of Object.entries(resolved)) {
            if (value === base[property] || style[property] != null && style[property] !== base[property]) continue;
            const paint = property === 'color' || property.endsWith('Color');
            style = { ...style, [property]: paint ? color(value) : value };
          }
        }
        for (const [key, value] of meta.customEntries) {
          if (variables === inherited) variables = { ...inherited };
          variables[key] = value;
        }
      }
    }
    return { style, variables };
  }

  const paintKeys = ['color', 'backgroundColor', 'borderColor', 'topBorderColor', 'bottomBorderColor',
    'leftBorderColor', 'rightBorderColor', 'focusColor', 'hoverColor', 'hoverTextColor', 'highlightColor'];
  function resolveColors(layer) {
    let next;
    for (const key of paintKeys) {
      if (!Object.hasOwn(layer, key)) continue;
      next ??= { ...layer };
      const resolved = color(next[key]);
      if (resolved === undefined) delete next[key];
      else next[key] = resolved;
    }
    return next ?? layer;
  }

  const { applyChildren } = createLayoutNormalizer({
    css,
    cascade,
    gridTrackClasses,
    matchRulesWithVars,
    resolveColors,
  });

  function shadow(name = '--dsw-elevation-prominent', strokeVar) {
    const layer = { 'box-shadow': `var(${name})` };
    if (strokeVar) layer['--dsw-elevation-stroke-color'] = `var(${strokeVar})`;
    return evaluateLayers([layer]).style.boxShadow;
  }

  function getAuditReport() {
    if (!auditState) return null;
    const serialize = map => [...map.values()]
      .map(({ samples, ...rest }) => ({ ...rest, samples: [...samples] }))
      .sort((a, b) => b.count - a.count || a.key.localeCompare(b.key));
    return {
      sheetsScanned: auditState.sheetsScanned,
      staticRulesScanned: auditState.staticRulesScanned,
      skippedSelectors: serialize(auditState.skippedSelectors),
      droppedProperties: serialize(auditState.droppedProperties),
      unparsedValues: serialize(auditState.unparsedValues),
      unresolvedVars: serialize(auditState.unresolvedVars),
    };
  }

  function findClassDeclaring(varName) {
    for (const [cls, layer] of css.entries()) {
      if (!/[.\s:\[]/.test(cls) && Object.hasOwn(layer, varName)) return cls;
    }
    return undefined;
  }

  const parentClasses = classes => classes?.filter(name => ancestorClasses.has(name)) ?? [];
  return { addSheet, beginFrame, endFrame, envKey: currentEnvKey, resolveHover, hoverSources, displayTargets, resolveDisplay, resolveHoverDisplay, descendantDisplay, parentClasses, findClassDeclaring, styleFor, scopedCss, token, mixedToken, paintValue, shadow, computeStyle, inherit, applyChildren, matchRules, matchRulesWithVars, resolveColors, getAuditReport,
    cssValue: (className, property) => css.get(className)?.[property] };
}
