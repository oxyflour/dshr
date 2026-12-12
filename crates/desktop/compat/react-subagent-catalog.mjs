import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createSlots } from './react-host.mjs';

const actions = 'conversation.session.header.actions';
const footer = actions + '.subagent.footer';
export const subagentCatalogSeat = 'subagent.catalog';

export function registerSubagentCatalog(host, locale, notify) {
  const { jsx } = host;
  const slots = createSlots([actions, footer]);
  const context = createClientContext({ slots, locale });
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
