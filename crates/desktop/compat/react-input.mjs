import { bindClientHooks } from './react-state.mjs';
import { createClientContext, createClientInstaller, Service } from './react-client-context.mjs';
import * as React from 'react';
import { flushSync } from '@gpuix/react';
import { createLocale, createSlots, createSnapshotStore } from './react-host.mjs';
import { clientKey, inputClients } from './react-registry.mjs';
const inputSeats = {
  'conversation.input.overlay': 'overlay',
  'conversation.input.model': 'model',
  'conversation.input.permission': 'permission',
  'conversation.hero.agentPreset': 'agentPreset',
  'conversation.session.header.actions': 'agentLabel',
};
const modelOptions = 'conversation.input.model.options';
const modelPane = 'conversation.input.model.pane';
const overlay = 'shell.overlay';
const teamDialogSeat = 'teamDialog';

function inputPopupFlow(node) {
  if (!node?.children.length) return node;
  const inFlow = node => {
    const { position, fill, left, top, right, bottom, viewportMinWidth, ...style } = node.style ?? {};
    return { ...node, style: { ...style, fullWidth: true } };
  };
  if (node.portal) return { ...inFlow(node), children: node.children.map(child => {
    if (child.style?.position !== 'fixed') return child;
    const panel = inFlow(child);
    return { ...panel, children: panel.children.map(list => {
      // DSH-ADAPT[team-switch] 模型、权限弹层中直接含 switch 的行都会命中。
      // “启用智能体团队协作”曾测得 0 × 180。保留帮助按钮和开关宽度，标签单行裁剪。
      if (list.children.some(child => child.domRole === 'switch')) {
        return { ...list, style: { ...list.style, fullWidth: true, flexNone: true },
          children: list.children.map(label => label.tag !== 'span' ? label : {
            ...label, style: { ...label.style, flexGrow: true },
            children: label.children.map(part => part.tag !== 'span' ? part : {
              ...part, style: { ...part.style, noWrap: true, clip: true, minWidth: 0 },
            }),
          }) };
      }
      // DSH-ADAPT[input-list] 模型、权限弹层中的 menu 或直接含 menuitemradio 的列表。
      // 模拟浏览器块级排列，搜索结果和推理等级逐行滚动，避免把行压扁。
      if (list.domRole !== 'menu' && !list.children.some(row => row.domRole === 'menuitemradio')) return list;
      return { ...list, style: { ...list.style, fullWidth: true, flexDirection: 'column', minHeight: 0, scroll: true },
        children: list.children.map(row => ({ ...row, style: { ...row.style, flexNone: true, fullWidth: true } })) };
    }) };
  }) };
  return { ...node, children: node.children.map(inputPopupFlow) };
}

export function createInputClient(host, connect) {
  const { jsx, emit } = host;
  const InputPortal = ({ children }) => jsx('div', { 'data-dshr-portal': true, children });
  const load = pins => host.load(pins, {
    services: { '@deepseek-ai/cordis': { Service } },
  });
  const clients = new Map();
  function applyEdit(view, event, payload) {
    const span = payload.span ?? payload.guard?.span;
    if (!span || span.draftRev !== view.track?.revision || view.edited === span.draftRev) return false;
    view.edited = span.draftRev;
    host.invoke(view, 'input', 'edit', {
      revision: span.draftRev, start: span.start, end: span.end, event,
      text: payload.text ?? payload.claim?.token,
      reference: payload.reference,
    });
    return true;
  }

  function mount(view, remoteHost) {
    if (view !== host.current) return;
    const id = view.session;
    const locale = createLocale({ english: true });
    const slots = createSlots([...Object.keys(inputSeats), modelOptions, modelPane, overlay]);
    const byId = Object.create(null);
    const projectionsBySession = Object.create(null);
    const sessionList = createSnapshotStore({ byId, projectionsBySession });
    const retainInfo = createSnapshotStore({ retainedBy: { mainView: 1 } });
    const developerTools = createSnapshotStore(false);
    const codingToolsSettings = createSnapshotStore({});
    const emptySettings = { ...createSnapshotStore({}), set: async () => true };
    const empty = { ok: true, value: [] };
    const modelState = (next = view.controls?.model) => ({
      next, lastUsed: view.controls?.modelUsed ? view.controls.model : null,
    });
    const teamState = () => typeof view.controls?.teamEnabled === 'boolean'
      ? { enabled: view.controls.teamEnabled } : undefined;
    const model = createSnapshotStore(modelState());
    const team = createSnapshotStore(teamState());
    const permission = createSnapshotStore(view.controls?.permission
      ? { currentValue: view.controls.permission } : undefined);
    const emptyFace = createSnapshotStore(undefined);
    const projections = { modelSelection: model, permissions: permission, agentTeam: team, workingDirectory: emptyFace };
    let defaultPreset;
    const reflectAgentPreset = (preset = view.controls?.agentPreset ?? defaultPreset) => {
      const blank = view.controls?.agentPresetLocked !== true;
      if (byId[id]?.blank === blank && byId[id]?.projectionValues?.agentPreset === preset) return;
      byId[id] = { id, blank, retainedBy: retainInfo.getSnapshot().retainedBy,
        projectionValues: { agentPreset: preset } };
      sessionList.set({ byId, projectionsBySession });
    };
    view.reflect = () => {
      const next = modelState();
      if (JSON.stringify(model.getSnapshot()) !== JSON.stringify(next)) model.set(next);
      const mode = teamState();
      if (team.getSnapshot()?.enabled !== mode?.enabled) team.set(mode);
      const value = view.controls?.permission;
      if (permission.getSnapshot()?.currentValue !== value) permission.set(value ? { currentValue: value } : undefined);
      const codingTools = view.controls?.codingTools === true;
      if (codingTools !== developerTools.getSnapshot()) {
        codingToolsSettings.set({ value: { enabled: codingTools } });
        developerTools.set(codingTools);
      }
      reflectAgentPreset();
    };
    const ctx = createClientContext({
      bail(subject, event, payload) { return subject === this && applyEdit(view, event, payload); },
      events: { dispatch: () => [] },
      locale,
      slots,
      connection: { generation: createSnapshotStore({ id: view.serial }) },
      configForms: {
        describe: () => createSnapshotStore({ view: undefined }),
        get: ns => ns === 'ui-settings' ? codingToolsSettings : emptySettings,
        developerTools: { enabled: developerTools },
      },
      uiConversation: { userText: { register() {} } },
      sidebarRight: {},
      uiWorkspace: {},
      conversation: { input: { for: () => ({
        focus: () => host.invoke(view, 'input', 'focusComposer'),
        notify: (_level, text) => host.invoke(view, 'input', 'notice', { text }),
      }) } },
    }, view);
    view.publish = ctx.emit;
    const session = {
      sessionId: id, getSnapshot: () => ({ openState: 'open', blank: view.controls?.blank }),
      projections: { faceOf: name => projections[name] ?? emptyFace },
      executionWorkingDirectory: () => view.workspace,
      async command(line) {
        const preset = /^\/permission (read-only|workspace-write|danger-full-access)$/.exec(line)?.[1];
        const permLocked = view.controls?.permissionLocked ?? view.controls?.locked ?? false;
        if (!preset || permLocked || view !== host.current) {
          return { ok: false, error: { code: 'session/permission-unavailable', message: '当前会话不支持此权限。' } };
        }
        const result = await call('commands/execute', { agentId: id, line, submittedAttachments: [] });
        if (result.ok) {
          permission.set({ currentValue: preset });
          return { ok: true, value: { ...result.value, matched: true } };
        }
        host.invoke(view, 'input', 'notice', { text: result.error.message });
        return result;
      },
    };
    const binding = { sessionId: id, ctx, session };
    const assertSession = agentId => {
      if (agentId !== id || view !== host.current) throw new Error('Desktop session changed');
    };
    ctx.sessions = {
      scope: agentId => agentId === id && view === host.current ? ctx : undefined,
      binding: agentId => agentId === id ? binding : undefined,
      sessionOf: subject => subject === ctx ? session : undefined,
      subagentAddress: () => undefined,
      list: sessionList,
      retainInfo: () => retainInfo,
      using: async (agentId, { signal }, callback) => {
        assertSession(agentId);
        signal?.throwIfAborted();
        return callback({ binding });
      },
    };
    const invoke = (method, agentId, args, signal) => {
      assertSession(agentId);
      return remoteHost.call(method, { agentId, ...args }, signal);
    };
    const call = async (method, args) => {
      try {
        if (view !== host.current) throw new Error('Desktop session changed');
        return await remoteHost.call(method, args);
      } catch (error) {
        return { ok: false, error: { code: 'gateway/service-unavailable', message: error.message } };
      }
    };
    ctx.remote = {
      $on: ctx.on,
      $host: {},
      models: { catalog: () => call('session/modelCatalog', {}) },
      session: {
        modelCatalog: () => call('session/modelCatalog', {}),
        async selectModel(request) {
          assertSession(request.sessionId);
          if (view.controls?.locked) return { ok: false, error: { code: 'session/writer-held', message: '会话正在运行。' } };
          const result = await call('session/selectModel', { request });
          if (result.ok) model.set(modelState(result.value.selected));
          return result;
        },
      },
      agentTeams: {
        async setEnabled(agentId, enabled) {
          assertSession(agentId);
          if (view.controls?.locked || !team.getSnapshot()) {
            return { ok: false, error: { message: '当前会话无法更改团队协作。' } };
          }
          const result = await call('agentTeams/setEnabled', { agentId, enabled });
          if (result.ok && view === host.current && team.getSnapshot()) team.set({ enabled });
          if (!result.ok && !(result.error instanceof Error)) {
            return { ok: false, error: new Error(result.error?.message ?? '智能体团队协作设置失败。') };
          }
          return result;
        },
      },
      permissionPresets: {
        async catalog() {
          const result = await call('permissionPresets/catalog', {});
          // The Rust runner advertises the presets it can commit.
          if (result.ok) result.value.options = result.value.options.filter(({ value }) =>
            value === 'read-only' || value === 'workspace-write' || value === 'danger-full-access');
          return result;
        },
      },
      agentPresets: {
        async list() {
          const result = await call('agentPresets/list', {});
          if (result.ok && view === host.current) {
            const valid = result.value.presets.filter(item => item.broken === undefined);
            defaultPreset = valid.find(item => item.isDefault)?.id ?? valid[0]?.id;
            reflectAgentPreset();
          }
          return result;
        },
        async select(agentId, agentPreset) {
          if (agentId !== id || view !== host.current || !view.controls?.agentPresetEditable) {
            return { ok: false, error: { code: 'agent-preset/locked', details: {}, message: '当前会话不可切换模式。' } };
          }
          const result = await call('agentPresets/select', { agentId, agentPreset });
          if (!result.ok) return { ok: false, error: { details: {}, ...result.error } };
          if (view === host.current) {
            reflectAgentPreset(result.value);
            view.publish('agent-preset/selected', agentId);
          }
          return result;
        },
      },
      skills: {
        list(request, signal) {
          assertSession(request.sessionId);
          return remoteHost.call('skills/list', { request }, signal);
        },
      },
      commands: {
        list: agentId => invoke('commands/list', agentId),
        async execute(agentId, line, submittedAttachments) {
          assertSession(agentId);
          const reply = await host.invokeRequest(view, 'input', 'run', { revision: view.edited, line });
          if (!reply?.allowed) throw new Error('The command draft changed before selection');
          // The native export handler owns the Save dialog and records the same Host command.
          if (line === '/export') return { ok: true, value: { result: { kind: 'success' } } };
          return invoke('commands/execute', agentId, { line, submittedAttachments });
        },
      },
      fileReferences: {
        list: (agentId, query, signal) => view.files
          ? invoke('fileReferences/list', agentId, { query }, signal) : Promise.resolve(empty),
      },
      sessionReferenceResolver: {
        async candidates(agentId, query, signal) {
          if (!view.sessions) return empty;
          const result = await invoke('sessionReferenceResolver/candidates', agentId, { query }, signal);
          for (const item of result.value ?? []) {
            if (view.children.includes(item.sessionId)) byId[item.sessionId] = { parentId: id, origin: 'subagent' };
          }
          return result;
        },
      },
    };
    const mountClient = createClientInstaller(ctx, clients, remoteHost.enabled);
    // Native controls have session-specific prerequisites in addition to
    // Profile membership. Other contributors must satisfy every injection.
    const capabilities = {
      'input-trigger': true,
      '@deepseek-ai/dsh-client-input-trigger': true,
      '@deepseek-ai/dsh-client-commands': !!view.commands,
      commands: !!view.commands, skill: !!view.skills, reference: !!view.references,
      'model-selection': !!view.models, 'permission-presets': !!view.permissions,
      'agent-preset': !!view.agentPreset, 'agent-team': !!view.models && view.teamClient !== false,
    };
    const rows = inputClients(remoteHost.enabled);
    const install = row => {
      const key = clientKey(row.name);
      if (Object.hasOwn(capabilities, key) && !capabilities[key]) return;
      if (row.services?.includes('inputTriggers') && !ctx.get('inputTriggers')) return;
      if (!Object.hasOwn(capabilities, key) && row.services.some(service => ctx.get(service) === undefined)) return;
      if (!clients.has(key)) clients.set(key, load({ [key]: row }).get(key));
      if (mountClient(key) && key === 'commands') {
        ctx.get('commandUi').register({
          name: 'file', label: () => '文件', icon: host.primitives.IconPaperclipOutlineRegular, available: () => true,
          ui: { kind: 'action', run: () => host.invoke(view, 'input', 'file', { revision: view.edited }) },
        });
      }
    };
    const trigger = row => row.services?.includes('inputTriggers');
    const provider = row => row.name === '@deepseek-ai/dsh-client-input-trigger' || clientKey(row.name) === 'input-trigger';
    const commandProvider = row => row.name === '@deepseek-ai/dsh-client-commands';
    rows.filter(commandProvider).forEach(install);
    rows.filter(provider).forEach(install);
    if (ctx.get('inputTriggers')) rows.filter(trigger).forEach(install);
    view.commands = ctx.get('commandUi');
    ctx.commandUi ??= { decorate() {}, dismiss() {}, register: () => () => {} };
    view.reflect();
    rows.filter(row => !commandProvider(row) && !provider(row) && !trigger(row)).forEach(install);
    view.controller = ctx.get('inputTriggers')?.sessionOf(ctx);
    view.commandPopup = view.commands?.popupFor(ctx);
    view.ready = true;
    const projection = name => React.useSyncExternalStore(projections[name].subscribe, projections[name].getSnapshot);
    const useStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
    const sessionHooks = bindClientHooks({ sessions: sessionList, sessionRetainInfo: retainInfo, developerTools });
    const teamToggle = slots.get(modelOptions, 'agent-team');
    const teamForm = slots.get(overlay, 'agent-team.disable');
    const teamPane = slots.get(modelPane, 'agent-team');
    const teamToggleProps = teamToggle?.descriptor.inject?.(id);
    const teamPaneProps = teamPane?.descriptor.inject(id);
    const teamFormProps = teamForm?.descriptor.inject();
    if (teamFormProps) view.cancelTeamDisable = () => teamFormProps.cancelDisable(id);
    const renderModelOptions = (name, owner, options) => {
      const item = name === modelOptions ? teamToggle : name === modelPane && options?.entryKey === 'agent-team' ? teamPane : null;
      if (!item) return options?.fallback ?? null;
      return jsx(item.component, {
        ...owner, ...(item === teamPane ? teamPaneProps : teamToggleProps), sessionId: id,
        t: locale.bind(item.descriptor.locale), useProjection: projection,
        useSession: select => select({ subagent: null }),
        ...sessionHooks,
      });
    };
    const agentSeats = new Map(slots.entries.filter(({ descriptor }) =>
      descriptor.name === 'conversation.hero.agentPreset' || descriptor.id === 'agent-preset')
      .map(({ descriptor }) => [descriptor, descriptor.inject(id)]));
    const render = () => jsx('div', {
      children: slots.entries.filter(({ descriptor }) => Object.hasOwn(inputSeats, descriptor.name)).map(({ descriptor, component }) => {
        const seat = inputSeats[descriptor.name];
        if (agentSeats.has(descriptor)) {
          const locked = view.controls?.agentPresetLocked === true;
          if ((seat === 'agentPreset' && locked) || (seat === 'agentLabel' && !locked)) return null;
          const injected = agentSeats.get(descriptor);
          const hooks = injected.hooks;
          const useAgentPresetSeat = hooks.agentPresetSeat && (select => useStore(hooks.agentPresetSeat, state =>
            select({ ...state, busy: state.busy || !view.controls?.agentPresetEditable })));
          return jsx('div', { 'data-dshr-seat': seat, children: jsx(component, {
            ...injected, sessionId: id, t: locale.bind(descriptor.locale),
            ...bindClientHooks(hooks), ...sessionHooks, useAgentPresetSeat,
            useMediaQuery: () => false, useMobile: () => false, useDocumentPortal: () => InputPortal,
          }) }, seat);
        }
        const injected = descriptor.inject?.(id) ?? {};
        return jsx('div', {
          'data-dshr-seat': seat,
          children: React.createElement(component, {
            ...injected, t: locale.bind(descriptor.locale),
            locked: seat === 'permission'
              ? (view.controls?.permissionLocked ?? view.controls?.locked ?? false)
              : (view.controls?.locked ?? false),
            renderSlot: renderModelOptions, useMobile: () => false, useDocumentPortal: () => InputPortal,
            useMediaQuery: () => false,
            useProjection: projection,
            ...bindClientHooks(injected.hooks),
          }),
        }, descriptor.id ?? descriptor.name);
      }).concat(teamForm ? jsx('div', { 'data-dshr-seat': teamDialogSeat, children: jsx(teamForm.component, {
        ...teamFormProps, t: locale.bind(teamForm.descriptor.locale),
        ...bindClientHooks(teamFormProps.hooks),
      }) }, teamDialogSeat) : []),
    });
    host.mount(view, render());
    view.render = () => view.root.render(render());
    if (view.track) track(view, view.track);
    view.emitTree();
  }

  function track(view, message) {
    view.track = message;
    view.children = message.children;
    if (!view.controller) return;
    flushSync(() => view.controller.track(message.draft, message.caret,
      { tier: message.frozen ? 'frozen' : 'plain' }, message.revision));
    view.emitTree();
  }

  function show(message) {
    const view = host.open(message, {
      children: [], tree: null,
      emit(tree) { this.tree = tree; this.emitTree(); },
      emitTree() {
        const open = this.controller?.menu.getSnapshot().open === true;
        const seats = { overlay: [], model: [], permission: [], agentPreset: [], agentLabel: [], teamDialog: [] };
        const visit = node => {
          if (!node) return;
          if (node.seat === 'agentPreset' || node.seat === 'agentLabel') seats[node.seat].push(node);
          else if (Object.hasOwn(seats, node.seat)) seats[node.seat].push(...node.children);
          else for (const child of node.children) visit(child);
        };
        visit(this.tree);
        const popup = this.commandPopup?.state.getSnapshot().open === true;
        const permissionDialog = seats.permission.find(node => node.domRole === 'dialog' || node.portal) ?? null;
        const permissionRoot = seats.permission.find(node => node !== permissionDialog) ?? null;
        emit(this, 'frame', {
          tree: open || popup ? { id: 0, children: seats.overlay, events: [] } : null,
          model: inputPopupFlow(seats.model[0]) ?? null, permission: inputPopupFlow(permissionRoot) ?? null,
          agentPreset: inputPopupFlow(seats.agentPreset[0]) ?? null, agentLabel: seats.agentLabel[0] ?? null,
          teamDialog: seats.teamDialog[0] ?? permissionDialog ?? null,
          open, popup, revision: this.track?.revision ?? 0,
        });
      },
    });
    connect({ session: view.session, url: view.url, signal: view.abort.signal })
      .then(remoteHost => mount(view, remoteHost))
      .catch(error => emit(view, 'error', {
        text: error.cause?.code ? error.message + ' (' + error.cause.code + ')' : error.message,
      }));
  }

  function receive(message) {
    if (message.kind === 'show') return show(message);
    if (message.kind === 'hide') return host.close();
    const view = host.current;
    if (!view || message.serial !== view.serial) return;
    if (message.kind === 'reply') return host.dispatch(view, message);
    if (message.kind === 'viewport') return host.dispatch(view, message);
    if (message.kind === 'track') return track(view, message);
    if (message.kind === 'controls') {
      const locked = view.controls?.locked !== message.controls.locked;
      const prevPermLocked = view.controls?.permissionLocked ?? view.controls?.locked;
      const nextPermLocked = message.controls.permissionLocked ?? message.controls.locked;
      const permLocked = prevPermLocked !== nextPermLocked;
      const agentStatus = view.controls?.agentPresetLocked !== message.controls.agentPresetLocked
        || view.controls?.agentPresetEditable !== message.controls.agentPresetEditable;
      view.controls = message.controls;
      flushSync(() => {
        view.reflect?.();
        if (locked || permLocked || agentStatus) {
          if (locked && view.controls.locked) {
            view.cancelTeamDisable?.();
            host.dispatch(view, { kind: 'outside', serial: view.serial });
            view.commandPopup?.dismiss();
          } else if (permLocked && nextPermLocked) {
            host.dispatch(view, { kind: 'outside', serial: view.serial });
          }
          view.render?.();
        }
      });
      return;
    }
    if (message.kind === 'modelsConnected') {
      view.publish?.('llm/models-updated');
      return;
    }
    if (message.kind === 'catalogChanged') {
      view.publish?.('settings/document-updated');
      view.publish?.('settings/document-updated', 'agent-preset-registry');
      view.publish?.('permission-presets/catalog-changed');
      view.publish?.('plugin-manager/changed');
      return;
    }
    if (message.kind === 'outside') return flushSync(() => {
      host.dispatch(view, { kind: 'outside', serial: view.serial });
      view.commandPopup?.dismiss({ focusComposer: false });
    });
    if (message.kind === 'seat') {
      if (!view.ready || !view.nodes.has(message.id)) return;
      return flushSync(() => host.dispatch(view, message));
    }
    if (!view.ready || message.revision !== view.track?.revision || view.edited === message.revision) return;
    if (message.kind === 'toggleCommands') {
      const { draft, caret, revision } = view.track;
      flushSync(() => {
        view.commandPopup?.dismiss({ focusComposer: false });
        view.controller?.toggleSource('command', {
          trigger: '/', query: '', quoted: false,
          position: draft.slice(0, caret).trim() === '' ? 'leading' : 'inline',
          span: { start: caret, end: caret, draftRev: revision },
        });
      });
      view.emitTree();
      return;
    }
    if (message.kind === 'key') {
      let result;
      flushSync(() => {
        const menu = view.controller?.menu.getSnapshot();
        result = message.key === 'enter' && menu?.open && menu.groups.some(group => group.status === 'pending')
          ? 'consumed'
          : view.controller?.arbitrate(message.key, false) ?? 'pass';
      });
      host.invoke(view, 'input', 'key', { revision: message.revision, result, request: message.request });
    } else if (message.kind === 'pointer') {
      if (!view.nodes.get(message.id)?.events.includes(message.event)) return;
      flushSync(() => host.dispatch(view, message));
    }
  }
  return { receive };
}
