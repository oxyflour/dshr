// Match the locked workspace-path utilities used by the original chat client.
function previewAddress(sessionId, workspace, current, path) {
  const absolute = value => /^(?:\/|[a-z]:[/\\]|\\\\)/i.test(value);
  if (typeof current === 'string' && current && !absolute(path)) {
    const separator = /^[a-z]:[/\\]|^\\\\/i.test(current) && current.includes('\\') ? '\\' : '/';
    path = `${current.replace(/[/\\]+$/, '')}${separator}${path.replace(/^(?:\.?[/\\])+/, '')}`;
  }
  path = path.replace(/\\/g, '/');
  const root = workspace.replace(/\\/g, '/').replace(/\/+$/, '');
  if (root && path === root) path = '';
  else if (root && path.startsWith(`${root}/`)) path = path.slice(root.length + 1);
  const segment = value => encodeURIComponent(value).replace(/%3A/gi, ':');
  const encoded = path.replace(/^(?:\.\/)+/, '').split('/').map(segment).join('/');
  return `dsh-resource://file/session/${segment(sessionId)}/${encoded}`;
}
