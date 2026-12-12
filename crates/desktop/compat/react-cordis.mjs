import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { createCordisCompartment } from './react-cordis-compartment.mjs';
import { createSessionProjectionReader } from './react-session-projections.mjs';

const toolSlot = 'tool.call.toolview';
const businessSlot = 'tool.view.cordis';
const names = new Set(['cordis_define', 'cordis_run', 'cordis_stop', 'cordis_undefine']);
const inventoryInterval = 5000;
const noClientPackages = Object.freeze([]);
const businessEvents = ['onClick', 'onChange', 'onKeyDown', 'onFocus', 'onBlur'];
const optionalText = value => typeof value === 'string' ? value : undefined;
const noop = () => {};

function includesCall(block, match) {
  return block != null && ((names.has(block.name) && match(block))
    || block.subCalls?.some(child => includesCall(child, match)));
}

function notifyRuntimes(view, message) {
  for (const runtime of view.cordis?.runtimes.values() ?? []) runtime.compartment.receive(message);
}

const observe = source => select => select(React.useSyncExternalStore(source.subscribe, source.getSnapshot));

export function loadCordisClient(host, render, windowGlobals) {
  return host.load({ cordis: 'b5cbb330efe5755010006f263ee57fba85a8380b9978a6d7a3def5bc62fdcd93' }, {
    services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render } },
    windowGlobals,
  }).get('cordis');
}

export function bindCordisEntry(entry, session) {
  const { hooks = {}, ...actions } = entry.descriptor.inject?.(session) ?? {};
  const bound = Object.fromEntries(Object.entries(hooks).map(([key, store]) =>
    [`use${key[0].toUpperCase()}${key.slice(1)}`, observe(store)]));
  return { ...entry, injected: { ...actions, ...bound } };
}

export function registerCordisCards(host, locale, archive) {
  const { jsx } = host;
  function render(tag, props, key) {
    if (tag === 'pre') {
      return jsx(tag, { ...props, style: { ...props.style, monospace: true, maxHeight: 260,
        scroll: true, fullWidth: true } }, key);
    }
    return jsx(tag, props, key);
  }
  let client;

  function BusinessView({ runtime, pluginId, packageId, pluginRunId, fallback }) {
    const key = React.useId();
    const [frame, setFrame] = React.useState(null);
    const scopedStyle = React.useMemo(() => host.scopedCss(frame?.styles ?? [], frame?.themeTokens), [frame]);
    React.useEffect(() => {
      runtime.views.set(key, setFrame);
      runtime.compartment.receive({ kind: 'render', key, owner: { pluginId, packageId, pluginRunId } });
      return () => {
        runtime.views.delete(key);
        runtime.compartment.receive({ kind: 'closeView', key });
      };
    }, [key, runtime, pluginId, packageId, pluginRunId]);
    function project(node) {
      if (typeof node?.text === 'string') return node.text;
      if (!Number.isSafeInteger(node?.id) || !Array.isArray(node.children)) return null;
      const tag = ['button', 'input', 'textarea', 'p', 'span', 'strong', 'em', 'pre', 'ol', 'ul', 'li']
        .includes(node.tag) ? node.tag : 'div';
      const textInput = tag === 'input' || tag === 'textarea';
      const event = (name, fields) => runtime.compartment.receive({ kind: 'event', key, node: node.id, event: name, fields });
      const events = Object.fromEntries(businessEvents.filter(name => (textInput && name === 'onChange')
        || (Array.isArray(node.eventNames) && node.eventNames.includes(name))).map(name => [name, native => event(name, {
        key: native.key, shiftKey: native.shiftKey, ctrlKey: native.ctrlKey, value: native.inputValue ?? native.target?.value,
        editRevision: native.editRevision,
      })]));
      return jsx(tag, { ...events, 'aria-label': optionalText(node.label), title: optionalText(node.title),
        role: optionalText(node.role), disabled: node.disabled === true || textInput && node.readOnly === true,
        value: optionalText(node.value),
        'data-dshr-native-slot': textInput ? 'cordis-text' : undefined,
        'data-dshr-input-edit': textInput ? node.editRevision : undefined,
        placeholder: optionalText(node.placeholder), style: scopedStyle(optionalText(node.className), node.style),
        children: node.children.map(project),
      }, node.id);
    }
    return frame?.tree ? project(frame.tree) : fallback;
  }

  function forView(view) {
    client ??= loadCordisClient(host, render);
    const slots = createSlots([toolSlot]);
    const refreshers = new Set();
    const activeRuns = createSnapshotStore(new Map());
    const loaded = createSnapshotStore(noClientPackages);
    const runtimes = new Map();
    const projections = createSessionProjectionReader(view.session, async signal => {
      const result = await host.request(view, 'cordisProjectionConnection', {}, { signal });
      return result?.ok ? result.value : undefined;
    });
    const resumed = new Set();
    let inventoryRead = 0;
    let successfulInventoryRead = 0;
    let themeRequests = Promise.resolve();
    const callSeats = new Set();
    let timer;
    function pause() {
      clearInterval(timer);
      timer = undefined;
    }
    view.disposers.push(pause);
    view.disposers.push(() => { for (const runtime of runtimes.values()) stopRuntime(runtime); });

    const publishLoaded = () => loaded.set([...runtimes.values()].filter(runtime => runtime.ready)
      .map(runtime => runtime.identity));
    function stopRuntime(runtime) {
      if (runtimes.get(runtime.identity.pluginId) !== runtime) return;
      runtimes.delete(runtime.identity.pluginId);
      for (const watch of runtime.projections.values()) watch.release();
      runtime.projections.clear();
      for (const reply of runtime.replies.splice(0)) reply({ ok: false, message: 'Cordis Client was unloaded' });
      runtime.compartment.receive({ kind: 'dispose' });
      runtime.compartment.close();
      publishLoaded();
    }

    function watchProjection(runtime, key, active) {
      if (typeof key !== 'string') return;
      const watch = runtime.projections.get(key);
      if (active) {
        if (watch) { watch.count++; return; }
        const release = projections.subscribe(key, value => queueMicrotask(() => {
          if (runtime.projections.has(key)) runtime.compartment.project(key, value);
        }));
        runtime.projections.set(key, { count: 1, release });
      } else if (watch && --watch.count === 0) {
        runtime.projections.delete(key);
        watch.release();
      }
    }

    async function invokeRuntime(runtime, output) {
      const { pluginId, pluginRunId } = runtime.identity;
      const { request, method, args } = output;
      if (output.pluginId !== pluginId || output.pluginRunId !== pluginRunId
        || !Number.isSafeInteger(request) || typeof method !== 'string') return;
      const result = await host.request(view, 'cordisClientInvoke', { pluginId, pluginRunId, method, args: args ?? null });
      if (host.current !== view || runtimes.get(pluginId) !== runtime) return;
      if (result?.ok && result.value?.ok) {
        runtime.compartment.receive({ kind: 'reply', request, ok: true, result: result.value.value });
      } else {
        const error = result?.ok ? result.value : result?.error;
        const message = [error?.code, error?.message].filter(value => typeof value === 'string').join(': ');
        runtime.compartment.receive({ kind: 'reply', request, ok: false,
          error: message || 'Cordis Host 调用暂不可用。' });
      }
    }

    function requestTheme(edits = [], runtime) {
      const pending = themeRequests.then(async () => {
        if (host.current !== view || (runtime && runtimes.get(runtime.identity.pluginId) !== runtime)) return false;
        const result = await host.request(view, 'cordisThemeSettings', { edits });
        if (host.current !== view) return false;
        const section = result?.ok ? result.value : result?.section;
        if (section) notifyRuntimes(view, { kind: 'themeSettings', section });
        return result?.ok === true;
      });
      themeRequests = pending;
      return pending;
    }

    function resumeAuthorized(inventory) {
      const pending = new Set();
      for (const row of inventory) {
        const attempt = row.latestRun;
        if (row.agentId === view.session && attempt?.requiresApproval === false
          && ['starting-host', 'client-pending'].includes(attempt.status)
          && typeof attempt.approvalRequestId === 'string') pending.add(attempt.approvalRequestId);
      }
      for (const request of resumed) if (!pending.has(request)) resumed.delete(request);
      for (const approvalRequestId of pending) {
        if (resumed.has(approvalRequestId)) continue;
        resumed.add(approvalRequestId);
        void host.request(view, 'cordisClientResume', { approvalRequestId }).then(result => {
          if (!result?.ok || !result.value?.accepted) resumed.delete(approvalRequestId);
        });
      }
    }

    function loadRuntime(message) {
      const { request, half } = message;
      const answer = result => host.emit(view, 'cordisClientLoaded', { request, result });
      if (half?.agentId !== view.session) return answer({ ok: false, message: 'Cordis Client session has changed' });
      const { pluginId, packageId, pluginRunId, name } = half;
      if (![pluginId, packageId, pluginRunId, name, half.code].every(value => typeof value === 'string' && value.length)) {
        return answer({ ok: false, message: 'Cordis Client source is incomplete' });
      }
      const previous = runtimes.get(pluginId);
      if (previous?.identity.pluginRunId === pluginRunId) {
        if (previous.result) return answer(previous.result);
        previous.replies.push(answer);
        return;
      }
      if (previous) stopRuntime(previous);
      const runtime = { identity: { pluginId, packageId, pluginRunId, name }, views: new Map(), projections: new Map(), replies: [answer],
        inventoryFrom: inventoryRead + 1 };
      try {
        runtime.compartment = createCordisCompartment(archive, output => {
          if (host.current !== view || runtimes.get(pluginId) !== runtime) return;
          if (output.kind === 'frame' && Array.isArray(output.styles)) {
            const themeTokens = Object.fromEntries(Object.entries(output.themeTokens ?? {})
              .filter(([key, value]) => /^--[\w-]+$/.test(key) && typeof value === 'string'));
            runtime.views.get(output.key)?.({ ...output, themeTokens,
              styles: output.styles.filter(sheet => typeof sheet === 'string') });
          }
          if (output.kind === 'invoke') void invokeRuntime(runtime, output);
          if (output.kind === 'themeSettingsWrite' && Array.isArray(output.edits) && Number.isSafeInteger(output.request)) {
            void requestTheme(output.edits, runtime).then(ok => {
              if (host.current === view && runtimes.get(pluginId) === runtime) {
                runtime.compartment.receive({ kind: 'themeSettingsReply', request: output.request, ok });
              }
            });
          }
          if (output.kind === 'projectionWatch' || output.kind === 'projectionUnwatch') {
            watchProjection(runtime, output.key, output.kind === 'projectionWatch');
          }
          if (output.kind === 'result' && output.id === 'load') {
            runtime.result = output.result;
            runtime.ready = output.result.ok === true;
            publishLoaded();
            for (const reply of runtime.replies.splice(0)) reply(output.result);
            if (!runtime.ready) stopRuntime(runtime);
          }
          if (output.kind === 'runtimeError') {
            for (const reply of runtime.replies.splice(0)) reply({ ok: false, message: output.text });
            stopRuntime(runtime);
          }
        });
        runtimes.set(pluginId, runtime);
        runtime.compartment.receive({ kind: 'load', id: 'load', half,
          businessDeclaration: slots.get(toolSlot, 'cordis_run')?.descriptor.children?.[businessSlot],
          sessionStatus: view.sessionStatus,
          theme: view.theme ?? { dark: view.dark === true, fontSize: view.fontSize },
          themeSettings: message.themeSettings });
      } catch (error) {
        if (runtime.compartment) stopRuntime(runtime);
        answer({ ok: false, message: error.message });
      }
    }
    client.apply({
      slots, locale, effect: effect => {
        const dispose = effect();
        if (typeof dispose === 'function') view.disposers.push(dispose);
      }, on: () => noop,
      remote: {
        $on(event, callback) {
          if (event !== 'cordis/dynamic-package') return noop;
          refreshers.add(callback);
          return () => refreshers.delete(callback);
        },
        dynamicCordisRunner: {
          async inventory() {
            const read = ++inventoryRead;
            const result = await host.request(view, 'cordisInventoryRequest', {});
            if (host.current !== view) return { ok: true, value: [] };
            if (result?.ok) successfulInventoryRead = read;
            return result ?? { ok: false, error: { code: 'unavailable', message: 'Cordis 清单暂不可用' } };
          },
        },
      },
      dynamicCordisRunner: {
        ...loaded, activeRuns,
        reconcileApprovals(inventory) {
          for (const runtime of runtimes.values()) {
            if (successfulInventoryRead < runtime.inventoryFrom) continue;
            const row = inventory.find(row => row.pluginId === runtime.identity.pluginId);
            if (row?.activeRun?.pluginRunId !== runtime.identity.pluginRunId) stopRuntime(runtime);
          }
          activeRuns.set(new Map(inventory.filter(row => row.latestRun?.status === 'awaiting-approval')
            .map(row => [row.pluginId, { ...row.latestRun, phase: 'awaiting-approval' }])));
          resumeAuthorized(inventory);
        },
      },
    });

    const refresh = () => { for (const wake of refreshers) wake(); };
    const entries = new Map([...names].map(name => [name, bindCordisEntry(slots.get(toolSlot, name), view.session)]));
    return {
      entries, runtimes, loadRuntime, stopRuntime, refreshTheme: () => { if (runtimes.size) void requestTheme(); },
      track(key, block) {
        if (includesCall(block, () => true)) callSeats.add(key);
        else callSeats.delete(key);
        if (!callSeats.size) return pause();
        if (timer === undefined) timer = setInterval(refresh, inventoryInterval).unref();
        if (includesCall(block, call => call.kind === 'tool-result')) refresh();
      },
    };
  }

  return {
    entry(view, name) { return view.cordis?.entries.get(name); },
    track(view, key, block) {
      if (!view.cordis && includesCall(block, () => true)) view.cordis = forView(view);
      view.cordis?.track(key, block);
    },
    load(view, message) {
      view.cordis ??= forView(view);
      view.cordis.loadRuntime(message);
    },
    appearance(view) {
      notifyRuntimes(view, { kind: 'appearance', dark: view.dark, theme: view.theme });
      if (view.theme) view.cordis?.refreshTheme();
    },
    sessionStatus(view, status) {
      view.sessionStatus = status;
      notifyRuntimes(view, { kind: 'sessionStatus', status });
    },
    retract(view, message) {
      const runtime = view.cordis?.runtimes.get(message.pluginId);
      if (runtime?.identity.pluginRunId === message.pluginRunId) view.cordis.stopRuntime(runtime);
    },
    renderSlot(view, name, owner, options, fallback) {
      if (name !== businessSlot) return fallback();
      const runtime = view.cordis?.runtimes.get(owner.pluginId);
      if (runtime?.ready && runtime.identity.packageId === owner.packageId && runtime.identity.pluginRunId === owner.pluginRunId) {
        return jsx(BusinessView, { runtime, ...owner, fallback: options?.fallback }, owner.pluginRunId);
      }
      return options?.fallback;
    },
  };
}
