import * as React from 'react';
import { bindClientHooks } from './react-state.mjs';

// Keep the original review's file indices, hunk coordinates and line numbers.
// A native tree has a one MiB limit. Page the display, never the stored diff.
function pagesOf(diff) {
  if (!diff?.hunks?.length) return [diff];
  const pages = [];
  let page, count = 0, bytes = 0;
  for (const hunk of diff.hunks) {
    let oldStart = hunk.oldStart, newStart = hunk.newStart, part;
    for (const line of hunk.lines) {
      const cost = Buffer.byteLength(JSON.stringify(line));
      if (!page || count >= 80 || bytes + cost > 128 * 1024) {
        page = { ...diff, hunks: [] };
        pages.push(page);
        part = undefined;
        count = bytes = 0;
      }
      if (!part) {
        part = { ...hunk, oldStart, newStart, oldLines: 0, newLines: 0, lines: [] };
        page.hunks.push(part);
      }
      part.lines.push(line);
      if (!line.startsWith('+')) { oldStart++; part.oldLines++; }
      if (!line.startsWith('-')) { newStart++; part.newLines++; }
      count++;
      bytes += cost;
    }
  }
  return pages.length > 1 ? pages : [diff];
}

export function reviewControls(host) {
  const { jsx, primitives } = host;
  function Menu(props) {
    const [start, setStart] = React.useState(0);
    const limit = 48;
    const items = props.items.slice(start, start + limit);
    if (start) items.unshift({ id: 'previous', label: '上一页' });
    if (start + limit < props.items.length) items.push({ id: 'next', label: '下一页' });
    return jsx(primitives.Menu, { ...props, items, positionAnchor: 'review-selector',
      onSelect: id => id === 'previous' ? setStart(start - limit) : id === 'next' ? setStart(start + limit) : props.onSelect(id) });
  }
  return { Menu, PathLabel: ({ path }) => jsx('span', { title: path,
    style: { flexGrow: true, minWidth: 0, noWrap: true, clip: true }, children: path }) };
}

export function createReview(host, slots, locale, renderSlot) {
  const { jsx } = host;
  const entry = slots.get('sidebar.right.pane.tab', '@deepseek-ai/dsh-client-ui-deliverables');
  const { hooks, ...commands } = entry.descriptor.inject();
  const bindings = bindClientHooks(hooks);
  const t = locale.bind(entry.descriptor.locale);
  return function Review({ view, target }) {
    const { seq, turn, index, ticket } = target;
    const id = 'changes-review:' + ticket;
    const store = React.useMemo(() => {
      const store = entry.descriptor.store.create();
      store.actions.navigated(id, ticket, index);
      return store;
    }, [ticket]);
    const active = store.useStore(state => state.byTab[id]?.index);
    const controller = React.useMemo(() => new AbortController(), [ticket]);
    React.useEffect(() => () => controller.abort(), [controller]);
    const sessionId = view.session;
    const tab = { id, signal: controller.signal, navigation: { revision: ticket, params: { index } },
      contentId: 'dsh-resource://changes-review/session/' + encodeURIComponent(sessionId) + '/' + seq + '/' + turn,
      actions: { openResource(address) {
        if (!controller.signal.aborted) host.invoke(view, 'tools', 'reviewResource', { ticket, seq, index: active, address });
      } } };
    const url = 'api/changes.diff?' + new URLSearchParams({ sessionId, seq: String(seq), index: String(active) });
    const diff = bindings.useChangesDiff(rows => rows[url]);
    const pages = React.useMemo(() => pagesOf(diff), [diff]);
    const [cursor, move] = React.useState({});
    const page = cursor.diff === diff ? cursor.page : 0;
    const button = (label, at) => jsx(host.primitives.Button, { variant: 'outline', 'aria-label': label, children: label,
      disabled: at < 0 || at >= pages.length, onClick: () => move({ diff, page: at }) }, label);
    return jsx('div', { 'data-dshr-seat': id, style: { fullWidth: true, flexGrow: true, minHeight: 0, flexDirection: 'column' },
      children: [
        pages.length > 1 && jsx('div', { style: { flexDirection: 'row', alignItems: 'center', gap: 8 },
          children: [button('上一页', page - 1), jsx('span', { children: (page + 1) + ' / ' + pages.length }),
            button('下一页', page + 1)] }, 'paging'),
        jsx(entry.component, { ...commands, ...bindings, t, renderSlot, sessionId,
          useTabInfo: () => ({ tab }), useStore: store.useStore, actions: store.actions,
          useSession: select => select({ cwd: view.workspace }),
          useProjection: (_key, select) => select ? select(undefined) : undefined,
          useSessions: select => select({ projectionsBySession: {}, byId: { [sessionId]: { cwd: view.workspace } } }),
          useChangesDiff: select => select({ [url]: pages[page] }),
        }, 'review'),
      ] });
  };
}
