import * as React from 'react';
import { bindCordisEntry, loadCordisClient } from './react-cordis.mjs';
import { createSlots, createSnapshotStore } from './react-host.mjs';

export const cordisPanelSeat = 'sidebar.cordis';
const footerSlot = 'sidebar.footer.action';
const noop = () => {};
// GPUI positions the panel relative to its anchor, independent of browser pixels.
const viewport = { height: 0 };
const failure = message => ({ ok: false, error: { code: 'unavailable', message } });

export function registerCordisPanel(host) {
  const { jsx, token } = host;
  let client;
  function render(tag, props, key) {
    const classes = props.className?.split(/\s+/) ?? [];
    if (tag === 'div' && classes.some(name => name.endsWith('_layer')) && props.ref) {
      return jsx(tag, { ...props, 'data-dshr-seat': cordisPanelSeat,
        style: { ...props.style, anchorName: cordisPanelSeat } }, key);
    }
    if (props['data-cordis-panel'] !== undefined) {
      return jsx(tag, { ...props, 'data-dshr-portal': true, 'data-dshr-anchored-menu': true,
        onKeyDown(event) {
          host.dismissAnchoredOnEscape(event, event.currentTarget.parentElement?.querySelector('[data-cordis-badge]'));
        }, style: { position: 'relative', positionAnchor: cordisPanelSeat, positionAbove: true,
          width: 420, maxHeight: 360, backgroundColor: token('--dsw-alias-bg-layer-2'),
          borderColor: token('--dsw-alias-border-l1') } }, key);
    }
    if (props['data-cordis-badge'] !== undefined) {
      return jsx(tag, { ...props, style: { ...props.style, fullWidth: true, margin: [0],
        ...(props['data-active'] ? { backgroundColor: token('--dsw-alias-interactive-bg-hover') } : {}) } }, key);
    }
    if (tag === 'div' && classes.some(name => name.endsWith('_body'))) {
      return jsx(tag, { ...props, style: { ...props.style, maxHeight: 310, scroll: true } }, key);
    }
    return jsx(tag, props, key);
  }

  function attach(view, locale) {
    // The original layout effect waits for a ref. GPUI measures the anchor and
    // places the portal with its live window bounds.
    client ??= loadCordisClient(host, render, { innerHeight: 0 });
    const slots = createSlots([footerSlot]);
    const loaded = createSnapshotStore([]);
    const activeRuns = createSnapshotStore(new Map());
    const request = (command, selection) => host.requestAction(view, 'cordisPanel', { command, selection },
      selection === undefined ? undefined : { session: selection })
      .then(result => result ?? failure('Cordis 操作已结束或连接不可用。'));
    const act = command => request(command, view.state.getSnapshot().selected ?? null);
    client.apply({
      slots, locale, effect(run) {
        const dispose = run();
        if (typeof dispose === 'function') view.disposers.push(dispose);
      }, on: () => noop,
      remote: { $on: () => noop, dynamicCordisRunner: {
        async inventory() {
          const result = await request({ kind: 'inventory' });
          return host.current === view ? result : { ok: true, value: [] };
        },
        stopFromPanel: (agentId, pluginId) => act({ kind: 'stop', agentId, pluginId }),
        undefineFromPanel: (agentId, pluginId) => act({ kind: 'remove', agentId, pluginId }),
      } },
      dynamicCordisRunner: {
        ...loaded, activeRuns, lastRunError: createSnapshotStore(new Map()), renderFailures: createSnapshotStore(new Map()),
        reconcileApprovals(rows) {
          activeRuns.set(new Map(rows.filter(row => row.latestRun?.status === 'awaiting-approval'
            && row.latestRun.approvalRequestId).map(row => [row.pluginId, {
            ...row.latestRun, agentId: row.agentId, phase: 'awaiting-approval', requestId: row.latestRun.approvalRequestId,
          }])));
        },
        async decline(requestId) {
          const result = await act({ kind: 'decline', requestId });
          if (!result.ok || !result.value?.accepted) throw new Error(result.error?.message ?? '审批请求已失效。');
        },
        async approve(requestId, approveFutureVersions) {
          const pending = [...activeRuns.getSnapshot().values()].find(activity => activity.requestId === requestId);
          if (!pending) throw new Error('审批请求已失效。');
          if (pending.agentId !== view.state.getSnapshot().selected) {
            throw new Error('请先打开该插件所属会话，再批准 Client 运行。');
          }
          const result = await act({ kind: 'approve', requestId, approveFutureVersions });
          if (!result.ok || !result.value?.accepted) {
            throw new Error(result.error?.message ?? result.value?.message ?? '审批请求已失效。');
          }
        },
        async startUserRun({ agentId, pluginId, packageId, mode, hasClientHalf }) {
          if (hasClientHalf && view.state.getSnapshot().selected !== agentId) {
            return { ok: false, message: '请先打开该插件所属会话，再运行 Client 半部。' };
          }
          const result = await act({ kind: hasClientHalf ? 'runClient' : 'run', agentId, pluginId, packageId, mode });
          return result.ok ? result.value : { ok: false, message: result.error?.message ?? 'Cordis 请求失败。' };
        },
      },
    });
    const entry = bindCordisEntry(slots.get(footerSlot, 'cordis-panel'));
    return { ...entry, t: locale.bind(entry.descriptor.locale) };
  }

  function Panel({ entry, sessions }) {
    React.useEffect(() => {
      const timer = setInterval(entry.injected.onRefresh, 5000).unref();
      return () => clearInterval(timer);
    }, [entry]);
    return jsx(entry.component, { ...entry.injected, wide: true, t: entry.t,
      useDocumentPortal: () => React.Fragment, useDocumentViewport: () => viewport,
      useSessions: select => select(sessions) });
  }

  return (view, snapshot, locale) => {
    if (snapshot.cordisPanel !== true) return null;
    view.cordisPanel ??= attach(view, locale);
    return jsx(Panel, { entry: view.cordisPanel, sessions: snapshot.sessions }, cordisPanelSeat);
  };
}
