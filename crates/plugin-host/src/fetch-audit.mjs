import { AsyncLocalStorage as FetchStorage } from 'node:async_hooks';

// A single dispatcher avoids stacking per-owner wrappers on global fetch.
// Nested operations use the innermost audit and restore the caller on return.
const fetchAudit = new FetchStorage();
const upstreamFetch = globalThis.fetch;
globalThis.fetch = function(resource, init) {
  const audit = fetchAudit.getStore();
  if (!audit) return upstreamFetch(resource, init);
  return audit(resource, init).then(() => upstreamFetch(resource, init));
};

export function withFetchAudit(audit, operation) {
  return fetchAudit.run(audit, operation);
}
