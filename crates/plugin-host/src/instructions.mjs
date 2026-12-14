import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const require = createRequire(resolve(process.argv[1], 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
function locked(packageName, version) {
  if (require(packageName + '/package.json').version !== version) {
    throw Error(`${packageName} requires ${version}`);
  }
  return pathToFileURL(require.resolve(packageName));
}
if (!['0.2.2-rc.5', '0.3.0-rc.1'].includes(release)) throw Error('incorrect DSH release');
const cordis = release === '0.3.0-rc.1' ? '4.2.0' : '4.1.0';
const abi = await import(locked('@deepseek-ai/cordis', cordis));
const context = callFrame().ctx;
let active;
let mounted = false;
const session = { surface: { nodes: [] }, eventAt: index => active.events[index] };
const inbox = {
  nextStep: [],
  prepend(target, message) {
    if (target !== 'next-step') throw Error('unexpected instruction inbox target');
    this.nextStep.unshift(message);
  },
  remove(id) {
    this.nextStep = this.nextStep.filter(message => message.id !== id);
  },
  replace(id, value) {
    this.nextStep = this.nextStep.map(message => message.id === id ? value : message);
  },
};
const agent = { session, inbox };
context.provide('agents', { turnBoundaryOf: () => ({ openTurnStartSeq: null }) });
context.provide('workingDirectory', { host: () => undefined, ensure: () => active.cwd });
async function access(operation, path) {
  const response = await active.callHost(operation, { path });
  if (response?.error) throw Object.assign(Error(response.error), { code: response.code });
  return response;
}
context.provide('fs', {
  resolve: path => path,
  stat: async path => (await access('instructions/stat', path)) ?? undefined,
  async *streamText(path) {
    const decoder = new TextDecoder('utf-8', { ignoreBOM: true });
    for (;;) {
      const hex = await access('instructions/chunk', path);
      if (hex === null) break;
      yield decoder.decode(Buffer.from(hex, 'hex'), { stream: true });
    }
    yield decoder.decode();
  },
});

async function handle(operation, args, callHost) {
  switch (operation) {
    case 'hello': return { dsh: release, cordis };
    case 'instructions/open': {
      if (mounted) throw Error('instruction plugin is already mounted');
      const plugin = await import(locked('@deepseek-ai/dsh-agent-instructions', release));
      await context.plugin(plugin, args);
      mounted = true;
      return null;
    }
    case 'instructions/compose': {
      if (!mounted || active || inbox.nextStep.length) throw Error('invalid instruction lifecycle');
      active = { cwd: args.cwd, callHost, events: args.visible.map(data => ({ type: 'user/message', data })) };
      session.surface.nodes = active.events.map((_, index) => index);
      const signal = new AbortController().signal;
      try {
        for (const path of args.touches) {
          context.emit('tools/result', { agent, name: 'read', arguments: { file_path: path }, token: {}, signal },
            { isError: false });
        }
        const claimed = args.step === 1 ? [{ source: { kind: 'user' } }] : [];
        const outcome = await context.waterfall('agent/pre-step', { agent, messages: claimed, step: args.step, signal },
          () => ({ kind: 'accept', messages: claimed }));
        const contextMessages = outcome.messages.filter(message => message.source.kind === 'agent-instructions');
        if (contextMessages.length > 1) throw Error('unexpected number of instruction messages');
        return contextMessages[0] ?? null;
      } finally {
        active = undefined;
      }
    }
    default: throw Error('unsupported instructions operation');
  }
}
await serveExecutor(handle, () => context.fiber.dispose());
