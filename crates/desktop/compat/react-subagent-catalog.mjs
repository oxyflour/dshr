import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { useOutsidePress } from './react-controls.mjs';

const actions = 'conversation.session.header.actions';
const footer = actions + '.subagent.footer';
export const subagentCatalogSeat = 'subagent.catalog';

export function registerSubagentCatalog(host, locale, notify) {
  const { jsx } = host;
  const slots = createSlots([actions, footer]);
  const sources = new Map();
  const list = createSnapshotStore({});
  const sessionStatus = createSnapshotStore(new Map());
  const context = createClientContext({ slots,
    locale: { ...locale, ...createSnapshotStore({ active: 'zh', revision: 0 }) },
    sessions: { list }, uiSession: { sessionStatus },
    sessionPanelActivities: { register(source) {
      sources.set(source.id, source);
      return () => sources.delete(source.id);
    } },
  });
  const canOpen = React.createContext(false);
  const menu = host.anchoredMenuAdapter({ seat: subagentCatalogSeat,
    isAnchor: (_tag, props) => props['data-subagent-action'] !== undefined,
    isTrigger: props => props['aria-haspopup'] === 'dialog' && props['aria-expanded'] !== undefined, useTriggerDisabled: () => !React.useContext(canOpen) });

  const packages = host.load({
    subagent: 'c8632636f4ed3bcbd22360c7d61221a28088780991c6225f8614685f61da1cbe',
    'agent-team': 'e66d9609b6dd3f98a8b0d7c06b379b5b69885e4d96c8ff4020d909e465af9edb',
  }, { services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: menu.render, jsxs: menu.render } },
    components: { MenuSurface: menu.MenuSurface } });
  for (const original of packages.values()) context.plugin(original);
  const action = slots.get(actions, 'subagent-catalog');
  const board = slots.get(footer, 'agent-team');

  function ActivityMenu({ session, data, status, open, prepareCatalog, team, enabled }) {
    const [visible, show] = React.useState(false);
    const [expanded, setExpanded] = React.useState(new Set());
    const root = React.useRef(null);
    const trigger = React.useRef(null);
    const refs = React.useRef(new Map());
    const surface = React.useRef(null);
    React.useLayoutEffect(() => { if (visible) surface.current?.focus(); }, [visible]);
    const close = () => show(false);
    useOutsidePress(host.document, visible, target => root.current?.contains(target), close);
    const source = sources.get('subagents');
    const observer = React.useMemo(() => source.observe(session), [session]);
    list.set(data);
    sessionStatus.set(status);
    const activities = observer.getSnapshot();
    if (!activities.length && !team?.tasks?.length) return null;
    const parents = new Map();
    for (const [parent, projection] of Object.entries(data.projectionsBySession)) {
      for (const child of projection.values.subagentCatalog ?? []) parents.set(child.id, { parent, mode: child.mode });
    }
    const shown = new Set([session]);
    const rows = activities.filter(item => {
      if (!shown.has(parents.get(item.id)?.parent)) return false;
      if (expanded.has(item.id)) shown.add(item.id);
      return true;
    });
    const reveal = () => { if (enabled) { show(true); void prepareCatalog(); } };
    const keyboard = (event, index = -1) => {
      if (event.key === 'Escape') { host.dismissAnchoredOnEscape(event, trigger.current); return; }
      const target = { Home: 0, End: rows.length - 1, ArrowDown: index + 1, ArrowUp: index - 1 }[event.key];
      if (target !== undefined) {
        event.preventDefault();
        event.stopPropagation();
        refs.current.get(rows[target]?.id)?.focus();
      }
    };
    const children = rows.map((item, index) => {
      const { parent, mode } = parents.get(item.id);
      const choose = aside => {
        if (!item.action) return;
        close();
        open({ childSessionId: item.id, parentSessionId: parent, mode }, aside);
      };
      const branch = data.projectionsBySession[item.id]?.values.subagentCatalog?.length;
      const toggle = value => setExpanded(previous => {
        const next = new Set(previous);
        if (value) next.add(item.id); else next.delete(item.id);
        return next;
      });
      return jsx('div', { role: 'treeitem', tabIndex: 0, ref: node => { if (node) refs.current.set(item.id, node); else refs.current.delete(item.id); },
        'aria-label': item.text + ' ' + item.details.statusText, onClick: () => choose(false),
        onKeyDown: event => {
          if (event.key === 'Enter') choose(false);
          else if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') toggle(event.key === 'ArrowRight');
          else keyboard(event, index);
        },
        style: { flexDirection: 'row', fullWidth: true, height: 42, flexNone: true, alignItems: 'center',
          padding: [4, 8, 4, parent === session ? 8 : 24], gap: 6 },
        children: [
          branch ? jsx('button', { children: expanded.has(item.id) ? '▾' : '▸',
            onClick: event => { event.stopPropagation(); toggle(!expanded.has(item.id)); } }) : null,
          jsx('span', { style: { flexGrow: true, minWidth: 0, clip: true, noWrap: true }, children: item.text }),
          jsx('span', { style: { fontSize: 12 }, children: item.details.statusText }),
          item.action && jsx('button', { 'aria-label': '在侧边栏打开 ' + item.text, children: '↗',
            onClick: event => { event.stopPropagation(); choose(true); } }),
        ] }, item.id);
    });
    for (const task of team?.tasks ?? []) children.push(jsx('div', { children: task.subject }, 'task:' + task.id));
    const anchor = '--dsh-subagents';
    return jsx('div', { ref: root, 'data-dshr-seat': subagentCatalogSeat, style: { anchorName: anchor }, children: [
      menu.render('button', { ref: trigger, disabled: !enabled, 'aria-haspopup': 'dialog', 'aria-expanded': visible,
        children: source.title(), onPointerEnter: () => enabled && show(true), onClick: reveal,
        onKeyDown: event => {
          if (visible) keyboard(event);
          else if (['Enter', 'ArrowDown'].includes(event.key)) reveal();
        } }),
      visible && jsx(menu.MenuSurface, { style: { positionAnchor: anchor, width: 360, maxHeight: 560, padding: [6], viewportInsetY: 140, viewportInsetX: 24 },
        ref: surface, onKeyDown: event => keyboard(event), children }),
    ] });
  }

  function Catalog({ view, snapshot }) {
    const { session, enabled, running, entries, team } = snapshot;
    const [error, setError] = React.useState(false);
    const [loading, setLoading] = React.useState(false);
    const preparing = React.useRef(false);
    const lifetime = host.useSessionLifetime(view, session);
    const projectionsBySession = { ...snapshot.projections };
    const root = projectionsBySession[session];
    const byId = {};
    for (const [id, projected] of Object.entries(projectionsBySession)) {
      projectionsBySession[id] = { ...projected, state: projected.state ?? 'ready' };
      byId[id] = { projectionValues: projected.values, title: projected.values?.title };
    }
    const catalog = new Map((root?.values?.subagentCatalog ?? []).map(entry => [entry.id, entry]));
    for (const entry of entries) if (!catalog.has(entry.id)) catalog.set(entry.id, entry);
    projectionsBySession[session] = { state: error ? 'error' : loading && !root ? 'loading' : 'ready',
      values: { ...root?.values, subagentCatalog: [...catalog.values()] } };
    const useSessions = select => select({ byId, projectionsBySession });
    const useProjection = (name, select) => {
      const value = name === 'agentTeam' ? root?.values?.agentTeam ?? team : undefined;
      return select ? select(value) : value;
    };
    const useSessionStatus = select => select(new Map(running.map(id => [id, { running: true }])));
    const useSession = select => select({ subagent: null });
    const open = (address, aside) => {
      if (enabled) notify('openCatalogChild', { session, parent: address.parentSessionId,
        child: address.childSessionId, mode: address.mode, aside });
    };
    const prepareCatalog = async () => {
      if (!enabled || preparing.current) return;
      preparing.current = true;
      setError(false);
      setLoading(true);
      const ok = await host.requestAction(view, 'readSubagentCatalog', { session }, { session, signal: lifetime });
      preparing.current = false;
      if (ok === undefined) return;
      setLoading(false);
      setError(!ok);
    };
    const revision = JSON.stringify([running, entries, team]);
    const previous = React.useRef(revision);
    React.useEffect(() => {
      if (root && previous.current !== revision) void prepareCatalog();
      previous.current = revision;
    }, [revision]);
    const actionProps = { sessionId: session, useSessions, useProjection, useSessionStatus, useSession };
    if (globalThis.dshrClients03) return jsx(canOpen.Provider, { value: enabled,
      children: jsx(ActivityMenu, { session, data: useSessions(value => value), status: useSessionStatus(value => value),
        open, prepareCatalog, enabled, team: useProjection('agentTeam') }) });
    return jsx(canOpen.Provider, { value: enabled, children: jsx(action.component, {
      ...actionProps, t: locale.bind(action.descriptor.locale), useFooterAvailable: select => select(Boolean(board)),
      openChild: address => open(address, false), openChildAside: address => open(address, true),
      prepareCatalog, refreshProjection: prepareCatalog,
      renderSlot: name => name === footer && board ? jsx(board.component, { ...actionProps, t: locale.bind(board.descriptor.locale) }) : null,
    }) });
  }

  return {
    render(view, snapshot) {
      return menu.mount(Catalog, view, snapshot?.session, { snapshot });
    },
  };
}
