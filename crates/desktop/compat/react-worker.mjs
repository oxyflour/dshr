import { createInterface } from 'node:readline';
import { createApprovalClient } from './react-approval.mjs';
import { createReactHost } from './react-host.mjs';
import { createInputClient } from './react-input.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { createComposerClient } from './react-composer.mjs';
import { createToolCardClient } from './react-tool-cards.mjs';
import { createWorkspaceClient } from './react-workspace.mjs';
import { createTrajectoryClient } from './react-trajectory.mjs';
import { createCordisCompartment } from './react-cordis-compartment.mjs';

// Read the archive bytes directly when Node is launched by Electron.
process.noAsar = true;
const clients = { approval: createApprovalClient, input: createInputClient, questions: createQuestionClient,
  composer: createComposerClient, tools: createToolCardClient, workspace: createWorkspaceClient,
  trajectory: createTrajectoryClient };
const mode = process.argv[3] ?? 'approval';
const send = message => process.stdout.write(JSON.stringify(message) + '\n');
function openClient() {
  if (mode === 'cordis') {
    const client = createCordisCompartment(process.argv[2], send);
    return { ...client, error: error => send({ kind: 'error', text: error.message }) };
  }
  if (!Object.hasOwn(clients, mode)) throw new Error('Unknown React Client: ' + mode);
  const host = createReactHost(process.argv[2], send);
  return { ...clients[mode](host, process.argv[2]), close: host.close, error: host.error };
}
const client = openClient();
const input = createInterface({ input: process.stdin });
input.on('line', line => {
  try {
    client.receive(JSON.parse(line));
  } catch (error) {
    client.error(error);
  }
});
input.on('close', client.close);
