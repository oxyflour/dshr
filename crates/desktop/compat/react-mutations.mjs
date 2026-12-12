// Deliver batched changes only to observers in the mounted view.
export function createMutationObservers(current, ancestry) {
  const observers = new Set();
  class MutationObserver {
    constructor(callback) {
      this.callback = callback;
      this.targets = new Map();
      this.pending = [];
    }
    observe(element, options) {
      this.targets.set(element, options);
      observers.add(this);
    }
    disconnect() {
      this.targets.clear();
      this.pending.length = 0;
      observers.delete(this);
    }
    takeRecords() { return this.pending.splice(0); }
  }

  function mutation(view, id, type, attributeName) {
    if (!observers.size) return;
    let path;
    for (const observer of observers) {
      for (const [element, options] of observer.targets) {
        if (element.view !== view || !options[type]) continue;
        if (attributeName && options.attributeFilter && !options.attributeFilter.includes(attributeName)) continue;
        if (element.id !== id && !(options.subtree && (path ??= ancestry(view, id)).includes(element.id))) continue;
        observer.pending.push({ type, target: view.elements.get(id) ?? element, attributeName });
        if (observer.pending.length === 1) queueMicrotask(() => {
          const records = observer.takeRecords();
          if (records.length && current() === view) observer.callback(records, observer);
        });
        break;
      }
    }
  }
  return { MutationObserver, mutation, resetObservers() {
    for (const observer of observers) observer.disconnect();
  } };
}
