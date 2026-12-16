import { createHash } from 'node:crypto';
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { inspectDesktopArchive, readDesktopRelease } from '../../dsh/desktop-asar.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, '../../..');

export const PARITY_FOCUS_PACKAGES = new Set([
  'conversation',
  'chat',
  'commands',
  'input-trigger',
  'permission-presets',
  'model-selection',
  'sidebar',
  'brand-official',
  'workspace',
  'primitives',
  'theme',
  'agent-preset',
]);

export const SUPPORTED_PROPERTIES = new Set([
  'display', 'visibility', 'flex-direction', 'align-items', 'align-self', 'place-items',
  'justify-content', 'flex-wrap', 'grid-template-columns', 'grid-template-rows', 'grid-auto-flow',
  'width', 'min-width', 'max-width', 'height', 'min-height', 'max-height',
  'flex-basis', 'flex-grow', 'flex-shrink', 'flex',
  'text-align', 'white-space', 'object-fit', 'overflow-wrap', 'text-overflow',
  'padding', 'padding-inline', 'padding-block', 'padding-inline-start', 'padding-inline-end', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
  'margin', 'margin-inline', 'margin-block', 'margin-inline-start', 'margin-inline-end', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
  'border-radius', 'border-top-left-radius', 'border-top-right-radius',
  'border-bottom-right-radius', 'border-bottom-left-radius',
  'gap', 'column-gap', 'row-gap',
  'font-size', 'font-weight', 'font-style', 'text-decoration', 'text-decoration-line', 'line-height', '-webkit-line-clamp', 'font-family',
  'border', 'border-color', 'border-top', 'border-bottom', 'border-left', 'border-right', 'border-inline',
  'background', 'background-color', 'box-shadow', 'color', 'opacity',
  'fill', 'stroke', 'stroke-width', 'stroke-linecap',
  'overflow', 'overflow-x', 'overflow-y',
  'position', 'inset', 'top', 'right', 'bottom', 'left', 'z-index',
  'transform', 'transform-origin', 'animation', 'clip',
]);

const LAYOUT_PROPS = new Set([
  'display', 'position', 'inset', 'inset-inline', 'inset-block', 'inset-inline-start', 'inset-inline-end',
  'inset-block-start', 'inset-block-end', 'top', 'right', 'bottom', 'left', 'z-index',
  'flex', 'flex-grow', 'flex-shrink', 'flex-basis', 'flex-direction', 'flex-wrap', 'flex-flow',
  'grid', 'grid-template', 'grid-template-columns', 'grid-template-rows', 'grid-template-areas',
  'grid-auto-flow', 'grid-auto-columns', 'grid-auto-rows', 'grid-column', 'grid-row', 'grid-area',
  'place-items', 'place-content', 'place-self', 'align-items', 'align-content', 'align-self',
  'justify-items', 'justify-content', 'justify-self', 'order', 'gap', 'row-gap', 'column-gap',
  'width', 'min-width', 'max-width', 'height', 'min-height', 'max-height',
  'inline-size', 'min-inline-size', 'max-inline-size', 'block-size', 'min-block-size', 'max-block-size',
  'aspect-ratio', 'box-sizing', 'contain', 'container', 'container-type', 'container-name',
  'padding', 'padding-inline', 'padding-block', 'padding-inline-start', 'padding-inline-end',
  'padding-block-start', 'padding-block-end', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
  'margin', 'margin-inline', 'margin-block', 'margin-inline-start', 'margin-inline-end',
  'margin-block-start', 'margin-block-end', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
  'overflow', 'overflow-x', 'overflow-y', 'overflow-anchor', 'overscroll-behavior', 'overscroll-behavior-y',
  'scrollbar-width', 'scrollbar-gutter', 'scrollbar-color', 'scroll-margin', 'scroll-padding', 'scroll-behavior',
  'anchor-name', 'position-anchor', 'position-area', 'position-try', 'position-try-fallbacks',
  'position-visibility', 'visibility', 'float', 'clear', 'vertical-align', 'isolation',
]);

const TYPOGRAPHY_PROPS = new Set([
  'font', 'font-family', 'font-size', 'font-weight', 'font-style', 'font-variant',
  'font-variant-numeric', 'font-feature-settings', 'font-kerning', 'font-optical-sizing',
  'line-height', 'letter-spacing', 'word-spacing', 'text-align', 'text-decoration',
  'text-decoration-line', 'text-decoration-color', 'text-decoration-style', 'text-underline-offset',
  'text-transform', 'text-overflow', 'text-wrap', 'text-indent', 'text-shadow', 'text-rendering',
  'white-space', 'word-break', 'overflow-wrap', 'line-break', 'hyphens', '-webkit-line-clamp',
  '-webkit-box-orient', '-webkit-font-smoothing', '-moz-osx-font-smoothing', 'tab-size', 'direction',
]);

const VISUAL_PROPS = new Set([
  'color', 'background', 'background-color', 'background-image', 'background-position',
  'background-size', 'background-repeat', 'background-clip', 'background-origin',
  'border', 'border-width', 'border-style', 'border-color', 'border-top', 'border-right',
  'border-bottom', 'border-left', 'border-top-width', 'border-right-width', 'border-bottom-width',
  'border-left-width', 'border-top-color', 'border-right-color', 'border-bottom-color', 'border-left-color',
  'border-top-style', 'border-right-style', 'border-bottom-style', 'border-left-style',
  'border-inline', 'border-block', 'border-inline-start', 'border-inline-end', 'border-block-start', 'border-block-end',
  'border-radius', 'border-top-left-radius', 'border-top-right-radius', 'border-bottom-right-radius', 'border-bottom-left-radius',
  'border-start-start-radius', 'border-start-end-radius', 'border-end-start-radius', 'border-end-end-radius',
  'border-collapse', 'border-spacing', 'outline', 'outline-width', 'outline-style', 'outline-color', 'outline-offset',
  'box-shadow', 'opacity', 'filter', 'backdrop-filter', '-webkit-backdrop-filter',
  'mix-blend-mode', 'clip-path', 'mask', 'mask-image', 'mask-size', 'mask-position', 'mask-repeat',
  'fill', 'stroke', 'stroke-width', 'stroke-linecap', 'stroke-linejoin', 'stroke-dasharray', 'stroke-dashoffset',
  'object-fit', 'object-position', 'accent-color', 'caret-color', 'color-scheme', 'list-style', 'list-style-type',
  'appearance', '-webkit-appearance', 'content', 'box-decoration-break',
]);

export function propertyCategory(prop) {
  if (LAYOUT_PROPS.has(prop)) return 'layout';
  if (TYPOGRAPHY_PROPS.has(prop)) return 'typography';
  if (VISUAL_PROPS.has(prop)) return 'visual';
  return 'interaction/other';
}

export function stripComments(css) {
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

export function splitTopLevelList(text, delimiter = ',') {
  const parts = [];
  let paren = 0;
  let bracket = 0;
  let start = 0;
  const n = text.length;
  for (let i = 0; i < n; i++) {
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
    else if (paren === 0 && bracket === 0 && ch === delimiter) {
      const part = text.slice(start, i).trim();
      if (part) parts.push(part);
      start = i + 1;
    }
  }
  const tail = text.slice(start).trim();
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

function scanStatementHeader(text, startIdx) {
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

function parseRuleBody(body) {
  const decls = [];
  const nestedBlocks = [];
  let i = 0;
  const n = body.length;
  while (i < n) {
    while (i < n && /[\s;]/.test(body[i])) i++;
    if (i >= n) break;
    const term = scanStatementHeader(body, i);
    if (term.kind === 'block') {
      const close = findMatchingBrace(body, term.index);
      const prelude = body.slice(i, term.index).trim();
      const inner = body.slice(term.index + 1, close);
      nestedBlocks.push({ prelude, inner });
      i = close + 1;
    } else {
      const rawDecl = body.slice(i, term.index).trim();
      i = term.index + 1;
      if (!rawDecl) continue;
      const colon = rawDecl.indexOf(':');
      if (colon <= 0) continue;
      const rawProp = rawDecl.slice(0, colon).trim();
      const prop = rawProp.startsWith('--') ? rawProp : rawProp.toLowerCase();
      let rawVal = rawDecl.slice(colon + 1).trim();
      const impMatch = /\s*!important\s*$/i.exec(rawVal);
      const important = Boolean(impMatch);
      if (impMatch) rawVal = rawVal.slice(0, impMatch.index).trim();
      decls.push({ prop, value: rawVal, important });
    }
  }
  return { decls, nestedBlocks };
}

export function parseCss(rawCss) {
  const clean = stripComments(rawCss);
  const items = [];

  function walkBlock(text, atContext) {
    let i = 0;
    const n = text.length;
    while (i < n) {
      while (i < n && /[\s;]/.test(text[i])) i++;
      if (i >= n) break;
      const term = scanStatementHeader(text, i);
      const prelude = text.slice(i, term.index).trim();
      if (term.kind === 'semi' || term.kind === 'eof') {
        if (prelude.startsWith('@')) {
          items.push({ kind: 'at-statement', header: prelude, atContext });
        }
        i = term.index + 1;
        continue;
      }
      const close = findMatchingBrace(text, term.index);
      const body = text.slice(term.index + 1, close);
      i = close + 1;

      if (prelude.startsWith('@')) {
        const nameMatch = /^@([\w-]+)/.exec(prelude);
        const atName = nameMatch?.[1]?.toLowerCase() ?? 'unknown';
        const node = { kind: 'at-rule', name: atName, header: prelude, body, atContext };
        items.push(node);
        if (atName === 'media' || atName === 'container' || atName === 'supports' ||
            atName === 'layer' || atName === 'scope' || atName === 'document') {
          walkBlock(body, [...atContext, { name: atName, header: prelude }]);
        }
      } else {
        const selectors = splitTopLevelList(prelude, ',');
        const { decls, nestedBlocks } = parseRuleBody(body);
        items.push({ kind: 'rule', selectors, decls, atContext });
        for (const nested of nestedBlocks) {
          if (nested.prelude.startsWith('@')) {
            const nameMatch = /^@([\w-]+)/.exec(nested.prelude);
            const atName = nameMatch?.[1]?.toLowerCase() ?? 'unknown';
            items.push({ kind: 'at-rule', name: atName, header: nested.prelude, body: nested.inner, atContext, nestedIn: selectors });
            if (atName === 'media' || atName === 'container' || atName === 'supports') {
              const { decls: innerDecls } = parseRuleBody(nested.inner);
              if (innerDecls.length) {
                items.push({ kind: 'rule', selectors, decls: innerDecls, atContext: [...atContext, { name: atName, header: nested.prelude }] });
              }
            }
          } else {
            const nestedSels = splitTopLevelList(nested.prelude, ',').map(s =>
              selectors.map(parent => s.includes('&') ? s.replaceAll('&', parent) : `${parent} ${s}`)).flat();
            const { decls: innerDecls } = parseRuleBody(nested.inner);
            items.push({ kind: 'rule', selectors: nestedSels, decls: innerDecls, atContext, cssNesting: true });
          }
        }
      }
    }
  }

  walkBlock(clean, []);
  return items;
}

export function classifyAtRule(node) {
  const header = node.header.trim();
  if (node.name === 'keyframes' || node.name === '-webkit-keyframes') {
    const cleanBody = node.body.replace(/\s+/g, '');
    if (/^0%,to\{opacity:[\d.]+\}50%\{opacity:[\d.]+\}$/.test(cleanBody)) {
      return { status: 'supported', bucket: '@keyframes (opacity-pulse)' };
    }
    const frameMatches = [...node.body.matchAll(/([^{}]+)\{([^{}]+)\}/g)];
    let ok = frameMatches.length >= 2;
    for (const [, , body] of frameMatches) {
      const m = /\btransform\s*:\s*([^;]+)/.exec(body);
      if (!m) { ok = false; break; }
      const val = m[1].trim();
      if (val !== 'none' && !/^rotate\(([-\d.]+)deg\)\s*translate\(([-\d.]+)px,\s*([-\d.]+)px\)$/.test(val)) {
        ok = false;
        break;
      }
    }
    if (ok) return { status: 'supported', bucket: '@keyframes (svg-sway)' };
    return { status: 'unsupported', bucket: '@keyframes (other-transform/props)' };
  }
  if (node.name === 'media') {
    if (/^@media\s*\(hover:\s*hover\)(?: and \(prefers-reduced-motion:\s*no-preference\))?$/.test(header)) {
      return { status: 'supported', bucket: '@media (hover: hover)' };
    }
    if (/^@media\s*\(\s*prefers-reduced-motion\s*:\s*(reduce|no-preference)\s*\)$/.test(header)) {
      return { status: 'supported', bucket: '@media (prefers-reduced-motion)' };
    }
    if (/^@media(?:\s+([\w-]+))?\s*\(\s*(?:width\s*(<=|>=|<|>)|(min|max)-width\s*:)\s*([\d.]+)px\s*\)$/.test(header)) {
      return { status: 'supported', bucket: '@media (width-px-breakpoint)' };
    }
    if (/prefers-reduced-motion/.test(header)) {
      return { status: 'unsupported', bucket: '@media (prefers-reduced-motion-compound)' };
    }
    if (/prefers-color-scheme/.test(header)) {
      return { status: 'unsupported', bucket: '@media (prefers-color-scheme)' };
    }
    if (/\band\b|\bor\b|,/.test(header)) {
      return { status: 'unsupported', bucket: '@media (compound-query)' };
    }
    return { status: 'unsupported', bucket: '@media (other)' };
  }
  if (node.name === 'container') {
    if (/^@container(?:\s+([\w-]+))?\s*\(\s*(?:width\s*(<=|>=|<|>)|(min|max)-width\s*:)\s*([\d.]+)px\s*\)$/.test(header)) {
      return { status: 'supported', bucket: '@container (width-px-breakpoint)' };
    }
    return { status: 'unsupported', bucket: '@container (other)' };
  }
  return { status: 'unsupported', bucket: '@' + node.name };
}

export function droppedSelectorBucket(selector) {
  if (/&/.test(selector)) return 'css-nesting (&)';
  if (/:not\(/i.test(selector)) return ':not(...)';
  if (/:has\(/i.test(selector)) return ':has(...)';
  if (/:(?:is|where)\(/i.test(selector)) return ':is() / :where()';
  if (/::(?:placeholder|scrollbar|selection|backdrop|file-selector-button|marker)/i.test(selector) || /::-webkit-/.test(selector)) {
    return '::pseudo-element (::placeholder/scrollbar/etc)';
  }
  if (/^:(?:root|host)\b|\b(?:html|body)\b/.test(selector)) return ':root / body / html';
  if (/\[[^\]]+\]/.test(selector)) return '[attr] unsupported attribute selector';
  if (/:(?:last-child|nth-child|nth-of-type|only-child|first-of-type|last-of-type)/i.test(selector)) {
    return ':last-child / :nth-child / :only-child';
  }
  if (/:(?:focus-within|focus|active|checked|empty|placeholder-shown|indeterminate|valid|invalid|visited|link)\b/i.test(selector)) {
    return ':focus / :active / :checked / :empty / etc';
  }
  if (/[+~]/.test(selector)) return '+ / ~ sibling combinator';
  if (/>/.test(selector)) return '> complex/multi-level child combinator';
  if (/\s/.test(selector.trim())) return 'descendant / complex combinator';
  if (/^[a-z*][\w-]*$/i.test(selector.trim()) || /\*/.test(selector)) return 'tag / universal (*) selector';
  return 'other';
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

const AUDIT_SUPPORTED_PSEUDOS = new Set([
  'first-child', 'last-child', 'only-child', 'empty', 'disabled', 'hover', 'focus-visible', 'before', 'after',
]);

function parseAuditCompound(raw) {
  const compound = { pseudos: [], unsupported: false };
  let i = 0;
  const n = raw.length;
  if (i < n && (raw[i] === '*' || /[a-zA-Z]/.test(raw[i]))) {
    if (raw[i] === '*') i++;
    else while (i < n && /[\w-]/.test(raw[i])) i++;
  }
  while (i < n) {
    const ch = raw[i];
    if (ch === '.' || ch === '#') {
      i++;
      const start = i;
      while (i < n && /[\w-]/.test(raw[i])) i++;
      if (i === start) { compound.unsupported = true; break; }
    } else if (ch === '[') {
      let j = i + 1;
      while (j < n && raw[j] !== ']') {
        if (raw[j] === '\'' || raw[j] === '"') {
          const q = raw[j++];
          while (j < n && raw[j] !== q) j += raw[j] === '\\' ? 2 : 1;
        }
        j++;
      }
      if (j >= n) { compound.unsupported = true; break; }
      const inner = raw.slice(i + 1, j).trim();
      i = j + 1;
      if (!/^([\w-]+)\s*(?:([*^$|~]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\s\]]+)))?$/.test(inner)) {
        compound.unsupported = true;
      }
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
          const list = splitTopLevelList(arg, ',').map(parseAuditSelector);
          if (!list.length || list.some(x => !x)) compound.unsupported = true;
        } else {
          compound.unsupported = true;
        }
      } else {
        if ((colons === 2 && name !== 'before' && name !== 'after') || !AUDIT_SUPPORTED_PSEUDOS.has(name)) {
          compound.unsupported = true;
        } else {
          compound.pseudos.push(name);
        }
      }
    } else {
      compound.unsupported = true;
      break;
    }
  }
  return compound;
}

function parseAuditSelector(rawSelector) {
  const cleaned = unwrapGlobal(rawSelector).trim();
  if (!cleaned) return null;
  const parts = [];
  let paren = 0;
  let bracket = 0;
  let start = 0;
  let pendingCombinator = null;
  const n = cleaned.length;
  const pushToken = end => {
    const tok = cleaned.slice(start, end).trim();
    if (tok) {
      parts.push({ combinator: pendingCombinator, compound: parseAuditCompound(tok) });
      pendingCombinator = null;
    }
  };
  for (let i = 0; i < n; i++) {
    const ch = cleaned[i];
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
  if (!parts.length || pendingCombinator || parts.some(p => p.compound.unsupported)) return null;
  return parts;
}

export function classifySelector(rawSelector, decls = []) {
  const selector = rawSelector.trim();
  const propNames = new Set(decls.map(d => d.prop));

  if (/^\.([\w-]+):has\(\.([\w-]+)\):hover$/.test(selector)) {
    return { status: 'partial', reason: ':has():hover (bg/color-only)' };
  }

  const parts = parseAuditSelector(selector);
  if (!parts) {
    return { status: 'dropped', bucket: droppedSelectorBucket(selector) };
  }

  const tail = parts.at(-1).compound;
  if (tail.pseudos.includes('before') || tail.pseudos.includes('after')) {
    if (parts.length === 1 && !selector.includes('::')) {
      return { status: 'partial', reason: ':before/:after (absolute+inset:0 bg/border-only)' };
    }
    return { status: 'dropped', bucket: droppedSelectorBucket(selector) };
  }
  if (tail.pseudos.includes('focus-visible')) {
    return { status: 'partial', reason: ':focus-visible (opacity/limited)' };
  }
  if (tail.pseudos.includes('hover')) {
    return { status: 'partial', reason: ':hover (bg/color-only)' };
  }
  if (parts.slice(0, -1).some(p => p.compound.pseudos.includes('hover'))) {
    const hasPaintOrAnim = propNames.has('display') || propNames.has('opacity') || propNames.has('animation') ||
      propNames.has('color') || propNames.has('background') || propNames.has('background-color');
    if (hasPaintOrAnim || decls.length > 0) {
      return { status: 'full', reason: 'ancestor:hover descendant (hoverSources tracked)' };
    }
  }
  return { status: 'full', reason: 'structured-selector' };
}

const LENGTH_PROPS = new Set([
  'width', 'min-width', 'max-width', 'height', 'min-height', 'max-height',
  'padding', 'padding-inline', 'padding-block', 'padding-inline-start', 'padding-inline-end',
  'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
  'margin', 'margin-inline', 'margin-block', 'margin-inline-start', 'margin-inline-end',
  'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
  'gap', 'column-gap', 'row-gap', 'font-size', 'line-height', 'top', 'right', 'bottom', 'left',
  'border-radius', 'border-top-left-radius', 'border-top-right-radius',
  'border-bottom-right-radius', 'border-bottom-left-radius', 'flex-basis',
]);

const PAINT_PROPS = new Set([
  'color', 'background', 'background-color', 'border-color', 'fill', 'stroke',
]);

export function detectValueDrops(prop, value) {
  const hits = [];
  if (!SUPPORTED_PROPERTIES.has(prop)) return hits;

  const isVar = s => /\bvar\(/.test(s);

  if (LENGTH_PROPS.has(prop)) {
    if (/\d+(?:\.\d+)?(?:vh|dvh|svh|lvh)\b/i.test(value) && !/^min\([\d.]+px,\s*100d?vh/.test(value) && !/100d?vh\s*-\s*[\d.]+px/.test(value)) {
      hits.push('unit:vh/dvh');
    }
    if (/\d+(?:\.\d+)?(?:ch|ex)\b/i.test(value)) hits.push('unit:ch/ex');
    if (/\b(?:calc|min|max|clamp)\(/i.test(value)) {
      const cap100 = /^min\((?:100%,\s*[\d.]+px|[\d.]+px,\s*100%)\)$/.test(value);
      if (/%/.test(value) && !cap100 && !/^calc\(100%\s*\+/.test(value)) {
        hits.push('expr:calc/min/max/clamp-with-%');
      } else if (/vh\b|dvh\b|ch\b/i.test(value)) {
        hits.push('expr:calc/min/max/clamp-with-vh/ch');
      } else if (isVar(value) && !prop.startsWith('padding') && prop !== 'margin' && prop !== 'margin-inline') {
        if (/100%|vh|vw/.test(value)) hits.push('expr:calc-with-var-and-relative');
      }
    }
  }

  if (PAINT_PROPS.has(prop)) {
    if (/^(?:hsl|hsla|oklch|oklab|lab|lch|color)\(/i.test(value)) hits.push('paint:hsl/oklch/color()');
    if (/\b(?:red|blue|gray|grey)\b/i.test(value)) {
      hits.push('paint:unhandled-named-color');
    }
    if (/linear-gradient|radial-gradient/i.test(value)) hits.push('paint:gradient');
  }

  if (prop === 'border' || prop === 'border-top' || prop === 'border-bottom' ||
      prop === 'border-left' || prop === 'border-right' || prop === 'border-inline') {
    if (value !== 'none' && value !== '0' && value !== '0px' && !/^([\d.]+)px\s+(?:solid|dashed)\s+(.+)$/.test(value)) {
      hits.push('border:non-px-solid-shorthand');
    }
  }

  if (prop === 'box-shadow') {
    if (/\binset\b/i.test(value) && !/inset\s+0(?:px)?\s+0(?:px)?\s+0(?:px)?\s+[\d.]+px\b/i.test(value)) {
      hits.push('box-shadow:inset-blur/offset');
    }
    if (isVar(value) && !/^var\(--[\w-]+\)$/.test(value)) hits.push('box-shadow:var()-expr');
  }

  if (prop === 'flex') {
    if (!/^0 0 [\d.]+%$/.test(value) && !/^0 0 [\d.]+px$/.test(value) && !/^[\d.]+px$/.test(value) &&
        value !== 'auto' && value !== '1' && !value.startsWith('1 ') &&
        value !== 'none' && value !== '0 0 auto' && value !== '0 1 auto' && value !== '0 auto') {
      hits.push('flex:unhandled-shorthand');
    }
  }

  if (prop === 'transform') {
    if (value !== 'none' && value !== 'rotate(180deg)' && value !== 'translateY(-50%)' && !/scaleX\((-?[\d.]+)\)/.test(value)) {
      hits.push('transform:unhandled');
    }
  }

  if (prop === 'position' && value === 'sticky') {
    hits.push('position:sticky');
  }

  if (prop === 'gap' || prop === 'row-gap' || prop === 'column-gap' ||
      prop.startsWith('padding') || prop.startsWith('margin')) {
    if (isVar(value)) hits.push('spacing:contains-var()');
    if (!prop.startsWith('margin') && /\bauto\b/.test(value)) {
      hits.push('spacing:auto');
    }
    if ((prop.startsWith('padding') || prop.includes('gap')) && /(?:^|\s)-[\d.]+px\b/.test(value)) {
      hits.push('spacing:negative-px');
    }
  }

  if (prop === 'grid-template-columns') {
    const handled = /^repeat\((auto-fill|auto-fit),\s*minmax\(([\d.]+)px,\s*1fr\)\)$/.test(value) ||
      /^repeat\((\d+),\s*(?:minmax\(|1fr\))/.test(value);
    if (!handled && !/fr/.test(value)) {
      hits.push('grid-template-columns:unhandled');
    }
  }

  return hits;
}

function bump(map, key, example, pkg) {
  let rec = map.get(key);
  if (!rec) {
    rec = { count: 0, examples: [], packages: new Set() };
    map.set(key, rec);
  }
  rec.count++;
  if (pkg) rec.packages.add(pkg);
  if (example && rec.examples.length < 5 && !rec.examples.includes(example)) {
    rec.examples.push(example);
  }
}

function createScopeStats() {
  return {
    packages: 0,
    stylesheets: 0,
    atRules: { total: 0, supported: 0, unsupported: 0, supportedByBucket: new Map(), unsupportedByBucket: new Map() },
    selectors: { total: 0, full: 0, partial: 0, dropped: 0, partialByReason: new Map(), droppedByBucket: new Map() },
    declarations: { total: 0, customVars: 0, supported: 0, unsupported: 0, importantCount: 0, unsupportedProps: new Map(), valueDrops: new Map() },
  };
}

export function analyzeCssInto(stats, pkgName, cssText, { isTheme = false } = {}) {
  stats.stylesheets++;
  const items = parseCss(cssText);
  for (const item of items) {
    if (item.kind === 'at-rule') {
      stats.atRules.total++;
      const res = classifyAtRule(item);
      if (res.status === 'supported') {
        stats.atRules.supported++;
        bump(stats.atRules.supportedByBucket, res.bucket, item.header, pkgName);
      } else {
        stats.atRules.unsupported++;
        bump(stats.atRules.unsupportedByBucket, res.bucket, item.header, pkgName);
      }
      continue;
    }
    if (item.kind === 'at-statement') {
      stats.atRules.total++;
      stats.atRules.unsupported++;
      const name = /^@([\w-]+)/.exec(item.header)?.[1]?.toLowerCase() ?? 'unknown';
      bump(stats.atRules.unsupportedByBucket, '@' + name + ' (statement)', item.header, pkgName);
      continue;
    }
    if (item.kind !== 'rule') continue;

    for (const sel of item.selectors) {
      stats.selectors.total++;
      if (isTheme) {
        if ((/:root|\bbody\b/.test(sel)) && !/darwin|\[data-menu-material\]/.test(sel)) {
          stats.selectors.full++;
        } else {
          stats.selectors.dropped++;
          bump(stats.selectors.droppedByBucket, 'theme:non-root-or-ignored', sel, pkgName);
        }
      } else {
        const res = classifySelector(sel, item.decls);
        if (res.status === 'full') {
          stats.selectors.full++;
        } else if (res.status === 'partial') {
          stats.selectors.partial++;
          bump(stats.selectors.partialByReason, res.reason, sel, pkgName);
        } else {
          stats.selectors.dropped++;
          bump(stats.selectors.droppedByBucket, res.bucket, sel, pkgName);
        }
      }
    }

    for (const decl of item.decls) {
      stats.declarations.total++;
      if (decl.important) stats.declarations.importantCount++;
      if (decl.prop.startsWith('--')) {
        stats.declarations.customVars++;
        continue;
      }
      if (SUPPORTED_PROPERTIES.has(decl.prop)) {
        stats.declarations.supported++;
        for (const hit of detectValueDrops(decl.prop, decl.value)) {
          bump(stats.declarations.valueDrops, hit, `${decl.prop}: ${decl.value}`, pkgName);
        }
      } else {
        stats.declarations.unsupported++;
        bump(stats.declarations.unsupportedProps, decl.prop, `${decl.prop}: ${decl.value}`, pkgName);
      }
    }
  }
}

export function discoverHostedClientPackages(compatDir = resolve(REPO_ROOT, 'crates/desktop/compat')) {
  const hosted = new Set(['theme', 'primitives', 'dockkit', 'dsh-message-quotes']);
  for (const file of readdirSync(compatDir)) {
    if (!file.startsWith('react-') || !file.endsWith('.mjs') || file.endsWith('.test.mjs') || file.endsWith('.fixture.mjs')) {
      continue;
    }
    const text = readFileSync(resolve(compatDir, file), 'utf8');
    for (const m of text.matchAll(/@deepseek-ai\/dsh-client-ui-([\w-]+)/g)) {
      hosted.add(m[1]);
    }
    for (const m of text.matchAll(/(?:host\.load\(|const\s+packages\s*=)\s*\{([^}]+)\}/gs)) {
      for (const k of m[1].matchAll(/(?:['"]([\w-]+)['"]|(\b[\w-]+))\s*:/g)) {
        const key = k[1] ?? k[2];
        if (!/^[0-9a-f]{32,}$/i.test(key) && !['name', 'digest', 'controller'].includes(key)) {
          hosted.add(key);
        }
      }
    }
  }
  const registryPath = resolve(compatDir, 'client-registry-0.3.json');
  try {
    const rows = JSON.parse(readFileSync(registryPath, 'utf8'));
    for (const row of rows) {
      if (row.services?.includes('inputTriggers') ||
          row.slots?.some(slot => /^conversation\.(input\.(overlay|model(\.options|\.pane)?|permission)|hero\.agentPreset)$/.test(slot))) {
        const key = row.name?.startsWith('@deepseek-ai/dsh-client-ui-')
          ? row.name.slice('@deepseek-ai/dsh-client-ui-'.length)
          : row.name;
        if (key) hosted.add(key);
      }
    }
  } catch {
    // ignore if registry file absent
  }
  return hosted;
}

function extractClientSheetsFromMeta(jsCode, filename) {
  let published;
  const sandbox = {
    window: {
      __ModuleLoader__: { load: bundle => { published = bundle; } },
      addEventListener() {},
      removeEventListener() {},
      matchMedia: () => ({ matches: false }),
    },
    document: {
      documentElement: { dataset: {} },
      createElement: () => ({ dataset: {} }),
      querySelector: () => null,
      head: { appendChild() {} },
    },
    self: {},
    URL,
    TextEncoder,
    TextDecoder,
    console,
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;
  runInNewContext(jsCode, sandbox, { filename });
  const raw = published?.meta?.().stylesheets;
  if (!raw) return [];
  const sheets = [];
  for (const [key, sheet] of Object.entries(raw)) {
    if (typeof sheet?.text === 'function') {
      sheets.push({ name: key, css: sheet.text({ asset: id => 'dshr-asset:' + id }) });
    } else if (typeof sheet === 'string') {
      sheets.push({ name: key, css: sheet });
    }
  }
  return sheets;
}

function collectCssFilesUnder(archive, dir) {
  const found = [];
  const walk = cur => {
    for (const name of archive.list(cur)) {
      if (name === 'node_modules') continue;
      const full = `${cur}/${name}`;
      const entry = archive.entry(full);
      if (entry?.files) walk(full);
      else if (name.endsWith('.css')) found.push(full);
    }
  };
  walk(dir);
  return found;
}

function serializeMap(map, limit = 100) {
  return [...map.entries()]
    .sort((a, b) => b[1].count - a[1].count)
    .slice(0, limit)
    .map(([key, rec]) => ({
      key,
      count: rec.count,
      packages: [...rec.packages].sort(),
      examples: rec.examples,
    }));
}

function serializeScope(stats) {
  const nonCustom = stats.declarations.supported + stats.declarations.unsupported;
  return {
    packages: stats.packages,
    stylesheets: stats.stylesheets,
    atRules: {
      total: stats.atRules.total,
      supported: stats.atRules.supported,
      unsupported: stats.atRules.unsupported,
      supportedPct: stats.atRules.total ? Number(((stats.atRules.supported / stats.atRules.total) * 100).toFixed(2)) : 100,
      supportedByBucket: serializeMap(stats.atRules.supportedByBucket),
      unsupportedByBucket: serializeMap(stats.atRules.unsupportedByBucket),
    },
    selectors: {
      total: stats.selectors.total,
      full: stats.selectors.full,
      partial: stats.selectors.partial,
      dropped: stats.selectors.dropped,
      fullPct: stats.selectors.total ? Number(((stats.selectors.full / stats.selectors.total) * 100).toFixed(2)) : 100,
      supportedOrPartialPct: stats.selectors.total ? Number((((stats.selectors.full + stats.selectors.partial) / stats.selectors.total) * 100).toFixed(2)) : 100,
      partialByReason: serializeMap(stats.selectors.partialByReason),
      droppedByBucket: serializeMap(stats.selectors.droppedByBucket),
    },
    declarations: {
      total: stats.declarations.total,
      customVars: stats.declarations.customVars,
      nonCustom,
      supported: stats.declarations.supported,
      unsupported: stats.declarations.unsupported,
      supportedPct: nonCustom ? Number(((stats.declarations.supported / nonCustom) * 100).toFixed(2)) : 100,
      importantCount: stats.declarations.importantCount,
      unsupportedProps: serializeMap(stats.declarations.unsupportedProps, 200).map(item => ({
        ...item,
        category: propertyCategory(item.key),
      })),
      valueDrops: serializeMap(stats.declarations.valueDrops),
    },
  };
}

export function auditArchive(asarPath) {
  const hostedKeys = discoverHostedClientPackages();
  const scopes = {
    theme: createScopeStats(),
    clientsGpui: createScopeStats(),
    clientsOther: createScopeStats(),
    parityFocus: createScopeStats(),
    webFrontendIndex: createScopeStats(),
    webFrontendVendor: createScopeStats(),
  };
  const packageDetails = [];

  const release = inspectDesktopArchive(asarPath, archive => {
    const info = readDesktopRelease(archive);

    // 1. theme
    const themeDir = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/src/styles';
    if (archive.entry(themeDir)?.files) {
      scopes.theme.packages = 1;
      for (const file of archive.list(themeDir).filter(f => f.endsWith('.css'))) {
        const css = archive.readText(`${themeDir}/${file}`);
        analyzeCssInto(scopes.theme, 'theme', css, { isTheme: true });
        analyzeCssInto(scopes.parityFocus, 'theme', css, { isTheme: true });
      }
    }

    // 2. client packages (excluding theme, already counted)
    const scopeRoot = 'dsh/node_modules/@deepseek-ai';
    const allPkgs = archive.list(scopeRoot).filter(n =>
      (n.startsWith('dsh-client-ui-') && n !== 'dsh-client-ui-theme') || n === 'dsh-message-quotes');

    for (const pkgDirName of allPkgs) {
      const shortKey = pkgDirName.startsWith('dsh-client-ui-')
        ? pkgDirName.slice('dsh-client-ui-'.length)
        : pkgDirName;
      const pkgBase = `${scopeRoot}/${pkgDirName}`;
      const isGpui = hostedKeys.has(shortKey);
      const isFocus = PARITY_FOCUS_PACKAGES.has(shortKey);
      const target = isGpui ? scopes.clientsGpui : scopes.clientsOther;

      let sheets = [];
      let extractionMode = 'none';
      const clientJsPath = `${pkgBase}/lib/client.js`;
      if (archive.entry(clientJsPath)) {
        try {
          sheets = extractClientSheetsFromMeta(archive.readText(clientJsPath), clientJsPath);
          if (sheets.length > 0) extractionMode = 'compiled-meta';
        } catch {
          sheets = [];
        }
      }
      if (sheets.length === 0 && archive.entry(`${pkgBase}/src`)?.files) {
        const cssPaths = collectCssFilesUnder(archive, `${pkgBase}/src`);
        sheets = cssPaths.map(p => ({ name: p, css: archive.readText(p) }));
        if (sheets.length > 0) extractionMode = 'src-css';
      }

      if (sheets.length > 0) {
        target.packages++;
        if (isFocus) scopes.parityFocus.packages++;
        for (const { css } of sheets) {
          analyzeCssInto(target, shortKey, css);
          if (isFocus) analyzeCssInto(scopes.parityFocus, shortKey, css);
        }
      }
      packageDetails.push({
        package: pkgDirName,
        shortKey,
        hostedInGpui: isGpui,
        parityFocus: isFocus,
        extractionMode,
        stylesheets: sheets.length,
        bytes: sheets.reduce((sum, s) => sum + s.css.length, 0),
      });
    }

    // 3. web-frontend assets
    const webAssetsDir = 'dsh/node_modules/@deepseek-ai/dsh-web-frontend/dist/assets';
    if (archive.entry(webAssetsDir)?.files) {
      for (const file of archive.list(webAssetsDir).filter(f => f.endsWith('.css'))) {
        const css = archive.readText(`${webAssetsDir}/${file}`);
        const target = file.startsWith('vendor-') ? scopes.webFrontendVendor : scopes.webFrontendIndex;
        target.packages = 1;
        analyzeCssInto(target, file, css);
      }
    }

    return info;
  });

  return {
    release: {
      version: release.release.version,
      asarPath,
      asarSha256: createHash('sha256').update(readFileSync(asarPath)).digest('hex'),
    },
    hostedKeys: [...hostedKeys].sort(),
    packages: packageDetails,
    scopes: Object.fromEntries(Object.entries(scopes).map(([k, v]) => [k, serializeScope(v)])),
  };
}

function formatSummary(report) {
  const lines = [];
  lines.push(`=== DSH CSS Coverage Audit (${report.release.version}) ===`);
  lines.push(`ASAR: ${report.release.asarPath}`);
  lines.push('');

  for (const [name, label] of [
    ['clientsGpui', 'GPUI-Hosted Client Packages'],
    ['parityFocus', 'Parity-Focus Slice (UI-01/02/04/07/08 + Theme)'],
    ['clientsOther', 'Other Client UI Packages'],
    ['theme', 'Theme Tokens & Base CSS'],
    ['webFrontendIndex', 'Web Frontend (index-*.css)'],
    ['webFrontendVendor', 'Web Frontend (vendor-*.css)'],
  ]) {
    const s = report.scopes[name];
    lines.push(`--- ${label} (pkgs=${s.packages}, sheets=${s.stylesheets}) ---`);
    lines.push(`  At-rules     : ${s.atRules.supported}/${s.atRules.total} (${s.atRules.supportedPct}%) supported | ${s.atRules.unsupported} unsupported`);
    lines.push(`  Selectors    : ${s.selectors.full} full (${s.selectors.fullPct}%) + ${s.selectors.partial} partial = ${s.selectors.supportedOrPartialPct}% | ${s.selectors.dropped} dropped`);
    lines.push(`  Declarations : ${s.declarations.supported}/${s.declarations.nonCustom} (${s.declarations.supportedPct}%) non-custom supported | ${s.declarations.unsupported} unsupported | ${s.declarations.customVars} custom vars | ${s.declarations.importantCount} !important`);
    if (s.atRules.unsupportedByBucket.length) {
      lines.push('  Top Unsupported At-Rules:');
      for (const item of s.atRules.unsupportedByBucket.slice(0, 8)) {
        lines.push(`    - ${item.key}: ${item.count} (e.g. ${item.examples[0]})`);
      }
    }
    if (s.selectors.droppedByBucket.length) {
      lines.push('  Top Dropped Selectors:');
      for (const item of s.selectors.droppedByBucket.slice(0, 15)) {
        lines.push(`    - ${item.key}: ${item.count} (e.g. ${item.examples[0]} [${item.packages.slice(0, 3).join(', ')}])`);
      }
    }
    if (s.selectors.partialByReason.length) {
      lines.push('  Partial Selectors:');
      for (const item of s.selectors.partialByReason.slice(0, 10)) {
        lines.push(`    - ${item.key}: ${item.count}`);
      }
    }
    if (s.declarations.unsupportedProps.length) {
      for (const cat of ['layout', 'typography', 'visual', 'interaction/other']) {
        const items = s.declarations.unsupportedProps.filter(x => x.category === cat).slice(0, 10);
        if (!items.length) continue;
        lines.push(`  Top Unsupported Properties [${cat}]:`);
        for (const item of items) {
          lines.push(`    - ${item.key}: ${item.count} (e.g. ${item.examples[0]})`);
        }
      }
    }
    if (s.declarations.valueDrops.length) {
      lines.push('  Top Silent Value Drops / Degradations:');
      for (const item of s.declarations.valueDrops.slice(0, 15)) {
        lines.push(`    - ${item.key}: ${item.count} (e.g. ${item.examples[0]})`);
      }
    }
    lines.push('');
  }
  return lines.join('\n');
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const args = process.argv.slice(2);
  let asarPath = resolve(REPO_ROOT, 'target/debug/dsh-0.3.0-rc.1/resources/app.asar');
  let jsonOut;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--json') jsonOut = resolve(args[++i]);
    else asarPath = resolve(args[i]);
  }
  const report = auditArchive(asarPath);
  if (jsonOut) {
    mkdirSync(dirname(jsonOut), { recursive: true });
    writeFileSync(jsonOut, JSON.stringify(report, null, 2));
  }
  console.log(formatSummary(report));
}
