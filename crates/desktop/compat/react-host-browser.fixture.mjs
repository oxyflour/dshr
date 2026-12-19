import { createApprovalClient } from './react-approval.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { registerWorkDocks } from './react-work-docks.mjs';
import { createSlots } from './react-slots.mjs';

// Only the transport is substituted. JSX, CSS and event dispatch belong to ReactDOM.
globalThis.stockBindings = (clients, emit) => {
  const jsx = globalThis.modules['react/jsx-runtime'].jsx;
  let current;
  let content;
  let nextRequest = 0;
  const host = {
    jsx, primitives: globalThis.modules['@deepseek-ai/dsh-client-ui-primitives'],
    load(packages, { services } = {}) {
      const store = '@deepseek-ai/dsh-client-store';
      services = { [store]: { ...globalThis.modules[store], defineStore: definition => definition }, ...services };
      return new Map(Object.keys(packages).map(name => [name, globalThis.factories.get(name)(key =>
        services[key] ?? globalThis.modules[key])]));
    },
    get current() { return current; },
    open(message, fields) {
      current = { ...message, ...fields, disposers: [], abort: new AbortController() };
      return current;
    },
    mount(view, component) { content = component; },
    emit(view, kind, fields) { if (view === current) emit({ kind, ...fields }); },
    invoke(view, service, method, params = {}) { if (view === current) emit({ kind: 'invoke', service, method, params }); },
    invokeRequest(view, service, method, params = {}) {
      if (view === current) emit({ kind: 'invoke', request: ++nextRequest, service, method, params });
      return new Promise(() => {});
    },
  };
  const approval = createApprovalClient(host);
  const questions = createQuestionClient(host);
  const docks = registerWorkDocks(host, createSlots(), undefined);
  return (surface, message) => {
    if (current) {
      const previous = current;
      current = undefined;
      previous.abort.abort();
      for (const dispose of previous.disposers.reverse()) dispose();
    }
    if (surface === 'approval' || surface === 'questions') {
      (surface === 'approval' ? approval : questions).receive(message);
      return content;
    }
    if (surface === 'todos') return jsx(docks.Todo, { rows: message.snapshot.todos });
    if (surface === 'queue') {
      const view = host.open(message);
      return jsx(docks.Queue, { view, snapshot: message.snapshot.queue });
    }
  };
};
