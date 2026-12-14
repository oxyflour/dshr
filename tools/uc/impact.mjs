import { isDeepStrictEqual } from 'node:util';

// Patterns identify direct owners. Consumers inherit impact, never a pass result.
export const domains = {
  persistence: [/session-(persistence|format)|runtime:(session|origins)/i,
    'crates/session-log', 'tools/m0.4/session-log-interop.mjs', []],
  session: [/session|subagent|agent-preset|\/agent\//i,
    'crates/agent-core', 'tools/m0.5/agent-registry-baseline.mjs', ['persistence']],
  tools: [/tool-|\/(fs|shell|ptc-runtime|mcp|workflow)\/|toolRegistry/i,
    'crates/plugin-host/src/executor.mjs', 'tools/m0.3/plugin-host-interop.mjs', []],
  authorization: [/sandbox|authorization|permission|approval|credentials|authenticat/i,
    'crates/agent-core', 'tools/m1.4/verify-desktop-approval.py', []],
  profile: [/cordis|bundle|profile|runtime:node|apps\/cli|plugin-manager/i,
    'crates/plugin-host/src/profile.rs', 'tools/m0.5/profile-interop.mjs', []],
  model: [/\/llm\/|deepseek-auth|model-|pi-ai/i,
    'crates/plugin-host/src/model.rs', 'tools/m1.4/verify-desktop-model.py', []],
  remote: [/remote|desktopFiles|workspace-files|runtime:host|apps\/desktop/i,
    'crates/desktop/src/react_file_menu.rs', 'tools/m1.4/verify-desktop-menus.py', ['session']],
  client: [/\/client\/|\/web\/|ui-|react|slot/i,
    'crates/desktop/src/react_client.rs', 'tools/m1.4/verify-embedded-sidebar.mjs', ['remote', 'profile']],
  runtime: [/runtime:|\/host\/|\/subprocess\//i,
    'crates/desktop', 'tools/m1.4/verify-desktop-process.py', ['authorization', 'tools', 'client', 'model']],
};

export function impact(subject) {
  const direct = Object.keys(domains).filter(k => domains[k][0].test(subject));
  const affected = new Set(direct);
  for (const changed of affected)
    for (const [name, [, , , deps]] of Object.entries(domains))
      if (deps.includes(changed)) affected.add(name);
  return { direct, affected: [...affected] };
}

// Retain both sides of a rename/removal. Use a set to terminate cycles.
export function consumers(...snapshots) {
  const reverse = new Map();
  for (const { packages } of snapshots) for (const pkg of Object.values(packages)) {
    for (const name of Object.keys({ ...pkg.dependencies, ...pkg.optionalDependencies, ...pkg.peerDependencies })) {
      if (!reverse.has(name)) reverse.set(name, new Set());
      reverse.get(name).add(pkg.name);
    }
  }
  return name => {
    const seen = new Set([name]);
    for (const current of seen) for (const next of reverse.get(current) ?? []) seen.add(next);
    seen.delete(name);
    return [...seen].sort();
  };
}

export function changes(a, b) {
  const rows = [];
  function compare(kind, before, after) {
    for (const key of [...new Set([...Object.keys(before), ...Object.keys(after)])].sort()) {
      const old = before[key], value = after[key];
      if (isDeepStrictEqual(old, value)) continue;
      const op = old === undefined ? 'add' : value === undefined ? 'remove' :
        old?.name !== value?.name ? 'replace' : 'change';
      const subject = kind + ':' + key;
      const { direct, affected } = impact(subject + ' ' + (old?.name ?? '') + ' ' + (value?.name ?? ''));
      const risk = !direct.length ? 'Unknown' :
        kind === 'runtime' || direct.some(d => ['persistence', 'authorization', 'runtime'].includes(d)) ||
        /tool-(registry|executor)|:session$/.test(subject) ? 'P0' :
        op === 'add' ? 'P2' : 'P1';
      rows.push({ subject, op, risk, direct, affected, old, value });
    }
  }
  for (const kind of ['runtime', 'packages', 'files', 'guides']) compare(kind, a[kind], b[kind]);
  for (const path of new Set([...Object.keys(a.api), ...Object.keys(b.api)]))
    compare('api:' + path, a.api[path] ?? {}, b.api[path] ?? {});
  for (const profile of Object.keys(a.profiles)) {
    const x = a.profiles[profile], y = b.profiles[profile];
    compare(profile, x, y);
    compare('order', { [profile]: Object.keys(x) }, { [profile]: Object.keys(y) });
  }
  const downstream = consumers(a, b);
  for (const row of rows.filter(r => r.subject.startsWith('packages:'))) {
    row.consumers = [...new Set([row.old?.name, row.value?.name].filter(Boolean).flatMap(downstream))].sort();
  }
  return rows;
}

export function matrix(rows) {
  return Object.entries(domains).map(([name, [, implementation, test]]) => ({
    name, implementation, test, direct: rows.filter(r => r.direct.includes(name)).length,
    affected: rows.filter(r => r.affected.includes(name)).length,
  }));
}
