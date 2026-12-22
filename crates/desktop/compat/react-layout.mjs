import * as React from 'react';
import { createClientContext, Service } from './react-client-context.mjs';
import { createSlots, createSnapshotStore } from './react-host.mjs';

export const responsiveClientDigest = '0390afae053ee227f599026eb8ba4c5c70d724a569bfa5fcf2f9460e74d35208';
export const layoutClientDigest = '900783adc3ae52722e185dc9cdf9bbbc5fca4607091e995f4870f467db28ae8c';

function createMemoryStorage() {
  const data = new Map();
  return {
    getItem: key => (data.has(key) ? data.get(key) : null),
    setItem: (key, value) => { data.set(String(key), String(value)); },
    removeItem: key => { data.delete(String(key)); },
  };
}

function createStyleBag() {
  const values = new Map();
  return {
    colorScheme: '',
    setProperty(name, value) { values.set(name, String(value)); },
    removeProperty(name) { values.delete(name); },
    getPropertyValue(name) { return values.get(name) ?? ''; },
  };
}

function createLayoutDocument(base) {
  const attrs = new Map([['data-platform', base.documentElement?.dataset?.platform ?? 'win32']]);
  const bodyAttrs = new Map();
  const rootStyle = createStyleBag();
  const bodyStyle = createStyleBag();
  const doc = Object.create(base);
  doc.documentElement = {
    ...base.documentElement,
    style: rootStyle,
    setAttribute: (k, v) => attrs.set(k, String(v)),
    removeAttribute: k => attrs.delete(k),
    hasAttribute: k => attrs.has(k),
    getAttribute: k => attrs.get(k) ?? null,
  };
  doc.body = {
    style: bodyStyle,
    setAttribute: (k, v) => bodyAttrs.set(k, String(v)),
    removeAttribute: k => bodyAttrs.delete(k),
    hasAttribute: k => bodyAttrs.has(k),
    getAttribute: k => bodyAttrs.get(k) ?? null,
  };
  doc.head = {
    appendChild: node => base.head?.appendChild?.(node),
    append: () => {},
  };
  doc.createElement = tag => {
    if (tag === 'meta') return { name: '', content: '', isConnected: false };
    return base.createElement(tag);
  };
  return doc;
}

class NoopMutationObserver {
  observe() {}
  disconnect() {}
}

export function registerLayout(host, locale, shortcutsCatalog) {
  const slots = createSlots([
    'root',
    'sidebar',
    'main',
    'rightbar',
    'shell.bottom',
    'shell.overlay',
    'shell.leading',
  ]);
  slots.provideRoot = () => () => {};
  const themeState = createSnapshotStore({
    preference: 'system',
    active: { colorScheme: 'light', tokens: {} },
    fontSizes: { text: 14, code: 13, terminal: 13 },
    fontFamilies: { text: '', code: '', terminal: '' },
  });
  const theme = {
    getTheme: () => themeState.getSnapshot(),
    subscribe: listener => themeState.subscribe(listener),
  };
  const shortcuts = {
    catalog: shortcutsCatalog ?? createSnapshotStore([]),
    register: () => () => {},
  };
  const storage = createMemoryStorage();
  const doc = createLayoutDocument(host.document);
  const ctx = createClientContext({
    slots,
    theme,
    locale: { ...locale, ...createSnapshotStore({ active: 'zh', revision: 0 }) },
    shortcuts,
  });
  ctx.reflect = { provide: ctx.provide };
  ctx.slots.provideRoot = () => () => {};

  const packages = host.load({
    responsive: responsiveClientDigest,
    layout: layoutClientDigest,
  }, {
    services: {
      '@deepseek-ai/cordis': { Service },
    },
    globals: {
      document: doc,
      localStorage: storage,
      matchMedia: host.window.matchMedia,
      MutationObserver: NoopMutationObserver,
      getComputedStyle: () => ({ backgroundColor: '' }),
    },
    windowGlobals: {
      localStorage: storage,
    },
  });

  ctx.plugin(packages.get('responsive'));
  ctx.plugin(packages.get('layout'));

  const mediaQuerySources = new Map();
  function getMediaQuerySource(query) {
    let source = mediaQuerySources.get(query);
    if (!source) {
      const mql = host.window.matchMedia(query);
      source = {
        getSnapshot: () => mql.matches,
        subscribe: listener => {
          mql.addEventListener('change', listener);
          return () => mql.removeEventListener('change', listener);
        },
      };
      mediaQuerySources.set(query, source);
    }
    return source;
  }

  function useMediaQuery(query) {
    const source = React.useMemo(() => getMediaQuerySource(query), [query]);
    return React.useSyncExternalStore(source.subscribe, source.getSnapshot);
  }

  const rootEntry = slots.get('root');
  return {
    slots,
    uiResponsive: ctx.uiResponsive,
    layout: ctx.layout,
    rootEntry,
    useMediaQuery,
    setTheme(snapshot) {
      themeState.set(snapshot);
      ctx.emit('theme/change', snapshot);
    },
    dispose: () => ctx.dispose(),
  };
}
