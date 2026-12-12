import './react-embedded-globals.mjs';
import './react-embedded-web.mjs';
import './react-embedded-intl.mjs';
import { createReactHost } from './react-host.mjs';
import { embeddedInput } from './react-embedded-input.mjs';
import { createApprovalClient } from './react-approval.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { createComposerClient } from './react-composer.mjs';
import { createToolCardClient } from './react-tool-cards.mjs';
import { createWorkspaceClient } from './react-workspace.mjs';
import { createTrajectoryClient } from './react-trajectory.mjs';
import { createCordisCompartment } from './react-embedded-cordis.mjs';
import { lockedArchive } from './react-embedded-assets.mjs';

const factories = { tools: createToolCardClient, workspace: createWorkspaceClient, trajectory: createTrajectoryClient,
  input: embeddedInput, approval: createApprovalClient, questions: createQuestionClient, composer: createComposerClient };
const send = message => dshrEmit(JSON.stringify(message));
function open() {
  // Only the isolated test harness opens a guest without a tool card.
  if (dshrMode === 'cordis') return createCordisCompartment(lockedArchive, send);
  const host = createReactHost(lockedArchive, send);
  const client = factories[dshrMode](host, lockedArchive);
  return { receive: client.receive, close: host.close };
}
const client = open();
globalThis.dshrReceive = text => client.receive(JSON.parse(text));
globalThis.dshrClose = client.close;
