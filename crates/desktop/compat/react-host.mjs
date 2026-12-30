import { resolveSlotLabel } from './react-slots.mjs';
import { createStyleEngine, color } from './react-css.mjs';
import { normalizeNodeLayout, needsCssLayoutSolver, buildCssLayoutSpec } from './react-css-layout.mjs';
import { inspectDesktopArchive, verifyRelease, verified, platform, Script } from './react-assets.mjs';
import { runInNewContext } from 'node:vm';
import * as React from 'react';
import * as runtime from 'react/jsx-runtime';
import { createRoot, flushSync } from '@gpuix/react';

export const formatQuoteText = text => text.replace(/\r\n?/gu, '\n').split('\n').map(line => '> ' + line).join('\n');
import { consumeEscape, useOutsidePress, controlPrimitives, createControlDocument, readControlIcons } from './react-controls.mjs';
import { contentPrimitives } from './react-content-primitives.mjs';
import { createSnapshotStore } from './react-snapshot.mjs';

export { batchUpdates, createSnapshotStore } from './react-snapshot.mjs';

import { bindStore } from './react-state.mjs';
export { bindStore, createLocale, createSlots } from './react-state.mjs';

const sharedHostByObject = new WeakMap();
const sharedHostByPath = new Map();

function getSharedHostData(archivePath) {
  const isObject = archivePath !== null && typeof archivePath === 'object';
  let shared = isObject ? sharedHostByObject.get(archivePath) : sharedHostByPath.get(archivePath);
  if (shared) return shared;
  const { design, base, elevation, frontend } = inspectDesktopArchive(archivePath, archive => {
    verifyRelease(archive);
    const theme = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/src/styles/';
    return { design: archive.readText(theme + 'design-platform.css'), base: archive.readText(theme + 'base.css'),
      elevation: archive.readText(theme + 'gradient-shadow-text.css'),
      frontend: verified(archive, 'dsh/node_modules/@deepseek-ai/dsh-client-ui-primitives/lib/client.js',
        '59ca580a8eee40c762f8c68e515f16ecbd3a451b860481681fcf59057ac4d8df') };
  });
  const source = (first, last) => {
    const start = frontend.indexOf(first);
    const end = frontend.indexOf(last, start);
    if (start < 0 || end < 0) throw Error('Missing renderer definition: ' + first);
    return frontend.slice(start, end);
  };
  const icons = readControlIcons(frontend, frontend);
  const fileLabels = runInNewContext(
    source('function basename$1(', 'function classifyFileType(')
      + source('function fileSizeText(', 'function useImageDrag(')
      + ';({ fileExtension, fileSizeText })',
  );
  const ranking = runInNewContext(source('function relativeTime(', 'function isDarwinDesktop(') + ';({relativeTime})');
  const fishConstants = runInNewContext(source('const FISH_LOGO_VIEWBOX=', 'function FishLogo(')
    + ';({ FISH_LOGO_VIEWBOX, FISH_LOGO_PATH })');
  const highlightLanguages = runInNewContext(source('const LANGUAGES=', 'function useCodeHighlighter(')
    + ';({CODE_HIGHLIGHT_EXTENSIONS, languageForPath})');
  const purePrimitives = { ...fileLabels, ...ranking, ...fishConstants, ...highlightLanguages };
  const extractCssModule = marker => {
    const start = frontend.indexOf(marker);
    if (start < 0) return '';
    const bodyStart = start + marker.length;
    const bodyEnd = frontend.indexOf('`', bodyStart);
    return bodyEnd < 0 ? '' : frontend.slice(bodyStart, bodyEnd);
  };
  const fileTypeCss = extractCssModule('FileTypeIcon.module.css":{text:context=>`');
  const settingsFormCss = extractCssModule('SettingsForm.module.css":{text:context=>`');
  const fieldsCss = extractCssModule('settings-form/fields.module.css":{text:context=>`');
  shared = {
    design, base, elevation, fileTypeCss, settingsFormCss, fieldsCss, frontend, source, icons, purePrimitives,
    compiledComponents: new Map(),
    compiledModules: new Map(),
  };
  if (isObject) sharedHostByObject.set(archivePath, shared);
  else sharedHostByPath.set(archivePath, shared);
  return shared;
}

export function createReactHost(archivePath, output, rawOutput, { audit = false } = {}) {
  const hostAudit = audit ? {
    loadedPackages: new Set(),
    missingPrimitives: new Map(),
    stubPrimitives: new Map(),
    missingDomApis: new Map(),
    missingWindowApis: new Map(),
  } : null;
  const recordHostAudit = (map, pkg, symbol) => {
    if (!hostAudit) return;
    const key = `${pkg}\0${symbol}`;
    let entry = map.get(key);
    if (!entry) {
      entry = { pkg, symbol, count: 0 };
      map.set(key, entry);
    }
    entry.count++;
  };
  let current;
  let dockkitClient;
  let commandsClient;
  const documentStyle = new Map();
  const documentAttrs = new Map([['data-platform', platform]]);
  const document = {
    baseURI: 'dsh-app://app/', fonts: new EventTarget(),
    documentElement: {
      dataset: { platform },
      style: {
        setProperty: (k, v) => { documentStyle.set(k, String(v)); },
        removeProperty: k => { const prev = documentStyle.get(k) ?? ''; documentStyle.delete(k); return prev; },
        getPropertyValue: k => documentStyle.get(k) ?? '',
      },
      hasAttribute: name => documentAttrs.has(name),
      getAttribute: name => documentAttrs.get(name) ?? null,
      setAttribute: (name, value) => { documentAttrs.set(name, String(value)); },
      removeAttribute: name => { documentAttrs.delete(name); },
    },
    querySelector: () => null,
    createElement(tag) {
      if (tag === 'style') return { dataset: {} };
      const attrs = new Map();
      const listeners = new Map();
      const elem = {
        tagName: String(tag ?? 'div').toUpperCase(),
        nodeType: 1,
        dataset: {},
        style: {},
        setAttribute: (k, v) => attrs.set(k, String(v)),
        getAttribute: k => attrs.get(k) ?? null,
        removeAttribute: k => attrs.delete(k),
        hasAttribute: k => attrs.has(k),
        addEventListener: (k, fn) => {
          if (!listeners.has(k)) listeners.set(k, new Set());
          listeners.get(k).add(fn);
        },
        removeEventListener: (k, fn) => listeners.get(k)?.delete(fn),
        dispatchEvent: () => true,
        append() {},
        appendChild: child => child,
        prepend() {},
        before() {},
        after() {},
        remove() {},
        removeChild: child => child,
        insertBefore: child => child,
        replaceWith() {},
        replaceChildren() {},
        click() {},
        focus() {},
        blur() {},
        select() {},
        cloneNode: () => elem,
        getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }),
        getClientRects: () => [],
        _fireLoad() {
          for (const fn of [...(listeners.get('load') ?? [])]) {
            fn({ type: 'load', target: elem });
          }
        },
      };
      return elem;
    },
    createElementNS: (_ns, tag) => document.createElement(tag),
    createTextNode: text => ({ nodeType: 3, textContent: String(text ?? ''), remove() {} }),
    createDocumentFragment: () => document.createElement('fragment'),
    execCommand: () => false,
    head: {
      appendChild(tag) {
        addSheet(tag.textContent);
      },
    },
  };
  const sharedHost = getSharedHostData(archivePath);
  const { design, base, elevation, fileTypeCss, settingsFormCss, fieldsCss, frontend, source, icons, purePrimitives, compiledComponents, compiledModules } = sharedHost;

  const { addSheet, beginFrame, endFrame, envKey: currentEnvKey, resolveHover, hoverSources, displayTargets, resolveDisplay, resolveHoverDisplay, descendantDisplay, parentClasses, findClassDeclaring, styleFor, scopedCss, token, mixedToken, paintValue, shadow, computeStyle,
    inherit, applyChildren, matchRulesWithVars, resolveColors, cssValue, getAuditReport: getCssAuditReport } = createStyleEngine([base, design, elevation], () => current, { audit });
  if (fileTypeCss) addSheet(fileTypeCss);
  if (settingsFormCss) addSheet(settingsFormCss);
  if (fieldsCss) addSheet(fieldsCss);
  const menuShadow = () => shadow('--dsw-elevation-prominent',
    current?.dark ? '--dsw-alias-border-l3' : '--dsw-alias-border-l1');

  function buildElementMeta(view, id, siblingsMeta = [], index = 0, count = 1) {
    const node = view.nodes.get(id);
    if (!node) return null;
    const hasChild = node.children.some(cid => view.nodes.has(cid));
    const empty = !hasChild && !node.text && !node.nativeSlot && !node.svg && !node.image && !node.input && !node.markdown;
    let cachedKids;
    return {
      id,
      tag: node.tag,
      domId: node.domId,
      classes: node.cssClasses ?? [],
      attrs: node.attrs ?? {},
      empty,
      disabled: Boolean(node.disabled),
      hovered: Boolean(view.hovered?.has(id)),
      siblings: siblingsMeta,
      index,
      count,
      getChildren() {
        if (cachedKids) return cachedKids;
        const ids = node.children.filter(cid => view.nodes.has(cid));
        cachedKids = [];
        for (let i = 0; i < ids.length; i++) {
          cachedKids.push(buildElementMeta(view, ids[i], cachedKids, i, ids.length));
        }
        return cachedKids;
      },
    };
  }

  function normalizeStyleObject(raw) {
    if (!raw) return raw;
    const s = { ...raw };
    for (const length of ['width', 'height']) {
      if (typeof s[length] !== 'string') continue;
      const parsed = /^([\d.]+)(px|%)?$/.exec(s[length]);
      if (parsed?.[2] === '%') s[length + 'Fraction'] = Number(parsed[1]) / 100;
      if (parsed && parsed[2] !== '%') s[length] = Number(parsed[1]);
      else delete s[length];
    }
    if (typeof s.gridTemplateColumns === 'string') {
      const tracks = s.gridTemplateColumns.trim().match(/minmax\([^()]+\)|[\d.]+(?:px|fr)|auto/g);
      if (tracks?.length) s.gridTrackSizes = tracks;
      s.gridTemplateColumnsRaw = s.gridTemplateColumns;
      delete s.gridTemplateColumns;
    }
    if (s.gridColumn !== undefined) {
      const col = Number.parseInt(String(s.gridColumn), 10);
      if (Number.isFinite(col) && col > 0) s.gridColumnIndex = col;
      s.gridColumn = String(s.gridColumn);
    }
    if (s.gridRow !== undefined) s.gridRow = String(s.gridRow);
    if (s.gridArea !== undefined) s.gridArea = String(s.gridArea);
    if (s.order !== undefined) {
      const ord = Number.parseInt(String(s.order), 10);
      if (Number.isFinite(ord)) s.order = ord;
      else delete s.order;
    }
    return resolveColors(s);
  }

  function styleValuesEqual(a, b) {
    if (Object.is(a, b)) return true;
    if (Array.isArray(a) && Array.isArray(b)) {
      return a.length === b.length && a.every((v, i) => Object.is(v, b[i]));
    }
    return false;
  }

  function styleShallowEqual(a, b) {
    if (a === b) return true;
    if (!a || !b) return false;
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    for (let i = 0; i < ka.length; i++) {
      const k = ka[i];
      if (!styleValuesEqual(a[k], b[k])) return false;
    }
    return true;
  }

  function markPath(view, id) {
    let cur = id;
    while (cur !== undefined && !view.dirtyPath.has(cur)) {
      view.dirtyPath.add(cur);
      cur = view.parents?.get(cur);
    }
  }

  function topChildId(view, id) {
    let cur = id;
    while (cur !== undefined && cur !== view.element) {
      const parent = view.parents?.get(cur);
      if (parent === view.element) return cur;
      cur = parent;
    }
    return undefined;
  }

  function collectActiveSeats(view, cid, activeSeats) {
    const node = view.nodes.get(cid);
    if (!node) return;
    if (node.seat) {
      activeSeats.add(node.seat);
      return;
    }
    if (!node.events?.length && !node.portal) {
      for (const sub of node.children) collectActiveSeats(view, sub, activeSeats);
    }
  }

  function publish(view, dirtyTopIds) {
    beginFrame();
    try {
    const activeHoverSources = new Set();
    const envKey = currentEnvKey();
    const isReset = view.fullDirty || view.lastEnvKey !== envKey;
    if (isReset) {
      view.projCache.clear();
      view.lastEnvKey = envKey;
      view.fullDirty = true;
    }
    const frameRev = ++view.frameRev;
    const recomputedIds = new Set();
    const patchUpsert = view.patchMode ? [] : null;
    const emittedInPatch = view.patchMode ? new Map() : null;
    let domIdIndex;
    const resolveLabelledBy = ids => {
      if (!domIdIndex) {
        domIdIndex = new Map();
        for (const n of view.nodes.values()) {
          if (n.domId) domIdIndex.set(n.domId, n);
        }
      }
      const readText = (target, seen) => {
        if (!target || seen.has(target.id)) return '';
        seen.add(target.id);
        if (typeof target.label === 'string' && target.label.trim()) return target.label.trim();
        if (typeof target.text === 'string' && target.text.trim()) return target.text.trim();
        if (!target.children?.length) return '';
        return target.children.map(cid => readText(view.nodes.get(cid), seen)).filter(Boolean).join(' ');
      };
      const seen = new Set();
      return ids.split(/\s+/).filter(Boolean).map(ref => readText(domIdIndex.get(ref), seen)).filter(Boolean).join(' ');
    };
    const emitPatchNode = proj => {
      if (!patchUpsert || !proj) return;
      const { children: ch, ...rest } = proj;
      const entry = { ...rest, childIds: ch ? ch.map(c => c.id) : [] };
      const existing = emittedInPatch.get(proj.id);
      if (existing !== undefined) {
        patchUpsert[existing] = entry;
      } else {
        emittedInPatch.set(proj.id, patchUpsert.length);
        patchUpsert.push(entry);
      }
    };
    const serialize = (id, zoom, noWrap = false, inherited, ancestors = [], restDisplays, hoverDisplays, ancMeta = [], elMeta, ancDirty = false, sibDirty = false, idx = 0, cnt = 1) => {
      const node = view.nodes.get(id);
      if (!node) return undefined;
      const inNoWrap = noWrap;
      const cached = !view.fullDirty ? view.projCache.get(id) : undefined;
      const onPath = view.dirtyPath.has(id);
      const selfDirty = view.dirtySelf.has(id);
      const childrenDirty = view.dirtyChildren.has(id);
      const canReuseOwn = Boolean(
        cached &&
        !node.zoomFrame &&
        !selfDirty &&
        !ancDirty &&
        !sibDirty &&
        !childrenDirty &&
        cached.inNoWrap === inNoWrap &&
        cached.zoom === zoom &&
        cached.inherited === inherited &&
        cached.restDisplays === restDisplays &&
        cached.hoverDisplays === hoverDisplays &&
        cached.index === idx &&
        cached.count === cnt &&
        !(onPath && cached.usedHas)
      );
      if (canReuseOwn && !onPath) {
        if (cached.hoverSources) {
          for (const src of cached.hoverSources) activeHoverSources.add(src);
        }
        return cached.hidden ? undefined : cached.node;
      }

      const { domAttributes, selectorAttributes, cssClasses, attrs, explicitStyle, initialStyle, ...projected } = node;
      let style;
      let effectiveExplicit;
      let variables;
      let scope;
      let childRestDisplays;
      let childHoverDisplays;
      let childNoWrap;
      let nextAncMeta;
      let usedHas = canReuseOwn ? Boolean(cached.usedHas) : false;
      if (canReuseOwn) {
        elMeta = cached.elMeta;
        style = cached.ownStyle ? { ...cached.ownStyle } : undefined;
        effectiveExplicit = explicitStyle;
        variables = cached.variables;
        scope = cached.scope;
        childRestDisplays = cached.childRestDisplays;
        childHoverDisplays = cached.childHoverDisplays;
        childNoWrap = cached.childNoWrap;
        nextAncMeta = cached.nextAncMeta;
        if (cached.hidden) return undefined;
      } else {
        if (node.zoomFrame) {
          const frame = view.elements.get(id);
          zoom = { width: frame?.querySelector('[data-document-zoom-scrollport]')?.clientWidth ?? 0,
            mode: frame?.attributes.get('data-document-zoom-mode') ?? node.zoomMode,
            scale: Number(frame?.variables.get('--document-zoom') ?? 1) };
        }
        elMeta ??= buildElementMeta(view, id, [], idx, cnt);
        const { style: matchedRaw, customVars, usedHas: matchedHas } = matchRulesWithVars(
          elMeta, ancMeta, elMeta.siblings, elMeta.index, elMeta.count, inherited,
        );
        usedHas = Boolean(matchedHas);
        const matched = resolveColors(matchedRaw);
        const cloneOverrides = {};
        if (initialStyle && node.style) {
          for (const [k, v] of Object.entries(node.style)) {
            if ((k === 'focusColor' || k === 'highlightColor') && initialStyle[k] === undefined) continue;
            if (!styleValuesEqual(v, initialStyle[k])) cloneOverrides[k] = v;
          }
        }
        effectiveExplicit = { ...explicitStyle, ...cloneOverrides };
        const merged = { ...matched, ...effectiveExplicit };
        for (const [k, v] of Object.entries(merged)) {
          if (v === null || v === undefined) delete merged[k];
        }
        normalizeNodeLayout(node.tag, merged);
        // When an explicit style overrides a CSS Grid container into flex layout
        // (e.g. sets `flexDirection` without grid properties, or sets `gridColumns: null`),
        // clear inherited CSS grid tracks/areas so `CssLayoutElement` does not re-enable grid mode.
        const explicitDisablesGrid = effectiveExplicit.gridColumns === null;
        const explicitSetsGrid = !explicitDisablesGrid && (
          effectiveExplicit.gridColumns > 0
          || Boolean(effectiveExplicit.gridTemplateColumnsRaw)
          || Boolean(effectiveExplicit.gridTemplateRows)
          || Boolean(effectiveExplicit.gridTemplateAreas)
        );
        if (explicitDisablesGrid || (!explicitSetsGrid && effectiveExplicit.flexDirection !== undefined)) {
          delete merged.gridColumns;
          delete merged.gridTemplateColumnsRaw;
          delete merged.gridTemplateRows;
          delete merged.gridTemplateAreas;
          delete merged.gridAutoFlow;
          if (merged.displayMode === 'grid') merged.displayMode = 'flex';
        }
        if (effectiveExplicit.padding !== undefined) {
          for (const side of ['paddingInline', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft']) {
            if (effectiveExplicit[side] === undefined) delete merged[side];
          }
        }
        if (effectiveExplicit.margin !== undefined) {
          for (const side of ['marginInline', 'marginTop', 'marginRight', 'marginBottom', 'marginLeft', 'marginLeftAuto']) {
            if (effectiveExplicit[side] === undefined) delete merged[side];
          }
        }
        for (const keep of ['focusColor', 'highlightColor', 'hoverGroup', 'groupOpacity', 'focusOpacity', 'svgSway', 'hoverDisplay', 'hoverDisplaySource']) {
          if (node.style?.[keep] !== undefined && merged[keep] === undefined) merged[keep] = node.style[keep];
        }
        if (node.disabled && node.style?.opacity !== undefined && merged.opacity === undefined) {
          merged.opacity = node.style.opacity;
        }
        if (node.tag === 'button' && merged.height != null && merged.flexDirection === 'row' && merged.noWrap === undefined) {
          merged.noWrap = true;
        }
        if (node.tag === 'button' && merged.hoverTextColor && !merged.hoverColor && node.label && !node.disabled) {
          merged.hoverColor ??= color(token('--dsw-alias-interactive-bg-hover'));
        }
        const baseVars = Object.keys(customVars).length ? { ...inherited, ...customVars } : inherited;
        const { style: computed, variables: nextVars } = inherit(cssClasses, merged, baseVars);
        variables = (computed.color !== undefined || computed.fontSize !== undefined)
          ? {
            ...nextVars,
            ...(computed.color !== undefined ? { $currentColor: computed.color } : {}),
            ...(computed.fontSize !== undefined ? { $fontSize: computed.fontSize } : {}),
          }
          : nextVars;
        style = resolveHoverDisplay(cssClasses, restDisplays, hoverDisplays, computed);
        if (style?.hidden && !node.zoomSurface) {
          view.projCache.set(id, {
            hidden: true, elMeta, inNoWrap, zoom, inherited, restDisplays, hoverDisplays, index: idx, count: cnt,
            usedHas, rev: frameRev, hoverSources: null,
          });
          if (view.patchMode && cached && !cached.hidden) view.pendingRemoved.add(id);
          return undefined;
        }
        if (style?.hoverDisplay) activeHoverSources.add(style.hoverDisplay.source);
        childRestDisplays = descendantDisplay(cssClasses, Boolean(view.hovered?.has(id)), restDisplays);
        childHoverDisplays = descendantDisplay(cssClasses, true, hoverDisplays, id);
        childNoWrap = node.tag !== 'pre' && node.tag !== 'textarea' && (style?.noWrap ?? inNoWrap);
        const parents = parentClasses(cssClasses);
        scope = parents.length ? ancestors.concat(parents) : ancestors;
        nextAncMeta = ancMeta.concat([elMeta]);
      }

      const ownStyleSnap = style ? { ...style } : undefined;
      // DSH-CSS[nowrap] 既有规则。继承单行约束并折叠硬换行，pre 和 textarea 处重置。
      if (childNoWrap && typeof projected.text === 'string') {
        projected.text = projected.text.replace(/[ \t]*(?:(?:\r\n?|\n)[ \t]*)+/g, ' ');
      }
      const validChildIds = canReuseOwn ? cached.validChildIds : node.children.filter(cid => view.nodes.has(cid));
      let childSibs;
      if (canReuseOwn && cached.childSibs) {
        childSibs = cached.childSibs;
        let clonedSibs = false;
        for (let cidx = 0; cidx < validChildIds.length; cidx++) {
          const cid = validChildIds[cidx];
          if (view.dirtySelf.has(cid) || view.dirtySubtree.has(cid) || view.dirtyPath.has(cid)) {
            if (!clonedSibs) {
              childSibs = childSibs.slice();
              clonedSibs = true;
            }
            childSibs[cidx] = buildElementMeta(view, cid, childSibs, cidx, validChildIds.length);
          }
        }
      } else {
        childSibs = [];
        for (let cidx = 0; cidx < validChildIds.length; cidx++) {
          childSibs.push(buildElementMeta(view, validChildIds[cidx], childSibs, cidx, validChildIds.length));
        }
      }

      const childAncDirty = ancDirty || view.dirtySubtree.has(id);
      const preHoverSize = activeHoverSources.size;
      const children = [];
      let prevChildSubtreeDirty = false;
      for (let cidx = 0; cidx < validChildIds.length; cidx++) {
        const cid = validChildIds[cidx];
        const child = serialize(
          cid, zoom, childNoWrap, variables, scope, childRestDisplays, childHoverDisplays,
          nextAncMeta, childSibs[cidx], childAncDirty, prevChildSubtreeDirty || childrenDirty, cidx, validChildIds.length,
        );
        prevChildSubtreeDirty = view.dirtySubtree.has(cid);
        if (!child) continue;
        // DSH-CSS[contents] 公共规则。移除无交互的 display:contents 布局盒，保留事件、插槽和浮层边界。
        if (child.style?.contents && !child.events?.length && !child.seat && !child.portal) {
          for (const gc of child.children) {
            children.push(view.patchMode || !recomputedIds.has(gc.id) ? { ...gc } : gc);
          }
        } else {
          children.push(recomputedIds.has(child.id) ? child : { ...child });
        }
      }
      const subtreeHoverSources = [];
      if (activeHoverSources.size > preHoverSize || (cached?.hoverSources && !canReuseOwn)) {
        for (const src of activeHoverSources) {
          if (src !== id) subtreeHoverSources.push(src);
        }
      } else if (cached?.hoverSources) {
        for (const src of cached.hoverSources) {
          if (src !== id) subtreeHoverSources.push(src);
        }
      }
      if (style?.hoverDisplay) subtreeHoverSources.push(style.hoverDisplay.source);

      const classesFor = cid => view.nodes.get(cid)?.cssClasses;
      const beforeChildStyles = children.map(c => c.style);
      const touchedDeepChildren = [];
      style = resolveHover(cssClasses, children, classesFor, variables, style);
      applyChildren(cssClasses, children, classesFor, scope, style, variables, view.patchMode ? touchedDeepChildren : undefined, { preMatched: true });
      if (node.tag === 'div' && !style?.flexDirection && !style?.gridColumns && style?.fullWidth && style?.clip) {
        const flow = children.filter(c => !c.portal && c.style?.position !== 'absolute');
        if (flow.length >= 2 && flow.every(c => c.style?.flexDirection || c.style?.fullWidth)) {
          style = { flexDirection: 'column', ...style };
        }
      }
      if (activeHoverSources.has(id)) {
        style = { ...style, hoverDisplaySource: true };
      }
      if (node.portal && style.positionAnchor) {
        const next = { ...style };
        if (next.position === 'absolute') delete next.position;
        for (const side of ['top', 'right', 'bottom', 'left', 'fill']) {
          if (effectiveExplicit?.[side] === undefined) delete next[side];
        }
        style = next;
      }
      // DSH-ADAPT[workspace-scroll] 原版 listArea 在滚动模式是块容器。GPUI 的列容器
      // 会把 flex:1 的包裹层压到视口高度。仅沿列表的纵向包裹层恢复内容高度，保留行内分宽。
      if (domAttributes?.includes('data-sidebar-list-area') && style.scroll) {
        const sizeContent = (item, topLevel) => {
          if (!item.style || item.portal || item.style.position === 'absolute') return;
          const prevStyle = item.style;
          item.style = { ...item.style, flexGrow: false, flexNone: true };
          if (!topLevel && !styleShallowEqual(prevStyle, item.style)) {
            touchedDeepChildren.push(item);
          }
          if (item.style.flexDirection === 'column' && !item.style.scroll) {
            item.children = item.children.map(sub => {
              const copy = recomputedIds.has(sub.id) ? sub : { ...sub };
              sizeContent(copy, false);
              return copy;
            });
          }
        };
        for (const item of children) sizeContent(item, true);
      }
      // Generic non-wrapping flex-none button row width reservation so siblings cannot squeeze icon buttons onto multiple lines.
      if (style.flexDirection === 'row' && style.flexNone && style.width == null && style.flexWrap !== 'wrap' &&
          children.length && children.every(child => child.tag === 'button' && Number.isFinite(child.style.width))) {
        const width = children.reduce((sum, { style }) => {
          const [all = 0, right = all, , left = right] = style.margin ?? [];
          return sum + style.width + left + right;
        }, (children.length - 1) * (style.gap ?? 0));
        style = { ...style, width };
      }
      if (domAttributes?.includes('data-image-preview')) {
        const surface = children.find(child => child.zoomSurface);
        if (surface?.style.width) style = { ...style, fullWidth: false,
          width: Math.max(zoom?.width ?? 0, surface.style.width + 24) };
      }
      if (node.zoomSurface) {
        const image = children.find(child => child.image?.width && child.image.height);
        if (image) {
          const { width, height } = image.image;
          const scale = zoom?.mode === 'fixed' ? zoom.scale : Math.min(1, Math.max(1, zoom?.width - 24 || 1) / width);
          const size = node.zoomHidden ? { width: 0, height: 0 } : { width: width * scale, height: height * scale };
          style = { ...style, ...size, fullWidth: false, flexNone: true, marginLeftAuto: false };
          image.style = { ...image.style, ...size, fullWidth: false, flexNone: true };
        }
      }
      if (needsCssLayoutSolver(style, children)) {
        const containerSpec = buildCssLayoutSpec(style, node.tag);
        if (containerSpec) {
          style = { ...style, cssLayout: containerSpec };
          for (let cidx = 0; cidx < children.length; cidx++) {
            const c = children[cidx];
            if (c.portal || c.style?.cssLayout) continue;
            const childSpec = buildCssLayoutSpec(c.style, c.tag, { isLeaf: !c.children?.length });
            if (childSpec) {
              const copy = recomputedIds.has(c.id) ? c : { ...c };
              copy.style = { ...c.style, cssLayout: childSpec };
              children[cidx] = copy;
              touchedDeepChildren.push(copy);
            }
          }
        }
      }
      if (view.patchMode) {
        for (const deep of touchedDeepChildren) emitPatchNode(deep);
        const prevPost = cached?.childPostStyles;
        for (let cidx = 0; cidx < children.length; cidx++) {
          const c = children[cidx];
          if (recomputedIds.has(c.id)) {
            emitPatchNode(c);
          } else {
            const oldPost = prevPost?.get(c.id) ?? beforeChildStyles[cidx];
            if (!styleShallowEqual(oldPost, c.style)) emitPatchNode(c);
          }
        }
      }
      const childPostStyles = view.patchMode ? new Map(children.map(c => [c.id, c.style])) : undefined;
      if ((!projected.label || !String(projected.label).trim()) && attrs?.['aria-labelledby']) {
        const resolved = resolveLabelledBy(attrs['aria-labelledby']);
        if (resolved) projected.label = resolved;
      }
      const result = { ...projected, style, children };
      recomputedIds.add(id);
      view.projCache.set(id, {
        hidden: false,
        node: result,
        ownStyle: ownStyleSnap,
        elMeta,
        variables,
        scope,
        childRestDisplays,
        childHoverDisplays,
        childNoWrap,
        nextAncMeta,
        validChildIds,
        childSibs,
        childPostStyles,
        inNoWrap,
        zoom,
        inherited,
        restDisplays,
        hoverDisplays,
        index: idx,
        count: cnt,
        hoverSources: subtreeHoverSources.length ? subtreeHoverSources : null,
        usedHas,
        rev: frameRev,
      });
      return result;
    };
    const rootAttrs = platform === 'darwin'
      ? { 'data-platform': 'darwin' }
      : platform === 'win32'
        ? { 'data-platform': 'win32', 'data-windows-titlebar': '' }
        : { 'data-platform': platform };
    const rootMeta = {
      id: 0,
      tag: 'html',
      domId: null,
      classes: [],
      attrs: rootAttrs,
      empty: false,
      disabled: false,
      hovered: false,
      siblings: [],
      index: 0,
      count: 1,
    };
    const rootAncestors = [rootMeta];
    if (view.emitSeats) {
      const rootNode = view.nodes.get(view.element);
      if (!rootNode) {
        view.emitSeats([], new Set());
        return;
      }
      const validChildIds = rootNode.children.filter(cid => view.nodes.has(cid));
      const activeSeats = new Set();
      for (const cid of validChildIds) collectActiveSeats(view, cid, activeSeats);
      const targetIds = dirtyTopIds instanceof Set
        ? validChildIds.filter(cid => dirtyTopIds.has(cid))
        : validChildIds;
      if (!targetIds.length) {
        view.emitSeats([], activeSeats);
        return;
      }
      const rootElMeta = buildElementMeta(view, view.element);
      const { style: matchedRaw, customVars } = matchRulesWithVars(
        rootElMeta, rootAncestors, rootElMeta.siblings, rootElMeta.index, rootElMeta.count, undefined,
      );
      const matched = resolveColors(matchedRaw);
      const effectiveExplicit = { ...rootNode.explicitStyle };
      const merged = { ...matched, ...effectiveExplicit };
      for (const [k, v] of Object.entries(merged)) {
        if (v === null || v === undefined) delete merged[k];
      }
      const baseVars = Object.keys(customVars).length ? customVars : undefined;
      const { style: computed, variables: nextVars } = inherit(rootNode.cssClasses, merged, baseVars);
      const variables = computed.color !== undefined ? { ...nextVars, $currentColor: computed.color } : nextVars;
      const restDisplays = resolveHoverDisplay(rootNode.cssClasses, undefined, undefined, computed);
      if (restDisplays?.hidden) {
        view.emitSeats([], activeSeats);
        return;
      }
      const childRestDisplays = descendantDisplay(rootNode.cssClasses, Boolean(view.hovered?.has(view.element)), undefined);
      const childHoverDisplays = descendantDisplay(rootNode.cssClasses, true, undefined, view.element);
      const noWrap = rootNode.tag !== 'pre' && rootNode.tag !== 'textarea' && Boolean(computed?.noWrap);
      const parents = parentClasses(rootNode.cssClasses);
      const nextAncMeta = rootAncestors.concat([rootElMeta]);
      const serialized = [];
      for (const cid of targetIds) {
        const child = serialize(cid, undefined, noWrap, variables, parents, childRestDisplays, childHoverDisplays, nextAncMeta);
        if (!child) continue;
        if (child.style?.contents && !child.events?.length && !child.seat && !child.portal) {
          serialized.push(...child.children);
        } else {
          serialized.push(child);
        }
      }
      view.emitSeats(serialized, activeSeats);
      view.dirtySelf.clear();
      view.dirtySubtree.clear();
      view.dirtyChildren.clear();
      view.dirtyPath.clear();
      view.pendingRemoved.clear();
      view.fullDirty = false;
      return;
    }
    const root = serialize(view.element, undefined, false, undefined, [], undefined, undefined, rootAncestors) ?? null;
    if (view.patchMode && !view.emit && !view.emitSeats) {
      if (root) emitPatchNode(root);
      const remove = [...view.pendingRemoved];
      view.pendingRemoved.clear();
      const rootId = root ? root.id : null;
      if (isReset || patchUpsert.length || remove.length || rootId !== view.lastRootId) {
        view.lastRootId = rootId;
        emit(view, 'patch', { root: rootId, reset: isReset, upsert: patchUpsert, remove });
      }
    } else if (view.emit) {
      view.emit(root);
    } else {
      emit(view, 'frame', { tree: root });
    }
    view.dirtySelf.clear();
    view.dirtySubtree.clear();
    view.dirtyChildren.clear();
    view.dirtyPath.clear();
    view.fullDirty = false;
    } finally {
      endFrame();
    }
  }

  function invalidate(view, nodeId) {
    if (view) {
      if (nodeId !== undefined) {
        view.dirtySelf.add(nodeId);
        view.dirtySubtree.add(nodeId);
        markPath(view, nodeId);
      } else {
        view.fullDirty = true;
      }
    }
    if (view.emitSeats) {
      if (nodeId !== undefined && !view.dirtyAll) {
        const top = topChildId(view, nodeId);
        if (top !== undefined) (view.pendingDirtyTopIds ??= new Set()).add(top);
        else view.dirtyAll = true;
      } else {
        view.dirtyAll = true;
      }
    }
    if (view.projectionPending) return;
    view.projectionPending = true;
    queueMicrotask(() => {
      view.projectionPending = false;
      if (current === view) {
        const dirty = view.emitSeats && !view.dirtyAll ? view.pendingDirtyTopIds : undefined;
        view.dirtyAll = false;
        view.pendingDirtyTopIds = undefined;
        publish(view, dirty);
      }
    });
  }

  function applyBatch(view, wire) {
    const removed = [];
    const nodes = view.nodes;
    const incremental = Boolean(view.emitSeats);
    const dirtyTopIds = incremental ? new Set() : undefined;
    const touchedIds = incremental ? new Set() : undefined;
    let dirtyAll = incremental && Boolean(view.dirtyAll);
    if (incremental) {
      view.dirtyAll = false;
      if (dirtyAll) view.pendingDirtyTopIds = undefined;
    }
    const ops = typeof wire === 'string' ? JSON.parse(wire) : wire;
    for (const [op, id, argument, detail] of ops) {
      const node = nodes.get(id);
      switch (op) {
        case 'createElement':
          nodes.set(id, { id, children: [], events: [] });
          view.dirtySelf.add(id);
          markPath(view, id);
          if (incremental && !dirtyAll) touchedIds.add(id);
          break;
        case 'destroyElement': {
          const parentId = view.parents?.get(id);
          if (incremental && !dirtyAll) {
            const top = topChildId(view, id);
            if (top !== undefined && top !== id) dirtyTopIds.add(top);
          }
          if (parentId !== undefined) {
            const parent = nodes.get(parentId);
            if (parent) parent.children = parent.children.filter(child => child !== id);
            view.parents.delete(id);
            view.dirtySelf.add(parentId);
            view.dirtyChildren.add(parentId);
            markPath(view, parentId);
          }
          view.projCache.delete(id);
          view.dirtySelf.delete(id);
          view.dirtySubtree.delete(id);
          view.dirtyChildren.delete(id);
          view.dirtyPath.delete(id);
          view.pendingRemoved.add(id);
          dom.mutation(view, id, 'childList');
          view.hovered?.delete(id);
          nodes.delete(id);
          dom.detach(view, id);
          view.elements?.delete(id);
          view.handlers?.delete(id);
          removed.push(id);
          break;
        }
        case 'appendChild':
        case 'insertBefore': {
          node.children = node.children.filter(child => child !== argument);
          const before = op === 'insertBefore' ? node.children.indexOf(detail) : -1;
          node.children.splice(before < 0 ? node.children.length : before, 0, argument);
          const prevParentId = view.parents?.get(argument);
          if (prevParentId !== undefined && prevParentId !== id) {
            view.dirtySelf.add(prevParentId);
            view.dirtyChildren.add(prevParentId);
            markPath(view, prevParentId);
            view.dirtySelf.add(argument);
            view.dirtySubtree.add(argument);
          }
          if (incremental && !dirtyAll && prevParentId !== undefined) {
            const oldTop = topChildId(view, argument);
            if (oldTop !== undefined && oldTop !== argument) dirtyTopIds.add(oldTop);
          }
          view.parents?.set(argument, id);
          view.dirtySelf.add(id);
          view.dirtyChildren.add(id);
          markPath(view, id);
          if (view.dirtyPath.has(argument) || view.dirtySelf.has(argument)) markPath(view, argument);
          if (incremental && !dirtyAll) {
            if (id === view.element) dirtyTopIds.add(argument);
            else {
              touchedIds.add(id);
              touchedIds.add(argument);
            }
          }
          dom.mutation(view, id, 'childList');
          break;
        }
        case 'setRoot':
          view.element = id;
          view.fullDirty = true;
          if (incremental) dirtyAll = true;
          break;
        case 'setText':
          node.text = argument;
          view.dirtySelf.add(id);
          markPath(view, id);
          dom.mutation(view, id, 'characterData');
          if (incremental && !dirtyAll) {
            if (id === view.element) dirtyAll = true;
            else touchedIds.add(id);
          }
          break;
        case 'setStyle': {
          node.style = normalizeStyleObject(argument);
          if (node.style.scroll || node.role || node.previewLine !== undefined) {
            node.style.highlightColor = color(token('--dsw-alias-interactive-bg-hover'));
            node.style.focusColor = color(token('--dsw-alias-state-business-primary'));
          }
          view.dirtySelf.add(id);
          view.dirtySubtree.add(id);
          markPath(view, id);
          if (incremental && !dirtyAll) {
            if (id === view.element) dirtyAll = true;
            else touchedIds.add(id);
          }
          break;
        }
        case 'setEventListener':
          node.events = node.events.filter(event => event !== argument);
          if (detail) node.events.push(argument);
          view.dirtySelf.add(id);
          markPath(view, id);
          if (incremental && !dirtyAll) {
            if (id === view.element) dirtyAll = true;
            else touchedIds.add(id);
          }
          break;
        case 'setCustomProp':
          if (argument === 'hostHandlerToken') {
            const handlers = view.pendingHandlers?.get(detail);
            if (handlers) {
              view.handlers.set(id, handlers);
              view.pendingHandlers.delete(detail);
            }
            break;
          }
          view.dirtySelf.add(id);
          if (
            argument === 'hostCssClasses' ||
            argument === 'hostAttrs' ||
            argument === 'hostInitialStyle' ||
            argument === 'hostExplicitStyle' ||
            argument === 'hostDomId' ||
            argument === 'hostTag' ||
            argument === 'hostDomAttributes' ||
            argument === 'hostSelectorAttributes' ||
            argument === 'hostDisabled' ||
            argument === 'hostSelected' ||
            argument === 'hostZoomFrame' ||
            argument === 'hostZoomMode' ||
            argument === 'hostZoomHidden' ||
            argument === 'hostZoomSurface' ||
            argument === 'hostPortal' ||
            argument === 'hostSeat'
          ) {
            view.dirtySubtree.add(id);
          }
          markPath(view, id);
          if (incremental && !dirtyAll) {
            if (id === view.element) dirtyAll = true;
            else touchedIds.add(id);
          }
          if (argument === 'hostCssClasses') node.cssClasses = detail?.split(/\s+/);
          if (argument === 'hostAttrs') node.attrs = detail;
          if (argument === 'hostInitialStyle') {
            node.initialStyle = detail ? normalizeStyleObject(detail) : undefined;
          }
          if (argument === 'hostExplicitStyle') {
            node.explicitStyle = detail ? normalizeStyleObject(detail) : undefined;
          }
          if (argument === 'hostDomId') node.domId = detail;
          if (argument === 'hostTag') node.tag = detail;
          if (argument === 'hostDomRole') node.domRole = detail;
          if (argument === 'hostDomAttributes') node.domAttributes = detail;
          if (argument === 'hostSelectorAttributes') node.selectorAttributes = detail;
          if (argument === 'hostMeasure') node.measure = detail || undefined;
          if (argument === 'hostPointerTarget') node.pointerTarget = detail || undefined;
          if (argument === 'hostRowDrag') node.rowDrag = detail;
          if (argument === 'hostSeat') node.seat = detail;
          if (argument === 'hostRowKey') node.rowKey = detail;
          if (argument === 'hostNativeSlot') node.nativeSlot = detail;
          if (argument === 'hostPlaceholder') node.placeholder = detail;
          if (argument === 'hostInlineFlow') node.inlineFlow = detail;
          if (argument === 'hostInlineRun') node.inlineRun = detail;
          if (argument === 'hostPortal') node.portal = detail;
          if (argument === 'hostAnchoredMenu') node.anchoredMenu = detail === true || undefined;
          if (argument === 'hostInput') node.input = detail;
          if (argument === 'hostImage') node.image = detail;
          if (argument === 'hostZoomFrame') node.zoomFrame = detail || undefined;
          if (argument === 'hostZoomScroll') node.zoomScroll = detail || undefined;
          if (argument === 'hostZoomSurface') node.zoomSurface = detail || undefined;
          if (argument === 'hostZoomHidden') node.zoomHidden = detail || undefined;
          if (argument === 'hostZoomMode') node.zoomMode = detail;
          if (argument === 'hostSvg') node.svg = detail;
          if (argument === 'hostMarkdown') node.markdown = detail;
          if (argument === 'hostFenceBody') node.fenceBody = detail;
          if (argument === 'hostMarkdownStreaming') node.markdownStreaming = detail;
          if (argument === 'hostMarkdownCompact') node.markdownCompact = detail;
          if (argument === 'hostPreviewBody') node.previewBody = detail;
          if (argument === 'hostPreviewWrap') node.previewWrap = detail;
          if (argument === 'hostPreviewLine') {
            node.previewLine = detail;
            if (node.style && detail !== undefined) node.style.highlightColor = color(token('--dsw-alias-interactive-bg-hover'));
          }
          if (argument === 'hostLabel') node.label = detail;
          if (argument === 'hostTitle') node.title = detail;
          if (argument === 'hostPointerEvents') node.pointerEvents = detail;
          if (argument === 'hostSelected') node.selected = detail;
          if (argument === 'hostRole') {
            node.role = detail;
            if (node.style) {
              node.style.focusColor = color(token('--dsw-alias-state-business-primary'));
              node.style.highlightColor = color(token('--dsw-alias-interactive-bg-hover'));
            }
          }
          if (argument === 'hostDisabled') node.disabled = detail;
          break;
      }
    }
    if (incremental) {
      if (dirtyAll) {
        publish(view);
      } else {
        for (const tid of touchedIds) {
          const top = topChildId(view, tid);
          if (top !== undefined) dirtyTopIds.add(top);
        }
        publish(view, dirtyTopIds);
      }
    } else {
      publish(view);
    }
    view.pendingHandlers?.clear();
    return removed;
  }

  const events = {
    click: 'onClick', doubleClick: 'onDoubleClick', mouseDown: 'onMouseDown', mouseMove: 'onMouseMove',
    contextMenu: 'onContextMenu',
    pointerMove: 'onPointerMove', pointerEnter: 'onPointerEnter', pointerLeave: 'onPointerLeave',
    pointerDown: 'onPointerDown', pointerUp: 'onPointerUp', dragStart: 'onDragStart', clickCapture: 'onClickCapture',
    dragOver: 'onDragOver', dragEnd: 'onDragEnd', drop: 'onDrop',
    keyDownCapture: 'onKeyDownCapture', pointerDownCapture: 'onPointerDownCapture', pointerUpCapture: 'onPointerUpCapture',
    keyDown: 'onKeyDown', change: 'onChange', focus: 'onFocus', blur: 'onBlur',
    focusCapture: 'onFocusCapture', blurCapture: 'onBlurCapture', scroll: 'onScroll', scrollCapture: 'onScrollCapture',
  };
  const dom = createControlDocument(document, () => current, (view, id, event, value) => {
    view.handlers.get(id)?.[events[event]]?.(value);
  }, (view, id) => emit(view, 'focus', { id }), (view, id, horizontal) => emit(view, 'scroll', { id, horizontal }), invalidate);

  function classifyImageSource(src) {
    if (typeof src !== 'string' || !src) return { kind: 'error' };
    if (src.startsWith('data:image/svg+xml;base64,')) {
      try {
        const markup = Buffer.from(src.slice('data:image/svg+xml;base64,'.length), 'base64').toString('utf8');
        if (/<svg[\s>]/i.test(markup)) return { kind: 'svg', markup };
      } catch {}
      return { kind: 'error' };
    }
    if (src.startsWith('data:image/svg+xml,')) {
      try {
        const markup = decodeURIComponent(src.slice('data:image/svg+xml,'.length));
        if (/<svg[\s>]/i.test(markup)) return { kind: 'svg', markup };
      } catch {}
      return { kind: 'error' };
    }
    if (/^data:image\/(?:png|jpeg|jpg|webp)(?:;mask)?;base64,[A-Za-z0-9+/=\s]+$/i.test(src)) {
      return { kind: 'image' };
    }
    if (/^dshr-[a-z-]+:/.test(src)) {
      return { kind: 'image' };
    }
    return { kind: 'error' };
  }

  function inlineSvg(tag, props) {
    const tags = ['svg', 'g', 'path', 'rect', 'circle', 'ellipse', 'line', 'polyline', 'polygon',
      'defs', 'clipPath', 'mask', 'linearGradient', 'radialGradient', 'stop', 'animate', 'foreignObject'];
    if (!tags.includes(tag) || typeof props !== 'object') return '';
    if (tag === 'animate' && props.attributeName !== 'd') return '';
    const attributes = new Map(Object.entries(props).filter(([key, value]) =>
      /^[a-z][\w-]*$/i.test(key) && !/^(on|host|aria-|data-)/.test(key)
        && !['children', 'ref', 'className'].includes(key) && ['string', 'number'].includes(typeof value)));
    const style = styleFor(props.className);
    for (const [name, value] of Object.entries({
      fill: style.svgFill, stroke: style.svgStroke, 'stroke-width': style.svgStrokeWidth?.replace(/px$/, ''),
      'stroke-linecap': style.svgStrokeLinecap,
    })) {
      if (value !== undefined && !attributes.has(name)) attributes.set(name, value);
    }
    if (tag === 'svg') attributes.set('xmlns', 'http://www.w3.org/2000/svg');
    const escaped = value => String(value).replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
    const attr = [...attributes].map(([key, value]) => {
      const name = /^(fill|stroke|clip|stop)[A-Z]/.test(key) ? key.replace(/[A-Z]/g, letter => '-' + letter.toLowerCase()) : key;
      return ` ${name}="${escaped(typeof value === 'string' ? paintValue(value) ?? value : value)}"`;
    }).join('');
    const rawHtml = props.dangerouslySetInnerHTML?.__html;
    const children = typeof rawHtml === 'string'
      ? rawHtml
      : React.Children.toArray(props.children).map(child => {
        if (!React.isValidElement(child)) return '';
        if (tag === 'foreignObject' && child.props.hostTag === 'div' && typeof child.props.style?.background === 'string') {
          return `<div style="background:${escaped(child.props.style.background)}"></div>`;
        }
        return inlineSvg(child.props.hostTag, child.props);
      }).join('');
    return `<${tag}${attr}>${children}</${tag}>`;
  }

  function HostedImg({ onLoad, onError, ref: userRef, ...props }) {
    const src = props.src;
    const info = classifyImageSource(src);
    const loaded = info.kind !== 'error';
    const naturalWidth = loaded ? (Number(props.width) || 24) : 0;
    const naturalHeight = loaded ? (Number(props.height) || 24) : 0;
    const settledRef = React.useRef({ onLoad, onError });
    settledRef.current = { onLoad, onError };
    const forwardRef = React.useCallback(element => {
      if (element) {
        element.complete = true;
        element.naturalWidth = naturalWidth;
        element.naturalHeight = naturalHeight;
      }
      if (typeof userRef === 'function') userRef(element);
      else if (userRef && typeof userRef === 'object') userRef.current = element;
    }, [userRef, naturalWidth, naturalHeight]);
    React.useEffect(() => {
      const event = { target: { src, complete: true, naturalWidth, naturalHeight },
        currentTarget: { src, complete: true, naturalWidth, naturalHeight } };
      if (loaded) settledRef.current.onLoad?.(event);
      else settledRef.current.onError?.(event);
    }, [src, loaded, naturalWidth, naturalHeight]);
    return jsx('img', { ...props, ref: forwardRef, __dshrImgResolved: true });
  }

  function Details({ open: initialOpen = false, onToggle, children, ...props }) {
    const [open, setOpen] = React.useState(initialOpen);
    const [summary, ...body] = React.Children.toArray(children);
    return jsx('div', { ...props, children: [
      jsx('button', { className: summary?.props.className, 'aria-expanded': open, onClick: event => {
        setOpen(!open);
        onToggle?.(event);
      }, children: summary?.props.children }, 'summary'),
      open && body,
    ] });
  }

  function Select({ value, disabled, onChange, children, className, style: inlineStyle, 'aria-label': ariaLabel }) {
    const [open, setOpen] = React.useState(false);
    const trigger = React.useRef(null);
    const options = React.Children.toArray(children);
    const selected = options.findIndex(option => option.props.value === value);
    function choose(option) {
      if (option && !option.props.disabled) onChange?.({ target: { value: option.props.value } });
    }
    return jsx('div', { style: { minWidth: 0, flexGrow: true, flexDirection: 'column', fullWidth: true }, onBlur(event) {
      if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }, onKeyDown(event) {
      if (event.nativeEvent.isComposing || disabled) return;
      if (event.key === 'Escape' && open) {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        trigger.current?.focus();
      } else if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
        event.preventDefault();
        const enabled = option => !option.props.disabled;
        choose(event.key === 'ArrowUp' ? options.slice(0, Math.max(0, selected)).findLast(enabled)
          : options.slice(selected + 1).find(enabled));
      }
    }, children: [
      jsx('button', { ref: trigger, className, 'aria-label': ariaLabel, disabled, 'aria-expanded': open && !disabled,
        style: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', fullWidth: true, noWrap: true,
          height: 34, padding: [0, 10], radius: 8, fontSize: 13, lineHeight: 20, borderWidth: 1,
          borderColor: token('--dsw-alias-border-l3'), backgroundColor: token('--dsw-alias-bg-layer-2'),
          color: token('--dsw-alias-label-primary'), hoverColor: token('--dsw-alias-interactive-bg-hover'),
          ...styleFor(className), ...inlineStyle },
        onClick: () => setOpen(!open), children: options[selected]?.props.children }, 'trigger'),
      open && !disabled && jsx('div', { role: 'listbox', style: { flexDirection: 'column', fullWidth: true, gap: 2,
        padding: [4], marginTop: 4, radius: 8, borderWidth: 1, borderColor: token('--dsw-alias-border-l2'),
        backgroundColor: token('--dsw-alias-bg-layer-2') }, children: options.map(option =>
        jsx('button', { role: 'option', disabled: option.props.disabled, 'aria-selected': option.props.value === value,
          style: { flexDirection: 'row', alignItems: 'center', fullWidth: true, noWrap: true, height: 30, padding: [0, 8],
            radius: 6, fontSize: 13, lineHeight: 20, color: token('--dsw-alias-label-primary'),
            hoverColor: token('--dsw-alias-interactive-bg-hover'),
            ...(option.props.value === value ? { backgroundColor: token('--dsw-alias-bg-skeleton') } : {}) },
          onClick() { choose(option); setOpen(false); trigger.current?.focus(); }, children: option.props.children },
        option.key)) }, 'options'),
    ] });
  }

  function CheckboxInput({ checked = false, indeterminate = false, disabled = false, onChange, className, style: inlineStyle,
    'aria-label': ariaLabel, title, autoFocus, 'data-modal-autofocus': modalAutofocus }) {
    const filled = Boolean(checked || indeterminate);
    return jsx('span', {
      style: {
        width: 16, height: 16, radius: 4, flexNone: true, flexDirection: 'row', alignItems: 'center', justifyContent: 'center',
        borderWidth: 1,
        borderColor: token(filled ? '--dsw-alias-button-primary-fill' : '--dsw-alias-border-l4'),
        backgroundColor: token(filled ? '--dsw-alias-button-primary-fill' : '--dsw-alias-bg-layer-1'),
        ...styleFor(className), ...inlineStyle,
      },
      children: indeterminate
        ? jsx('span', { style: { width: 8, height: 2, radius: 1, backgroundColor: token('--dsw-alias-label-primary-foreground') } }, 'dash')
        : checked
          ? jsx(controls.IconCheckOutlineRegular, { size: 12, style: { color: token('--dsw-alias-label-primary-foreground') } }, 'mark')
          : null,
    });
  }
  function NativeCheckbox({ checked = false, indeterminate = false, disabled = false, onChange, className, style: inlineStyle,
    'aria-label': ariaLabel, title, autoFocus, 'data-modal-autofocus': modalAutofocus }) {
    return jsx('button', {
      type: 'button', role: 'checkbox', 'aria-checked': indeterminate ? 'mixed' : Boolean(checked),
      'aria-label': ariaLabel, title, disabled, className,
      'data-modal-autofocus': modalAutofocus || undefined, autoFocus,
      onClick: event => { event?.stopPropagation?.(); if (!disabled) onChange?.({ target: { checked: !checked } }); },
      style: { flexNone: true, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', ...styleFor(className), ...inlineStyle },
      children: jsx(CheckboxInput, { checked, indeterminate }, 'box'),
    });
  }

  function hosted(create, tag, props, key) {
    if (typeof tag !== 'string') return create(tag, props, key);
    if (props.role === 'treeitem') {
      props = { tabIndex: 0, ...props, disabled: props.disabled || props['aria-disabled'] === true || props['aria-disabled'] === 'true' };
    }
    if (tag === 'details') return create(Details, props, key);
    if (tag === 'select') return create(Select, props, key);
    if (tag === 'img' && !props.__dshrImgResolved && (props.onLoad || props.onError || props.ref)) {
      return create(HostedImg, props, key);
    }
    if (tag === 'input' && props.type === 'checkbox') return create(NativeCheckbox, props, key);
    if (tag === 'label' && !props.onClick) {
      const checkbox = React.Children.toArray(props.children)
        .find(child => React.isValidElement(child) && child.type === NativeCheckbox);
      if (checkbox) {
        props = {
          ...props,
          onClick: () => {
            if (!checkbox.props.disabled) {
              checkbox.props.onChange?.({ target: { checked: !checkbox.props.checked } });
            }
          },
        };
      }
    }
    const link = tag === 'a' && typeof props.href === 'string';
    const attrs = {};
    for (const [k, v] of Object.entries(props)) {
      if (v === undefined || v === null) continue;
      if (k.startsWith('data-') && !k.startsWith('data-dshr-')) {
        if (v !== false) attrs[k] = v === true ? 'true' : String(v);
      } else if (k.startsWith('aria-')) {
        attrs[k] = v === true ? 'true' : v === false ? 'false' : String(v);
      } else if ((k === 'role' || k === 'type') && typeof v === 'string') {
        attrs[k] = v;
      } else if (k === 'disabled' || k === 'open' || k === 'hidden' || k === 'checked' || k === 'readOnly') {
        if (v === true) attrs[k.toLowerCase()] = '';
      }
    }
    const effectiveTag = link ? 'button' : tag;
    const classes = props.className?.split(/\s+/).filter(Boolean);
    const style = computeStyle(tag, props, {
      tag: effectiveTag,
      domId: props.id,
      classes: classes ?? [],
      attrs,
      disabled: props.disabled === true || (tag === 'textarea' && props.readOnly === true),
    });
    const explicitStyle = {
      ...(['svg', 'img'].includes(tag) ? { width: props.width, height: props.height, flexNone: true } : {}),
      ...props.style,
    };
    const setExplicit = patch => {
      Object.assign(style, patch);
      Object.assign(explicitStyle, patch);
    };
    if (style.screenReaderOnly) {
      delete style.screenReaderOnly;
      const label = props['aria-label'] ?? (typeof props.children === 'string' ? props.children : undefined);
      if (!label) return null;
      props = { ...props, 'aria-label': label, children: undefined };
      setExplicit({ width: 0, height: 0 });
    }
    // The GPUI editor paints the placeholder beside its native caret.
    const zoomFrame = props['data-document-zoom-frame'] === true;
    const zoomScroll = props['data-document-zoom-scrollport'] === true;
    const zoomSurface = props['data-document-zoom-surface'] === true;
    const keepMounted = props['data-session-panel-probe'] !== undefined || props['data-dshr-keep-mounted'] === true
      || props['data-dockkit-host'] !== undefined || props['data-sidebar-right-session'] !== undefined;
    if ((props.hidden || style.hidden) && !zoomSurface && !keepMounted && !classes?.some(name => displayTargets.has(name))
      || props['data-composer-placeholder'] || props['data-document-zoom-reveal-zone']) return null;
    if (props.hidden && keepMounted && !zoomSurface) setExplicit({ hidden: true });
    if (props.hidden && style.contents) setExplicit({ hidden: true, contents: false });
    if (zoomFrame || zoomScroll) setExplicit({ fullWidth: true, heightFraction: 1, minHeight: 0 });
    if (zoomFrame) setExplicit({ position: 'relative', clip: true });
    if (zoomScroll) setExplicit({ scroll: true, horizontalScroll: false });
    if (props['data-image-preview'] === true) setExplicit({ fullWidth: true, minHeightFraction: 1,
      alignItems: 'center', justifyContent: 'center', padding: [12], flexNone: true });
    if (props['data-document-zoom-controls']) {
      if (!props['data-document-zoom-visible']) return null;
      setExplicit({ position: 'absolute', right: 12, bottom: 12, flexDirection: 'row',
        alignItems: 'center', gap: 4, padding: [4], radius: 8,
        backgroundColor: token('--dsw-alias-bg-layer-2'), borderColor: token('--dsw-alias-border-l2') });
    }
    const editor = props['data-composer-input'] === true;
    if (editor) {
      setExplicit({ padding: [0], fullWidth: true });
    }
    if (props['data-input-scroll'] === true) {
      setExplicit({ scroll: false, fullWidth: true });
    }
    if (tag === 'dt' && Array.isArray(props.children)) {
      setExplicit({ flexDirection: 'row', alignItems: 'center', gap: 6 });
    }
    if (style.gridColumns && props['data-single'] === true) setExplicit({ gridColumns: 1 });
    // DSH-CSS[clipped-span] 既有推断。单行裁剪的 span 未设方向时按水平居中行测量。
    if (tag === 'span' && style.noWrap && style.clip && !style.flexDirection) {
      setExplicit({ flexDirection: 'row', alignItems: 'center' });
    }
    for (const pseudo of [':before', ':after']) {
      const layer = styleFor(props.className, pseudo);
      if (layer.position === 'absolute' && layer.fill) {
        if (style.backgroundColor === undefined && layer.backgroundColor !== undefined) setExplicit({ backgroundColor: layer.backgroundColor });
        if (style.borderColor === undefined && layer.borderColor !== undefined) setExplicit({ borderColor: layer.borderColor });
      }
    }

    if (props['data-question-scroll'] || props['data-plan-preview']) {
      setExplicit({ scroll: true, maxHeight: props['data-plan-preview'] ? 280 : 320 });
    }
    if (props['data-question-key'] || props['data-plan-review-key']) {
      setExplicit({ padding: [0], fullWidth: true });
    }
    if (props['data-approval-key']) {
      setExplicit({ padding: [0], fullWidth: true, alignItems: 'stretch' });
    }

    const imgSource = tag === 'img' ? classifyImageSource(props.src) : undefined;
    let svg = tag === 'svg' ? (props.hostSvg ?? inlineSvg(tag, props))
      : imgSource?.kind === 'svg' ? imgSource.markup : undefined;
    if (svg && style.scaleX === -1) {
      const bounds = /\bviewBox="([^"]+)"/.exec(svg)?.[1].trim().split(/[\s,]+/).map(Number);
      if (bounds?.length === 4 && bounds.every(Number.isFinite)) {
        const center = bounds[0] * 2 + bounds[2];
        svg = svg.replace(/(<svg\b[^>]*>)([\s\S]*)(<\/svg>)/,
          (_, open, drawing, close) => `${open}<g transform="translate(${center} 0) scale(-1 1)">${drawing}</g>${close}`);
      }
    }
    let children = svg ? undefined : props.children;
    if (Number.isSafeInteger(props['data-textpreview-line']) && Array.isArray(children)
      && children.length === 2 && typeof children[0] === 'string' && children[1] === '\n') {
      // Each native source row already starts a new line.
      children = children[0] || ' ';
    }
    if (tag === 'dl' && style.gridColumns) {
      const cellStyles = { dt: styleFor(props.className, ' dt'), dd: styleFor(props.className, ' dd') };
      const applyCellStyles = entries => React.Children.map(entries, child => {
        if (!React.isValidElement(child)) return child;
        if (child.type === React.Fragment) {
          return React.cloneElement(child, { children: applyCellStyles(child.props.children) });
        }
        const cell = cellStyles[child.props.hostTag];
        return cell ? React.cloneElement(child, { style: { ...cell, ...child.props.style } }) : child;
      });
      children = applyCellStyles(children);
    }
    if (Array.isArray(children) && children.every(child => typeof child === 'string' || typeof child === 'number')) {
      children = children.join('');
    }
    if (props['data-open'] === true) {
      children = React.Children.map(children, child => {
        const name = React.isValidElement(child) && child.props.className;
        if (typeof name !== 'string' || !/^[\w-]+$/.test(name)) return child;
        const state = styleFor(props.className, `[data-open] .${name}`);
        return Object.keys(state).length ? React.cloneElement(child, { style: { ...child.props.style, ...state } }) : child;
      });
    }
    if (React.isValidElement(children) && iconTypes.has(children.type)) {
      const iconStyle = styleFor(props.className, ' svg');
      if (style.rotateIcon) iconStyle.rotateIcon = true;
      if (Object.keys(iconStyle).length) children = React.cloneElement(children, { style: { ...children.props.style, ...iconStyle } });
    }
    if (React.isValidElement(children) && children.props.hostTag === 'img' && style.width && style.height) {
      // A native image always receives explicit bounds before it is decoded.
      const border = style.borderColor ? 2 : 0;
      children = React.cloneElement(children, { style: { ...children.props.style,
        width: style.width - border, height: style.height - border, fullWidth: false } });
    }
    if (tag === 'span') {
      const before = styleFor(props.className, ':before');
      if (before.borderColor && before.width && before.height) {
        children = jsx('span', { style: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', ...before }, children });
      }
    }
    if (tag === 'span' && Array.isArray(children) && children.some(child => child?.props?.['data-option-line'])) {
      setExplicit({ flexDirection: 'column', alignItems: 'flex-start' });
      delete style.flexWrap;
      delete explicitStyle.flexWrap;
    }
    if (props['data-option-line']) {
      setExplicit({ alignItems: 'center', fullWidth: true });
      delete style.flexWrap;
      delete style.maxWidthFraction;
      delete explicitStyle.flexWrap;
      delete explicitStyle.maxWidthFraction;
      const [label, badge] = children;
      children = [React.cloneElement(label, { style: { ...label.props.style, flexGrow: true } }), badge];
    }
    if (props['data-option-description']) {
      setExplicit({ fullWidth: true });
      delete style.maxWidthFraction;
      delete explicitStyle.maxWidthFraction;
    }

    const owner = current;
    if (classes?.some(name => hoverSources.has(name))) {
      const transition = (inside, handler) => event => {
        const hovered = owner.hovered ??= new Set();
        const id = event.currentTarget.id;
        if (inside) hovered.add(id);
        else hovered.delete(id);
        invalidate(owner, id);
        handler?.(event);
      };
      props = { ...props, onPointerEnter: transition(true, props.onPointerEnter),
        onPointerLeave: transition(false, props.onPointerLeave) };
    }
    if (link) {
      const click = props.onClick;
      props = { ...props, onClick: event => {
        click?.(event);
        if (!event.defaultPrevented && /^https?:\/\//i.test(props.href)) emit(owner, 'external', { url: props.href });
      } };
      if (style.color === undefined) setExplicit({ color: token('--dsw-alias-label-primary') });
    }
    const domTag = link ? 'button' : tag;
    const ownerRefCache = owner ? (owner.domRefs ??= { plain: new Map(), custom: new WeakMap() }) : null;
    let domRef;
    const userRef = props.ref;
    if (!ownerRefCache) {
      domRef = undefined;
    } else if (userRef && (typeof userRef === 'function' || typeof userRef === 'object')) {
      let byTag = ownerRefCache.custom.get(userRef);
      if (!byTag) ownerRefCache.custom.set(userRef, byTag = new Map());
      domRef = byTag.get(domTag);
      if (!domRef) {
        let attached = null;
        domRef = instance => {
          const element = instance === null ? null : dom.attach(owner, instance, domTag);
          if (element === attached) return;
          attached = element;
          if (typeof userRef === 'function') return userRef(element);
          userRef.current = element;
        };
        byTag.set(domTag, domRef);
      }
    } else {
      domRef = ownerRefCache.plain.get(domTag);
      if (!domRef) {
        domRef = instance => {
          if (instance !== null) dom.attach(owner, instance, domTag);
        };
        ownerRefCache.plain.set(domTag, domRef);
      }
    }
    let hostHandlerToken;
    if (owner) {
      const pending = owner.pendingHandlers ??= new Map();
      hostHandlerToken = (owner.nextHandlerToken = (owner.nextHandlerToken ?? 0) + 1);
      pending.set(hostHandlerToken, props);
    }
    return create('dshr-dom-node', {
      ...props, style, children,
      ref: domRef,
      hostHandlerToken,
      hostTag: domTag,
      hostDomRole: props.role,
      hostDomAttributes: Object.keys(props).filter(name => name.startsWith('data-') && props[name] !== undefined),
      hostAttrs: Object.keys(attrs).length ? attrs : undefined,
      hostInitialStyle: Object.keys(style).length ? style : undefined,
      hostExplicitStyle: Object.keys(explicitStyle).length ? explicitStyle : undefined,
      hostSelectorAttributes: props['data-dshr-selector-attributes'],
      hostMeasure: props['data-dshr-measure'] === true
        || props['data-dockkit-surface'] !== undefined
        || props['data-dockkit-pane'] !== undefined
        || props['data-dockkit-divider'] !== undefined
        || props['data-layout-divider'] !== undefined
        || props.role === 'separator'
        || undefined,
      hostPointerTarget: props['data-dshr-pointer-target'] === true
        || props['data-dockkit-divider'] !== undefined
        || props['data-layout-divider'] !== undefined
        || props.role === 'separator'
        || props['data-dockkit-tab'] !== undefined
        || undefined,
      hostRowDrag: props['data-dshr-row-drag'] && { kind: props['data-dshr-row-drag'], source: props.draggable === true,
        target: typeof props.onDrop === 'function', marker: props['data-dshr-row-marker'] },
      hostRole: props['data-approval-scroll'] !== undefined ? 'details'
        : link || tag === 'button' || props.role === 'button' || props.role === 'treeitem' ? 'button'
        : props['data-dshr-focus-target'] === true ? 'focus' : undefined,
      hostDisabled: props.disabled === true || (tag === 'textarea' && props.readOnly === true),
      hostCssClasses: props.className,
      hostDomId: props.id,
      hostLabel: props['aria-label'],
      hostTitle: props.title ?? (props['aria-pressed'] !== undefined ? props['aria-label'] : undefined),
      hostPointerEvents: ['pointerEnter', 'pointerLeave', 'pointerMove', 'doubleClick', 'contextMenu']
        .filter(event => props[events[event]]),
      hostSelected: ['page', 'true', true].includes(props['aria-current']) || props['aria-selected'] === true || props['aria-checked'] === true,
      hostSeat: props['data-dshr-seat'],
      hostRowKey: typeof props['data-row-key'] === 'string' ? props['data-row-key'] : undefined,
      hostNativeSlot: editor ? 'draft' : props['data-dshr-native-slot']
        ?? (tag === 'button' && props['data-modal-autofocus'] ? 'modal-autofocus' : undefined),
      hostPreviewBody: props['data-textpreview-body'] === true,
      hostPreviewWrap: props['data-textpreview-wrap'] !== undefined,
      hostPreviewLine: props['data-textpreview-line'],
      hostPlaceholder: editor ? props['data-placeholder'] : undefined,
      hostInlineFlow: props['data-dshr-inline-flow'] === true,
      hostInlineRun: props['data-dshr-inline-run'] === true,
      hostPortal: props['data-dshr-portal'] === true,
      hostAnchoredMenu: props['data-dshr-anchored-menu'] === true || undefined,
      hostSvg: svg || undefined,
      hostImage: tag === 'img' && imgSource?.kind === 'image' ? { source: props.src, fit: style.objectFit ?? 'cover',
        width: props['data-dshr-image-width'], height: props['data-dshr-image-height'],
        drag: props.draggable === true && /^dshr-(tool|preview)-image:/.test(props.src) || undefined } : undefined,
      hostZoomFrame: zoomFrame,
      hostZoomScroll: zoomScroll,
      hostZoomSurface: zoomSurface,
      hostZoomHidden: zoomSurface && props.hidden === true,
      hostZoomMode: props['data-document-zoom-mode'],
      hostInput: tag === 'input' || tag === 'textarea' ? {
        value: props.value ?? '', placeholder: props.placeholder ?? '',
        autoFocus: props.autoFocus || props['data-modal-autofocus'] === true || undefined, multiline: tag === 'textarea',
        masked: props.type === 'password' || undefined,
        editRevision: props['data-dshr-input-edit'],
      } : undefined,
    }, key);
  }
  const jsx = (tag, props, key) => hosted(runtime.jsx, tag, props, key);
  const jsxs = (tag, props, key) => hosted(runtime.jsxs, tag, props, key);
  const controls = controlPrimitives({ jsx, token, menuShadow, document, icons });
  const iconTypes = new Set(Object.keys(icons).map(name => controls[name]));
  // Only evaluate the selected release's verified component definitions.
  // Bytecode is compiled once per archive; each host gets a fresh sandbox.
  function component(code, bindings) {
    let script = compiledComponents.get(code);
    if (!script) {
      script = new Script(code);
      compiledComponents.set(code, script);
    }
    return script.runInNewContext({ ...bindings, react: React, react_jsx_runtime: bindings.m,
      Element: dom.Element, Node: dom.Element, HTMLElement: dom.Element,
      react_dom: bindings.Tn, clsx: bindings.pe, IconCheckCircleOutlineRegular: bindings.nb,
      Toast_module_css_default: bindings.Eo, ShortcutKeys_module_css_default: bindings.ga,
      SettingsForm_module_css_default: bindings.Oo, fields_module_css_default: bindings.Mt,
      IconInfoOutlineRegular: controls.IconInfoOutlineRegular, Tag: controls.Tag,
      _deepseek_ai_dsh_client_store: { createSnapshotStore },
      Tooltip: bindings.Gn, Button: bindings.Pi, Menu: bindings.zp,
      IconChevronDownOutlineRegular: bindings.xp, IconPlusOutlineRegular: bindings.$p });
  }
  const toastClasses = { toast: 'toast', text: 'text', icon: 'icon', success: 'success', action: 'action' };
  const toastNode = (create, tag, props, key) => {
    const style = {
      toast: { flexDirection: 'row', alignItems: 'center', gap: 10, maxWidth: 640,
        padding: [12, 16], radius: Number.parseFloat(token('--dsw-radius-lg')), fontSize: 14, lineHeight: 22,
        backgroundColor: token('--dsw-alias-toast-bg'), color: token('--dsw-alias-toast-label') },
      icon: { flexNone: true, color: token('--dsw-alias-state-warn-label') },
      'icon success': { flexNone: true, color: token('--dsw-alias-state-success-primary') },
      // DSH-ADAPT[toast-action] 既有提示条操作文字固定为一行，正文另行布局。
      action: { flexNone: true, padding: [0, 3], color: token('--dsw-alias-toast-action'), noWrap: true, flattenText: true },
    }[props.className];
    if (!style && props.className !== 'text') return create(tag, props, key);
    return create(tag, { ...props, className: undefined, style, 'data-dshr-inline-flow': props.className === 'text' }, key);
  };
  const StockToast = component(source('const HOLD_MS=', 'function fileSizeText(') + ';Toast', {
    x: React, Eo: toastClasses, nb: controls.IconCheckCircleOutlineRegular, setTimeout, clearTimeout,
    m: { Fragment: React.Fragment, jsx: (tag, props, key) => toastNode(jsx, tag, props, key),
      jsxs: (tag, props, key) => toastNode(jsxs, tag, props, key) },
    Tn: { createPortal: content => React.cloneElement(content, { hostPortal: true }) }, document,
    window: { addEventListener: document.addEventListener, removeEventListener: document.removeEventListener },
  });
  const StockDraggableImage = component(source('function useImageDrag(', 'var DropZone_module') + ';DraggableImage', {
    x: React, m: { jsx, jsxs }, URL: globalThis.URL, AbortController,
    location: { href: document.baseURI, origin: globalThis.URL ? new URL(document.baseURI).origin : 'null' },
    window: { addEventListener: document.addEventListener, removeEventListener: document.removeEventListener },
  });
  const ShortcutKeys = component(source('function ShortcutKeys(', 'const opposite=') + ';ShortcutKeys', {
    ga: { keys: 'keys', tooltip: 'tooltip', joined: 'joined', separator: 'separator', key: 'key' },
    pe: (...classes) => classes.filter(Boolean).join(' '),
    // DSH-ADAPT[keycap] 既有快捷键提示保持单个键名单行。
    m: { jsx: (tag, props, key) => tag === 'kbd'
      ? jsx(tag, { ...props, className: undefined, style: { noWrap: true, fontSize: 12, lineHeight: 16 } }, key)
      : jsx(tag, { ...props, style: { flexDirection: 'row', alignItems: 'center', gap: 4, flexNone: true } }, key) },
  });
  const modals = [];
  const brandMarks = component(source('const FISH_LOGO_VIEWBOX=', 'function ReadOnlyArtwork(')
    + ';({ FishLogo, BrandWordmark })', { m: { jsx, jsxs } });
  const guideArtworks = component(source('function GuideArtworkBrowser(', 'var QuotePreview_module_css_default=')
    + ';({ GuideArtworkBrowser, GuideArtworkFiles })', { m: { jsx, jsxs } });
  const pluginArtworks = component(source('const useArtworkId=', 'function GuideArtworkBrowser(')
    + ';({ PluginArtworkLoop, PluginArtworkTerminal, PluginArtworkSearch })', { m: { jsx, jsxs } });
  const fileTypeBundle = component(source('const CODE_FILE_ICON_ID_TOKEN=', 'const a=`"/></svg>`')
    + ';({ classifyFileType, FileTypeIcon })', {
      m: { jsx, jsxs },
      pe: (...classes) => classes.filter(Boolean).join(' '),
    });
  const SHIELD_OUTLINE_PATH = 'M6.80132 2.14853C7.70663 1.80917 8.70422 1.80919 9.60952 2.14859L14.1296 3.84317V7.11961C14.1296 11.6089 10.7615 13.5975 8.20543 14.5779C5.64931 13.5975 2.28052 11.6089 2.28052 7.11961V3.84317L6.80132 2.14853Z';
  const MENU_TRANSITION_MS = Object.freeze({ enter: 40, dismiss: 80, replace: 10, prepare: 20 });
  const classifyFileType = fileTypeBundle.classifyFileType;
  const PathLabel = ({ path: fullPath = '', className, ...attrs }) => {
    const text = String(fullPath ?? '');
    const cut = Math.max(text.lastIndexOf('/'), text.lastIndexOf('\\')) + 1;
    const directory = cut > 0 ? text.slice(0, cut) : '';
    const name = cut > 0 ? text.slice(cut) : text;
    return jsx('span', {
      ...attrs,
      className,
      title: text,
      'data-path-label': true,
      style: { flexDirection: 'row', minWidth: 0, noWrap: true, clip: true, flattenText: true, ...attrs.style },
      children: directory ? [jsx('span', { children: directory }, 'dir'), jsx('span', { children: name }, 'name')] : name,
    });
  };
  const MarqueeText = React.forwardRef(function MarqueeText({ className, children, ...attrs }, ref) {
    return jsx('span', {
      ...attrs,
      ref,
      className,
      style: { minWidth: 0, noWrap: true, clip: true, ...attrs.style },
      children,
    });
  });
  const useHoverMarquee = () => ({ ref: React.useRef(null), style: undefined });
  const AnimatedRows = ({ children }) => children ?? null;
  const extractMarkdownPlainText = markdown => String(markdown ?? '')
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/[*_~>]+/g, '')
    .replace(/\s+/g, ' ')
    .trim();
  const useModalLayer = (dialogRef, open, onClose) => {
    const closeRef = React.useRef(onClose);
    closeRef.current = onClose;
    React.useEffect(() => {
      if (!open) return;
      const entry = { element: dialogRef, close: closeRef };
      modals.push(entry);
      return () => {
        const index = modals.indexOf(entry);
        if (index >= 0) modals.splice(index, 1);
      };
    }, [dialogRef, open]);
  };
  const primitives = {
    ...controls,
    ...purePrimitives,
    ...brandMarks,
    ...guideArtworks,
    SHIELD_OUTLINE_PATH,
    MENU_TRANSITION_MS,
    isDarwinDesktop: () => platform === 'darwin',
    classifyFileType,
    PathLabel,
    MarqueeText,
    useHoverMarquee,
    AnimatedRows,
    extractMarkdownPlainText,
    useModalLayer,
    MarkdownDelegateProvider: ({ children }) => children,
    InspectButton: ({ label, onClick, className }) => jsx(primitives.Button, {
      'aria-label': label, title: label, onClick, className, icon: jsx(controls.IconSearchOutlineRegular, {}),
      size: 'sm', variant: 'ghost', children: label, style: { focusOpacity: 1 },
    }),
    PluginArtworkDefault: controls.IconPluginPinwheelOutlineRegular,
    PluginArtworkSubagent: controls.IconAgentPresetOutlineRegular,
    PluginArtworkLoop: pluginArtworks.PluginArtworkLoop,
    PluginArtworkTerminal: pluginArtworks.PluginArtworkTerminal,
    PluginArtworkSearch: pluginArtworks.PluginArtworkSearch,
    ShortcutKeys,
    focusWithoutRing: element => element?.focus(),
    observeComposition: () => ({ guards: event => event.isComposing || event.keyCode === 229, dispose() {} }),
    isBehindModal: element => modals.length > 0 && !modals.at(-1).element.current?.contains(element),
    closeTopModal: () => modals.at(-1)?.close.current?.(),
    Toast: StockToast,
    ...component(source('var RetryLabel_module_css_default=', 'const SUBMENU_GAP=') + ';({ RetryLabel, useRetryNotice, FailureNotice })', {
      m: { jsx, jsxs },
      Gn: controls.Tooltip, Pi: controls.Button, zp: controls.Menu,
      xp: controls.IconChevronDownOutlineRegular, $p: controls.IconPlusOutlineRegular,
      Toast: StockToast,
      StateDot: props => primitives.StateDot(props),
      IconWarningOutlineRegular: controls.IconWarningOutlineRegular ?? controls.IconInfoOutlineRegular,
      window: { setTimeout, clearTimeout },
    }),
    useDismissOnOutsidePointer(root, enabled, setOpen, panel) {
      useOutsidePress(document, enabled, target => root.current?.contains(target) || panel?.current?.contains(target),
        () => setOpen(false));
    },
    ...contentPrimitives({ jsx, token, controls, action: (kind, fields) => {
      if (current) emit(current, kind, fields);
    } }),
    FileTypeIcon: fileTypeBundle.FileTypeIcon,
    useCodeHighlighter: () => () => undefined,
    HoverCard({ anchor, content, openDelayMs = 0, width = 540, positionRight = false, disabled = false,
      copyText, copyLabel, copiedLabel }) {
      const name = 'hover-card:' + React.useId();
      const timer = React.useRef();
      const [open, setOpen] = React.useState(false);
      const { copied, onCopy } = primitives.useClipboardCopy(copyText);
      React.useEffect(() => () => clearTimeout(timer.current), []);
      React.useEffect(() => {
        if (disabled) {
          clearTimeout(timer.current);
          setOpen(false);
        }
      }, [disabled]);
      const enter = () => {
        clearTimeout(timer.current);
        if (!open && !disabled) timer.current = setTimeout(() => setOpen(true), openDelayMs);
      };
      const leave = () => {
        clearTimeout(timer.current);
        if (open) timer.current = setTimeout(() => setOpen(false), 150);
      };
      return jsx('div', { onPointerEnter: enter, onPointerLeave: leave,
        style: { flexDirection: 'column', fullWidth: true, minWidth: 0, anchorName: name }, children: [anchor,
          open && !disabled && jsx('div', { 'data-dshr-portal': true, onPointerEnter: enter, onPointerLeave: leave,
            style: { positionAnchor: name, positionRight, width, maxHeight: 340, scroll: true, radius: 8,
              backgroundColor: token('--dsw-alias-bg-layer-2'), borderColor: token('--dsw-alias-border-l1') },
            children: copyText ? jsx('div', { style: { flexDirection: 'column' }, children: [content,
              jsx('button', { 'aria-label': copied ? copiedLabel : copyLabel, onClick: onCopy,
                style: { alignSelf: 'flex-end', margin: [0, 8, 6] }, children: copied ? copiedLabel : copyLabel }, 'copy'),
            ] }) : content }, 'preview'),
        ] });
    },
    Tooltip: ({ children, label, disabled }) => !disabled && React.isValidElement(children) && typeof label === 'string'
      ? React.cloneElement(children, children.props.hostTag
        ? { hostTitle: children.props.hostTitle ?? label }
        : { title: children.props.title ?? label }) : children,
    Switch: ({ checked, disabled, label, onChange, className }) => jsx('button', {
      type: 'button', role: 'switch', 'aria-label': label, 'aria-checked': checked, disabled, className,
      onClick: () => onChange(!checked),
      style: { width: 36, height: 20, padding: [2], radius: 10, flexNone: true,
        flexDirection: 'row', alignItems: 'center', justifyContent: checked ? 'flex-end' : 'flex-start',
        backgroundColor: token(checked ? '--dsw-alias-brand-primary' : '--dsw-alias-border-l3') },
      children: jsx('span', { style: { width: 16, height: 16, radius: 8,
        backgroundColor: token(checked ? '--dsw-alias-label-primary-foreground' : '--dsw-alias-switch-thumb') } }),
    }),
    async writeClipboard(text) {
      if (!current || !text || typeof text !== 'string') return false;
      emit(current, 'copy', { text });
      return true;
    },
    useClipboardCopy(text) {
      const [copied, setCopied] = React.useState(false);
      const timer = React.useRef();
      const owner = current;
      React.useEffect(() => () => clearTimeout(timer.current), []);
      return { copied, onCopy() {
        if (!text || owner !== current) return;
        emit(owner, 'copy', { text });
        clearTimeout(timer.current);
        setCopied(true);
        timer.current = setTimeout(() => setCopied(false), 1500);
      } };
    },
    UserMessageBubble: props => jsx('div', { ...props, style: { flexDirection: 'column', radius: 8,
      padding: [8, 16], backgroundColor: token('--dsw-alias-interactive-bg-hover') } }),
    DraggableImage: ({ src, style, documentImage, fileDrag, ...props }) => {
      const paint = documentImage ? style : { ...style, fullWidth: true,
        heightFraction: 1, objectFit: style?.objectPosition === 'center' ? 'contain' : 'cover' };
      return fileDrag?.prepare && /^dshr-(tool|preview)-image:/.test(src)
        ? jsx(StockDraggableImage, { ...props, fileDrag, src, resourceAddress: src, style: paint })
        : jsx('img', { ...props, src, style: paint });
    },
    HoverCardGroup: ({ as = 'span', className, children }) => styleFor(className).contents
      ? children : jsx(as, { className, children }),
    UserTextRun: ({ text }) => jsx('span', { 'data-dshr-inline-run': true, children: text }),
    ReferenceChip: ({ appearance, label, title, onActivate }) => {
      const command = appearance === 'command';
      return jsx(onActivate ? 'button' : 'span', {
        title, 'aria-label': onActivate ? label : undefined, onClick: onActivate,
        style: command ? { monospace: true, flattenText: true, margin: [0, 2], fontWeight: 500,
          color: token('--dsw-alias-state-business-primary') }
          : { flexDirection: 'row', alignItems: 'center', flexNone: true, gap: 4 },
        children: command ? label
          : [jsx(controls.ReferenceIconRegular, { kind: appearance, size: 14 }, 'icon'), jsx('span', { children: label }, 'label')],
      });
    },
    formatQuoteText,
    // DSH-ADAPT[quote-preview] 既有引用摘要折叠空白并单行裁剪，完整文字保留在 title。
    QuotePreview: ({ text, removal }) => removal ? jsx('span', { title: text, style: { alignItems: 'center', flexDirection: 'row',
      borderColor: token('--dsw-alias-border-l2'), color: token('--dsw-alias-label-secondary'),
      radius: 4, padding: [0, 4], gap: 3, noWrap: true, clip: true, minWidth: 0 },
      children: [jsx('button', { 'aria-label': removal.label || '移除引用', onClick: removal.onRemove,
        style: { flexNone: true }, children: jsx(controls.IconCloseOutlineRegular, { size: 12 }) }, 'remove'),
      jsx('span', { style: { flattenText: true, minWidth: 0, noWrap: true, clip: true },
        children: text.replace(/\s+/g, ' ').trim() }, 'text')] }) : jsx('span', { title: text, style: { flattenText: true,
      borderColor: token('--dsw-alias-border-l2'), color: token('--dsw-alias-label-secondary'),
      radius: 4, padding: [0, 4], noWrap: true, clip: true },
      children: text.replace(/\s+/g, ' ').trim() }),
    ImageLightbox: ({ src, alt, labels, onClose, contextMenuProps }) => jsx('div', {
      'data-dshr-portal': true, role: 'dialog', 'aria-label': labels.dialog,
      style: { position: 'fixed', fill: true, flexDirection: 'column', alignItems: 'center',
        justifyContent: 'center', gap: 12, backgroundColor: 'rgba(0,0,0,0.78)' },
      onKeyDown: event => consumeEscape(event, onClose),
      children: [jsx(primitives.DraggableImage, { ...contextMenuProps, src, alt, documentImage: true,
        fileDrag: current?.fileDrag, name: alt,
        style: { widthFraction: .9, heightFraction: .78, flexNone: true, objectFit: 'contain' } }, 'image'),
        jsx('div', { style: { widthFraction: .9, alignItems: 'center', justifyContent: 'space-between', flexDirection: 'row',
          gap: 8, padding: [6, 0], color: '#ffffff' }, children: [jsx('span', { children: alt }, 'caption'),
          jsx(primitives.Button, { onClick: onClose, variant: 'primary', 'aria-label': labels.close,
            icon: jsx(controls.IconCloseOutlineRegular, {}), children: labels.close }, 'close')] }, 'toolbar')],
    }),
    InlineEditor: ({ value, label, onChange, onSave, onCancel, className }) => jsx('textarea', {
      value, className, autoFocus: true, 'aria-label': label, style: { fullWidth: true, flexGrow: true },
      onChange: event => onChange(event.target.value),
      onKeyDown: event => {
        if (event.nativeEvent.isComposing) return;
        if (consumeEscape(event, onCancel)) return;
        if (event.key === 'Enter' && !event.shiftKey && onSave) {
          event.preventDefault();
          onSave();
        }
      },
    }),
    MarkdownText: ({ text, streaming, variant }) => jsx('div', { hostMarkdown: text,
      hostMarkdownStreaming: streaming === true, hostMarkdownCompact: variant === 'compact',
      style: { fullWidth: true } }),
    useAnchoredMaxHeight: (_ref, maximum) => Math.min(maximum, current?.height ?? maximum),
    MenuSurface: props => {
      const original = styleFor(props.className);
      return jsx('div', { ...props, 'data-menu-material': '', style: {
        backgroundColor: token('--dsw-specific-menu'), radius: Number.parseFloat(token('--dsw-radius-lg')),
        boxShadow: menuShadow(),
        flexDirection: 'column', ...original, ...props.style,
        ...(original.position === 'absolute' ? { position: 'relative', left: undefined, right: undefined, bottom: undefined } : {}),
      } });
    },
    Panel: ({ closeLabel, onClose, children }) => jsx('div', {
      style: { fullWidth: true, flexDirection: 'column', padding: [10], radius: 10,
        backgroundColor: token('--dsw-alias-bg-layer-2') },
      children: [onClose && jsx('div', { style: { flexDirection: 'row', justifyContent: 'flex-end' }, children:
        jsx(primitives.Button, { onClick: onClose, icon: jsx(controls.IconCloseOutlineRegular, {}), 'aria-label': closeLabel }) }, 'close'), children],
    }),
    Modal({ open, onClose, closeLabel, className, title, description, footer, children, headless, layout }) {
      const element = React.useRef(null);
      const close = React.useRef(onClose);
      close.current = onClose;
      React.useLayoutEffect(() => {
        if (!open) return;
        const entry = { element, close };
        modals.push(entry);
        return () => modals.splice(modals.indexOf(entry), 1);
      }, [open]);
      return open && jsx('div', {
        ref: element, 'data-dshr-portal': true, role: 'dialog', 'aria-label': title, className,
        onKeyDown: event => consumeEscape(event, onClose),
        style: { widthFraction: 0.95, maxWidth: 488, flexDirection: 'column',
          ...(headless ? {} : { padding: [20], gap: 16, radius: 12 }),
          boxShadow: shadow('--dsw-elevation-prominent', '--dsw-alias-border-l2'),
          ...layout,
          backgroundColor: token('--dsw-alias-bg-layer-2') },
        children: headless ? children : [jsx('div', { style: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }, children: [
          // DSH-ADAPT[dialog-title] 既有带标题对话框保留至少 120 像素，标题不换行，正文不受此规则限制。
          jsx('span', { style: { fontSize: 17, fontWeight: 600, minWidth: 120, flexGrow: true, noWrap: true }, children: title }, 'title'),
          jsx(primitives.Button, { 'aria-label': closeLabel, onClick: onClose,
            icon: jsx(controls.IconCloseOutlineRegular, {}) }, 'close'),
        ] }, 'header'), description && jsx('div', { style: { fullWidth: true }, children: description }, 'description'),
        children, footer && jsx('div', { style: { flexDirection: 'row', justifyContent: 'flex-end',
          fullWidth: true, gap: 8 }, children: footer }, 'footer')],
      });
    },
    RiskConfirmation({
      open = true,
      title,
      description,
      acknowledgeLabel,
      cancelLabel,
      closeLabel,
      confirmLabel,
      acknowledged = false,
      disabled = false,
      onAcknowledgedChange,
      onCancel,
      onConfirm,
    }) {
      if (!open) return null;
      return jsx(primitives.Modal, {
        open: true,
        title,
        description,
        closeLabel: closeLabel ?? cancelLabel,
        onClose: onCancel,
        footer: [
          jsx(primitives.Button, {
            type: 'button',
            variant: 'outline',
            disabled,
            onClick: onCancel,
            children: cancelLabel,
          }, 'cancel'),
          jsx(primitives.Button, {
            type: 'button',
            variant: 'primary',
            disabled: disabled || !acknowledged,
            onClick: onConfirm,
            children: confirmLabel,
          }, 'confirm'),
        ],
        children: jsx(primitives.Checkbox, {
          checked: Boolean(acknowledged),
          disabled,
          label: acknowledgeLabel,
          modalAutofocus: true,
          onChange: next => onAcknowledgedChange?.(Boolean(next)),
        }, 'acknowledge'),
      });
    },
    StateDot: ({ state }) => {
      const colors = { warning: '--dsw-alias-state-warn-primary', done: '--dsw-alias-state-success-primary',
        idle: '--dsw-alias-label-tertiary', ongoing: '--dsw-alias-state-business-primary' };
      const paint = token(colors[state]) ?? token('--dsw-alias-label-tertiary');
      const size = state === 'ongoing' ? 12 : 7;
      return jsx('span', { style: { width: size, height: size, radius: size / 2, flexNone: true,
        backgroundColor: state !== 'ongoing' ? paint : undefined, borderColor: state === 'ongoing' ? paint : undefined } });
    },
    SegmentedControl({ id, value, options = [], onChange, label, disabled = false, className }) {
      const selected = options.findIndex(option => option.value === value);
      const list = React.useRef(null);
      React.useEffect(() => {
        const root = list.current;
        if (!root || !root.contains(document.activeElement)) return;
        root.querySelector('[role="tab"][aria-selected="true"]')?.focus();
      }, [value]);
      const onKeyDown = event => {
        const walkKeys = new Set(['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End']);
        if (!walkKeys.has(event.key) || !options.length) return;
        event.preventDefault();
        const enabled = options.filter(option => option.disabled !== true);
        let target;
        if (event.key === 'Home') target = enabled[0];
        else if (event.key === 'End') target = enabled.at(-1);
        else {
          const step = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1;
          const base = selected < 0 ? 0 : selected;
          for (let offset = 1; offset < options.length; offset += 1) {
            const candidate = options[((base + step * offset) % options.length + options.length) % options.length];
            if (candidate && candidate.disabled !== true) {
              target = candidate;
              break;
            }
          }
        }
        if (target && target.value !== value) onChange?.(target.value);
      };
      return jsx('div', {
        ref: list, role: 'tablist', 'aria-label': label, className,
        style: {
          flexDirection: 'row', alignItems: 'center', gap: 2, padding: [4], flexNone: true,
          radius: Number.parseFloat(token('--dsw-radius-md')) || 8,
          backgroundColor: token('--dsw-alias-interactive-bg-hover'),
          ...styleFor(className),
        },
        children: options.map(option => {
          const active = option.value === value;
          return jsx('button', {
            id: id ? `${id}-${option.value}` : undefined, type: 'button', role: 'tab',
            'aria-selected': active, 'aria-controls': id ? `${id}-${option.value}-panel` : undefined,
            tabIndex: active ? 0 : -1, disabled: disabled || option.disabled === true, title: option.title,
            onClick: () => { if (!active) onChange?.(option.value); },
            onKeyDown,
            style: {
              flexNone: true, noWrap: true, height: 28, padding: [0, 16], fontSize: 13, fontWeight: 500, lineHeight: 20,
              radius: Number.parseFloat(token('--dsw-radius-sm')) || 6,
              color: token(active ? '--dsw-alias-label-primary' : '--dsw-alias-label-secondary'),
              ...(active ? { backgroundColor: token('--dsw-alias-bg-layer-1') } : { hoverColor: token('--dsw-alias-interactive-bg-hover') }),
            },
            children: option.label,
          }, option.value);
        }),
      });
    },
    SegmentedTabs: ({ label, items = [], value, onChange, size = 'md', className }) => {
      const small = size === 'sm';
      return jsx('div', {
        role: 'tablist', 'aria-label': label, className,
        style: {
          flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap',
          padding: [small ? 2 : 4],
          radius: Number.parseFloat(token('--dsw-radius-md')) || 8,
          backgroundColor: token('--dsw-alias-bg-module-platform'),
          ...styleFor(className),
        },
        children: items.map(item => {
          const active = item.value === value;
          return jsx('button', {
            type: 'button', role: 'tab', 'aria-selected': active, 'aria-pressed': active,
            'aria-controls': item.panelId, tabIndex: active ? 0 : -1,
            style: {
              flexNone: true, noWrap: true, height: small ? 30 : 34, padding: [0, 12],
              radius: Number.parseFloat(token('--dsw-radius-md')) || 8,
              fontSize: small ? 13 : 14, lineHeight: 20, fontWeight: active ? 500 : undefined,
              color: token(active ? '--dsw-alias-label-primary' : '--dsw-alias-label-secondary'),
              backgroundColor: active ? token('--dsw-alias-bg-layer-3') : undefined,
              hoverColor: token('--dsw-alias-interactive-bg-hover'),
            },
            onClick: () => onChange?.(item.value), children: item.label,
          }, item.value);
        }),
      });
    },
    Checkbox: ({ checked = false, onChange, label, disabled = false, title, className, modalAutofocus = false, indeterminate = false }) => jsx('button', {
      type: 'button', role: 'checkbox', 'aria-checked': indeterminate ? 'mixed' : Boolean(checked),
      'aria-label': typeof label === 'string' ? label : undefined, title, disabled, className,
      'data-modal-autofocus': modalAutofocus || undefined,
      onClick: () => { if (!disabled) onChange?.(!checked); },
      style: {
        flexDirection: 'row', alignItems: 'center', gap: 8, flexNone: true,
        fontSize: 14, lineHeight: 20, color: token('--dsw-alias-label-primary'),
        ...styleFor(className),
      },
      children: [
        jsx(CheckboxInput, { checked, indeterminate, disabled }, 'box'),
        label != null ? jsx('span', { children: label }, 'label') : null,
      ],
    }),
    Pill: ({ active = false, className, children, onClick, ...rest }) => jsx(onClick ? 'button' : 'span', {
      ...(onClick ? { type: 'button', onClick } : {}),
      ...rest, className,
      style: {
        flexDirection: 'row', alignItems: 'center', justifyContent: 'center', flexNone: true, noWrap: true,
        height: 24, padding: [0, 8], gap: 4, radius: 999, fontSize: 12, lineHeight: 18,
        backgroundColor: token(active ? '--dsw-alias-bg-skeleton' : '--dsw-alias-bg-layer-2'),
        color: token('--dsw-alias-label-secondary'),
        ...(onClick ? { hoverColor: token('--dsw-alias-interactive-bg-hover') } : {}),
        ...styleFor(className), ...rest.style,
      },
      children,
    }),
    pointerModality: () => false,
    usePointerGrace(close) {
      const timerRef = React.useRef(null);
      const closeRef = React.useRef(close);
      closeRef.current = close;
      const cancel = React.useCallback(() => {
        if (timerRef.current === null) return;
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }, []);
      const arm = React.useCallback(() => {
        cancel();
        timerRef.current = setTimeout(() => { timerRef.current = null; closeRef.current(); }, 200);
      }, [cancel]);
      React.useEffect(() => cancel, [cancel]);
      return { arm, cancel };
    },
    modalSelector: '[role="dialog"][aria-modal="true"], [data-menu-popup], [role="menu"]',
    Button: ({ variant = 'ghost', icon, children, size, ...props }) => {
      const primary = variant === 'primary';
      const outline = variant === 'outline';
      const small = size === 'sm';
      const label = icon && children != null ? jsx('span', { style: { noWrap: true }, children }) : children;
      const clsStyle = styleFor(props.className);
      return jsx('button', { ...props, style: {
        flexDirection: 'row', flexNone: true, noWrap: true, alignItems: 'center', justifyContent: 'center',
        height: clsStyle.heightFraction != null && clsStyle.height === undefined ? undefined : (small ? 28 : 36),
        padding: [0, small ? 10 : 14], gap: 4,
        fontSize: small ? 12 : 14, lineHeight: small ? 18 : 22,
        radius: Number.parseFloat(token(small ? '--dsw-radius-sm' : '--dsw-radius-md')),
        backgroundColor: primary ? token('--dsw-alias-button-primary-fill') : undefined,
        // Keep text-only outlines at the DSH hairline. Icon buttons need a
        // whole-pixel inset to keep the 16px glyph box aligned at fractional DPI.
        borderWidth: outline ? (icon ? 1 : 0.5) : undefined,
        borderColor: outline ? token('--dsw-alias-border-l3') : undefined,
        color: token(primary ? '--dsw-alias-label-primary-foreground' : '--dsw-alias-label-primary'),
        hoverColor: token(primary ? '--dsw-alias-button-primary-hover' : '--dsw-alias-interactive-bg-hover'),
        ...clsStyle, ...props.style,
      }, children: icon ? [jsx('span', { style: { width: 16, height: 16, flexDirection: 'row', flexNone: true,
        alignItems: 'center', justifyContent: 'center' }, children: icon }), label] : label });
    },
  };

  // The pinned Client primitives own staging, validation, reset, revision checks,
  // and their original CSS Modules (`SettingsForm.module.css` & `fields.module.css`).
  Object.assign(primitives, component(
    source('var SettingsForm_module_css_default=', 'var ShikiError=')
      + ';({SettingsForm, SettingsValueField, SettingsFormModel, settingsNumberField, settingsTextField})', {
    x: React, m: { jsx, jsxs }, kp: createSnapshotStore,
    Yw: controls.IconQuestionOutlineRegular, Ep: controls.Tag,
  }));

  // The release frontend owns the zoom control's steps, menu and imperative label.
  Object.assign(primitives, component(
    source('const DOCUMENT_ZOOM=', 'var Pill_module_css_default=') + ';({DOCUMENT_ZOOM,ZoomControls})', {
    x: React, m: { jsx, jsxs }, pe: () => '', ri: {}, xp: controls.IconChevronDownOutlineRegular,
    Gn: ({ label, children }) => jsx('span', { title: label, children }),
    Pi: ({ size, className, ...props }) => jsx(primitives.Button, props),
    zp: props => jsx(controls.Menu, { ...props, menuStyle: { position: 'absolute', bottom: 36, right: 0,
      width: 152, fullWidth: false } }),
    $p: ({ size }) => jsx('svg', { width: size, height: size, viewBox: '0 0 16 16', children:
      jsx('path', { d: 'M2 8h12 M8 2v12', fill: 'none', stroke: 'currentColor', strokeWidth: 1.5 }) }),
  }));

  function createPortal(children) {
    const style = children?.props?.style;
    if (style?.positionAnchor) {
      return React.cloneElement(children, { hostPortal: true, style: {
        ...style, position: undefined, fill: false, top: undefined, bottom: undefined,
        left: undefined, right: undefined, width: style.width ?? style.viewportMinWidth,
        backgroundColor: style.backgroundColor ?? token('--dsw-alias-bg-layer-2'),
        borderColor: style.borderColor ?? token('--dsw-alias-border-l1'),
      } });
    }
    return jsx('div', { 'data-dshr-portal': true, style: { position: 'fixed', fill: true }, children });
  }
  function DocumentPortal({ children, onKeyDown }) {
    const portal = createPortal(children);
    if (!onKeyDown) return portal;
    // Hosted nodes bind handlers when their ref attaches, before cloned props are visible.
    const owner = current;
    return React.cloneElement(portal, { hostRole: 'focus', onKeyDown, ref(instance) {
      const release = portal.props.ref(instance);
      if (instance) {
        const handlers = owner.handlers.get(instance.id);
        owner.handlers.set(instance.id, { ...handlers, onKeyDown });
      }
      return release;
    } });
  }

  const mediaQueries = new Map();
  const windowResizeListeners = new Set();
  function evalMediaQuery(query, width = current?.viewportWidth ?? 1280, height = current?.viewportHeight ?? 800,
    reducedMotion = Boolean(current?.reducedMotion)) {
    if (typeof query !== 'string' || !query.trim()) return false;
    return query.split(',').some(branch => {
      const terms = branch.trim().toLowerCase().split(/\s+and\s+/).filter(Boolean);
      if (!terms.length) return false;
      return terms.every(raw => {
        const term = raw.replace(/^\(|\)$/g, '').trim();
        if (term === 'screen' || term === 'all') return true;
        if (term === 'prefers-reduced-motion: reduce') return reducedMotion;
        if (term === 'prefers-reduced-motion: no-preference') return !reducedMotion;
        if (term === 'hover: hover' || term === 'any-hover: hover' || term === 'pointer: fine' || term === 'any-pointer: fine') return true;
        if (term === 'hover: none' || term === 'any-hover: none' || term === 'pointer: coarse' || term === 'any-pointer: coarse') return false;
        if (term === 'orientation: landscape') return width >= height;
        if (term === 'orientation: portrait') return height > width;
        const minW = /^min-width:\s*([\d.]+)px$/.exec(term);
        if (minW) return width >= Number(minW[1]);
        const maxW = /^max-width:\s*([\d.]+)px$/.exec(term);
        if (maxW) return width <= Number(maxW[1]);
        const minH = /^min-height:\s*([\d.]+)px$/.exec(term);
        if (minH) return height >= Number(minH[1]);
        const maxH = /^max-height:\s*([\d.]+)px$/.exec(term);
        if (maxH) return height <= Number(maxH[1]);
        return false;
      });
    });
  }
  function matchMedia(query) {
    const key = String(query ?? '');
    let entry = mediaQueries.get(key);
    if (!entry) {
      const listeners = new Set();
      entry = {
        media: key,
        lastMatches: evalMediaQuery(key),
        get matches() { return evalMediaQuery(key); },
        listeners,
        addEventListener(type, fn) { if (type === 'change' && typeof fn === 'function') listeners.add(fn); },
        removeEventListener(type, fn) { if (type === 'change') listeners.delete(fn); },
        addListener(fn) { if (typeof fn === 'function') listeners.add(fn); },
        removeListener(fn) { listeners.delete(fn); },
      };
      mediaQueries.set(key, entry);
    }
    return entry;
  }
  function notifyMediaQueries() {
    for (const entry of mediaQueries.values()) {
      const next = evalMediaQuery(entry.media);
      if (next !== entry.lastMatches) {
        entry.lastMatches = next;
        const event = { matches: next, media: entry.media };
        for (const fn of [...entry.listeners]) fn(event);
      }
    }
  }
  function notifyViewportChange() {
    notifyMediaQueries();
    for (const fn of [...windowResizeListeners]) fn({ type: 'resize' });
  }
  const hostWindow = {
    location: { origin: 'dsh-app://app', href: 'dsh-app://app/' },
    devicePixelRatio: 1,
    get innerWidth() { return current?.viewportWidth ?? 1280; },
    get innerHeight() { return current?.viewportHeight ?? 800; },
    addEventListener(type, fn) {
      if (type === 'resize' && typeof fn === 'function') windowResizeListeners.add(fn);
      else document.addEventListener(type, fn);
    },
    removeEventListener(type, fn) {
      if (type === 'resize') windowResizeListeners.delete(fn);
      else document.removeEventListener(type, fn);
    },
    matchMedia,
    getSelection: () => document.getSelection?.() ?? {
      rangeCount: 0,
      isCollapsed: true,
      toString: () => '',
      removeAllRanges() {},
      addRange() {},
    },
    requestIdleCallback: fn => setTimeout(() => fn({ didTimeout: false, timeRemaining: () => 16 }), 16),
    cancelIdleCallback: id => clearTimeout(id),
    visualViewport: {
      get width() { return hostWindow.innerWidth; },
      get height() { return hostWindow.innerHeight; },
      offsetLeft: 0,
      offsetTop: 0,
      scale: 1,
      addEventListener() {},
      removeEventListener() {},
    },
  };

  function load(packages, { services = {}, components = {}, globals = {}, windowGlobals = {}, asyncModules = {} } = {}) {
    const imports = {
      react: React,
      'react/jsx-runtime': { ...runtime, jsx, jsxs },
      'react-dom': { createPortal, flushSync },
      '@deepseek-ai/cordis': {},
      '@deepseek-ai/dsh-client-ui-slots': { resolveSlotLabel },
      '@deepseek-ai/dsh-client-store': { createSnapshotStore,
        shallowEqual(a, b) {
          if (Object.is(a, b)) return true;
          if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
          const keys = Object.keys(a);
          return keys.length === Object.keys(b).length && keys.every(k => Object.hasOwn(b, k) && Object.is(a[k], b[k]));
        },
        defineStore: definition => ({ ...definition, create: () => bindStore(definition) }),
        notifySubscribers(listeners, label) {
          for (const listener of [...listeners]) {
            try { listener(); } catch (error) { console.error(label, error); }
          }
        } },
      '@deepseek-ai/dsh-client-ui-primitives': { ...primitives, ...components },
      ...services,
    };
    return inspectDesktopArchive(archivePath, archive => new Map(Object.entries(packages).map(([key, entry]) => {
      const { name, digest } = typeof entry === 'string'
        ? { name: '@deepseek-ai/dsh-client-ui-' + key, digest: entry } : entry;
      const path = 'dsh/node_modules/' + name + '/lib/client.js';
      if (hostAudit) hostAudit.loadedPackages.add(name);
      const wrapAuditProxy = (target, map, ignored) => {
        if (!hostAudit) return target;
        return new Proxy(target, {
          get(obj, prop, receiver) {
            if (typeof prop === 'string' && !ignored.has(prop)) {
              if (!(prop in obj) || obj[prop] === undefined) {
                recordHostAudit(map, name, prop);
              }
            }
            return Reflect.get(obj, prop, receiver);
          },
        });
      };
      const wrapPrimitivesAudit = target => {
        if (!hostAudit) return target;
        return new Proxy(target, {
          get(obj, prop, receiver) {
            const val = Reflect.get(obj, prop, receiver);
            if (typeof prop === 'string' && prop !== '__esModule' && prop !== 'default' && prop !== 'then') {
              if (!(prop in obj) || val === undefined) {
                recordHostAudit(hostAudit.missingPrimitives, name, prop);
              } else if (val?.__dshrAuditStub) {
                recordHostAudit(hostAudit.stubPrimitives, name, prop);
              }
            }
            return val;
          },
        });
      };
      const pkgImports = hostAudit
        ? { ...imports, '@deepseek-ai/dsh-client-ui-primitives': wrapPrimitivesAudit(imports['@deepseek-ai/dsh-client-ui-primitives']) }
        : imports;
      const sandboxDoc = wrapAuditProxy(document, hostAudit?.missingDomApis, new Set(['toJSON', 'valueOf', 'then', 'nodeType']));
      const sandboxWindow = wrapAuditProxy({ __ModuleLoader__: { load(bundle) { published = bundle; } },
        document: sandboxDoc,
        location: hostWindow.location,
        open: () => null,
        get innerWidth() { return hostWindow.innerWidth; },
        get innerHeight() { return hostWindow.innerHeight; },
        addEventListener: hostWindow.addEventListener, removeEventListener: hostWindow.removeEventListener,
        setTimeout, clearTimeout, setInterval, clearInterval,
        matchMedia, ...windowGlobals }, hostAudit?.missingWindowApis, new Set(['__ModuleLoader__', 'toJSON', 'valueOf', 'then']));
      let published;
      const sandbox = {
        document: sandboxDoc,
        navigator: { platform: platform === 'darwin' ? 'MacIntel' : platform === 'win32' ? 'Win32' : 'Linux', userAgent: '' },
        Node: dom.Element, Element: dom.Element, HTMLElement: dom.Element, ResizeObserver: dom.ResizeObserver, MutationObserver: dom.MutationObserver,
        HTMLInputElement: dom.Input, HTMLButtonElement: dom.Button,
        getComputedStyle(element) {
          const style = element?.node?.style;
          const [top = 0, right = top, , left = right] = style?.padding ?? [];
          return { display: style?.hidden || !element?.node ? 'none' : 'inline',
            paddingLeft: left + 'px', paddingRight: right + 'px', columnGap: (style?.columnGap ?? style?.gap ?? 0) + 'px' };
        },
        WheelEvent: { DOM_DELTA_LINE: 1, DOM_DELTA_PAGE: 2 },
        crypto: globalThis.crypto, AbortController, AbortSignal, URL: globalThis.URL, URLSearchParams: globalThis.URLSearchParams,
        TextEncoder: globalThis.TextEncoder, TextDecoder: globalThis.TextDecoder,
        queueMicrotask, setTimeout, clearTimeout, setInterval, clearInterval,
        requestAnimationFrame: callback => setTimeout(() => callback(Date.now()), 16),
        cancelAnimationFrame: clearTimeout,
        window: sandboxWindow,
      };
      Object.defineProperties(sandbox, Object.getOwnPropertyDescriptors(globals));
      const scriptKey = path + '\0' + digest;
      let script = compiledModules.get(scriptKey);
      if (!script) {
        script = new Script(verified(archive, path, digest), { filename: path });
        compiledModules.set(scriptKey, script);
      }
      script.runInNewContext(sandbox);
      if (published?.id !== name) throw new Error('Unexpected Client module: ' + name);
      // In 0.3 styles are declared in bundle metadata, outside the factory.
      for (const sheet of Object.values(published.meta?.().stylesheets ?? {})) {
        addSheet(sheet.text({ asset: id => 'dshr-asset:' + encodeURIComponent(id) }));
      }
      const requireModule = id => {
        if (id === '@deepseek-ai/dsh-client-ui-dockkit/client' && !Object.hasOwn(pkgImports, id)) {
          return dockkitClient ??= load({ dockkit: 'ce20b4de122875df5006011ae79e38589503ffc9ae457dd2f2c596e00a4d3b9a' }).get('dockkit');
        }
        if (id === '@deepseek-ai/dsh-client-commands/client' && !Object.hasOwn(pkgImports, id)) {
          return commandsClient ??= load({ 'client-commands': {
            name: '@deepseek-ai/dsh-client-commands',
            digest: 'b7e865b356c1315ca65d0bed8f651b36fe326d5c96014bbbe6585499509daff0',
          } }, { services: { '@deepseek-ai/cordis': services['@deepseek-ai/cordis'] ?? {} } }).get('client-commands');
        }
        if (id === '@deepseek-ai/dsh-client-ui-slots/client' ||
            id === '@deepseek-ai/dsh-client-ui-primitives/client') id = id.slice(0, -7);
        if (!Object.hasOwn(pkgImports, id)) throw new Error('Unsupported Client import: ' + id);
        return pkgImports[id];
      };
      requireModule.asset = id => 'dshr-asset:' + encodeURIComponent(id);
      requireModule.async = id => {
        if (Object.hasOwn(asyncModules, id)) return Promise.resolve().then(() => asyncModules[id]({ requireModule, imports: pkgImports, sandbox, archive }));
        return Promise.reject(new Error('Unsupported async Client import: ' + id));
      };
      return [key, published.factory(requireModule)];
    })));
  }

  function anchoredMenu(props, key) {
    const layout = styleFor(props.className);
    return jsx('div', { ...props, 'data-dshr-portal': true, 'data-dshr-anchored-menu': true,
      'data-menu-material': '',
      'data-dshr-focus-target': true, style: { ...props.style,
        position: undefined, top: undefined, left: undefined, right: undefined, bottom: undefined,
        width: layout.width ?? props.style?.width, minHeight: 0,
        scroll: true, padding: layout.padding ?? props.style?.padding ?? [0], radius: layout.radius ?? Number.parseFloat(token('--dsw-radius-lg')),
        flexDirection: 'column', backgroundColor: layout.backgroundColor ?? token('--dsw-specific-menu'),
        boxShadow: layout.boxShadow ?? props.style?.boxShadow ?? menuShadow(),
        borderWidth: 0,
      } }, key);
  }

  function menuTrigger(props, { iconOnly = false } = {}, key) {
    const original = styleFor(props.className);
    return jsx('button', { ...props, style: { radius: Number.parseFloat(token('--dsw-radius-md')),
      hoverColor: token('--dsw-alias-interactive-bg-hover'), height: 28,
      width: iconOnly ? 28 : undefined, padding: iconOnly ? [0] : [0, 6], flexDirection: 'row',
      gap: 4, alignItems: 'center', justifyContent: 'center', ...original, ...props.style,
    } }, key);
  }

  function dismissAnchoredOnEscape(event, trigger) {
    consumeEscape(event, () => {
      dom.outside();
      trigger?.focus();
    });
  }

  function anchoredMenuAdapter({ seat, isAnchor, isTrigger,
    iconOnly = false, useTriggerDisabled = () => false }) {
    const MenuSurface = props => anchoredMenu(props);
    const activate = (event, handler) => flushSync(() => {
      dom.documentPress(event.currentTarget);
      handler?.(event);
    });
    const Trigger = ({ original }) => {
      const disabled = useTriggerDisabled();
      return menuTrigger({ ...original, disabled: original.disabled || disabled,
        onClick: event => activate(event, original.onClick),
        onKeyDown(event) {
          if (event.key === 'ArrowDown' && !event.nativeEvent.isComposing && original.onKeyDown) {
            activate(event, original.onKeyDown);
          } else {
            original.onKeyDown?.(event);
          }
        },
      }, { iconOnly });
    };
    return {
      MenuSurface,
      mount(Component, view, session, props) {
        // Header slots are siblings and can all belong to the same session.
        return session ? jsx(Component, { ...props, view, session }, `${seat}:${session}`) : null;
      },
      render(tag, props, key) {
        const anchor = isAnchor ? isAnchor(tag, props) : typeof tag === 'string' &&
          React.Children.toArray(props.children).some(child => child?.type === Trigger);
        if (anchor) return jsx(tag, { ...props, 'data-dshr-seat': seat }, key);
        if (tag === 'button' && isTrigger(props)) return jsx(Trigger, { original: props }, key);
        if (typeof tag === 'string' && props.style?.positionAnchor) return jsx(MenuSurface, props, key);
        return jsx(tag, props, key);
      },
    };
  }

  function emit(view, kind, fields = {}) {
    if (view === current) output({ kind, serial: view.serial, ...fields });
  }

  function emitRaw(view, json) {
    if (view !== current) return;
    if (rawOutput) rawOutput(json);
    else output(JSON.parse(json));
  }

  const inactive = AbortSignal.abort();
  function requestSignal(view, session) {
    if (!view || view !== current) return inactive;
    if (session === undefined) return view.abort.signal;
    return session === view.requestSession ? view.selection.signal : inactive;
  }

  function useSessionLifetime(view, session) {
    const selection = requestSignal(view, session);
    const lifetime = React.useMemo(() => new AbortController(), [selection]);
    React.useEffect(() => () => lifetime.abort(), [lifetime]);
    return React.useMemo(() => AbortSignal.any([selection, lifetime.signal]), [selection, lifetime]);
  }

  let nextRequest = 0;
  function request(view, kind, fields, { session, signal, cancelKind } = {}) {
    const lifetime = requestSignal(view, session);
    const active = signal ? AbortSignal.any([signal, lifetime]) : lifetime;
    if (active.aborted) return Promise.resolve(undefined);

    const id = ++nextRequest;
    return new Promise(resolve => {
      const finish = value => {
        view.requests.delete(id);
        active.removeEventListener('abort', cancel);
        resolve(value);
      };
      const cancel = () => {
        if (cancelKind) emit(view, cancelKind, { request: id });
        finish(undefined);
      };
      view.requests.set(id, finish);
      active.addEventListener('abort', cancel, { once: true });
      emit(view, kind, { ...fields, request: id });
    });
  }

  function requestAction(view, operation, fields, options) {
    return invokeRequest(view, 'workspace', 'action', { operation, ...fields }, options);
  }

  function invoke(view, service, method, params = {}) {
    emit(view, 'invoke', { service, method, params });
  }

  function invokeRequest(view, service, method, params = {}, options) {
    return request(view, 'invoke', { service, method, params }, { cancelKind: 'cancel', ...options });
  }

  function selectRequestSession(view, session) {
    if (view.requestSession === session) return;
    const previous = view.selection;
    view.selection = new AbortController();
    view.requestSession = session;
    previous.abort();
  }

  function close() {
    const view = current;
    if (!view) return;
    current = undefined;
    dom.reset();
    view.abort.abort();
    view.selection.abort();
    view.root?.unmount();
    for (const dispose of view.disposers.reverse()) dispose();
    view.disposers.length = 0;
    for (const element of view.elements.values()) {
      element.listeners?.clear();
      element.observers?.clear();
      element.geometryObservers?.clear();
    }
    view.elements.clear();
    view.nodes.clear();
    view.parents.clear();
    view.handlers.clear();
    view.requests.clear();
    view.hovered?.clear();
    view.pendingDirtyTopIds?.clear();
    view.userTextRegistries?.clear();
    view.root = undefined;
    view.component = undefined;
    view.emit = undefined;
    view.emitSeats = undefined;
    view.feedback = undefined;
  }

  function open(message, fields = {}) {
    close();
    const defaultOverlayTop = platform === 'win32' ? '60px' : '24px';
    const cssVariables = {
      '--dsh-frame-overlay-top': defaultOverlayTop,
      '--dsh-windows-titlebar-height': '40px',
      '--dsh-code-font-size': '13px',
      '--dsh-content-font-size': '14px',
      '--dsh-font-family-text': 'sans-serif',
      '--dsh-font-family-code': 'monospace',
      ...message.cssVariables,
      ...fields.cssVariables,
    };
    const containerWidth = fields.containerWidth ?? message.containerWidth;
    if (Number.isFinite(containerWidth) && containerWidth > 0) {
      cssVariables['--dsh-conversation-column-width'] = `${containerWidth}px`;
    }
    current = { ...message, ...fields, cssVariables, abort: new AbortController(), disposers: [],
      requests: new Map(), selection: new AbortController(),
      nodes: new Map(), parents: new Map(), elements: new Map(), handlers: new Map(),
      dirtySelf: new Set(), dirtySubtree: new Set(), dirtyChildren: new Set(), dirtyPath: new Set(),
      projCache: new Map(), pendingRemoved: new Set(), fullDirty: true, lastEnvKey: '', frameRev: 0,
      patchMode: Boolean(message.patch), lastRootId: undefined };
    return current;
  }

  function mount(view, component) {
    view.component = component;
    view.root = createRoot({ applyBatch: wire => applyBatch(view, wire) }, {
      keyboardFocusDim: false, onUncaughtError: error => emit(view, 'error', { text: error.message }),
    });
    flushSync(() => view.root.render(component));
  }

  class ErrorBoundary extends React.Component {
    constructor(props) {
      super(props);
      this.state = { error: null, retry: 0 };
      this.retry = () => this.setState(prev => ({ error: null, retry: prev.retry + 1 }));
    }
    static getDerivedStateFromError(error) {
      return { error };
    }
    componentDidCatch(error) {
      console.error('[DSHR UI boundary]', this.props.name ?? this.props.seat ?? 'panel', error?.message ?? String(error));
    }
    componentDidUpdate(prevProps) {
      if (this.state.error && prevProps.resetKey !== this.props.resetKey) {
        this.setState({ error: null });
      }
    }
    render() {
      if (!this.state.error) {
        return this.state.retry === 0
          ? this.props.children
          : React.createElement(React.Fragment, { key: this.state.retry }, this.props.children);
      }
      if (typeof this.props.fallback === 'function') {
        return this.props.fallback(this.state.error, this.retry);
      }
      const message = this.state.error?.message ?? String(this.state.error);
      const summary = message.split('\n')[0] || '未知错误';
      return jsx('div', {
        ...(this.props.seat ? { 'data-dshr-seat': this.props.seat } : {}),
        role: 'alert',
        style: {
          display: 'flex',
          flexDirection: 'row',
          alignItems: 'center',
          flexWrap: 'wrap',
          gap: 8,
          padding: [8, 12],
          color: token('--dsw-alias-text-secondary'),
          borderWidth: 1,
          borderColor: token('--dsw-alias-border-l2'),
          radius: 8,
          fontSize: 12,
          minWidth: 0,
        },
        children: [
          jsx('span', { style: { minWidth: 0 }, children: `该面板加载失败：${summary}` }, 'msg'),
          jsx('button', {
            type: 'button',
            onClick: this.retry,
            style: {
              padding: [2, 8],
              borderWidth: 1,
              borderColor: token('--dsw-alias-border-l2'),
              radius: 6,
              fontSize: 12,
            },
            children: '重试',
          }, 'retry'),
        ],
      });
    }
  }

  function dispatch(view, message) {
    if (view !== current || message.serial !== view.serial) return;
    if (message.kind === 'viewport' && view.component) {
      const widthChanged = message.viewportWidth !== undefined && view.viewportWidth !== message.viewportWidth;
      const heightChanged = message.viewportHeight !== undefined && view.viewportHeight !== message.viewportHeight;
      const containerChanged = message.containerWidth !== undefined && view.containerWidth !== message.containerWidth;
      if (widthChanged || heightChanged || containerChanged) {
        if (widthChanged) view.viewportWidth = message.viewportWidth;
        if (heightChanged) view.viewportHeight = message.viewportHeight;
        if (containerChanged) {
          view.containerWidth = message.containerWidth;
          if (Number.isFinite(message.containerWidth) && message.containerWidth > 0) {
            view.cssVariables['--dsh-conversation-column-width'] = `${message.containerWidth}px`;
          }
        }
        notifyViewportChange();
        view.fullDirty = true;
        return flushSync(() => view.root.render(React.cloneElement(view.component)));
      }
      return;
    }
    if (message.kind === 'reply') return view.requests.get(message.request)?.(message.result);
    const reportEventError = err => {
      console.error('[DSHR UI event error]', message.event ?? message.kind, err?.stack ?? err);
    };
    try {
      if (message.kind === 'window') return dom.windowActivation(message.active);
      if (message.kind === 'sidebarDrag') return flushSync(() => dom.rowDrag(view, message));
      if (message.kind === 'outside') return dom.outside();
      if (message.kind === 'fileDrag') return dom.fileDrag(message);
      const id = message.id ?? message.element;
      if (!view.nodes.has(id)) return;
      if (typeof message.reducedMotion === 'boolean' && view.reducedMotion !== message.reducedMotion) {
        view.reducedMotion = message.reducedMotion;
        notifyMediaQueries();
      }
      switch (message.event) {
        case 'focus': return dom.focus(view, id);
        case 'blur': return dom.blur(view, id);
        case 'change': return flushSync(() => dom.input(view, id, message.value, message.editRevision));
        case 'geometry': return dom.geometry(view, id, message);
        case 'wheel': return dom.wheel(view, id, message);
        case 'dragStart':
          // The original pointer-down handler prepares the native handle through promises.
          return setImmediate(() => {
            if (current !== view) return;
            try {
              dom.drag(view, id, message.ticket);
            } catch (err) {
              reportEventError(err);
            }
          });
        case 'key':
        case 'keyDown': return dom.key(view, message.focused ?? id, message);
        case 'click':
        case 'doubleClick':
        case 'contextMenu':
        case 'mouseDown':
        case 'pointerMove':
        case 'pointerDown':
        case 'pointerUp':
        case 'pointerEnter':
        case 'pointerLeave':
        case 'mouseMove': return dom.pointer(view, id, message.event, message.detail);
      }
    } catch (err) {
      reportEventError(err);
    }
  }

  function getAuditReport() {
    if (!hostAudit) return null;
    const sortEntries = map => [...map.values()].sort((a, b) => b.count - a.count || a.pkg.localeCompare(b.pkg) || a.symbol.localeCompare(b.symbol));
    return {
      loadedPackages: [...hostAudit.loadedPackages].sort(),
      missingPrimitives: sortEntries(hostAudit.missingPrimitives),
      stubPrimitives: sortEntries(hostAudit.stubPrimitives),
      missingDomApis: sortEntries(hostAudit.missingDomApis),
      missingWindowApis: sortEntries(hostAudit.missingWindowApis),
      css: getCssAuditReport(),
    };
  }

  return { get current() { return current; }, document, window: hostWindow, DocumentPortal, ErrorBoundary, frontend, jsx, styleFor, scopedCss, token, mixedToken, primitives, load, emit, emitRaw, open, mount, dispatch, close,
    anchoredMenuAdapter, dismissAnchoredOnEscape, menuTrigger, request, requestAction, invoke, invokeRequest, selectRequestSession, useSessionLifetime,
    findClassDeclaring, cssValue, getAuditReport,
    asset: (path, digest) => inspectDesktopArchive(archivePath, archive => verified(archive, path, digest)),
    error: error => output({ kind: 'error', serial: current?.serial, text: error.message }) };
}
