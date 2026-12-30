import { injectionSpec } from './react-services.mjs';
import { createSlots } from './react-slots.mjs';
import * as React from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { createRoot, flushSync } from '@gpuix/react';
import { TimerService } from '@deepseek-ai/cordis-plugin-timer';
import { Context, Service } from './react-cordis-context.mjs';
import { createSnapshotStore } from './react-snapshot.mjs';

// This module runs entirely inside the Client compartment. All host messages
// and render frames cross the compartment as JSON strings.
const businessSlot = 'tool.view.cordis';
const events = ['onClick', 'onChange', 'onKeyDown', 'onFocus', 'onBlur'];
const outbox = [];
const modules = new Map();
const styles = new Set();
const registry = createSlots();
registry.subscribe(businessSlot, refreshEntries);
const fibers = new Map();
const requests = new Map();
const views = new Map();
const listeners = new Set();
const clientEvents = new Map();
const ViewHandlers = React.createContext(null);
const sessionState = createSnapshotStore(null);
const projectionState = createSnapshotStore(Object.create(null));
const themeSettings = createSnapshotStore({});
const themeWrites = new Map();
const projectionParts = [];
const noSubmissions = Object.freeze([]);
const noop = () => {};
let nextRequest = 0;
let runner;
let theme;
let themeContext;
let updateThemeAppearance = noop;
let businessDeclaration;
let sessionId;

function repaintViews() {
  for (const view of views.values()) view.paint();
}

function refreshEntries() {
  queueMicrotask(() => { for (const view of views.values()) view.render(); });
}

function acceptBundle({ id, factory }) {
  modules.set(id, factory);
}
globalThis.__ModuleLoader__ = { load: acceptBundle };
globalThis.window = { __ModuleLoader__ };
globalThis.document = {
  documentElement: { dataset: {} },
  body: { style: { getPropertyValue: () => '' } },
  querySelector: () => null,
  createElement(type) {
    if (type !== 'style') throw new Error('Only Cordis styles can create document nodes');
    return { dataset: {}, textContent: '', remove() { if (styles.delete(this)) repaintViews(); } };
  },
  head: { append(tag) { styles.add(tag); repaintViews(); }, appendChild(tag) { return tag; } },
};

function HostedElement({ tag, original, children }) {
  const { disabled, readOnly, role, title, style, className, value, defaultValue, placeholder, ref } = original;
  const label = original['aria-label'];
  const handlers = Object.fromEntries(events.filter(name => typeof original[name] === 'function')
    .map(name => [name, original[name]]));
  const handlersById = React.useContext(ViewHandlers);
  return React.createElement('dshr-cordis-node', {
    style, tag, cordisClasses: className, disabled, readOnly, role, title, label, value, defaultValue, placeholder,
    eventNames: Object.keys(handlers),
    ref(node) {
      if (!node) return;
      handlersById.set(node.id, handlers);
      const cleanup = typeof ref === 'function' ? ref(node) : undefined;
      if (ref && typeof ref === 'object') ref.current = node;
      return () => {
        handlersById.delete(node.id);
        if (typeof cleanup === 'function') cleanup();
        else if (typeof ref === 'function') ref(null);
        else if (ref) ref.current = null;
      };
    },
    children,
  });
}

function inRealmElement(type, props, ...children) {
  if (typeof type !== 'string') return React.createElement(type, props, ...children);
  return React.createElement(HostedElement, { tag: type, key: props?.key, original: props ?? {},
    children: children.length ? children : props?.children });
}

const stockImports = {
  react: { ...React, createElement: inRealmElement },
  'react/jsx-runtime': jsxRuntime,
  '@deepseek-ai/dsh-client-ui-primitives': {},
  '@deepseek-ai/dsh-client-ui-primitives/client': {},
  '@deepseek-ai/dsh-client-store': { defineStore: definition => definition },
  '@deepseek-ai/cordis': {
    Context, Service,
    normalizeServiceName: name => name.includes('.') ? name.replaceAll('.', ':') : name,
  },
};

function stockClient(name) {
  return modules.get(name)(dependency => {
    if (!Object.hasOwn(stockImports, dependency)) throw new Error(`Unexpected Cordis Client dependency ${dependency}`);
    return stockImports[dependency];
  });
}

function openTheme({ dark, systemDark, fontSize, preference } = {}) {
  const { ThemeRuntime } = stockClient('@deepseek-ai/dsh-client-ui-theme');
  const changes = new Set();
  const media = {
    media: '(prefers-color-scheme: dark)',
    matches: (systemDark ?? dark) === true,
    addEventListener(event, listener) { if (event === 'change') changes.add(listener); },
    removeEventListener(event, listener) { if (event === 'change') changes.delete(listener); },
  };
  globalThis.matchMedia = query => query === media.media ? media : {
    media: query, matches: false, addEventListener: noop, removeEventListener: noop,
  };
  window.matchMedia = matchMedia;
  document.documentElement.dataset.dsThemeSource = preference ?? 'system';
  document.body.style.getPropertyValue = key => key === '--dsh-content-font-size' && Number.isInteger(fontSize)
    ? String(fontSize) : '';
  themeContext = new Context([], {}, clientEvents);
  themeContext.on('theme/change', repaintViews);
  const mutate = edits => new Promise(resolve => {
    const request = ++nextRequest;
    themeWrites.set(request, resolve);
    outbox.push({ kind: 'themeSettingsWrite', request, edits });
  });
  const runtime = new ThemeRuntime(themeContext, {
    subscribe: themeSettings.subscribe, getSnapshot: themeSettings.getSnapshot,
    set: (key, value) => mutate([{ op: 'set', path: [key], value }]), mutate,
  });
  const initial = runtime.getTheme();
  themeSettings.set({ value: {
    preference: initial.preference, fontSize: initial.fontSizes.text,
    codeFontSize: initial.fontSizes.code, terminalFontSize: initial.fontSizes.terminal,
    textFontFamily: initial.fontFamilies.text, codeFontFamily: initial.fontFamilies.code,
    terminalFontFamily: initial.fontFamilies.terminal,
  } });
  updateThemeAppearance = ({ dark, systemDark, fontSize, preference }) => {
    const current = themeSettings.getSnapshot().value;
    const nextPreference = preference ?? current.preference;
    const nextSize = fontSize ?? current.fontSize;
    if (current.preference !== nextPreference || current.fontSize !== nextSize) {
      themeSettings.set({ value: { ...current, preference: nextPreference, fontSize: nextSize } });
    }
    const next = (systemDark ?? dark) === true;
    if (media.matches === next) return;
    media.matches = next;
    for (const listener of [...changes]) listener({ media: media.media, matches: next });
  };
  return { getTheme: runtime.getTheme.bind(runtime), overrideTokens: runtime.overrideTokens.bind(runtime),
    setTheme: runtime.setTheme.bind(runtime), setFontSize: runtime.setFontSize.bind(runtime),
    setFontFamily: runtime.setFontFamily.bind(runtime),
    exportInspectTokens: runtime.exportInspectTokens.bind(runtime) };
}

function mountFiber({ apply, inject: injectSpec = [] }) {
  const inject = injectionSpec(injectSpec);
  const { spec, register, registerFactory, inject: injectSlot } = registry.scope(start => ctx.effect(start),
    name => name === businessSlot ? businessDeclaration : undefined);
  const slots = { spec, register, registerFactory, inject: injectSlot };
  const ctx = new Context([['slots', slots], ['theme', theme]], inject, clientEvents);
  new TimerService(ctx);
  const started = Promise.resolve().then(() => ctx.inject(inject, apply));
  return { inject, await: () => started, async dispose() {
    await ctx.dispose();
    await started.catch(noop);
  } };
}

function openRunner() {
  const { DynamicCordisPackageRunner } = stockClient('@deepseek-ai/dsh-cordis-client-runner');
  const diagnostic = (agentId, pluginId, pluginRunId, failure) => ({ agentId, pluginId, pluginRunId, failure });
  return new DynamicCordisPackageRunner({
    ctx: { get: name => ['slots', 'timer', 'std:timer', 'theme'].includes(name) ? true : undefined },
    modules: { invalidate: id => modules.delete(id) },
    loader: {
      create({ name }) { fibers.set(name, mountFiber(modules.get(name)())); return name; },
      resolve: name => ({ fiber: fibers.get(name) }),
      remove: name => fibers.delete(name),
    },
    slots: { onEntryError(listener) { listeners.add(listener); return () => listeners.delete(listener); } },
    invoke(pluginId, pluginRunId, method, args) {
      const request = ++nextRequest;
      const { promise, resolve, reject } = Promise.withResolvers();
      requests.set(request, { resolve, reject });
      outbox.push({ kind: 'invoke', request, pluginId, pluginRunId, method, args });
      return promise;
    },
    reportRenderFailure(...args) { outbox.push({ kind: 'renderFailure', ...diagnostic(...args) }); },
    reportGuardFailure(...args) { outbox.push({ kind: 'guardFailure', ...diagnostic(...args) }); },
  });
}

function setSessionStatus(status) {
  if (typeof status?.running !== 'boolean' || !sessionId) return;
  const pending = status.pendingInteraction;
  const pendingInteraction = typeof pending?.key === 'string' && typeof pending.kind === 'string'
    ? Object.freeze({ key: pending.key, kind: pending.kind, sessionId }) : undefined;
  const previous = sessionState.getSnapshot()?.status;
  const unchanged = previous?.running === status.running
    && previous.pendingInteraction?.key === pendingInteraction?.key
    && previous.pendingInteraction?.kind === pendingInteraction?.kind;
  const snapshot = Object.freeze({
    sessionId, running: status.running, blank: status.blank === true,
    promptAttempted: status.promptAttempted === true, awaitingFirstTurn: status.awaitingFirstTurn === true,
    removed: false, subagent: null,
    openState: 'open', openError: null, hasMore: false, historyWasPartial: false,
    loadingOlder: false, historyLoadStatus: 'idle', promptError: null, lastAgentError: null,
    // The native receipt hands off directly to the committed turn or inbox row.
    pendingSubmissions: noSubmissions,
  });
  sessionState.set({ snapshot, status: unchanged ? previous
    : Object.freeze({ running: status.running, pendingInteraction, completionUnread: false }) });
}

function useSelection(store, select, equal = Object.is) {
  const committed = React.useRef(null);
  const read = React.useMemo(() => {
    let seen;
    let value;
    return () => {
      const snapshot = store.getSnapshot();
      if (seen !== snapshot) {
        const next = select(snapshot);
        const previous = seen === undefined ? committed.current : { value };
        value = previous && equal(previous.value, next) ? previous.value : next;
        seen = snapshot;
      }
      return value;
    };
  }, [store, select, equal]);
  const value = React.useSyncExternalStore(store.subscribe, read);
  React.useEffect(() => { committed.current = { value }; }, [value]);
  return value;
}

function useSession(select, equal) {
  return useSelection(sessionState, ({ snapshot }) => select(snapshot), equal);
}

function useSessionStatus(select, equal) {
  return useSelection(sessionState, ({ status }) => select(new Map([[sessionId, status]])), equal);
}

function useProjection(key, select, equal) {
  React.useEffect(() => {
    outbox.push({ kind: 'projectionWatch', key });
    return () => outbox.push({ kind: 'projectionUnwatch', key });
  }, [key]);
  return useSelection(projectionState, snapshot => select ? select(snapshot[key]) : snapshot[key], equal);
}

function ViewEntry({ entry, owner }) {
  const props = entry.descriptor.inject?.(sessionId);
  return React.createElement(entry.component, { ...props, sessionId, useProjection, useSession, useSessionStatus, ...owner });
}

function openView(key, owner) {
  const nodes = new Map();
  const handlers = new Map();
  const entryKey = `${owner.pluginId}.${owner.packageId}`;
  let rootId;
  let entry;
  let mounted = true;
  function report(error, abdicated) {
    if (mounted && entry) for (const listener of listeners) listener(businessSlot, entry, error, { abdicated });
  }
  const project = id => {
    const node = nodes.get(id);
    if (!node) return null;
    return { ...node, value: node.value ?? node.localValue, children: node.children.map(project).filter(Boolean) };
  };
  function paint() {
    outbox.push({ kind: 'frame', key, tree: project(rootId), styles: [...styles].map(tag => tag.textContent),
      themeTokens: theme.getTheme().active.tokens });
  }
  const reconciler = createRoot({ applyBatch(batch) {
    const removed = [];
    for (const [kind, id, arg, detail] of JSON.parse(batch)) {
      const node = nodes.get(id);
      switch (kind) {
        case 'createElement': nodes.set(id, { id, children: [] }); break;
        case 'destroyElement': nodes.delete(id); removed.push(id); break;
        case 'appendChild':
        case 'insertBefore': {
          node.children = node.children.filter(child => child !== arg);
          const index = kind === 'insertBefore' ? node.children.indexOf(detail) : -1;
          node.children.splice(index === -1 ? node.children.length : index, 0, arg);
          break;
        }
        case 'setRoot': rootId = id; break;
        case 'setText': node.text = arg; break;
        case 'setStyle': node.style = arg; break;
        case 'setCustomProp':
          if (arg === 'cordisClasses') node.className = detail;
          if (arg === 'defaultValue' && node.localValue === undefined) node.localValue = detail;
          if (['tag', 'disabled', 'readOnly', 'role', 'title', 'label', 'value', 'placeholder', 'eventNames'].includes(arg)) {
            node[arg] = detail;
          }
          break;
      }
    }
    paint();
    return removed;
  } }, { onUncaughtError: error => report(error, true) });
  return {
    owner, paint,
    render() {
      const next = registry.get(businessSlot, entryKey);
      if (next === entry) return;
      entry = next;
      flushSync(() => reconciler.render(entry ? React.createElement(ViewHandlers.Provider, { value: handlers },
        React.createElement(ViewEntry, { key: entry.descriptor.priority, entry, owner })) : null));
    },
    event(id, name, fields = {}) {
      if (!events.includes(name)) return;
      const registered = handlers.get(id);
      const node = nodes.get(id);
      if (!node || !registered) return;
      const { editRevision, ...event } = fields;
      const inputEdit = name === 'onChange' && typeof event.value === 'string'
        && (node.tag === 'input' || node.tag === 'textarea');
      const target = { value: event.value ?? node.value ?? node.localValue };
      try {
        if (node.disabled || inputEdit && node.readOnly) return;
        if (inputEdit && node.value == null) node.localValue = event.value;
        const result = flushSync(() => registered[name]?.({ ...event, target, currentTarget: target,
          preventDefault: noop, stopPropagation: noop }));
        if (result) void Promise.resolve(result).catch(error => report(error, false));
      } finally {
        const current = nodes.get(id);
        if (inputEdit && current && Number.isSafeInteger(editRevision)) {
          current.editRevision = editRevision;
          paint();
        }
      }
    },
    unmount() {
      mounted = false;
      reconciler.unmount();
    },
  };
}

async function receive(message) {
  switch (message.kind) {
    case 'load': {
      if (message.businessDeclaration?.kind === 'keyed' && message.businessDeclaration.scope === 'session') {
        businessDeclaration = message.businessDeclaration;
      }
      sessionId ??= message.half.agentId;
      setSessionStatus(message.sessionStatus ?? { running: false });
      theme ??= openTheme(message.theme);
      if (message.themeSettings) themeSettings.set({ value: message.themeSettings });
      runner ??= openRunner();
      return runner.load(message.half);
    }
    case 'appearance': {
      updateThemeAppearance(message.theme ?? message);
      return { ok: true };
    }
    case 'themeSettings': {
      themeSettings.set({ value: message.section });
      return { ok: true };
    }
    case 'themeSettingsReply': {
      const done = themeWrites.get(message.request);
      themeWrites.delete(message.request);
      done?.(message.ok === true);
      return { ok: true };
    }
    case 'sessionStatus': {
      setSessionStatus(message.status);
      return { ok: true };
    }
    case 'projectionPart': {
      projectionParts.push(message.text);
      if (message.last) {
        const { value } = JSON.parse(projectionParts.join(''));
        projectionParts.length = 0;
        const next = Object.assign(Object.create(null), projectionState.getSnapshot());
        if (value === undefined) delete next[message.key];
        else next[message.key] = value;
        projectionState.set(next);
      }
      return { ok: true };
    }
    case 'render': {
      const owner = message.owner;
      if (!runner?.getSnapshot().some(pkg => pkg.pluginId === owner.pluginId
        && pkg.packageId === owner.packageId && pkg.pluginRunId === owner.pluginRunId)) {
        return { ok: false, message: 'The selected Cordis package is not loaded' };
      }
      views.get(message.key)?.unmount();
      const view = openView(message.key, owner);
      views.set(message.key, view);
      view.render();
      return { ok: true };
    }
    case 'event': {
      views.get(message.key)?.event(message.node, message.event, message.fields);
      return { ok: true };
    }
    case 'closeView': {
      views.get(message.key)?.unmount();
      views.delete(message.key);
      return { ok: true };
    }
    case 'retract': {
      for (const [key, view] of views) {
        if (view.owner.pluginId === message.pluginId && view.owner.pluginRunId === message.pluginRunId) {
          view.unmount();
          views.delete(key);
        }
      }
      runner?.retract(message.pluginId, message.pluginRunId);
      return { ok: true };
    }
    case 'dispose': {
      for (const view of views.values()) view.unmount();
      views.clear();
      for (const pending of requests.values()) pending.reject(new Error('Cordis Client unloaded'));
      requests.clear();
      for (const done of themeWrites.values()) done(false);
      themeWrites.clear();
      await runner?.dispose();
      await themeContext?.dispose();
      return { ok: true };
    }
    case 'reply': {
      const pending = requests.get(message.request);
      requests.delete(message.request);
      if (message.ok) pending?.resolve(message.result);
      else pending?.reject(new Error(message.error));
      return { ok: true };
    }
  }
  return { ok: false, message: 'Unsupported Cordis Client message' };
}

globalThis.dshrCordisReceive = encoded => {
  const message = JSON.parse(encoded);
  receive(message).then(result => {
    if (message.id !== undefined) outbox.push({ kind: 'result', id: message.id, result });
  }, error => {
    outbox.push({ kind: 'result', id: message.id, result: { ok: false, message: error?.message ?? String(error) } });
  });
};
globalThis.dshrCordisDrain = () => JSON.stringify(outbox.splice(0));
