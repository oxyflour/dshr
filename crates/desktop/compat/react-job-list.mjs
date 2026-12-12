import { createClientContext, Service } from './react-client-context.mjs';
import * as React from 'react';
import { setTimeout as delay } from 'node:timers/promises';
import { jobTransport } from './jobs.mjs';
import { createSlots } from './react-host.mjs';

const actions = 'conversation.session.header.actions';
const jobListSeat = 'jobs.list';
class StreamInterrupted extends Error {}

export function jobMenu(host) {
  return host.anchoredMenuAdapter({ seat: jobListSeat,
    isAnchor: (tag, props) => tag === 'div' && props.style?.anchorName?.startsWith('--dsh-jobs-'),
    isTrigger: props => props['aria-expanded'] !== undefined && props.onPointerEnter !== undefined });
}

export function registerJobList(host, locale) {
  const { jsx } = host;
  const { render, MenuSurface, mount } = jobMenu(host);
  const libraries = host.load({
    jobs: '7aaa256aa34ce182db29ea4966478cc16f1dba98aa21fe322cc448987a9a7bfb',
    controller: { name: '@deepseek-ai/dsh-api-job-controller', digest: '56512b1b735c845ac39273d3dc4f8109548d06ae6b4c02ada013b9820426f981' },
  }, { services: {
    'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    '@deepseek-ai/cordis': { Service },
    '@deepseek-ai/dsh-api-gateway/client': { RemoteStreamCarrierError: StreamInterrupted },
  }, components: { MenuSurface } });

  function bind(view, session, lifetime) {
    const relay = (command, signal) => host.requestAction(view, 'jobCommand', { session, command }, { session, signal });
    const transport = jobTransport(session, relay, lifetime);
    const ctx = createClientContext({
      locale, slots: createSlots([actions]),
      remote: {
        job: { ...transport, async kill(request) {
          try { return { ok: true, value: await transport.kill(request) }; }
          catch { return { ok: false }; }
        } },
        $stream({ open, ended }) {
          const controller = new AbortController();
          const signal = AbortSignal.any([controller.signal, lifetime]);
          return {
            async dispose() { controller.abort(); },
            async *[Symbol.asyncIterator]() {
              while (!signal.aborted) {
                let accepted = false;
                try {
                  for await (const value of open(signal)) yield { value, accept() { accepted = true; } };
                  if (signal.aborted) return;
                  throw ended(accepted);
                } catch (error) {
                  if (signal.aborted) return;
                  if (!(error instanceof StreamInterrupted) && error.code !== 'gateway/service-unavailable') throw error;
                  await delay(200, undefined, { signal }).catch(() => {});
                }
              }
            },
          };
        },
      },
    });
    ctx.plugin(libraries.get('controller'));
    ctx.plugin(libraries.get('jobs'));
    const entry = ctx.slots.get(actions, 'job-list');
    const { hooks: { jobs }, ...commands } = entry.descriptor.inject();
    return {
      entry, commands, jobs,
      dispose: ctx.dispose,
    };
  }

  function JobList({ view, session }) {
    const lifetime = host.useSessionLifetime(view, session);
    const binding = React.useMemo(() => bind(view, session, lifetime), [view, session, lifetime]);
    React.useEffect(() => () => binding.dispose(), [binding]);
    const { entry, commands, jobs } = binding;
    const subscribe = React.useCallback(listener => jobs.subscribe(listener), [jobs]);
    const getSnapshot = React.useCallback(() => jobs.getSnapshot(), [jobs]);
    const snapshot = React.useSyncExternalStore(subscribe, getSnapshot);
    return jsx(entry.component, { ...commands, sessionId: session, useJobs: select => select(snapshot),
      t: locale.bind(entry.descriptor.locale) });
  }

  return {
    render(view, session) { return mount(JobList, view, session); },
  };
}
