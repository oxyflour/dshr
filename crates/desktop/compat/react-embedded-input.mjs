import { createInputClient } from './react-input.mjs';

// Profile switches come from Rust. Mount before compatibility services are
// connected, then refresh the stock catalogs without replacing the React root.
export function embeddedInput(host) {
  let current;
  let sequence = 0;
  const pending = new Map();
  const client = createInputClient(host, async ({ signal }) => {
    const view = current;
    const enabled = new Set(['input-trigger', 'commands', 'skill', 'reference',
      'model-selection', 'permission-presets', 'agent-preset', 'agent-team']
      .filter(key => key !== 'agent-team' || view.teamClient !== false)
      .map(key => '@deepseek-ai/dsh-client-ui-' + key));
    return { enabled, async call(method, args, cancellation) {
      const scope = cancellation ? AbortSignal.any([signal, cancellation]) : signal;
      scope.throwIfAborted();
      if (method === 'permissionPresets/catalog') return { ok: true, value: {
        options: [{ value: 'read-only', name: 'Read Only' }, { value: 'workspace-write', name: 'Workspace Write' }],
        defaultOptions: [],
      } };
      if (method === 'session/modelCatalog' && !view.connected) {
        return { ok: true, value: view.catalog };
      }
      const id = ++sequence;
      return new Promise((resolve, reject) => {
        const finish = result => {
          pending.delete(id);
          scope.removeEventListener('abort', abort);
          if (method === 'session/modelCatalog' && !result?.ok) resolve({ ok: true, value: view.catalog });
          else resolve(result);
        };
        const abort = () => {
          pending.delete(id);
          if (view.connected) dshrEmit(JSON.stringify({ kind: 'cancelService', serial: view.serial, id }));
          reject(scope.reason);
        };
        scope.addEventListener('abort', abort, { once: true });
        const send = () => {
          if (view.connected) dshrEmit(JSON.stringify({ kind: 'service', serial: view.serial, id, method, args }));
          else if (view.failed) finish({ ok: false, error: { message: '当前会话服务不可用。' } });
        };
        pending.set(id, { finish, send });
        send();
      });
    } };
  });
  return { receive(message) {
    if (message.kind === 'show') current = message;
    if (message.kind === 'hide') current = undefined;
    if (message.kind === 'connection' || message.kind === 'reply') {
      if (!current || message.serial !== current.serial) return;
      if (message.kind === 'reply') return pending.get(message.id)?.finish(message.result);
      if (current.connected || current.failed) return;
      current.connected = message.connected;
      current.failed = !message.connected;
      for (const request of pending.values()) request.send();
      if (message.connected) client.receive({ kind: 'modelsConnected', serial: message.serial });
      return;
    }
    client.receive(message);
  } };
}
