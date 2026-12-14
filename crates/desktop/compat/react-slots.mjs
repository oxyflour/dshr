// The registry stays inside its own realm. Only the scoped facade is passed
// to a Client, so the owner of a registration also owns its cleanup.
export function createSlots(allowed) {
  const entries = [];
  const factories = [];
  const listeners = new Set();
  const versions = new Map();
  const list = name => entries.filter(entry => entry.descriptor.name === name);
  const get = (name, id) => entries.findLast(({ descriptor }) => descriptor.name === name
    && (id === undefined || descriptor.id === id || descriptor.key === id));
  const factory = name => factories.findLast(({ descriptor }) => descriptor.name === name);
  function notify(name) {
    versions.set(name, (versions.get(name) ?? 0) + 1);
    for (const listener of [...listeners]) if (listeners.has(listener) && listener.name === name) listener.run();
  }
  function register(target, descriptor, component) {
    const entry = { descriptor, component, options: descriptor };
    target.push(entry);
    const remove = () => {
      const index = target.indexOf(entry);
      if (index < 0) return;
      target.splice(index, 1);
      notify(descriptor.name);
    };
    try { notify(descriptor.name); }
    catch (error) {
      const index = target.indexOf(entry);
      if (index >= 0) target.splice(index, 1);
      throw error;
    }
    return remove;
  }

  function scope(effect = run => run(), spec) {
    function add(target, descriptor, component) {
      if (spec && !spec(descriptor.name)) throw new Error('Unsupported Cordis Client slot ' + descriptor.name);
      if (spec && target === factories) throw new Error('Cordis Client factory slots are unavailable');
      return effect(() => register(target, descriptor, component));
    }
    return {
      spec, getVersion: name => versions.get(name) ?? 0, entries: list, entriesOfSlot: list, get, factory,
      subscribe(name, run) {
        if (typeof run !== 'function') throw new TypeError('Expected a Slot listener');
        const listener = { name, run };
        return effect(() => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        });
      },
      inject(name, callback) {
        if (spec ? !spec(name) : typeof allowed === 'function' ? !allowed(name) : allowed && !allowed.includes(name)) return () => {};
        return effect(() => {
          const result = callback();
          if (typeof result?.next !== 'function') return result;
          const releases = Array.from(result).filter(item => typeof item === 'function').reverse();
          return () => {
            let pending;
            for (const release of releases) pending = pending ? Promise.resolve(pending).then(release) : release();
            return pending;
          };
        });
      },
      register: (descriptor, component) => add(entries, descriptor, component),
      registerFactory: (descriptor, component) => add(factories, descriptor, component),
    };
  }
  return { ...scope(), entries, scope };
}

export function createSlotRenderer(jsx, slots, { locale, bind, bindFactory, enabled } = {}) {
  function render(entry, props, options, inject) {
    if (!entry) return options?.fallback ?? null;
    const { descriptor, component } = entry;
    const translation = locale && descriptor.locale ? { t: locale.bind(descriptor.locale) } : {};
    return jsx(component, { ...translation, ...props, ...inject?.(entry, props) }, options?.only);
  }
  const renderSlot = (name, props, options) => {
    const key = options?.entryKey ?? options?.only;
    if (enabled && !enabled(name, key)) return options?.fallback ?? null;
    return render(slots.get(name, key), props, options, bind);
  };
  const renderFactorySlot = (name, props, options) =>
    render(slots.factory(name), { ...props, renderSlot }, options, bindFactory);
  return { renderSlot, renderFactorySlot };
}

export const resolveSlotLabel = label => typeof label === 'function' ? label() : label;

// Extract complete regions from the original JSX before GPUI mounts sibling
// seats. Once matched, keep the subtree (including refs and portals) intact.
export function projectRegions(children, match) {
  const result = [];
  function visit(child) {
    if (Array.isArray(child)) return child.forEach(visit);
    if (!child?.props) return;
    if (match(child.props, child.type)) result.push(child);
    else visit(child.props.children);
  }
  visit(children);
  return result;
}
