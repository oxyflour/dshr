let batchDepth = 0;
const queuedListeners = new Set();

export function batchUpdates(fn) {
  batchDepth++;
  try {
    return fn();
  } finally {
    if (--batchDepth === 0 && queuedListeners.size) {
      const pending = [...queuedListeners];
      queuedListeners.clear();
      for (const listener of pending) listener();
    }
  }
}

export function createSnapshotStore(initial) {
  let snapshot = initial;
  const listeners = new Set();
  return {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        queuedListeners.delete(listener);
      };
    },
    set(next) {
      if (Object.is(snapshot, next)) return;
      snapshot = next;
      if (batchDepth > 0) {
        for (const listener of listeners) queuedListeners.add(listener);
        return;
      }
      for (const listener of [...listeners]) listener();
    },
    update(edit) {
      const next = { ...snapshot };
      edit(next);
      this.set(next);
    },
  };
}
