import './react-embedded-globals.mjs';
import { createReactHost } from './react-host.mjs';
import { embeddedInput } from './react-embedded-input.mjs';
import { createApprovalClient } from './react-approval.mjs';
import { createQuestionClient } from './react-questions.mjs';
import { createComposerClient } from './react-composer.mjs';
import { lockedArchive } from './react-embedded-assets.mjs';

const factories = { input: embeddedInput, approval: createApprovalClient, questions: createQuestionClient, composer: createComposerClient };
const host = createReactHost(lockedArchive, message => dshrEmit(JSON.stringify(message)));
const client = factories[dshrMode](host, lockedArchive);
globalThis.dshrReceive = text => client.receive(JSON.parse(text));
globalThis.dshrClose = host.close;
