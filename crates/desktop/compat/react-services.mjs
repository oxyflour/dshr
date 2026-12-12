// Both Desktop Clients and the isolated Cordis runtime declare either a
// list of required names or a map with optional (false) dependencies.
export function injectionSpec(names = []) {
  return Array.isArray(names) ? Object.fromEntries(names.map(name => [name, true])) : names;
}

export function injectServices(ctx, names, ready) {
  const requested = injectionSpec(names);
  for (const [name, required] of Object.entries(requested)) {
    if (required !== false && ctx.get(name) === undefined) return;
  }
  return ready(ctx);
}
