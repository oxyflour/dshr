import { createApprovalClient } from './react-approval.mjs';
import { createReactHost } from './react-host.mjs';
import { createInputClient } from './react-input.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { createComposerClient } from './react-composer.mjs';
import { createToolCardClient } from './react-tool-cards.mjs';
import { createWorkspaceClient } from './react-workspace.mjs';
import { createTrajectoryClient } from './react-trajectory.mjs';
import { createCordisCompartment } from './react-cordis-compartment.mjs';

const clients = { approval: createApprovalClient, questions: createQuestionClient,
  composer: createComposerClient, tools: createToolCardClient, workspace: createWorkspaceClient,
  trajectory: createTrajectoryClient };

// Each handle owns a React root and its replies. Serial numbers are local to a
// handle, so two windows may both send serial 1 without sharing a dispatcher.
export function createClientRuntime(archive, connectInput) {
  const active = new Set();
  let stopped = false;

  function open(mode, output) {
    if (stopped) throw new Error('React runtime closed');
    let closed = false;
    const send = message => {
      if (!closed && !stopped) output(message);
    };
    let client;
    if (mode === 'cordis') {
      client = createCordisCompartment(archive, send);
    } else {
      if (mode !== 'input' && !Object.hasOwn(clients, mode)) throw new Error('Unknown React Client: ' + mode);
      const host = createReactHost(archive, send);
      const instance = mode === 'input' ? createInputClient(host, connectInput) : clients[mode](host, archive);
      client = { ...instance, close: host.close, error: host.error };
    }

    function close() {
      if (closed) return;
      closed = true;
      active.delete(close);
      const retiring = client;
      client = undefined;
      retiring.close();
    }
    function error(cause) {
      if (closed) return;
      if (client.error) client.error(cause);
      else send({ kind: 'error', text: cause.message });
    }
    active.add(close);
    return {
      receive(message) {
        if (closed || stopped) return;
        try { client.receive(message); }
        catch (cause) { error(cause); }
      },
      error, close,
    };
  }

  function close() {
    stopped = true;
    const errors = [];
    for (const release of active) {
      try { release(); }
      catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'React teardown failed');
  }

  return { open, close };
}
