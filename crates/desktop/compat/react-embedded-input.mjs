import { createInputClient } from './react-input.mjs';
import { inputClients } from './react-registry.mjs';

export function embeddedInput(host, emit = message => dshrEmit(JSON.stringify(message))) {
  let current;
  let sequence = 0;
  const pending = new Map();
  const client = createInputClient(host, async ({ signal }) => {
    const view = current;
    const hostView = host.current;
    const enabled = new Set(inputClients()
      .filter(row => !view.disabledClients?.includes(row.name))
      .map(row => row.name));
    return { enabled, async call(method, args, cancellation) {
      const scope = cancellation ? AbortSignal.any([signal, cancellation]) : signal;
      scope.throwIfAborted();
      if (method === 'permissionPresets/catalog') return { ok: true, value: {
        options: [
          { value: 'read-only', name: 'Read Only' },
          { value: 'workspace-write', name: 'Workspace Write' },
          { value: 'danger-full-access', name: 'Full access' },
        ],
        defaultOptions: [],
      } };
      if (method === 'agentPresets/list') return { ok: true, value: { presets: view.presets ?? [] } };
      if (method === 'session/modelCatalog') {
        return { ok: true, value: view.catalog };
      }
      const core = ['commands/execute', 'session/selectModel', 'agentTeams/setEnabled',
        'agentPresets/select'].includes(method);
      if (core) {
        const result = await host.invokeRequest(hostView, 'input', 'control', { method, args }, { signal: scope });
        scope.throwIfAborted();
        if (method === 'session/selectModel' && result?.ok && result.value.defaultSaved) view.catalog.default = result.value.selected;
        return result;
      }
      const catalog = method === 'skills/list' || method === 'commands/list';
      const id = ++sequence;
      return new Promise((resolve, reject) => {
        const finish = result => {
          pending.delete(id);
          scope.removeEventListener('abort', abort);
          resolve(result);
        };
        const abort = () => {
          pending.delete(id);
          if (sent) emit({ kind: 'cancelService', serial: view.serial, id });
          reject(scope.reason);
        };
        scope.addEventListener('abort', abort, { once: true });
        let sent = false;
        const send = () => {
          if (sent || (catalog && !view.commandsRequested)) return;
          sent = true;
          emit({ kind: 'service', serial: view.serial, id, method, args });
        };
        pending.set(id, { finish, send });
        send();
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
    if (message.kind === 'reply' && current?.serial === message.serial && message.id !== undefined) {
      return pending.get(message.id)?.finish(message.result);
    }
    if (current && message.serial === current.serial && (message.kind === 'toggleCommands'
        || (message.kind === 'track' && !message.frozen && /(?:^|\s)\//.test(message.draft)))) {
      current.commandsRequested = true;
      for (const request of pending.values()) request.send();
    }
    if (message.kind === 'catalogChanged' && current?.serial === message.serial) {
      current.queriedProviders = false;
    }
    if (message.kind === 'seat' && current?.serial === message.serial
        && (message.event === 'click' || message.event === 'key')
        && !current.queriedProviders && current.models && message.modelTrigger) {
      current.queriedProviders = true;
      host.invoke(host.current, 'input', 'providers');
    }
    client.receive(message);
  } };
}
