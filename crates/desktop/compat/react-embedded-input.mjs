import { createInputClient } from './react-input.mjs';

// Profile switches come from Rust. Mount before compatibility services are
// connected, then refresh the stock catalogs without replacing the React root.
export function embeddedInput(host) {
  let current;
  let sequence = 0;
  const pending = new Map();
  const connect = view => {
    if (view.connected || view.failed || view.connecting) return;
    view.connecting = true;
    dshrEmit(JSON.stringify({ kind: 'connect', serial: view.serial }));
  };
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
      if (method === 'agentPresets/list') return { ok: true, value: { presets: view.presets ?? [] } };
      if (method === 'session/modelCatalog') {
        return { ok: true, value: view.catalog };
      }
      const core = (method === 'commands/execute' && /^\/permission(?:\s|$)/.test(args.line))
        || (method === 'commands/execute' && !view.remoteCatalog && args.submittedAttachments?.length === 0
          && /^\/(goal|plan|compact|feedback)(?=$|[\t\n\r ])/u.test(args.line))
        || ['session/selectModel', 'agentTeams/setEnabled', 'agentPresets/select'].includes(method);
      const reference = method === 'fileReferences/list' || method === 'sessionReferenceResolver/candidates';
      const catalog = method === 'skills/list' || method === 'commands/list';
      const id = ++sequence;
      return new Promise((resolve, reject) => {
        const finish = result => {
          pending.delete(id);
          scope.removeEventListener('abort', abort);
          if (method === 'session/selectModel' && result?.ok && result.value.defaultSaved) view.catalog.default = result.value.selected;
          resolve(result);
        };
        const abort = () => {
          pending.delete(id);
          if (!core && (view.connected || reference || catalog)) dshrEmit(JSON.stringify({ kind: 'cancelService', serial: view.serial, id }));
          reject(scope.reason);
        };
        scope.addEventListener('abort', abort, { once: true });
        let sent = false;
        const send = () => {
          if (core || reference || sent || !view.commandsRequested) return;
          if (view.connected || (catalog && !view.remoteCatalog)) {
            sent = true;
            dshrEmit(JSON.stringify({ kind: 'service', serial: view.serial, id, method, args }));
          } else if (view.failed) finish({ ok: false, error: { message: '当前会话服务不可用。' } });
          else connect(view);
        };
        pending.set(id, { finish, send, retry() { view.remoteCatalog = true; sent = false; send(); } });
        if (reference) {
          dshrEmit(JSON.stringify({ kind: 'service', serial: view.serial, id, method, args }));
        } else if (core) {
          dshrEmit(JSON.stringify({ kind: 'control', serial: view.serial, id, method, args }));
        } else {
          // The command plugin prefetches when mounted. Resolve that request
          // when a slash source is actually used, including keyboard invocation.
          send();
        }
      });
    } };
  });
  return { receive(message) {
    if (message.kind === 'show') current = message;
    if (message.kind === 'hide') current = undefined;
    if (message.kind === 'catalog' && current?.serial === message.serial) {
      current.catalog = message.catalog;
      client.receive({ kind: 'modelsConnected', serial: message.serial });
      return;
    }
    if (message.kind === 'catalogFallback' && current?.serial === message.serial) {
      return pending.get(message.id)?.retry();
    }
    if (message.kind === 'connection' || message.kind === 'reply') {
      if (!current || message.serial !== current.serial) return;
      if (message.kind === 'reply') return pending.get(message.id)?.finish(message.result);
      if (current.connected || current.failed) return;
      current.connected = message.connected;
      current.failed = !message.connected;
      for (const request of pending.values()) request.send();
      return;
    }
    if (current && message.serial === current.serial && (message.kind === 'toggleCommands'
        || (message.kind === 'track' && !message.frozen && /(?:^|\s)\//.test(message.draft)))) {
      current.commandsRequested = true;
      for (const request of pending.values()) request.send();
    }
    if (message.kind === 'seat' && current?.serial === message.serial && message.event === 'click'
        && !current.queriedProviders && current.models && message.modelTrigger) {
      current.queriedProviders = true;
      dshrEmit(JSON.stringify({ kind: 'providers', serial: current.serial }));
    }
    client.receive(message);
  } };
}
