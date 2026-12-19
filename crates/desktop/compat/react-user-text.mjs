import { bindClientHooks } from './react-state.mjs';
import { createSlotRenderer } from './react-slots.mjs';
import * as React from 'react';
import { createSlots } from './react-host.mjs';
import { registerConversationClient } from './react-work-docks.mjs';
import { registerTranscriptSkill, skillClientDigest } from './react-skill.mjs';

const textFactory = 'conversation.user.text';
const textNodes = textFactory + '.node';
const noop = () => {};
const useContextMenu = () => ({ getTriggerProps: () => ({}) });
const references = 1;
const secretMask = 2;
const quotes = 4;
const skills = 8;
const commands = 16;

export function createUserTextClient(host, archive, goal) {
  const { jsx } = host;
  const packages = host.load({
    reference: 'f708a14cb6fb5b6d857fe6a8012e385b36d25f186ac221a92f7892565b3563b9',
    'secret-mask': '42fc164f2a4bc93cfbe1ae57d5f48d57350845e7f2c6b79d579a663c6edef95a',
    skill: skillClientDigest,
    quotes: {
      name: '@deepseek-ai/dsh-message-quotes',
      digest: '5b6371351989a579bba2095b39ef34ccc4cdb8519c9e8e08a64c9e4ac8f8df12',
    },
  });
  const registries = new Map();

  function registry(flags, view) {
    const cache = flags & (skills | references) ? (view.userTextRegistries ??= new Map()) : registries;
    if (cache.has(flags)) return cache.get(flags);
    const slots = createSlots([textNodes]);
    const { ctx, locale } = registerConversationClient(host, slots, archive);
    // No live JS projection is retained. The Client falls back to the Rust session list.
    ctx.sessions.binding = () => undefined;
    ctx.sessions.list = { getSnapshot() {
      const view = host.current;
      return { projectionsBySession: {}, byId: view ? { [view.session]: { cwd: view.workspace } } : {} };
    } };
    ctx.sidebarRight = { openResource(address) {
      const view = host.current;
      if (view) host.invoke(view, 'tools', 'resource', { address });
    } };
    ctx.inputTriggers = { registerSource: noop };
    if (flags & references) {
      ctx.remote = { workspaceFiles: {
        async stat(session, path, signal) {
          const missing = { ok: false, error: { code: 'workspace-file/not-found' } };
          if (session !== view.session || host.current !== view) return missing;
          return await host.invokeRequest(view, 'tools', 'referenceStat', { path }, { signal }) ?? missing;
        },
      } };
    }
    if (flags & references) packages.get('reference').apply(ctx);
    if (flags & secretMask) packages.get('secret-mask').apply(ctx);
    if (flags & quotes) packages.get('quotes').apply(ctx);
    if (flags & skills) registerTranscriptSkill(host, view, ctx, packages.get('skill'));
    if (flags & commands) goal.apply(ctx);
    const entry = slots.factory(textFactory);
    const props = entry.descriptor.inject();
    const result = { slots, locale, props, component: entry.component };
    cache.set(flags, result);
    return result;
  }

  return function UserText({ view, text, facts, interactive, ellipsis, seat }) {
    const flags = (view.referenceUi ? references : 0) | (view.maskCredentials ? secretMask : 0)
      | (view.messageQuotes ? quotes : 0) | (view.skillUi && facts?.skillNames?.length ? skills : 0)
      | (facts?.commands?.length ? commands : 0);
    const { slots, locale, props, component } = registry(flags, view);
    const { useUserTextRevision } = bindClientHooks(props.hooks);
    const { renderSlot } = createSlotRenderer(jsx, slots, {
      locale, enabled: (_, key) => view.referenceUi || key !== 'session',
      bind: ({ descriptor }) => {
        const injected = descriptor.inject?.(view.session);
        return { ...injected, sessionId: view.session, useContextMenu, usePathPresence(path) {
          const source = injected.keyedHooks.pathPresence(path);
          return React.useSyncExternalStore(fn => source.subscribe(fn), () => source.getSnapshot());
        } };
      },
    });
    const createUserTextEvaluator = () => {
      const evaluate = props.createUserTextEvaluator();
      const evaluateSecrets = view.maskCredentials
        ? registry(secretMask).props.createUserTextEvaluator() : undefined;
      return input => {
        try {
          const nodes = evaluate(input);
          // A quote or reference can cover text the original scanner would
          // otherwise mask. Check those ranges before projecting labels or titles.
          if (evaluateSecrets && nodes.some(node => node.id !== 'text' && node.id !== 'secret')) {
            const masked = evaluateSecrets({ ...input, facts: {} });
            if (masked.some(node => node.id === 'secret' && !nodes.some(candidate =>
              candidate.id === 'secret' && candidate.start === node.start && candidate.end === node.end))) {
              return masked;
            }
          }
          return nodes;
        } catch {
          return [{ id: 'text', start: 0, end: input.text.length,
            data: { display: '消息正文暂时无法显示' } }];
        }
      };
    };
    return jsx('div', { 'data-dshr-seat': seat, 'data-dshr-inline-flow': !ellipsis,
      children: jsx(component, {
        ...props, useUserTextRevision, renderSlot, createUserTextEvaluator, interactive,
        text, facts, ellipsis,
      }),
    });
  };
}
