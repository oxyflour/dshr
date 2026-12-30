import { createMutationObservers } from './react-mutations.mjs';
import { runInNewContext } from 'node:vm';
import * as React from 'react';

// Portals can live outside their trigger's DOM subtree. Install before paint
// and keep one subscription while the owner updates its callbacks.
export function useOutsidePress(document, enabled, contains, dismiss) {
  const handlers = React.useRef();
  React.useLayoutEffect(() => { handlers.current = { contains, dismiss }; });
  React.useLayoutEffect(() => {
    if (!enabled) return;
    const press = ({ target }) => {
      const handler = handlers.current;
      if (!handler.contains(target)) handler.dismiss();
    };
    document.addEventListener('mousedown', press);
    return () => document.removeEventListener('mousedown', press);
  }, [document, enabled]);
}

export function consumeEscape(event, dismiss) {
  if (!dismiss || event.defaultPrevented || event.nativeEvent?.isComposing || event.key !== 'Escape') return false;
  event.preventDefault();
  event.stopPropagation();
  dismiss();
  return true;
}

// Browser-shaped handles for the original components' refs. GPUI owns the
// focus handles, text input and overlay geometry.
export function createControlDocument(document, current, dispatch, focus, scroll, invalidate) {
  const listeners = new Map();
  let active = null;
  const { MutationObserver, mutation, resetObservers } = createMutationObservers(current, ancestry);
  function add(target, key, listener, { signal } = {}) {
    if (signal?.aborted) return;
    if (!target.has(key)) target.set(key, new Set());
    const listeners = target.get(key);
    listeners.add(listener);
    signal?.addEventListener('abort', () => listeners.delete(listener), { once: true });
  }
  class Element {
    constructor(view, id) {
      this.view = view;
      this.id = id;
      this.listeners = new Map();
      this.attributes = new Map();
      this.variables = new Map();
      this.observers = new Set();
      this.geometryObservers = new Set();
      this.style = {
        setProperty: (key, value) => {
          if (this.variables.get(key) === value) return;
          this.variables.set(key, value);
          invalidate(view);
        },
        removeProperty: key => {
          const previous = this.variables.get(key) ?? '';
          if (this.variables.delete(key)) invalidate(view);
          return previous;
        },
        getPropertyValue: key => this.variables.get(key) ?? '',
      };
    }
    get node() { return this.view.nodes.get(this.id); }
    get ownerDocument() { return document; }
    get isConnected() { return this.view.nodes.has(this.id); }
    get dataset() {
      return Object.fromEntries(Object.entries(this.node?.selectorAttributes ?? {}).map(([name, value]) =>
        [name.slice(5).replace(/-([a-z])/g, (_, letter) => letter.toUpperCase()), value]));
    }
    get disabled() { return this.node?.disabled === true; }
    get value() { return this.node?.input?.value ?? ''; }
    addEventListener(key, listener, options) { add(this.listeners, key, listener, options); }
    removeEventListener(key, listener) { this.listeners.get(key)?.delete(listener); }
    observeGeometry(report) {
      this.geometryObservers.add(report);
      return () => this.geometryObservers.delete(report);
    }
    get window() { return document.defaultView; }
    get parentElement() { return this.view.elements.get(ancestry(this.view, this.id)[1]) ?? null; }
    get children() { return (this.node?.children ?? []).map(id => this.view.elements.get(id)).filter(Boolean); }
    set scrollTop(top) {
      if (this.node?.zoomScroll || this.node?.measure) scroll(this.view, this.id, { top: Math.max(0, top) });
      else if (top === 0) scroll(this.view, this.id);
    }
    get scrollLeft() { return this.geometry?.left ?? 0; }
    set scrollLeft(left) {
      scroll(this.view, this.id, { left, end: left === this.scrollWidth - this.clientWidth });
    }
    get scrollWidth() { return this.geometry?.width ?? 0; }
    get clientWidth() { return this.geometry?.viewport ?? 0; }
    get scrollHeight() { return this.geometry?.height ?? 0; }
    get clientHeight() { return this.geometry?.viewportHeight ?? 0; }
    get offsetWidth() { return this.clientWidth; }
    get offsetHeight() { return this.clientHeight; }
    get scrollTop() { return this.geometry?.top ?? 0; }
    hasAttribute(name) { return this.attributes.has(name) || this.node?.domAttributes?.includes(name) === true; }
    getAnimations() { return []; }
    getAttribute(name) { return this.attributes.get(name) ?? this.node?.selectorAttributes?.[name] ?? null; }
    setAttribute(name, value) {
      if (this.attributes.get(name) === value) return;
      this.attributes.set(name, value);
      mutation(this.view, this.id, 'attributes', name);
      invalidate(this.view);
    }
    removeAttribute(name) {
      if (this.attributes.delete(name)) {
        mutation(this.view, this.id, 'attributes', name);
        invalidate(this.view);
      }
    }
    toggleAttribute(name, force = !this.hasAttribute(name)) {
      if (force) this.setAttribute(name, '');
      else this.removeAttribute(name);
      return !!force;
    }
    getBoundingClientRect() {
      if (this.dragRect) return this.dragRect;
      const geometry = this.geometry ?? this.querySelector('[data-document-zoom-scrollport]')?.geometry;
      const { x = 0, y = 0, viewport = 0, viewportHeight = 0 } = geometry ?? {};
      return { x, y, left: x, top: y, width: viewport, height: viewportHeight,
        right: x + viewport, bottom: y + viewportHeight };
    }
    get naturalWidth() { return this.node?.image?.width ?? 0; }
    get naturalHeight() { return this.node?.image?.height ?? 0; }
    setPointerCapture(id) { this.view.pointerCapture = { id, element: this }; }
    hasPointerCapture(id) { return this.view.pointerCapture?.id === id && this.view.pointerCapture.element === this; }
    releasePointerCapture(id) { if (this.hasPointerCapture(id)) delete this.view.pointerCapture; }
    scrollBy({ left = 0 }) { scroll(this.view, this.id, { delta: left }); }
    scrollTo({ left = this.scrollLeft, top = this.scrollTop }) {
      if (left !== this.scrollLeft) this.scrollLeft = left;
      if (top !== this.scrollTop) this.scrollTop = top;
    }
    focus() { moveFocus(this); }
    blur() { if (active === this) moveFocus(null); }
    matches(selector) { return matches(this.node, selector); }
    click() { if (current() === this.view && this.node && !this.disabled) bubble(this.view, this.id, 'click'); }
    scrollIntoView({ block = 'start' } = {}) {
      let parent = this.parentElement;
      while (parent && !parent.node?.measure) parent = parent.parentElement;
      if (this.node?.measure && parent?.geometry && this.geometry && parent.node?.style.scroll) {
        const delta = this.geometry.y - parent.geometry.y;
        parent.scrollTop += delta - (block === 'center' ? (parent.clientHeight - this.clientHeight) / 2 : 0);
      } else if (!this.node?.measure) scroll(this.view, this.id);
    }
    contains(other) {
      return other instanceof Element && other.view === this.view && ancestry(this.view, other.id).includes(this.id);
    }
    closest(selector) {
      const id = ancestry(this.view, this.id).find(id => matches(this.view.nodes.get(id), selector));
      return id === undefined ? null : attach(this.view, id, this.view.nodes.get(id).tag);
    }
    querySelectorAll(selector) {
      const found = [];
      const visit = id => {
        const element = this.view.elements.get(id);
        if (element && matches(element.node, selector)) found.push(element);
        for (const child of this.view.nodes.get(id)?.children ?? []) visit(child);
      };
      for (const child of this.node?.children ?? []) visit(child);
      return found;
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
    append(...items) {
      for (const item of items) {
        if (item?.tagName === 'IFRAME' && typeof item._fireLoad === 'function') {
          queueMicrotask(() => item._fireLoad());
        }
      }
    }
    appendChild(child) { return child; }
    removeChild(child) { return child; }
    insertBefore(child) { return child; }
    prepend() {}
    before() {}
    after() {}
    remove() {}
    replaceWith() {}
    replaceChildren() {}
    cloneNode() { return this; }
    compareDocumentPosition() { return 0; }
    getClientRects() { return [this.getBoundingClientRect()]; }
    dispatchEvent() { return true; }
    animate() { return { cancel() {}, finish() {}, pause() {}, play() {}, finished: Promise.resolve() }; }
    requestFullscreen() { return Promise.resolve(); }
  }
  class Button extends Element {}
  class Input extends Element { select() {} }
  class ResizeObserver {
    constructor(callback) { this.callback = callback; this.elements = new Set(); }
    observe(element) { this.elements.add(element); element.observers.add(this.callback); }
    disconnect() {
      for (const element of this.elements) element.observers.delete(this.callback);
      this.elements.clear();
    }
  }

  function attach(view, id, tag) {
    const Constructor = tag === 'button' ? Button : tag === 'input' || tag === 'textarea' ? Input : Element;
    let element = view.elements.get(id);
    if (!element) {
      element = new Constructor(view, id);
      element.draggable = element.node?.image?.drag === true;
      view.elements.set(id, element);
    }
    return element;
  }
  function matches(node, selector) {
    if (!node) return false;
    return selector.split(',').some(part => {
      const term = part.trim();
      const tag = /^[a-z]+/.exec(term)?.[0];
      if (tag && tag !== node.tag) return false;
      if ((term.includes(':not([disabled])') || term.includes(':not(:disabled)') || term.includes(':not([aria-disabled="true"])')) && node.disabled) return false;
      const role = /\[role="([^"]+)"\]/.exec(term)?.[1];
      if (role && role !== node.domRole) return false;
      if (term.includes('[aria-checked="true"]') && !node.selected) return false;
      if (/\[hidden\](?![\w-])/.test(term) && !node.hidden) return false;
      if (term.includes('[aria-hidden="true"]') && node.selectorAttributes?.['aria-hidden'] !== 'true') return false;
      const data = /\[((?:data-[\w-]+|aria-haspopup))(?:="([^"]*)")?\]/.exec(term);
      if (data && (data[2] === undefined ? !node.domAttributes?.includes(data[1])
        : node.selectorAttributes?.[data[1]] !== data[2])) return false;
      return Boolean(tag || role || data);
    });
  }
  function moveFocus(next, notify = true) {
    if (next && (next.view !== current() || !next.node || next.disabled)) return;
    if (next === active) return;
    const previous = active;
    active = next;
    if (previous?.view === current()) bubble(previous.view, previous.id, 'blur', { relatedTarget: next });
    if (next && notify) focus(next.view, next.id);
    if (next) bubble(next.view, next.id, 'focus');
  }
  function bubble(view, id, name, fields = {}, state) {
    const target = view.elements.get(id);
    let stopped = false;
    let prevented = false;
    const path = ancestry(view, id);
    const event = parent => ({
      type: name.toLowerCase(), target, currentTarget: view.elements.get(parent), ...fields,
      composedPath() { return path.map(nodeId => view.elements.get(nodeId)).filter(Boolean); },
      preventDefault() { prevented = true; },
      stopPropagation() { stopped = true; if (state) state.stopped = true; },
      get defaultPrevented() { return prevented; },
    });
    if (name === 'focus' || name === 'blur' || name === 'scroll' || name === 'click'
      || name === 'keyDown' || name === 'pointerDown' || name === 'pointerUp') {
      for (const parent of path.toReversed()) {
        dispatch(view, parent, name + 'Capture', event(parent));
        if (stopped) return prevented;
      }
    }
    for (const parent of path) {
      const payload = event(parent);
      for (const listener of view.elements.get(parent)?.listeners.get(name.toLowerCase()) ?? []) {
        listener.call(payload.currentTarget, payload);
      }
      dispatch(view, parent, name, payload);
      // Element scroll participates in capture, but does not bubble to ancestors.
      if (stopped || name === 'scroll') break;
    }
    return prevented;
  }
  document.body = {
    style: {},
    dataset: {},
    append(...items) {
      for (const item of items) {
        if (item?.tagName === 'IFRAME' && typeof item._fireLoad === 'function') {
          queueMicrotask(() => item._fireLoad());
        }
      }
    },
    appendChild(child) { return child; },
    removeChild(child) { return child; },
    contains: () => false,
    addEventListener() {},
    removeEventListener() {},
  };
  document.hasFocus = () => true;
  document.visibilityState = 'visible';
  document.hidden = false;
  document.elementFromPoint = () => null;
  document.elementsFromPoint = () => [];
  document.contains = target => target instanceof Element && target.view === current() && target.isConnected;
  document.getSelection = () => ({
    rangeCount: 0,
    isCollapsed: true,
    toString: () => '',
    removeAllRanges() {},
    addRange() {},
  });
  document.defaultView = { setTimeout, clearTimeout,
    requestAnimationFrame: callback => setTimeout(() => callback(Date.now()), 16), cancelAnimationFrame: clearTimeout };
  Object.defineProperty(document, 'activeElement', { get: () => active, configurable: true });
  document.getElementById = id => {
    const view = current();
    if (!view) return null;
    const node = [...view.nodes.values()].find(node => node.domId === id);
    return node ? view.elements.get(node.id) ?? null : null;
  };
  document.querySelectorAll = selector => {
    const view = current();
    if (!view) return [];
    const found = [];
    for (const node of view.nodes.values()) {
      if (matches(node, selector)) {
        found.push(view.elements.get(node.id) ?? attach(view, node.id, node.tag));
      }
    }
    return found;
  };
  document.querySelector = selector => document.querySelectorAll(selector)[0] ?? null;
  document.addEventListener = (key, listener, options) => add(listeners, key, listener, options);
  document.removeEventListener = (key, listener) => listeners.get(key)?.delete(listener);
  function composedPathFor(target) {
    if (!target) return [];
    const view = target.view;
    if (!view || !view.nodes.has(target.id)) return [target];
    return ancestry(view, target.id).map(nodeId => view.elements.get(nodeId)).filter(Boolean);
  }
  function documentPress(target) {
    const path = composedPathFor(target);
    for (const kind of ['mousedown', 'pointerdown']) {
      for (const listener of [...(listeners.get(kind) ?? [])]) {
        listener({ type: kind, target, composedPath: () => path });
      }
    }
  }
  return {
    Element, Button, Input, ResizeObserver, MutationObserver, mutation,
    documentPress,
    detach(view, id) {
      if (active?.view === view && active.id === id) active = null;
      if (view.pointerCapture?.element.id === id) delete view.pointerCapture;
    },
    reset() { active = null; resetObservers(); },
    windowActivation(active) {
      if (!active && current()) delete current().pointerCapture;
      const event = { target: document, currentTarget: document };
      for (const listener of [...(listeners.get(active ? 'focus' : 'blur') ?? [])]) listener(event);
    },
    outside() {
      const view = current();
      documentPress(view ? new Element(view, -1) : null);
      moveFocus(null);
    },
    fileDrag({ phase, files = [] }) {
      const event = { target: document.body, clientX: 0, clientY: 0, preventDefault() {},
        composedPath: () => [document.body],
        dataTransfer: { types: ['Files'], files, items: [] } };
      for (const listener of [...(listeners.get(phase) ?? [])]) listener(event);
    },
    geometry(view, id, { left, width, viewport, top, height, viewportHeight, x, y }) {
      const element = view.elements.get(id);
      if (!element) return;
      // Layout and ResizeObserver notifications are not scroll events. A
      // synthetic scroll at offset zero can trigger an unsolicited older page.
      const moved = element.scrollLeft !== (left ?? 0) || element.scrollTop !== (top ?? 0);
      const resized = element.clientWidth !== viewport || element.clientHeight !== viewportHeight;
      const contentChanged = element.scrollWidth !== width || element.scrollHeight !== height;
      element.geometry = { left, width, viewport, top, height, viewportHeight, x, y };
      if (resized || contentChanged) for (const callback of element.observers) callback();
      for (const callback of element.geometryObservers) callback();
      if (resized && element.node?.zoomScroll) invalidate(view);
      if (moved) bubble(view, id, 'scroll');
    },
    wheel(view, id, { deltaX, deltaY, control, x, y }) {
      bubble(view, id, 'wheel', { deltaX, deltaY, deltaMode: 0, ctrlKey: control === true, clientX: x, clientY: y });
    },
    attach(view, instance, tag) {
      return attach(view, instance.id, tag);
    },
    focus(view, id) {
      const element = view.elements.get(id);
      if (element) moveFocus(element, false);
    },
    blur(view, id) {
      if (active === view.elements.get(id)) moveFocus(null, false);
    },
    pointer(view, id, name, detail) {
      const target = view.elements.get(id);
      if (name === 'click') {
        if (target?.disabled) return;
        const path = composedPathFor(target);
        for (const listener of [...(listeners.get('mousedown') ?? [])]) {
          listener({ type: 'mousedown', target, composedPath: () => path });
        }
        moveFocus(target ?? null, false);
      }
      const fields = name.startsWith('pointer')
        ? { pointerType: 'mouse', pointerId: 1, button: 0, buttons: 0, ...detail }
        : name === 'click' ? { button: detail?.button ?? 0 } : {};
      const capture = view.pointerCapture;
      if ((name === 'pointerMove' || name === 'pointerUp') && capture?.id === fields.pointerId) {
        id = capture.element.id;
      }
      try {
        bubble(view, id, name, { detail, ...fields });
        if (name === 'pointerUp') {
          const el = view.elements.get(id);
          const path = composedPathFor(el);
          for (const listener of [...listeners.get('pointerup') ?? []]) {
            listener({ type: 'pointerup', target: el, composedPath: () => path, ...fields });
          }
        }
      } finally {
        if (name === 'pointerUp' && view.pointerCapture?.id === fields.pointerId) delete view.pointerCapture;
      }
    },
    drag(view, id, ticket) {
      if (!view.elements.get(id)?.draggable) return;
      view.dragTicket = ticket;
      try {
        bubble(view, id, 'dragStart', { dataTransfer: {} });
      } finally {
        delete view.dragTicket;
      }
    },
    rowDrag(view, { id, phase, clientY, bounds = [] }) {
      if (phase === 'dragStart') {
        const types = new Map();
        view.rowTransfer = { setData: (type, data) => types.set(type, data), getData: type => types.get(type) ?? '' };
      }
      const dataTransfer = view.rowTransfer;
      if (!dataTransfer) return;
      const measured = [];
      for (const rect of bounds) {
        const element = view.elements.get(rect.id);
        if (!element) continue;
        element.dragRect = rect;
        measured.push(element);
      }
      try {
        bubble(view, id, phase, { clientY, dataTransfer });
      } finally {
        for (const element of measured) delete element.dragRect;
        if (phase === 'dragEnd') delete view.rowTransfer;
      }
    },
    key(view, id, { key, inputValue, shift = false, composing = false, control = false, platform = false, alt = false, repeat = false }) {
      const element = view.elements.get(id);
      if (!element || element.disabled) return;
      moveFocus(element, false);
      const state = {};
      let handled = bubble(view, id, 'keyDown', { key, inputValue, shiftKey: shift, ctrlKey: control, metaKey: platform, altKey: alt,
        repeat, keyCode: composing ? 229 : undefined, nativeEvent: { isComposing: composing } }, state);
      if (!handled && !composing && !state.stopped) {
        const path = composedPathFor(element);
        for (const listener of [...(listeners.get('keydown') ?? [])]) {
          listener({ target: element, key, composedPath: () => path, preventDefault() { handled = true; },
            stopPropagation() { state.stopped = true; }, get defaultPrevented() { return handled; } });
          if (handled || state.stopped) break;
        }
      }
      if (view === current() && element.node && !handled && !composing && !control && !platform && !alt && !shift && !repeat
        && (element instanceof Button || element.node?.domRole === 'treeitem') && !element.disabled && (key === 'Enter' || key === ' ')) {
        bubble(view, id, 'click');
      }
    },
    input(view, id, value, editRevision) {
      const payload = { target: { value }, currentTarget: { value }, editRevision };
      dispatch(view, id, 'change', payload);
    },
  };
}

function ancestry(view, id) {
  const trail = [id];
  let parent;
  while ((parent = [...view.nodes.values()].find(node => node.children.includes(id)))) {
    trail.push(parent.id);
    id = parent.id;
  }
  return trail;
}

// The frontend digest is verified before reading these pure icon definitions.
// Resolve its sprite entries and JSX outlines without running the Web bootstrap.
export function readControlIcons(frontend, artwork) {
  const slice = (start, end) => frontend.slice(frontend.indexOf(start), frontend.indexOf(end));
  const element = (type, props) => ({ type, props });
  const outline = node => ({ svg: svgMarkup(node), size: 16 });
  const current = {};
  if (artwork) {
    const start = artwork.indexOf('const ICON_REGULAR_STROKE=');
    const end = artwork.indexOf('const STROKES=', start);
    if (start < 0 || end < 0) throw new Error('Missing Client icon artwork');
    const icons = runInNewContext(artwork.slice(start, end) + 'ICON_ARTWORK');
    for (const [, name, glyph, weight] of artwork.matchAll(/const (Icon\w+)=productIcon\(`([\w-]+)`,`(regular|medium)`\)/g)) {
      current[name] = { size: icons[glyph].size, svg: icons[glyph].svg(weight === 'medium' ? 1.3 : 1) };
    }
    // AppsAdd has its own compact variant outside the generated productIcon list.
    for (const [weight, stroke] of [['Regular', 1], ['Medium', 1.3]]) {
      const wide = icons['apps-add-outline'];
      const compact = icons['apps-add-compact-outline'];
      current['IconAppsAddOutline' + weight] = { size: wide.size, svg: wide.svg(stroke),
        compact: { size: compact.size, svg: compact.svg(stroke) } };
    }
    const shapes = artwork.slice(artwork.indexOf('function ReadOnlyArtwork('), artwork.indexOf('function PermissionIconReadOnlyRegular('));
    const permissions = runInNewContext(shapes + ';({ReadOnlyArtwork, WorkspaceWriteArtwork, FullAccessArtwork, AutoReviewArtwork})',
      { react_jsx_runtime: { jsx: element, jsxs: element } });
    for (const [name, draw] of Object.entries(permissions)) {
      for (const [weight, strokeWidth] of [['Regular', 1], ['Medium', 1.3]]) {
        current['PermissionIcon' + name.replace('Artwork', '') + weight] = outline(draw({ strokeWidth }));
      }
    }
    const reference = runInNewContext(artwork.slice(artwork.indexOf('const ChatLinesOutlineArtwork='),
      artwork.indexOf('function ReferenceIconRegular(')) + ';ReferenceIconArtwork',
      { react_jsx_runtime: { jsx: element, jsxs: element } });
    current.ReferenceIconRegular = Object.fromEntries(['file', 'folder', 'session']
      .map(kind => [kind, outline(reference({ kind, strokeWidth: 1 }))]));
    return current;
  }
  const sprite = runInNewContext('const RR=1,' + slice('pi=1.3,Vw={', ',p7={') + ';Vw');
  const outlines = runInNewContext(slice('function pb(', 'const aZ=') + ';({qH,GH,YH,eZ,_b})', {
    m: { jsx: element, jsxs: element },
  });
  const vector = (name, weight = 1) => ({ svg: sprite[name].svg(weight), size: sprite[name].size });
  return {
    IconAgentPresetOutlineRegular: vector('agent-preset-outline'),
    IconAgentPresetOutlineMedium: vector('agent-preset-outline', 1.3),
    IconPersonalizationOutlineMedium: vector('personalization-outline', 1.3),
    IconArchiveOutlineMedium: vector('archive-outline', 1.3),
    IconAppsAddOutlineRegular: vector('apps-add-outline'),
    IconArchiveCheckOutlineRegular: vector('archive-check-outline'),
    IconArchiveOffOutlineRegular: vector('archive-off-outline'),
    IconArchiveOutlineRegular: vector('archive-outline'),
    IconApiOutlineRegular: vector('api-outline'),
    IconBranchOutlineRegular: vector('branch-outline'),
    IconBrowseOutlineRegular: vector('browse-outline'),
    IconChevronDownOutlineRegular: vector('chevron-down-outline'),
    IconChevronUpOutlineRegular: vector('chevron-up-outline'),
    IconChevronLeftOutlineRegular: vector('chevron-left-outline'),
    IconChevronLeftOutlineMedium: vector('chevron-left-outline', 1.3),
    IconChevronRightOutlineRegular: vector('chevron-right-outline'),
    IconRightUpOutlineRegular: vector('right-up-outline'),
    IconChevronsUpDownOutlineRegular: vector('chevrons-up-down-outline'),
    IconTriangleRightFillRegular: vector('triangle-right-fill'),
    IconCheckOutlineRegular: vector('check-outline'),
    IconCheckCircleFillRegular: vector('check-circle-fill'),
    IconCheckCircleOutlineRegular: vector('check-circle-outline'),
    IconChecklistOutlineRegular: vector('checklist-outline'),
    IconCloseFillRegular: vector('close-fill'),
    IconCloseCircleFillRegular: vector('close-circle-fill'),
    IconCloseOutlineMedium: vector('close-outline', 1.3),
    IconCloseOutlineRegular: vector('close-fill'),
    IconCopyOutlineRegular: vector('copy-outline'),
    IconDownloadOutlineRegular: vector('download-outline'),
    IconPaperPlaneOutlineRegular: vector('paper-plane-outline'),
    IconSaveOutlineRegular: vector('save-outline'),
    IconClockOutlineRegular: vector('clock-outline'),
    IconCodeOutlineRegular: vector('code-outline'),
    IconContextInjectionOutlineRegular: vector('context-injection-outline'),
    IconCordisPluginOutlineRegular: vector('cordis-plugin-outline'),
    IconEditOutlineRegular: vector('edit-outline'),
    IconEllipsisOutlineRegular: vector('ellipsis-outline'),
    IconFlatListOutlineRegular: vector('flat-list-outline'),
    IconFolderCloseRegular: vector('folder-close'),
    IconFolderOpenOutlineRegular: vector('folder-open-outline'),
    IconFolderOpenRegular: vector('folder-open'),
    IconPanelLeftOutlineRegular: vector('panel-left-outline'),
    IconGoalOutlineRegular: vector('goal-outline'),
    IconGlobeOutlineRegular: vector('globe-outline'),
    IconInfoOutlineRegular: vector('info-outline'),
    IconCompareSplitOutlineRegular: vector('compare-split-outline'),
    IconInspectOutlineRegular: vector('inspect-outline'),
    IconNewChatOutlineRegular: vector('new-chat-outline'),
    IconLayersOutlineRegular: vector('layers-outline'),
    IconNewChatOutlineMedium: vector('new-chat-outline', 1.3),
    IconPauseOutlineRegular: vector('pause-outline'),
    IconPlanOutlineRegular: vector('plan-outline'),
    IconPinFillRegular: vector('pin-fill'),
    IconPinOutlineRegular: vector('pin-outline'),
    IconPlusOutlineMedium: vector('plus-outline'),
    IconPlusOutlineRegular: vector('plus-outline'),
    IconPluginPinwheelOutlineRegular: vector('plugin-pinwheel-outline'),
    IconProjectAddOutlineRegular: vector('project-add-outline'),
    IconQueueOutlineRegular: vector('queue-outline'),
    IconQuestionOutlineRegular: vector('question-outline'),
    IconSearchOutlineRegular: vector('search-outline'),
    IconSendOutlineRegular: vector('send-outline'),
    IconSlidersTwoOutlineRegular: vector('sliders-two-outline'),
    IconThinkOutlineRegular: vector('think-outline'),
    IconSparkleRegular: vector('sparkle'),
    IconSettingsOutlineRegular: vector('settings-outline'),
    IconSettingsOutlineMedium: vector('settings-outline', 1.3),
    IconSkillOutlineRegular: vector('skill-outline'),
    IconStopFillRegular: vector('stop-fill'),
    IconUserOutlineRegular: vector('user-outline'),
    IconUserOutlineMedium: vector('user-outline', 1.3),
    IconWrapLinesOutlineRegular: vector('wrap-lines-outline'),
    IconPlayOutlineRegular: vector('play-outline'),
    IconTrashOutlineRegular: vector('trash-outline'),
    IconLoadingOutlineRegular: vector('loading-outline'),
    IconRefreshOutlineRegular: vector('refresh-outline'),
    IconNowrapFillRegular: vector('nowrap-fill'),
    IconWrapFillRegular: vector('wrap-fill'),
    IconDataOutlineMedium: vector('data-outline', 1.3),
    IconDataOutlineRegular: vector('data-outline'),
    IconDatabaseOutlineRegular: vector('database-outline'),
    IconGaugeOutlineRegular: vector('gauge-outline'),
    IconDeliverDocRegular: vector('deliver-doc'),
    IconLikeFillRegular: vector('like-fill'),
    IconLikeOutlineRegular: vector('like-outline'),
    IconDislikeFillRegular: vector('dislike-fill'),
    IconDislikeOutlineRegular: vector('dislike-outline'),
    IconWarningOutlineRegular: vector('warning-outline'),
    IconUnarchiveOutlineRegular: vector('unarchive-outline'),
    IconUsersOutlineRegular: vector('users-outline'),
    IconWorkspaceTreeOutlineRegular: vector('workspace-tree-outline'),
    PermissionIconReadOnlyRegular: outline(outlines.qH({})),
    PermissionIconWorkspaceWriteRegular: outline(outlines.GH({})),
    PermissionIconFullAccessRegular: outline(outlines.YH({})),
    PermissionIconAutoReviewRegular: outline(outlines.eZ({})),
    ReferenceIconRegular: Object.fromEntries(['file', 'folder', 'session']
      .map(kind => [kind, outline(outlines._b({ kind }))])),
  };
}

function svgMarkup(node) {
  if (typeof node.type === 'function') return svgMarkup(node.type(node.props));
  const { children, ...props } = node.props;
  const attributes = Object.entries(props).filter(([, value]) => value != null).map(([key, value]) => {
    const name = /^(stroke|fill|clip)[A-Z]/.test(key) ? key.replace(/[A-Z]/g, letter => '-' + letter.toLowerCase()) : key;
    const escaped = String(value).replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
    return ` ${name}="${escaped}"`;
  }).join('');
  const contents = [].concat(children ?? []).map(svgMarkup).join('');
  return `<${node.type}${attributes}>${contents}</${node.type}>`;
}

export function controlPrimitives({ jsx, token, menuShadow, document, icons }) {
  const { ReferenceIconRegular: references, ...vectors } = icons;
  function renderIcon(vector, { size = vector?.size, className, style }) {
    return vector ? jsx('svg', { className, width: size, height: size, style, hostSvg: vector.svg }) : null;
  }
  const iconPrimitives = Object.fromEntries(Object.entries(vectors).map(([name, vector]) =>
    [name, props => renderIcon(props.compact && vector.compact ? vector.compact : vector, props)]));
  const check = iconPrimitives.IconCheckOutlineRegular;
  const menuItemStyle = danger => ({
    flexDirection: 'row', alignItems: 'center', minHeight: 34, gap: 6, padding: [6, 8],
    radius: Number.parseFloat(token('--dsw-radius-md')), fontSize: 13, lineHeight: 20, fullWidth: true,
    color: token(danger ? '--dsw-alias-state-error-primary' : '--dsw-alias-label-primary'),
    hoverColor: token('--dsw-alias-interactive-bg-hover'),
  });
  const separator = key => jsx('div', { style: {
    height: 1, margin: [3, 4], backgroundColor: token('--dsw-alias-border-l2'),
  } }, key);
  const menuIcon = icon => React.isValidElement(icon) ? jsx('span', {
    style: { flexDirection: 'row', alignItems: 'center', flexNone: true, color: token('--dsw-alias-menu-icon') },
    children: React.cloneElement(icon, { size: 14 }),
  }, 'icon') : icon;
  function MenuItemButton({ children, icon, onSelect, separatorBefore, current, disabled }) {
    return jsx(React.Fragment, { children: [
      separatorBefore && separator('separator'),
      jsx('button', {
        role: 'menuitem', disabled, 'aria-selected': current,
        style: { ...menuItemStyle(false), ...(current ? {
          backgroundColor: token('--dsw-alias-interactive-bg-hover'),
        } : {}) },
        onClick: onSelect,
        children: [menuIcon(icon), jsx('span', { style: { flexGrow: true, minWidth: 0 }, children }, 'label')],
      }, 'item'),
    ] });
  }
  function Menu({ anchor, anchorRef, open, items = [], footer, children, selectedId, selectedIds, positionAnchor, menuStyle,
    className, anchorStyle, onSelect, onClose, contextual = false, autoFocus = false, returnFocus, isExternalTrigger }) {
    const root = React.useRef(null);
    const group = React.useRef(null);
    const [branchId, setBranch] = React.useState(null);
    const branch = open ? items.find(item => item.id === branchId && item.children?.length) : undefined;
    const onCloseRef = React.useRef(onClose);
    onCloseRef.current = onClose;
    const restoreFocus = () => (returnFocus?.() ?? anchorRef?.current ?? root.current?.querySelector('button'))?.focus();
    const role = contextual ? 'menuitem' : 'menuitemradio';
    const activeItems = `button[role="${role}"]:not([disabled])`;
    useOutsidePress(document, open, target => root.current?.contains(target) || anchorRef?.current?.contains(target)
      || (target && isExternalTrigger?.(target)), () => onCloseRef.current());
    React.useLayoutEffect(() => {
      if (!open) setBranch(null);
      else if (anchorRef || autoFocus) group.current?.querySelector(activeItems)?.focus();
    }, [open, anchorRef, autoFocus, activeItems]);
    if (!anchor && !open) return null;
    return jsx('div', {
      ref: root,
      className,
      onKeyDown(event) {
        if (!open || event.defaultPrevented || event.nativeEvent.isComposing) return;
        const items = group.current?.querySelectorAll(activeItems) ?? [];
        if (branch && (event.key === 'Escape' || event.key === 'ArrowLeft')) {
          event.preventDefault();
          event.stopPropagation();
          setBranch(null);
          return;
        }
        if (consumeEscape(event, () => { onClose(); restoreFocus(); })) return;
        if (event.key === 'Tab' && (contextual || event.shiftKey)) {
          event.preventDefault();
          event.stopPropagation();
          onClose();
          restoreFocus();
        } else if (contextual && (event.key === 'Home' || event.key === 'End')) {
          event.preventDefault();
          (event.key === 'Home' ? items[0] : items.at(-1))?.focus();
        } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Tab') {
          event.preventDefault();
          const index = items.indexOf(document.activeElement);
          if (event.key === 'Tab' && index !== -1) return items[index].click();
          const offset = event.key === 'ArrowUp' ? -1 : 1;
          items[index === -1 ? (offset > 0 ? 0 : items.length - 1) : (index + offset + items.length) % items.length]?.focus();
        }
      },
      children: [
        React.isValidElement(anchor) && (positionAnchor
          ? jsx('div', { style: { anchorName: positionAnchor, ...anchorStyle }, children: anchor }, 'anchor')
          : React.cloneElement(anchor, { key: 'anchor', 'aria-expanded': open })),
        open && jsx('div', {
          'data-dshr-portal': true, 'data-menu-material': '', ref: group,
          'data-dshr-anchored-menu': contextual || undefined, 'data-dshr-focus-target': contextual || undefined,
          role: contextual ? 'menu' : undefined,
           onClick: children === undefined ? undefined : event => {
             if (event.target?.closest('button[role="menuitem"]')) restoreFocus();
           },
          style: { flexDirection: 'column', padding: [4], fullWidth: !positionAnchor,
            ...(!contextual && !positionAnchor && { minWidth: 144, maxWidth: 360 }),
            positionAnchor, width: positionAnchor ? 218 : undefined, radius: Number.parseFloat(token('--dsw-radius-lg')), maxHeight: 310,
            backgroundColor: token('--dsw-specific-menu'), boxShadow: menuShadow?.(), scroll: true,
            ...menuStyle },
          children: children ?? (branch ? [
            { id: branch.id, label: branch.label, icon: jsx(iconPrimitives.IconChevronLeftOutlineRegular, {}) },
            ...branch.children,
          ] : footer?.length ? [...items, { type: 'separator', id: 'menu-footer' }, ...footer] : items).map(item => {
            if (item.type === 'separator') return separator(item.id);
            if (item.type === 'label') return jsx('span', { style: {
              fontSize: 11, padding: [4, 8], color: token('--dsw-alias-label-tertiary'),
            }, children: item.text }, item.id);
            const selected = selectedIds?.includes(item.id) || item.id === selectedId;
            return jsx('button', {
            role, 'aria-checked': contextual ? undefined : selected,
            disabled: item.disabled === true,
            style: menuItemStyle(contextual && item.danger),
            onClick: () => {
              if (branch?.id === item.id) return setBranch(null);
              if (item.children?.length) return setBranch(item.id);
              onSelect(item.id);
              restoreFocus();
            },
            // DSH-ADAPT[menu-label] 共享 Menu 的 item.label 单行裁剪，为图标和选中标记留宽，影响所有复用者。
            children: [menuIcon(item.icon), jsx('span', { style: { flexGrow: true, minWidth: 0, noWrap: true, clip: true }, children: item.label }, 'label'),
              selected ? jsx(check, { size: 14 }) : null,
              item.children?.length ? jsx(iconPrimitives.IconChevronRightOutlineRegular, { size: 12 }) : null],
          }, item.id); }),
        }, 'portal'),
      ],
    });
  }
  return {
    ICON_REGULAR_STROKE: 1,
    ICON_MEDIUM_STROKE: 1.3,
    Menu, MenuItemButton,
    // DSH-ADAPT[menu-group] 所有 MenuGroup 都会展平。ScrollHandle 按直接子项定位，
    // 供应商标题单行裁剪，模型逐行滚动，避免整组被压缩。
    MenuGroup: ({ label, children }) => jsx(React.Fragment, {
      children: [jsx('div', { style: { fullWidth: true, flexNone: true, noWrap: true, clip: true,
        fontSize: 11, lineHeight: 16, fontWeight: 500, padding: [4, 7, 2],
        color: token('--dsw-alias-label-tertiary') }, children: label }, 'label'), ...children ?? []],
    }),
    Input: props => jsx('input', props),
    Tag: props => jsx('span', props),
    observeStickyMenuGroups: () => () => {},
    isMobileDevice: () => false,
    ...iconPrimitives,
    ReferenceIconRegular: ({ kind, ...props }) => renderIcon(kind === 'skill' ? vectors.IconSkillOutlineRegular : references[kind], props),
  };
}
