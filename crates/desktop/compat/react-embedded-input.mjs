import { createInputClient } from './react-input.mjs';
import { inputClients } from './react-registry.mjs';

export function embeddedInput(host) {
  let current;
  let sequence = 0;
  const pending = new Map();
  const client = createInputClient(host, async ({ signal }) => {
    const view = current;
    const enabled = globalThis.dshrClients03
      ? new Set(inputClients().filter(row => !view.disabledClients?.includes(row.name)).map(row => row.name))
      : new Set(['input-trigger', 'commands', 'skill', 'reference',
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
      const core = ['commands/execute', 'session/selectModel', 'agentTeams/setEnabled',
        'agentPresets/select'].includes(method);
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
          if (!core && sent) dshrEmit(JSON.stringify({ kind: 'cancelService', serial: view.serial, id }));
          reject(scope.reason);
        };
        scope.addEventListener('abort', abort, { once: true });
        let sent = false;
        const send = () => {
          if (sent || (catalog && !view.commandsRequested)) return;
          sent = true;
          dshrEmit(JSON.stringify({ kind: core ? 'control' : 'service', serial: view.serial, id, method, args }));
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
    if (message.kind === 'reply' && current?.serial === message.serial) {
      return pending.get(message.id)?.finish(message.result);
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
