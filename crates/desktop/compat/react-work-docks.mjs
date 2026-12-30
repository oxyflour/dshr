import { bindClientHooks } from './react-state.mjs';
import { createSlotRenderer, resolveSlotLabel } from './react-slots.mjs';
import { requireDesktopDependency } from './react-desktop-dependency.mjs';
export { requireDesktopDependency };
import { inspectDesktopArchive } from './react-assets.mjs';
import * as React from 'react';
import { createLocale, createSnapshotStore } from './react-host.mjs';

const dock = 'conversation.input.dock';
const textFactory = 'conversation.user.text';
const textNode = textFactory + '.node';
const noop = () => {};
const unsubscribe = () => noop;
const defaultConversationClients = new WeakMap();

class Service {
  static tracker = Symbol('tracked context');
  constructor(ctx, name) {
    this.ctx = ctx;
    ctx[name] = this;
  }
}

export function registerConversationClient(host, slots, archive, activate = noop, components = {}, services = {}) {
  const cacheable = Object.keys(components).length === 0 && Object.keys(services).length === 0;
  let client = cacheable ? defaultConversationClients.get(host) : undefined;
  if (!client) {
    client = host.load({
      conversation: '965805a514bf69db6c4bc0bae56fc46155af268d9afb72807e578aac6ec1cc29',
    }, { components, globals: {
      // Rust owns draft recovery. The decoration shell has no browser unload records.
      localStorage: { getItem: () => null, setItem: noop, removeItem: noop },
    }, services: {
      zod: requireDesktopDependency(archive, 'zod'),
      '@deepseek-ai/cordis': { Service },
      '@deepseek-ai/dsh-client-ui-slots': { resolveSlotLabel },
      ...services,
    } }).get('conversation');
    if (cacheable) defaultConversationClients.set(host, client);
  }
  const locale = { ...createLocale(), subscribe: unsubscribe };
  const ctx = {
    slots: slots.scope(),
    sessions: {},
    uiSession: { provide: noop },
    configForms: { get: noop, developerTools: { enabled: { getSnapshot: () => false, subscribe: unsubscribe } } },
    locale,
    get(name) { return this[name]; },
    inject: noop,
    effect: run => run() ?? noop,
    plugin: (plugin, config) => activate(plugin, ctx, config),
  };
  client.apply(ctx, { maxConcurrentFileUploads: createSnapshotStore(2) });
  return { ctx, locale };
}

export function registerWorkDocks(host, slots, archive, components) {
  const { jsx } = host;
  let draftInput;
  const { ctx, locale } = registerConversationClient(host, slots, archive, (plugin, ctx, config) => {
    if (plugin.name === 'ConversationController') draftInput = config.input;
    if (plugin.name === 'conversation-todo-dock' || plugin.name === 'conversation-queue-dock') plugin.apply(ctx);
  }, components);
  const referenceChipClasses = inspectDesktopArchive(archive, reader => {
    const source = reader.readText('dsh/node_modules/@deepseek-ai/dsh-client-ui-conversation/lib/client.js');
    const match = /var ReferenceChip_module_css_default=\{([^}]+)\}/.exec(source);
    if (!match) return {};
    return Object.fromEntries([...match[1].matchAll(/"([^"]+)":`([^`]+)`/g)].map(([, key, value]) => [key, value]));
  });
  ctx.uiConversation.imageUrl = async (_, attachment) => 'dshr-queue-image:' + attachment.attachmentId;
  const sessionServices = new Map();
  ctx.sessions.scope = id => sessionServices.get(id);
  ctx.sessions.sessionOf = () => undefined;
  const todo = slots.get(dock, 'todo');
  const queue = slots.get(dock, 'queue');
  const factory = slots.factory(textFactory);
  const factoryServices = factory.descriptor.inject();
  const factoryHooks = bindClientHooks(factoryServices.hooks);
  const { renderFactorySlot } = createSlotRenderer(jsx, slots, {
    bindFactory: () => ({ ...factoryServices, ...factoryHooks }),
  });

  function Todo({ rows }) {
    return jsx(todo.component, { t: locale.bind(todo.descriptor.locale), useProjection: () => rows });
  }

  function Queue({ view, snapshot }) {
    const services = React.useMemo(() => {
      // Scope stays with the mounted view. A delayed receipt from a previous
      // session cannot reach this queue's promise table.
      let pending;
      const actx = { get: () => ({
        updateQueue: (id, action) => pending ??= host.invokeRequest(view, 'composer', 'queue', { id, action })
          .then(result => {
            if (!result?.ok) throw new Error('Queue action rejected');
          })
          .finally(() => { pending = undefined; }),
        input: { for: () => ({ notify: (_, text) => host.invoke(view, 'composer', 'queueNotice', { text }) }) },
      }) };
      sessionServices.set(view.session, actx);
      try { return queue.descriptor.inject(view.session); }
      finally { sessionServices.delete(view.session); }
    }, [view]);
    return jsx(queue.component, {
      ...services, renderFactorySlot, t: locale.bind(queue.descriptor.locale),
      appendToDraft: services.appendToDraft ?? (() => {}),
      useProjection: () => ({ 'next-turn': snapshot.rows }),
      useSession: select => select({ running: snapshot.running, pendingSubmissions: snapshot.pending,
        subagent: snapshot.mutable ? null : { address: { mode: 'readonly' } } }),
    });
  }

  return { Todo, Queue, locale, draftInput, referenceChipClasses };
}
