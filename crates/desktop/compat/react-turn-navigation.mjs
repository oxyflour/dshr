import * as React from 'react';
import { createSnapshotStore } from './react-host.mjs';

const railContext = React.createContext(null);
const nativeChatContext = React.createContext(null);
const noop = () => {};
const empty = [];
const emptyChat = { nodes: new Map(), order: empty, navigation: { items: () => empty } };
const rowHeight = 10;
const endPadding = 2;
export const latestButtonSeat = 'conversation.chat.return-to-bottom.button';

function defaultRangeExtractor({ startIndex, endIndex, overscan, count }) {
  const start = Math.max(0, startIndex - overscan);
  const end = Math.min(count - 1, endIndex + overscan);
  return Array.from({ length: end - start + 1 }, (_, index) => start + index);
}

// The original rail owns focus, active-turn tracking and preview selection.
// The renderer supplies the virtual viewport which its browser adapter would measure.
function useVirtualizer(options) {
  const { viewport, card } = React.useContext(railContext);
  const offset = React.useSyncExternalStore(viewport.subscribe, viewport.getSnapshot);
  const { count, estimateSize, paddingStart, paddingEnd, getItemKey, rangeExtractor, overscan } = options;
  const size = estimateSize(0);
  const height = card.height;
  const total = count * size + paddingStart + paddingEnd;
  const scrollOffset = Math.min(offset, Math.max(0, total - height));
  const measurementsCache = React.useMemo(() => Array.from({ length: count }, (_, index) =>
    ({ index, key: getItemKey(index), start: paddingStart + index * size, size })), [count, getItemKey, paddingStart, size]);
  const startIndex = Math.max(0, Math.floor((scrollOffset - paddingStart) / size));
  const endIndex = Math.min(count - 1, Math.ceil((scrollOffset + height - paddingStart) / size));
  return React.useMemo(() => ({
    options, scrollOffset, scrollRect: { height }, measurementsCache,
    getTotalSize: () => total,
    getVirtualItems: () => count ? rangeExtractor({ startIndex, endIndex, overscan, count })
      .map(index => measurementsCache[index]) : [],
    scrollBy: delta => viewport.set(Math.max(0, Math.min(viewport.getSnapshot() + delta, total - height))),
    measureElement: noop,
    containerRef: noop,
  }), [options, scrollOffset, height, measurementsCache, total, count,
    rangeExtractor, startIndex, endIndex, overscan, viewport]);
}

export function createTurnNavigation(host) {
  const { jsx, styleFor } = host;
  let Rail;
  const react = {
    ...React,
    forwardRef(render) {
      const component = React.forwardRef(render);
      if (render.name === 'TurnNavigatorRail') Rail = component;
      return component;
    },
    memo(component, equal) {
      const memoized = React.memo(component, equal);
      if (component === Rail) Rail = memoized;
      return memoized;
    },
  };

  function RailElement({ tag, original }) {
    const { card, viewport } = React.useContext(railContext);
    const offset = Math.min(React.useSyncExternalStore(viewport.subscribe, viewport.getSnapshot),
      Math.max(0, card.items.length * rowHeight + endPadding - card.height));
    const { height, previewWidth } = card;
    const props = { ...original };
    // The locked CSS module positions the rail against the Web chat viewport.
    // GPUI places the same rail beside its native transcript instead.
    const part = props.className.split(/\s+/)[0].slice('SNx2jG_'.length);
    switch (part) {
      case 'slot':
        props.style = { position: 'relative', width: 28, height, padding: [0] };
        break;
      case 'frame':
      case 'scroller':
      case 'marks':
        props.style = { position: 'relative', width: 28, height, left: 0, scroll: false,
          clip: part === 'marks' };
        break;
      case 'mark': {
        const mark = styleFor(props.className, ':before');
        props.style = { width: 28, top: 1 + rowHeight * Number(props['data-index']) - offset };
        props.children = jsx('span', { 'aria-hidden': true, style: {
          ...mark, top: 4, width: mark.width * (mark.scaleX ?? 1),
        } });
        break;
      }
      case 'preview': {
        const center = Number.parseFloat(props.style['--turn-preview-center']);
        props.style = { left: 38, top: Math.max(0, Math.min(center - 50, height - 100)),
          width: previewWidth, maxHeight: 100, flexDirection: 'column', gap: 4,
          backgroundColor: host.token('--dsw-alias-bg-layer-2'), borderColor: host.token('--dsw-alias-border-l1') };
        break;
      }
      case 'previewPrompt':
        props.style = { fontSize: 13, fontWeight: 500, flattenText: true };
        break;
      case 'previewResponse':
        props.style = { fontSize: 12, flattenText: true };
        break;
    }
    return jsx(tag, props);
  }

  function ChatViewportElement({ tag, original }) {
    const view = React.useContext(nativeChatContext);
    if (!view) return jsx(tag, original);
    if (original.className === 'V4vHZW_root') return null;
    // The original browser viewport jumps its DOM scrollport. The GPUI list
    // owns that positioning and the follow state for this mount.
    return jsx(tag, {
      ...original, 'data-dshr-seat': latestButtonSeat, title: original['aria-label'],
      style: { ...original.style, position: 'relative', margin: [0], width: 34, height: 34,
        flexDirection: 'row', alignItems: 'center', justifyContent: 'center', radius: 17,
        padding: [0], backgroundColor: host.token('--dsw-alias-button-floating-fill'),
        hoverColor: host.token('--dsw-alias-button-floating-hover') },
      onClick: () => host.invoke(view, 'tools', 'returnToLatest'),
    });
  }

  const render = (tag, props, key) => {
    if (typeof tag === 'string' && props.className?.startsWith('SNx2jG_')) {
      return jsx(RailElement, { tag, original: props }, key);
    }
    if (props.className === 'V4vHZW_root' || props.className === 'V4vHZW_toBottom') {
      return jsx(ChatViewportElement, { tag, original: props }, key);
    }
    return jsx(tag, props, key);
  };
  const services = {
    react,
    'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    '@tanstack/react-virtual': { useVirtualizer, defaultRangeExtractor },
  };

  function Navigation({ view, card }) {
    const snapshot = card.navigation;
    const viewport = view.navigationViewport;
    const items = React.useMemo(() => snapshot.items.map(entry => ({
      ...entry, anchor: { kind: 'loaded', key: entry.seq },
    })), [snapshot.items]);
    if (!Rail) throw new Error('Original turn navigator was not registered');
    return jsx('div', { 'data-dshr-seat': card.key, children: jsx(railContext.Provider, {
      value: { viewport, card: snapshot },
      children: jsx(Rail, { items, activeTurn: snapshot.active, busyTurn: snapshot.busy,
        onNavigate: item => host.invoke(view, 'tools', 'navigateTurn', { turn: item.turn, seq: item.seq }),
        t: view.chatLocale }),
    }) });
  }

  function mountLatestControl(entry, locale) {
    const t = locale.bind(entry.descriptor.locale);
    const useSession = select => select({ openState: 'open', pendingSubmissions: empty });
    const useChat = select => select(emptyChat);
    const useConversation = select => select({ views: { grouped: noop } });
    const usePresentation = select => select({ mode: 'standard' });
    const useContextMenu = () => ({ getTriggerProps: noop });
    const useInteractionIds = select => select(empty);
    return function LatestControl({ view, card }) {
      const { position } = card.latestControl;
      const chatScroll = React.useMemo(() => ({ read: () => position, save: noop }), [position]);
      return jsx('div', { 'data-dshr-seat': card.key, children: jsx(nativeChatContext.Provider, { value: view,
        children: jsx(entry.component, {
          t, sessionId: view.session, useSession, useChat, useConversation, usePresentation, useContextMenu,
          useInteractionIds, chatScroll, useProjection: noop, renderSlot: noop,
          useSessions: select => select({ projectionsBySession: {}, byId: { [view.session]: { cwd: view.workspace } } }),
        }, position === null ? 'tail' : 'history'),
      }) });
    };
  }

  return { services, Navigation, mountLatestControl, viewport: () => createSnapshotStore(0) };
}
