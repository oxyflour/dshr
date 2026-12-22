import { createClientContext, Service } from './react-client-context.mjs';
import * as React from 'react';
import { setTimeout as delay } from 'node:timers/promises';
import { jobTransport } from './jobs.mjs';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { useOutsidePress } from './react-controls.mjs';

const actions = 'conversation.session.header.actions';
const jobListSeat = 'jobs.list';
class StreamInterrupted extends Error {}

export function jobMenu(host) {
  return host.anchoredMenuAdapter({ seat: jobListSeat,
    isAnchor: (tag, props) => tag === 'div' && props.style?.anchorName?.startsWith('--dsh-jobs-'),
    isTrigger: props => props['aria-expanded'] !== undefined && props.onPointerEnter !== undefined });
}

export function registerJobList(host, locale, sessionPanel) {
  const { jsx } = host;
  const { render, MenuSurface, mount } = jobMenu(host);
  const libraries = host.load({
    jobs: 'f2b6b1af957b757fd1ff61b0f50dddf5202322d42ae5f865c5eab1aec2dc5a30',
    controller: { name: '@deepseek-ai/dsh-api-job-controller', digest: '56512b1b735c845ac39273d3dc4f8109548d06ae6b4c02ada013b9820426f981' },
  }, { services: {
    'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    '@deepseek-ai/cordis': { Service },
    '@deepseek-ai/dsh-api-gateway/client': { RemoteStreamCarrierError: StreamInterrupted },
  }, components: { MenuSurface } });

  function shareObserver(observer) {
    const listeners = new Set();
    let stop = null;
    return {
      getSnapshot: () => observer.getSnapshot(),
      subscribe(listener) {
        listeners.add(listener);
        if (!stop) stop = observer.subscribe(() => { for (const fn of [...listeners]) fn(); });
        return () => {
          listeners.delete(listener);
          if (listeners.size === 0 && stop) { const fn = stop; stop = null; fn(); }
        };
      },
    };
  }

  const emptyObserver = { getSnapshot: () => [], subscribe: () => () => {} };

  let activeActivityRelease = null;

  function bind(view, session, lifetime) {
    const relay = (command, signal) => host.requestAction(view, 'jobCommand', { session, command }, { session, signal });
    const transport = jobTransport(session, relay, lifetime);
    const content = 'conversation.session.panel.activity.item.content';
    let activity;
    let sharedActivity;
    const ctx = createClientContext({
      locale: { ...locale, ...createSnapshotStore({ revision: 0, active: 'zh' }) },
      slots: sessionPanel?.slots ?? createSlots([actions, content]),
      sessionPanelActivities: { register(source) {
        activity = source;
        if (activeActivityRelease) {
          const prev = activeActivityRelease;
          activeActivityRelease = null;
          prev();
        }
        const getShared = () => (sharedActivity ??= shareObserver(source.observe(session)));
        const release = sessionPanel?.registerActivity({
          ...source,
          observe: id => (id === session ? getShared() : emptyObserver),
        });
        activeActivityRelease = release ?? null;
        return () => {
          activity = undefined;
          if (activeActivityRelease === release) {
            activeActivityRelease = null;
            release?.();
          }
        };
      } },
      uiSession: { whenAccess(id, permission, run) {
        return id === session && permission === 'job/kill' ? run() : () => {};
      } },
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
    if (activity) {
      const entry = ctx.slots.get(content, activity.id);
      const observed = sharedActivity ??= shareObserver(activity.observe(session));
      return { activity: observed, entry, commands: entry.descriptor.inject(),
        title: activity.title(), dispose: ctx.dispose };
    }
    const entry = ctx.slots.get(actions, 'job-list');
    const { hooks: { jobs }, ...commands } = entry.descriptor.inject();
    return {
      entry, commands, jobs,
      dispose: ctx.dispose,
    };
  }

  // The 0.3 Client contributes activities and their output, GPUI owns the header menu.
  function Activities({ binding, session }) {
    const { activity, entry, commands, title } = binding;
    const rows = React.useSyncExternalStore(activity.subscribe, activity.getSnapshot);
    const [open, setOpen] = React.useState(false);
    const [expanded, expand] = React.useState(null);
    const [pending, confirm] = React.useState(null);
    const [hidden, hide] = React.useState([]);
    const root = React.useRef(null);
    const trigger = React.useRef(null);
    const close = () => { setOpen(false); confirm(null); expand(null); };
    useOutsidePress(host.document, open, target => root.current?.contains(target), close);
    const items = rows.filter(item => !hidden.includes(item.id));
    const jobs = commands.hooks.jobs;
    const subscribe = React.useCallback(listener => jobs.subscribe(listener), [jobs]);
    const snapshot = React.useSyncExternalStore(subscribe, () => jobs.getSnapshot());
    if (!items.length) return null;
    const anchor = '--dsh-jobs-list';
    const button = (label, onClick, ref) => jsx('button', { ref, onClick, 'aria-label': label, children: label,
      style: { padding: [6, 10], flexNone: true } });
    const children = items.map(item => jsx('div', { style: { fullWidth: true, flexNone: true }, children: [
      jsx('div', { style: { flexDirection: 'row', alignItems: 'center', fullWidth: true }, children: [
        button(item.text, () => expand(item.id === expanded ? null : item.id)),
        jsx('span', { children: item.details.statusText }),
        item.onStop && button(pending === item.id ? '再次点击确认停止' : '停止任务 ' + item.text, () => {
          if (pending !== item.id) return confirm(item.id);
          confirm(null);
          void item.onStop();
        }),
      ] }),
      item.id === expanded && item.action && jsx(entry.component, { ...commands, sessionId: session, itemId: item.id,
        useJobs: select => select(snapshot), t: locale.bind(entry.descriptor.locale) }),
    ] }, item.id));
    const finished = items.filter(item => item.details.usage);
    if (finished.length) children.push(button('清空', () => {
      hide([...hidden, ...finished.map(item => item.id)]);
      if (finished.length === items.length) close();
    }));
    return jsx('div', { ref: root, 'data-dshr-seat': jobListSeat, style: { anchorName: anchor }, children: [
      host.menuTrigger({ ref: trigger, 'aria-label': title, 'aria-expanded': open, children: title,
        onClick: () => open ? close() : setOpen(true),
        onKeyDown: event => { if (['Enter', 'ArrowDown'].includes(event.key)) setOpen(true); } }),
      open && jsx(MenuSurface, { style: { positionAnchor: anchor, width: 500, maxHeight: 480, viewportInsetY: 140, viewportInsetX: 24 },
        onKeyDown: event => host.dismissAnchoredOnEscape(event, trigger.current), children }),
    ] });
  }

  function JobList({ view, session }) {
    const lifetime = host.useSessionLifetime(view, session);
    const binding = React.useMemo(() => bind(view, session, lifetime), [view, session, lifetime]);
    React.useEffect(() => () => binding.dispose(), [binding]);
    if (binding.activity) return jsx(Activities, { binding, session });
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
