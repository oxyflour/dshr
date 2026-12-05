(function ({ origin, sessionId, entries }) {
  if (window.top !== window || location.origin !== origin) return;

  const name = 'dsh.user-questions.drafts.v1';
  const scopedName = `${name}.${sessionId}`;
  const prefix = `question:${sessionId}:`;
  const isDraft = key => key === name || key === scopedName;
  const { getItem, setItem, removeItem } = Storage.prototype;
  const send = (key, value) => {
    if (value !== null) {
      const progress = value?.progressByRequest;
      if (progress === null || typeof progress !== 'object' || Array.isArray(progress)) return;
      value = { progressByRequest: Object.fromEntries(Object.entries(progress)
        .filter(([request]) => request.startsWith(prefix) && request.length > prefix.length)) };
    }
    if (value === null) delete entries[key];
    else entries[key] = value;
    try {
      window.ipc.postMessage(JSON.stringify({ kind: 'question-draft', key, value }));
    } catch {
      // The original localStorage remains usable while this window is alive.
    }
  };

  // The original store hydrates synchronously when its Session slot is first rendered.
  Storage.prototype.getItem = function (key) {
    const current = getItem.call(this, key);
    return current === null && isDraft(key) && this === window.localStorage && Object.hasOwn(entries, key)
      ? JSON.stringify(entries[key]) : current;
  };
  Storage.prototype.setItem = function (key, value) {
    setItem.call(this, key, value);
    if (!isDraft(key) || this !== window.localStorage || typeof value !== 'string') return;
    try { send(key, JSON.parse(value)); } catch { /* invalid store data */ }
  };
  Storage.prototype.removeItem = function (key) {
    removeItem.call(this, key);
    if (isDraft(key) && this === window.localStorage) send(key, null);
  };
})
