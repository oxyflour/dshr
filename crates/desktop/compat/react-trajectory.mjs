import * as React from 'react';
import { verified } from './react-assets.mjs';
import { runInNewContext } from 'node:vm';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { registerConversationClient } from './react-work-docks.mjs';

const seat = 'conversation.view';
const selectStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
const noop = () => {};

function virtualizerFromFrontend(frontend, archive) {
  const current = globalThis.dshrClients03;
  if (current) frontend = verified(archive,
    'dsh/node_modules/@deepseek-ai/dsh-client-ui-react/lib/client.react-virtual.js',
    '3c3081b22444673ba8523e1f02b10400fa273eaf2fa902fd5aeca0c3a059701d');
  const start = frontend.indexOf(current ? 'function createLazyMeasurementsView(' : 'function nN(e,t,r)');
  const end = frontend.indexOf(current ? 'var esm_exports=' : 'const Z0=typeof document', start);
  // Use the locked frontend's TanStack core with GPUI scroll metrics.
  const Virtualizer = runInNewContext(frontend.slice(start, end) + (current ? ';Virtualizer' : ';Ow'));
  return options => {
    const [, refresh] = React.useReducer(value => value + 1, 0);
    const [virtualizer] = React.useState(() => new Virtualizer(options));
    virtualizer.setOptions({
      observeElementRect: (instance, publish) => {
        const { scrollElement } = instance;
        // React runs layout effects before GPUI can report the first content
        // extent. Resolve the end anchor once, when the pane can actually scroll.
        let anchorPending = instance.options.anchorTo === 'end';
        const report = () => {
          const { clientWidth: width, clientHeight: height } = scrollElement;
          if (height <= 0) return;
          publish({ width, height });
          if (anchorPending && instance.options.count && scrollElement.scrollHeight > height) {
            anchorPending = false;
            instance.scrollToEnd({ behavior: 'auto' });
          }
        };
        report();
        return scrollElement.observeGeometry(report);
      },
      observeElementOffset: ({ scrollElement }, publish) => {
        const report = () => publish(scrollElement.scrollTop, false);
        report();
        return scrollElement.observeGeometry(report);
      },
      scrollToFn: (top, { adjustments = 0 }, { scrollElement }) => {
        if (scrollElement) scrollElement.scrollTop = top + adjustments;
      },
      onChange: refresh,
      ...options,
    });
    React.useLayoutEffect(() => virtualizer._didMount(), [virtualizer]);
    React.useLayoutEffect(() => virtualizer._willUpdate());
    return virtualizer;
  };
}

export function createTrajectoryClient(host, archive) {
  const { jsx, primitives } = host;
  const slots = createSlots([seat]);
  const { ctx, locale } = registerConversationClient(host, slots, archive);
  let resolveHooks;
  ctx.uiSession.provide = ({ resolve }) => { resolveHooks = resolve; };
  ctx.sessions.binding = session => host.current?.session === session ? host.current.owner : undefined;
  const retained = createSnapshotStore({ retainedFacets: { conversation: 1 } });
  ctx.sessions.retainInfo = () => retained;
  ctx.logger = { warn: noop };
  // Persisted results already arrive through the session event feed.
  ctx.remote = { $stream: () => ({ async *[Symbol.asyncIterator]() {}, dispose: async () => {} }) };
  ctx.uiConversation.imageUrl = async (_, attachment) => 'dshr-tool-image:' + attachment.attachmentId;
  ctx.uiConversation.peekImageUrl = (_, attachment) => 'dshr-tool-image:' + attachment.attachmentId;

  function fraction(value) {
    const parsed = Number.parseFloat(value);
    return Number.isFinite(parsed) ? parsed / 100 : undefined;
  }

  function render(tag, props, key) {
    if (typeof tag !== 'string') return jsx(tag, props, key);
    const classes = props.className?.split(/\s+/) ?? [];
    let style = props.style;
    const tableScroll = props['data-trajectory-scroll'] !== undefined;
    const positioned = tableScroll || typeof props.onPointerMove === 'function' || typeof props.onPointerDown === 'function'
      || props['data-record-index'] !== undefined;
    if (classes.some(name => ['eciBTa_root', 'eciBTa_ledger'].includes(name))) {
      style = { ...style, flexDirection: 'column', flexGrow: true, heightFraction: null, minHeight: 0, fullWidth: true,
        zIndex: null };
    }
    if (classes.some(name => ['Wd4N7W_root', 'tzG23a_root'].includes(name))) style = { ...style, zIndex: null };
    if (classes.includes('xeixwq_overviewPreview')) style = { ...style, scroll: true };
    if (classes.includes('xeixwq_split')) style = { ...style, flexDirection: 'row', minHeight: 0, flexGrow: true };
    if (classes.includes('xeixwq_details')) style = { ...style, widthFraction: .4, maxWidth: 440, flexNone: true };
    if (classes.includes('Wd4N7W_search')) style = { ...style, width: 164, flexNone: true };
    if (classes.includes('Wd4N7W_searchInput')) style = { ...style, flexGrow: true, minHeight: 22 };
    if (classes.includes('Wd4N7W_toggle')) style = { ...style, flexDirection: 'row', alignItems: 'center', gap: 4, padding: [1, 5] };
    if (classes.includes('tzG23a_labels')) style = { ...style, width: 44, padding: [3, 4], flexNone: true, flexDirection: 'column', gap: 3 };
    if (classes.includes('tzG23a_track')) style = { ...style, flexGrow: true, clip: true };
    if (style?.['--trajectory-domain-width']) style = { ...style, fullWidth: false,
      leftFraction: fraction(style['--trajectory-domain-left']), widthFraction: fraction(style['--trajectory-domain-width']) };
    if (style?.['--trajectory-span-width']) {
      const colors = { system: '--dsw-alias-label-tertiary', user: '--dsw-alias-label-secondary',
        message: '--dsw-alias-state-business-primary', tool: '--dsw-alias-state-warn-primary' };
      const kind = props['data-timeline-span'];
      style = { ...style, top: Number(style['--trajectory-span-lane']) * 14, minWidth: 2,
        leftFraction: fraction(style['--trajectory-span-left']), widthFraction: fraction(style['--trajectory-span-width']),
        backgroundColor: host.token(colors[kind] ?? colors.system) };
    }
    if (style?.['--trajectory-turn-left']) style = { ...style, leftFraction: fraction(style['--trajectory-turn-left']) };
    if (style?.['--trajectory-hover-left']) style = { ...style, leftFraction: fraction(style['--trajectory-hover-left']) };
    if (style?.['--trajectory-selection-left']) style = { ...style,
      leftFraction: fraction(style['--trajectory-selection-left']), widthFraction: fraction(style['--trajectory-selection-width']) };
    if (tableScroll) style = { ...style, flexDirection: 'column', flexGrow: true, minHeight: 0, scroll: true };
    if (['table', 'thead', 'tbody'].includes(tag)) style = { ...style, flexDirection: 'column', fullWidth: true };
    if (tag === 'colgroup') return null;
    if (tag === 'tr') style = { ...style, flexDirection: 'row', fullWidth: true, flexNone: true,
      backgroundColor: props['data-selected'] && host.token('--dsw-alias-interactive-bg-selected') || undefined };
    if (tag === 'th' || tag === 'td') {
      const event = classes.includes('xeixwq_event');
      const height = Number.parseFloat(style?.['--trajectory-virtual-spacer-height']);
      style = { ...style, flexGrow: !event, flexNone: event, width: event ? 101 : undefined, clip: true,
        height: Number.isFinite(height) ? height : undefined, padding: Number.isFinite(height) ? [0] : [3, 6] };
    }
    const attributes = Object.fromEntries(['data-record-index', 'data-timeline-focus', 'data-timeline-record-index']
      .filter(name => props[name] !== undefined).map(name => [name, String(props[name])]));
    return jsx(tag, { ...props, style,
      'data-dshr-measure': positioned || classes.includes('xeixwq_overviewPreview'),
      'data-dshr-pointer-target': props['data-timeline-record-index'] !== undefined,
      'data-dshr-selector-attributes': Object.keys(attributes).length ? attributes : undefined,
      'data-dshr-native-slot': tableScroll ? 'trajectory-scroll' : undefined }, key);
  }

  function JsonTree({ data, label, className, stringWrapping }) {
    return jsx(primitives.CodeBlock, { code: JSON.stringify(data, null, 2), className,
      toolbarLabels: { codeLabel: label }, wrap: stringWrapping?.getDefault() });
  }
  const plugin = host.load({
    trajectory: '1ecf2b126f8cd60deec659314a43194dbc51fb622078027f663a1d4fe5895bbf',
  }, { services: {
    'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    '@tanstack/react-virtual': { useVirtualizer: virtualizerFromFrontend(host.frontend, archive) },
  }, components: {
    JsonTree,
    extractMarkdownPlainText: text => text.replace(/!?(?:\[([^\]]*)\])\([^)]*\)/gu, '$1').replace(/[`*_~]/gu, ''),
    writeClipboard: async text => {
      if (host.current) host.emit(host.current, 'copy', { text });
      return true;
    },
  } }).get('trajectory');
  plugin.apply(ctx);
  const entry = slots.get(seat, 'trajectory');

  function show(message) {
    const view = host.open(message);
    const feed = createSnapshotStore({ revision: 0, entries: [], hasMore: false, change: { kind: 'replace' } });
    const session = createSnapshotStore({ openState: 'loading', loadingOlder: false, hasMore: false });
    let pending = null;
    function loadOlder() {
      if (!pending) {
        pending = Promise.withResolvers();
        session.update(state => { state.loadingOlder = true; });
        host.emit(view, 'loadOlder');
      }
      return pending.promise;
    }
    view.owner = {
      sessionId: view.session,
      eventSource: feed,
      ctx: { effect: run => {
        const dispose = run();
        view.disposers.push(dispose);
        return dispose;
      } },
      session: { loadOlder },
    };
    view.disposers.push(() => pending?.resolve());
    view.update = ({ events, hasMore, change = 'replace', loading = false }) => {
      const previous = feed.getSnapshot();
      const entries = events.map(event => ({ type: 'durable', event }));
      const all = change === 'append' ? previous.entries.concat(entries)
        : change === 'prepend' ? entries.concat(previous.entries) : entries;
      feed.set({ revision: previous.revision + 1, entries: all, hasMore, change: { kind: change, entries } });
      if (change !== 'append') {
        pending?.resolve();
        pending = null;
      }
      session.set({ openState: loading ? 'loading' : 'ready', loadingOlder: pending !== null, hasMore });
    };
    const { hooks: { duration }, ...services } = entry.descriptor.inject(view.session);
    const { hooks: { trajectory } } = resolveHooks(view.owner);
    const renderSlot = (name, { images, loadImage }) => name === 'conversation.trajectory.images' && images.map(image =>
      jsx('img', { src: loadImage.peek(image.attachment), alt: image.label,
        style: { width: 36, height: 36, objectFit: 'contain' } }, image.attachment.attachmentId));
    function View() {
      return jsx(entry.component, { ...services, t: locale.bind(entry.descriptor.locale), renderSlot,
        useSession: select => selectStore(session, select), useTrajectory: select => selectStore(trajectory, select),
        useDuration: select => selectStore(duration, select), completeViewRequest: noop });
    }
    host.mount(view, jsx(View, {}));
  }

  return { receive(message) {
    if (message.kind === 'show') return show(message);
    const view = host.current;
    if (!view || message.serial !== view.serial) return;
    if (message.kind === 'close') return host.close();
    if (message.kind === 'history') return view.update(message);
    host.dispatch(view, message);
  } };
}
