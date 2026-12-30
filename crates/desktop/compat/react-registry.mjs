import directory from './client-registry-0.4.json' with { type: 'json' };

const ui = '@deepseek-ai/dsh-client-ui-';
const byName = new Map(directory.map(row => [row.name, row]));
export const clientKey = name => name.startsWith(ui) ? name.slice(ui.length) : name;
export const registration = key => byName.get(key.startsWith('@') ? key : ui + key);

// Only the directory carries identities and hashes. Profiles supply membership.
export function contributors(accept, rows = directory) {
  return Object.fromEntries(rows.filter(row => row.slots.some(accept))
    .map(row => [clientKey(row.name), row]));
}

// The workspace owns its native services. An override can remove an
// existing surface, never introduce a new command or a privileged route.
export function workspaceClients(snapshot) {
  if (!snapshot.disabledClients?.length) return snapshot;
  const disabled = new Set(snapshot.disabledClients);
  const off = key => disabled.has(registration(key)?.name);
  const next = { ...snapshot };
  if (off('settings-general') || off('settings')) next.sidebarSettings = null;
  if (off('sidebar-right')) next.sidebarCorner = null;
  if (off('jobs')) next.jobSession = null;
  if (off('subagent')) next.subagentCatalog = null;
  if (off('plugin-manager')) next.manager = null;
  if (off('schedule')) next.schedule = null;
  if (off('shortcuts')) next.hideShortcuts = true;
  if (next.sidebarNavigation) next.sidebarNavigation = { ...next.sidebarNavigation,
    hidden: [off('plugin-manager') && 'plugins', off('schedule') && 'schedules'].filter(Boolean),
    plugins: !off('plugin-manager') && next.sidebarNavigation.plugins,
    schedules: !off('schedule') && next.sidebarNavigation.schedules };
  return next;
}

export function inputClients(allowed, rows = directory) {
  const active = allowed && new Set(allowed);
  return rows.filter(row => (!active || active.has(row.name)) &&
    (row.name === '@deepseek-ai/dsh-client-input-trigger' ||
      row.name === '@deepseek-ai/dsh-client-commands' ||
      row.services.includes('inputTriggers') ||
      row.slots.some(slot => /^conversation\.(input\.(overlay|model(\.options|\.pane)?|permission)|hero\.agentPreset)$/.test(slot))));
}
