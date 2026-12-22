import { createReactHost } from './react-host.mjs';
import { embeddedInput } from './react-embedded-input.mjs';
import { createApprovalClient } from './react-approval.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { createComposerClient } from './react-composer.mjs';
import { createToolCardClient } from './react-tool-cards.mjs';
import { createWorkspaceClient } from './react-workspace.mjs';
import { createTrajectoryClient } from './react-trajectory.mjs';
import { createCordisCompartment } from './react-libnode-cordis.mjs';
import { lockedArchive } from './react-libnode-assets.mjs';

const factories = {
  tools: createToolCardClient,
  workspace: createWorkspaceClient,
  trajectory: createTrajectoryClient,
  input: embeddedInput,
  approval: createApprovalClient,
  questions: createQuestionClient,
  composer: createComposerClient,
};

const clients = new Map();

function openClient(id, mode) {
  const send = message => __dshrNativeEmit(id, typeof message === 'string' ? message : JSON.stringify(message));
  let instance;
  if (mode === 'cordis') {
    instance = createCordisCompartment(lockedArchive, send);
  } else {
    const factory = factories[mode];
    if (!factory) throw new Error('Unknown React Client mode: ' + mode);
    const host = createReactHost(lockedArchive, send, send);
    const client = mode === 'input' ? embeddedInput(host, send) : factory(host, lockedArchive);
    instance = { receive: client.receive, close: host.close, error: host.error };
  }
  clients.set(id, instance);
}

globalThis.__dshrDispatch = (id, text) => {
  try {
    const envelope = JSON.parse(text);
    if (envelope.op === 'open') {
      openClient(id, envelope.mode);
      return;
    }
    if (envelope.op === 'close') {
      const existing = clients.get(id);
      clients.delete(id);
      existing?.close();
      return;
    }
    if (envelope.op === 'msg') {
      const existing = clients.get(id);
      if (!existing) return;
      try {
        existing.receive(envelope.data);
      } catch (err) {
        if (existing.error) existing.error(err);
        else __dshrNativeEmit(id, JSON.stringify({ kind: 'error', text: err?.message ?? String(err) }));
      }
    }
  } catch (err) {
    __dshrNativeLog(String(err?.stack ?? err));
    __dshrNativeEmit(id, JSON.stringify({ kind: 'error', text: err?.message ?? String(err) }));
  }
};
