import * as React from 'react';
import { createSnapshotStore } from './react-snapshot.mjs';
export { createSnapshotStore };

export function bindStore({ init, actions }, onChange = () => {}, clone = structuredClone) {
  const store = createSnapshotStore(init());
  return {
    ...store,
    useStore: select => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot)),
    actions: Object.fromEntries(Object.entries(actions).map(([key, edit]) => [key, (...args) => {
      const next = clone(store.getSnapshot());
      edit(next, ...args);
      store.set(next);
      onChange(next);
    }])),
  };
}

export { createSlots } from './react-slots.mjs';

const commonNumberLabels = {
  'number.thousand': '{value}K',
  'number.million': '{value}M',
};

export function createLocale({ fallback = {}, english = false } = {}) {
  const dictionaries = new Map();
  return {
    register: (name, dictionary) => dictionaries.set(name, dictionary),
    resolveText: value => typeof value === 'string' ? value : value?.zh ?? value?.en,
    bind: name => (key, values = {}) => (dictionaries.get(name)?.zh?.[key]
      ?? (english ? dictionaries.get(name)?.en?.[key] : undefined) ?? fallback[key] ?? commonNumberLabels[key] ?? key)
      .replace(/\{(\w+)\}/g, (match, field) => values[field] ?? match),
  };
}


// Slot descriptors publish named snapshot stores. The original components
// consume the corresponding use<Name>(selector) props.
export function bindClientHooks(stores) {
  const hooks = {};
  for (const [name, store] of Object.entries(stores ?? {})) {
    if (!name || typeof store?.subscribe !== 'function' || typeof store.getSnapshot !== 'function') continue;
    const subscribe = store.subscribe.bind(store);
    const snapshot = store.getSnapshot.bind(store);
    hooks['use' + name[0].toUpperCase() + name.slice(1)] = (select = value => value) =>
      select(React.useSyncExternalStore(subscribe, snapshot));
  }
  return hooks;
}
