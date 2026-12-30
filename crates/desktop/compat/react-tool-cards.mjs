import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { createUserTextClient } from './react-user-text.mjs';
import { createTurnNavigation } from './react-turn-navigation.mjs';
import { createProcessGroups } from './react-process-groups.mjs';
import { createReview, reviewControls } from './react-review.mjs';
import { createPresentedFiles } from './react-presented-files.mjs';
import { createFileMenu, fileMenuSeat } from './react-file-menu.mjs';
import { createMessageQuote, quoteSeat } from './react-message-quote.mjs';
import { createFilePreview } from './react-file-preview.mjs';
import { createFileDrag, fileDragSeat } from './react-file-drag.mjs';
import { createFeedbackClient, feedbackActions, feedbackSeat } from './react-feedback.mjs';
import { registerScheduleCatalog } from './react-schedule-catalog.mjs';
import { registerSubmittedPlans } from './react-submitted-plans.mjs';
import { skillClientDigest } from './react-skill.mjs';
import { chatClientDigest } from './react-chat-notice.mjs';
import { createRunningStatus, runningFlowSeat } from './react-running-status.mjs';
import { createMarkdownFences, markdownFenceSeat } from './react-markdown-fences.mjs';
import { goalClientDigest, registerGoalCommandInput } from './react-goal.mjs';
import { registerCordisCards } from './react-cordis.mjs';
import { registerConversationClient, requireDesktopDependency } from './react-work-docks.mjs';

const chatSeat = 'conversation.chat.node';
const commandView = 'conversation.chat.commandview';
const toolSeat = 'tool.call.toolview';
const turnTail = 'conversation.chat.turnTail';
const reasoningBody = 'conversation.chat.reasoning.body';
const reasoningContent = 'conversation.chat.reasoning.content';
const userContent = 'conversation.chat.user.content';
const imagesContent = 'conversation.images.content';
const imageSlots = ['conversation.chat.user.images', 'conversation.chat.message.images', 'tool.call.images'];
const composerDock = 'conversation.composer.dock';
const noop = () => {};
const emptyMap = new Map();
const noQuestions = [];
const commonLabels = {
  copy: '复制', copied: '已复制', collapse: '收起',
  'codeBlock.title': '代码', 'codeBlock.wrap': '自动换行', 'codeBlock.unwrap': '取消自动换行',
};

export function createToolCardClient(host, archive) {
  const { jsx } = host;
  const slots = createSlots([chatSeat, 'conversation.chat.flow', commandView, toolSeat, turnTail, reasoningBody, composerDock,
    'sidebar.right.pane.tab', 'deliverables.review.file.actions', 'deliverables.file.actions', 'contextMenu.icon', 'conversation.view', runningFlowSeat, markdownFenceSeat, ...imageSlots]);
  const { locale } = registerConversationClient(host, slots, archive);
  const cordis = registerCordisCards(host, locale, archive);
  const fences = createMarkdownFences(host, slots, locale);
  const fileMenu = createFileMenu(host, slots);
  const fileDrag = createFileDrag(host, locale);
  const quote = createMessageQuote(host);
  // A floating preview can stay open while a different document is docked.
  // Only instantiate each slot owner on the first request for that surface.
  const previews = new Map();
  function Preview({ view, docked }) {
    const owner = React.useSyncExternalStore(view.previews.subscribe, view.previews.getSnapshot).get(docked);
    return owner ? jsx(owner.Portal, { view }) : null;
  }
  const feedback = createFeedbackClient(host);
  const navigation = createTurnNavigation(host);
  const groups = createProcessGroups(host, navigation.services);
  const runningStatus = createRunningStatus(host, archive);
  const chatSettings = createSnapshotStore({});
  const { diffLines } = requireDesktopDependency(archive, 'diff');
  const changes = diffs => diffs.flatMap(({ path, oldText, newText }) => [
    { text: path },
    ...(diffLines(oldText ?? '', newText, { timeout: 200 }) ?? [
      { value: oldText ?? '', removed: true }, { value: newText, added: true },
    ]).flatMap(part => part.value.replace(/\r?\n$/, '').split(/\r?\n/).map(line => ({
      text: (part.added ? '+ ' : part.removed ? '- ' : '  ') + line,
      added: part.added, removed: part.removed,
    }))),
  ]);
  const diffTotals = diffs => changes(diffs).reduce((total, line) => ({
    added: total.added + Number(Boolean(line.added)), removed: total.removed + Number(Boolean(line.removed)),
  }), { added: 0, removed: 0 });
  const DiffBlock = ({ diffs, ...props }) => jsx(host.primitives.ContentBlock, { ...props,
    lines: changes(diffs).map(line => ({ ...line, color: line.added ? '#3f9d67' : line.removed ? '#da5f62' : undefined })),
  });
  const packages = host.load({
    chat: chatClientDigest,
    'agent-team': 'aee0794c46c122a95911db539cb1869c9726eab0346a0896eac82c30f9407ee3',
    tool: '2ed947d7a881f868bf93be59befe624e5752f338c9192d1351ac755d4fe2dd3e',
    skill: skillClientDigest,
    attachment: '1fb4c5468ce5859112516969abeb679c575aa8ae899df8891e775f11fa92036e',
    goal: goalClientDigest,
  }, { services: { ...groups.services, 'react/jsx-runtime': runningStatus.wrap(groups.services['react/jsx-runtime']) },
    components: { ...fences.components, DiffBlock, diffTotals, TextShimmer: runningStatus.TextShimmer } });
  let toolEvents, turnTailEvents, inputMessageEvents, commandEvents;
  const connectionResets = [];
  const ctx = {
    slots, locale,
    uiConversation: {
      events: { register: definition => {
        if (definition.kind === 'tool-call') toolEvents = definition;
        if (definition.kind === 'turn-tail') turnTailEvents = definition;
        if (definition.kind === 'input-message') inputMessageEvents = definition;
        if (definition.kind === 'command') commandEvents = definition;
      }, registerFallback: noop },
      views: { register: noop }, groups: { register: groups.register },
    },
    uiSession: { provide: noop },
    configForms: { get: name => name === 'ui-chat' ? chatSettings : createSnapshotStore({}),
      developerTools: { enabled: createSnapshotStore(false) } },
    remote: { $host: {}, ...fileMenu.remote },
    fileDrag,
    sessions: { list: createSnapshotStore({ byId: {}, projectionsBySession: {} }), binding: noop },
    sidebarRightTabs: { register: noop },
    contextMenus: fileMenu.contextMenus,
    sidebarRight: fileMenu.sidebarRight,
    shortcuts: { catalog: createSnapshotStore([]), register: noop },
    provide: noop,
    get: name => name === 'connection' ? { state: createSnapshotStore(null) } : undefined,
    effect: run => run() ?? noop,
    inject: noop,
    on(event, listener) {
      if (event === 'connection/reset') connectionResets.push(listener);
      return noop;
    },
    plugin(plugin) { plugin.apply(ctx); },
  };
  packages.get('chat').apply(ctx);
  const UserText = createUserTextClient(host, archive, packages.get('goal'));
  const GoalCommandInput = registerGoalCommandInput(host, packages.get('goal'), ctx, UserText);
  const LatestControl = navigation.mountLatestControl(slots.get('conversation.view', 'chat'), locale);
  packages.get('agent-team').apply(ctx);
  packages.get('tool').apply(ctx);
  // Only the transcript seat is owned by this worker. The skill source and
  // user text lexicon need the composer session's catalog and its lifetime.
  packages.get('skill').apply({ ...ctx, uiConversation: { userText: { register: noop } },
    remote: { $on: noop }, on: noop, effect: (run, label) => {
      if (label === 'ui-skill: dictionaries') return run() ?? noop;
      return noop;
    },
  });
  const presentedFiles = createPresentedFiles(host, ctx, fileMenu.globals);
  const fileContext = { ...ctx, inject: (_, run) => { run(fileContext); return noop; } };
  fileMenu.install(fileContext);
  host.load({ deliverables: '362020858d4239d079babc9975d2ca3540b257035550cdd3b0e5c83fb77700ef' },
    { globals: { fetch: presentedFiles.fetch }, services: groups.services, components: { DiffBlock, diffTotals, ...reviewControls(host) } })
    .get('deliverables').apply(ctx);
  const Review = createReview(host, slots, locale, presentedFiles.render);
  packages.get('attachment').apply(ctx);
  const entry = slots.get(chatSeat, 'tool-call');
  const assistant = slots.get(chatSeat, 'assistant-step');
  const user = slots.get(chatSeat, 'user');
  const reply = slots.get(chatSeat, 'turn-tail');
  const process = slots.get(chatSeat, 'turn-process');
  const modelStatus = new Map(['model-retry', 'turn-error'].map(kind => [kind, slots.get(chatSeat, kind)]));
  const commandNodes = new Map(['command', 'manual-compaction'].map(kind => [kind, slots.get(chatSeat, kind)]));
  const contextNotice = slots.get(chatSeat, 'context');
  const turnTrigger = slots.get(chatSeat, 'turn-trigger');
  const reasoning = slots.get(reasoningBody);
  const reasoningFactory = slots.factory(reasoningContent);
  const deliverables = slots.get(turnTail, '@deepseek-ai/dsh-client-ui-deliverables');
  const schedules = registerScheduleCatalog(host, locale, { transcript: true });
  const WorkflowRun = () => null;
  const SubmittedPlans = registerSubmittedPlans(host, locale);
  const { hooks: presentedHooks, ...presentedActions } = deliverables.descriptor.inject();
  const usePresented = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const statPills = ['activity', 'usage'].map(id => slots.get(composerDock, id));
  const statChat = { legacy: { nodes: [] } };
  const useStatChat = select => select(statChat);

  const Statistics = React.memo(function Statistics({ view, card }) {
    return jsx('div', { 'data-dshr-seat': card.key,
      style: { flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap' },
      children: statPills.map(({ descriptor, component }) => jsx(component, {
        t: locale.bind(descriptor.locale), useChat: useStatChat,
        usePerformanceUsage: select => select(view.performanceUsage),
        useProjection: name => card.statistics[name],
      }, descriptor.id)),
    });
  });

  function turnUsage(events) {
    if (!events?.length) return undefined;
    const location = { kind: 'turn', turn: { steps: [] } };
    const matches = events.map(event => ({ event, location }));
    return turnTailEvents.buildLocationData({ start: matches[0], matches }, 'turn')?.value.tokenUsage;
  }
  const translate = locale.bind(entry.descriptor.locale);
  const t = (key, values) => {
    const text = translate(key, values);
    return text === key ? commonLabels[key] ?? text : text;
  };

  function argumentsFor(block) {
    const data = { turn: 0, step: 0 };
    const event = block.phase === 'preparing'
      ? { type: 'assistant/live-chunk', data: { ...data, chunk: { type: 'tool-call-delta',
        id: block.callId, name: block.name, argumentsDelta: block.argsRaw } } }
      : { type: 'tool/call', data: { ...data, callId: block.callId, name: block.name, arguments: block.argsRaw } };
    return toolEvents.start({}, { event }).root.args;
  }

  function hydrate(block) {
    const args = argumentsFor(block);
    return { ...block, args, subCalls: block.subCalls.map(hydrate) };
  }

  function useDisclosure() {
    const [expanded, setExpanded] = React.useState(false);
    return { expanded, toggle: React.useCallback(() => setExpanded(open => !open), []) };
  }

  const translateChat = locale.bind(assistant.descriptor.locale);
  const assistantText = (key, values) => {
    const text = translateChat(key, values);
    return text === key ? commonLabels[key] ?? text : text;
  };

  const TurnProcess = React.memo(function TurnProcess({ view, card }) {
    const { turn, key, process: data } = card;
    const start = data.startTime == null ? undefined : { time: data.startTime };
    const end = { time: data.end.time, data: { reason: { kind: data.end.reason } } };
    const location = { kind: 'turn', turn: { status: 'closed', start: end.time == null ? undefined : start, end } };
    return jsx('div', { 'data-dshr-seat': key, style: { fullWidth: true },
      children: jsx(process.component, {
        node: { location, data: { ...data, turn } }, t: assistantText,
        turnProcess: {
          open: data.open, foldable: data.foldable, hasContent: data.hasContent ?? true,
          setOpen: open => host.invoke(view, 'tools', 'processDisclosure', { card: key, turn, open }),
        },
      }),
    });
  });
  const images = slots.factory(imagesContent);
  function imageRenderer(useContextMenu) {
    const renderImages = (name, props) => name === imagesContent ? jsx(images.component, {
      ...props, ...images.descriptor.inject(), useContextMenu, t: locale.bind(images.descriptor.locale),
    }) : null;
    return (name, props) => imageSlots.includes(name)
      ? jsx(slots.get(name).component, { ...props, renderFactorySlot: renderImages }) : null;
  }
  const renderReasoningContent = (name, props) => name === reasoningContent
    ? jsx(reasoningFactory.component, { ...props, t: assistantText }) : null;
  // 0.3 moved the presentation policy from individual nodes to the flow.
  function presentationHooks() {
    const flow = slots.get('conversation.chat.flow');
    const binding = { ctx, eventSource: createSnapshotStore(null) };
    const inactive = createSnapshotStore({ retainedFacets: {} });
    ctx.sessions.binding = () => binding;
    ctx.sessions.retainInfo = () => inactive;
    ctx.uiConversation.binding = () => ({ target: () => createSnapshotStore(null) });
    return flow.descriptor.inject().hooks;
  }
  const { presentation } = presentationHooks();
  const useAssistantPresentation = select =>
    select(React.useSyncExternalStore(presentation.subscribe, presentation.getSnapshot));

  const ProcessGroup = React.memo(function ProcessGroup({ card }) {
    return jsx(groups.Process, { card, t: assistantText, hydrate, usePresentation: useAssistantPresentation });
  });

  const Assistant = React.memo(function Assistant({ view, card }) {
    const { text, reasoning: isReasoning, running, interrupted, image } = card.assistant;
    const useContextMenu = React.useMemo(() => fileMenu.useFor(view, card.key), [view, card.key]);
    const renderSlot = React.useMemo(() => {
      const renderImageSlot = imageRenderer(useContextMenu);
      return (name, props) => name === reasoningBody
        ? jsx(reasoning.component, { ...props, renderFactorySlot: renderReasoningContent }) : renderImageSlot(name, props);
    }, [useContextMenu]);
    const content = jsx(assistant.component, {
      node: { location: { kind: 'step' }, data: {
        blocks: [image ? { kind: 'image', attachment: image } : { kind: isReasoning ? 'reasoning' : 'text', text }],
        status: running ? 'running' : interrupted ? 'interrupted' : 'settled',
      } },
      useDisclosure, useGroupAction: noop, useTurnData: noop, useContextMenu, loadImage: imageUrl,
      usePresentation: useAssistantPresentation, renderSlot, t: assistantText,
    });
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true },
      children: jsx(fences.Provider, { snapshot: card.assistant.markdownFences, text, t: assistantText, children: content }),
    });
  });

  const userFactory = slots.factory(userContent);
  const imageUrl = async attachment => 'dshr-tool-image:' + attachment.attachmentId;
  function useRenderUserContent(view, key) {
    const renderSlot = React.useMemo(() => imageRenderer(fileMenu.useFor(view, key)), [view, key]);
    const renderUserText = (name, props) => name === 'conversation.user.text'
      ? jsx(UserText, { ...props, view }) : null;
    return (name, props) => name === userContent ? jsx(userFactory.component, {
      ...props, renderSlot, renderFactorySlot: renderUserText, t: assistantText,
    }) : null;
  }
  const ChatTail = runningStatus.mount(slots.get(runningFlowSeat), assistantText, useRenderUserContent, imageUrl);
  const User = React.memo(function User({ view, card }) {
    const renderFactorySlot = useRenderUserContent(view, card.key);
    return jsx('div', { 'data-dshr-seat': card.key, style: { maxWidthFraction: 1 },
      children: jsx(user.component, {
        node: { kind: 'user', data: { content: card.content, referenceLabels: card.sessionLabels, skillNames: card.skillNames } },
        renderFactorySlot, loadImage: imageUrl, renderSlotChain: () => null, t: assistantText,
      }),
    });
  });

  const ModelStatus = React.memo(function ModelStatus({ card }) {
    const node = card.modelStatus;
    const entry = modelStatus.get(node.kind);
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true },
      children: jsx(entry.component, { node, t: locale.bind(entry.descriptor.locale) }) });
  });

  function renderCommandSlot(name, owner, { entryKey, fallback } = {}) {
    const specialist = slots.get(name, entryKey);
    return specialist ? jsx(specialist.component, { ...owner, t: locale.bind(specialist.descriptor.locale) }) : fallback;
  }

  const Command = React.memo(function Command({ card }) {
    const { name, result, seq, compactionEvents } = card.command;
    const id = result.commandId ?? card.key;
    const [preview, setPreview] = React.useState(null);
    const summary = compactionEvents.find(event => event.type === 'compaction/summary'
      && event.data.sourceCommandId === id && event.seq === result.sourceEventSeq);
    const text = summary?.data.summary?.filter(block => block.type === 'text').map(block => block.text).join('\n');
    const openCompaction = React.useCallback(async (eventSeq, signal) => {
      if (!signal.aborted && summary && eventSeq === summary.seq) {
        setPreview(previous => previous === summary ? null : summary);
      }
      return null;
    }, [summary]);
    const location = { kind: 'unresolved' };
    const start = { location, event: { type: 'command/run', seq: seq ?? 0, data: { commandId: id, name } } };
    const done = { type: 'command/done', seq: seq ?? 0, data: {
      commandId: id, kind: result.kind === 'error' ? 'error' : 'success',
      text: typeof result.text === 'string' ? result.text : undefined, sourceEventSeq: result.sourceEventSeq,
    } };
    const matches = [start, ...[...compactionEvents, done]
      .filter(event => commandEvents.match(event)?.id === id)
      .map(event => ({ event, location }))];
    const state = matches.slice(1).reduce((state, match) => commandEvents.update({ state }, match),
      commandEvents.start(undefined, start));
    const node = commandEvents.buildViewNode({ key: card.key, id, start, matches, state });
    const entry = commandNodes.get(node.kind);
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true }, children: [jsx(entry.component, {
      node, renderSlot: renderCommandSlot, t: locale.bind(entry.descriptor.locale),
      useCompactionPreview: select => select(Boolean(text)), openCompaction,
    }, 'command'), preview === summary && text && jsx(host.primitives.MarkdownText, { text }, 'summary')] });
  });

  const JobNotice = React.memo(function JobNotice({ card }) {
    const { event, evidence } = card.jobNotice;
    const location = evidence?.step != null && evidence.turnStart != null
      ? { kind: 'step', step: { step: evidence.step }, turn: { start: { seq: evidence.turnStart } } }
      : { kind: 'unresolved' };
    const claims = { 'inbox-next-turn': evidence?.nextTurn, 'inbox-next-step': evidence?.nextStep };
    const data = inputMessageEvents.start(undefined, { event, location }, {
      previous(kind) {
        const claim = claims[kind];
        if (claim) return { state: { claimSeq: claim.seq ?? -1,
          currentClaimed: new Set(claim.contains ? [String(event.data.id)] : []),
          firstClaimedHuman: claim.firstHuman ?? undefined } };
      },
    });
    const waking = data.waking && Number.isFinite(new Date(data.time).getTime());
    const entry = waking ? turnTrigger : contextNotice;
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true },
      children: jsx(entry.component, { node: { kind: waking ? 'turn-trigger' : 'context', data },
        t: locale.bind(entry.descriptor.locale) }) });
  });

  const actionChat = { locations: { getTurn: () => [] }, timeline: { turnOrder: [] } };
  const useActionChat = select => select(actionChat);
  const Reply = React.memo(function Reply({ view, card }) {
    const { text, forkAt, canFork, feedbackId, rating, usageEvents } = card.reply;
    const tokenUsage = React.useMemo(() => turnUsage(usageEvents), [usageEvents]);
    const renderSlot = (name, props) => name === feedbackActions && feedbackId ? view.feedback.action(props, rating) : null;
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true }, children: jsx(reply.component, {
      node: { location: { kind: 'turn', turn: {} }, data: {
        branchUnavailable: forkAt === null, seq: forkAt, tokenUsage, closing: {
          finalNode: { messageId: feedbackId ?? undefined }, blocks: [{ kind: 'text', text }],
        },
      } }, useAccess: () => canFork, useChat: useActionChat, usePerformanceUsage: select => select(view.performanceUsage),
      renderSlot, forkAt: seq => host.invoke(view, 'tools', 'branch', { card: card.key, seq }), t: assistantText,
    }) });
  });

  const Card = React.memo(function Card({ view, card }) {
    const root = React.useMemo(() => hydrate(card.block), [card.block]);
    const questions = card.questions ?? noQuestions;
    const [inspected, setInspected] = React.useState(null);
    const useFileContext = React.useMemo(() => fileMenu.useFor(view, card.key), [view, card.key]);
    const renderImageSlot = React.useMemo(() => imageRenderer(useFileContext), [useFileContext]);
    const openFile = React.useCallback((path, options) => {
      host.invoke(view, 'tools', 'file', { card: card.key, path, line: options?.line });
    }, [view, card.key]);
    const inspectCall = React.useCallback(id => setInspected(current => current === id ? null : id), []);
    const showQuestion = React.useCallback(id => host.invoke(view, 'tools', 'question', { card: card.key, id }), [view, card.key]);
    const renderSlot = React.useCallback((name, owner, { entryKey, fallback } = {}) => {
      if (name === toolSeat && entryKey === 'skill' && view.skillUi === false) return fallback;
      const specialized = name === toolSeat ? cordis.entry(view, entryKey) : undefined;
      const tool = specialized ?? slots.get(name, entryKey);
      if (!tool) return fallback;
      const localize = locale.bind(tool.descriptor.locale);
      const translate = tool.descriptor.locale === entry.descriptor.locale ? t : (key, values) => {
        const text = localize(key, values);
        return text === key ? commonLabels[key] ?? text : text;
      };
      return jsx(tool.component, { ...owner, ...specialized?.injected, t: translate,
        sessionId: view.session, useContextMenu: useFileContext,
        useSession: select => select({ hasMore: false }), useTodoHistory: select => select(emptyMap),
        useProjection: (name, select) => select(name === 'userQuestions'
          ? { active: questions.map(callId => ({ callId })), settled: [] } : undefined),
        useTurnData: () => undefined,
        revealPanel: showQuestion, reviewPanel: showQuestion, resolveFilePath: path => path,
        renderSlot: specialized ? (slot, props, options) => cordis.renderSlot(view, slot, props, options,
          () => renderImageSlot(slot, props)) : renderImageSlot,
      });
    }, [view, showQuestion, questions, useFileContext, renderImageSlot]);
    const find = (block, id) => block.callId === id ? block : block.subCalls.map(child => find(child, id)).find(Boolean);
    const detail = inspected && find(root, inspected);
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true, flexDirection: 'column', gap: 3 }, children: [
      jsx(entry.component, { renderSlot, node: { data: { root } }, cwd: view.workspace, sessionId: view.session,
        usePresentation: useAssistantPresentation,
        openFile, inspectCall, loadImage: imageUrl, useDisclosure, useHostInfo: select => select({}),
        useContextMenu: useFileContext, resolveFilePath: path => path, t }, 'card'),
      detail && jsx(host.primitives.ContentBlock, { label: t('row.inspect'), labels: { copy: t('copy'), copied: t('copied') },
        lines: [t('row.input'), detail.argsRaw, t('row.output'), ...(detail.content ?? []).map(block =>
          block.type === 'text' ? block.text : JSON.stringify(block))].flatMap(text => text.split(/\r?\n/)) }, 'inspect'),
      card.child && jsx('button', { 'aria-label': '在侧栏打开子会话', onClick: () => host.invoke(view, 'tools', 'child', { card: card.key }),
        style: { flexDirection: 'row', color: '#888888', fontSize: 12, padding: [3, 6] }, children: '在侧栏打开子会话' }, 'child'),
    ] });
  });

  const Deliverables = React.memo(function Deliverables({ view, card }) {
    const projection = { presented: card.files, changes: card.changes };
    return jsx('div', { 'data-dshr-seat': card.key, children: jsx(deliverables.component, {
      ...presentedActions,
      turn: { data: new Map([['deliverables', projection]]) },
      sessionId: view.session, t: locale.bind(deliverables.descriptor.locale),
      useContextMenu: fileMenu.useFor(view, card.key), useShowCodeDiff: select => select(Boolean(card.changes)),
      useSessions: select => select({ projectionsBySession: {}, byId: { [view.session]: { cwd: view.workspace } } }),
      useSession: select => select({ subagent: null, cwd: view.workspace }),
      useProjection: (_key, select) => select ? select(undefined) : undefined,
      usePresentedOpen: select => usePresented(presentedHooks.presentedOpen, select),
      usePresentedHost: select => usePresented(presentedHooks.presentedHost, select),
      useChangesSummary: select => usePresented(presentedHooks.changesSummary, select),
      useChangesDiff: select => usePresented(presentedHooks.changesDiff, select),
      openChangesReview: ({ sessionId, seq, turn }, index) => {
        const files = presentedHooks.changesSummary.getSnapshot()[`api/changes.summary?${new URLSearchParams({
          sessionId, seq: String(seq),
        })}`]?.files;
        if (sessionId === view.session && seq === card.changes?.seq && turn === card.changes?.turn
          && Number.isSafeInteger(index) && index >= 0 && files?.[index]) {
          host.invoke(view, 'tools', 'openChangesReview', { card: card.key, seq, turn, index });
        }
      },
      renderSlot: presentedFiles.render,
      openFile: path => host.invoke(view, 'tools', 'file', { card: card.key, path }),
    }) });
  });

  function Transcript({ view }) {
    const cards = React.useSyncExternalStore(view.store.subscribe, view.store.getSnapshot);
    const target = React.useSyncExternalStore(view.review.subscribe, view.review.getSnapshot);
    const wrap = (name, resetKey, children, seat) => (
      host.ErrorBoundary
        ? jsx(host.ErrorBoundary, { name, resetKey, seat, children }, name)
        : children
    );
    return jsx('div', { children: [...cards.values()].map(card => {
      const component = card.latestControl ? LatestControl : card.runningStatus || card.pendingInputs?.length ? ChatTail
        : card.statistics ? Statistics : card.assistant ? Assistant : card.reply ? Reply
        : card.modelStatus ? ModelStatus : card.command ? Command : card.goalCommandInput ? GoalCommandInput : card.jobNotice ? JobNotice
        : card.navigation ? navigation.Navigation : card.process ? TurnProcess : card.processGroup ? ProcessGroup
          : card.workflowRun ? WorkflowRun : card.scheduleCreated ? schedules.Created : card.submittedPlans ? SubmittedPlans
          : card.files || card.changes ? Deliverables : card.block ? Card : User;
      return wrap(`card:${card.key}`, card.key, jsx(component, { view, card }, card.key), card.key);
    }).concat(jsx(fileMenu.Portal, {}, 'file-menu'), jsx(quote.Portal, { view }, 'quote'),
      wrap('docked-file', 'docked', jsx(Preview, { view, docked: true }, 'docked-file')),
      wrap('file-preview', 'floating', jsx(Preview, { view, docked: false }, 'file-preview')),
      jsx(fileDrag.Portal, {}, 'file-drag'),
      target && wrap(`review:${target.ticket}`, target.ticket, jsx(Review, { view, target }, 'review:' + target.ticket)),
      wrap('feedback', 'feedback', jsx(view.feedback.Portal, {}, 'feedback'))) });
  }

  function flushCards(view) {
    if (!view || !view.pendingOps.size) return;
    const ops = view.pendingOps;
    view.pendingOps = new Map();
    view.flushScheduled = false;
    if (host.current !== view) return;
    const next = new Map(view.store.getSnapshot());
    for (const [key, card] of ops) {
      if (card === null) next.delete(key);
      else next.set(key, card);
    }
    view.store.set(next);
  }

  return { receive(message) {
    if (message.kind === 'hide') return host.close();
    if (message.kind === 'show') {
      chatSettings.set({ value: message.chatPreferences ?? { transcriptView: 'standard' } });
      const store = createSnapshotStore(new Map());
      const frames = new Map();
      const MAX_CARD_BYTES = 12 * 1024 * 1024;
      const utf8ByteLength = text => {
        let bytes = 0;
        for (let i = 0; i < text.length; i++) {
          const code = text.charCodeAt(i);
          if (code < 0x80) bytes += 1;
          else if (code < 0x800) bytes += 2;
          else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
            bytes += 4;
            i++;
          } else bytes += 3;
        }
        return bytes;
      };
      const exceedsCardLimit = encoded =>
        encoded.length * 3 > MAX_CARD_BYTES && utf8ByteLength(encoded) > MAX_CARD_BYTES;
      const view = host.open(message, { store, review: createSnapshotStore(null), previews: createSnapshotStore(new Map(previews)),
        fileDrag: fileDrag.actions, performanceUsage: message.performanceUsage ?? 'compact',
        navigationViewport: navigation.viewport(), chatLocale: assistantText,
        pendingOps: new Map(), flushScheduled: false,
        emitSeats(children, activeSeats) {
          for (const child of children) {
            if (!child?.seat) continue;
            if ([fileMenuSeat, quoteSeat, fileDragSeat, feedbackSeat].includes(child.seat) && !child.children.length && !frames.has(child.seat)) continue;
            const encoded = JSON.stringify(child);
            if (exceedsCardLimit(encoded)) {
              const sentinel = `__oversized__:${encoded.length}`;
              if (frames.get(child.seat) === sentinel) continue;
              frames.set(child.seat, sentinel);
              const fallback = {
                id: child.id,
                tag: 'div',
                seat: child.seat,
                style: { fullWidth: true, padding: [6, 8], fontSize: 12 },
                events: [],
                children: [{
                  id: 0,
                  tag: 'span',
                  style: { fontSize: 12 },
                  events: [],
                  text: '此条目内容过大，无法直接显示',
                  children: [],
                }],
              };
              host.emit(view, 'card', { key: child.seat, tree: fallback });
              continue;
            }
            if (frames.get(child.seat) === encoded) continue;
            frames.set(child.seat, encoded);
            host.emitRaw(view, '{"kind":"card","serial":' + view.serial + ',"key":' + JSON.stringify(child.seat) + ',"tree":' + encoded + '}');
          }
          for (const key of frames.keys()) if (!activeSeats.has(key)) frames.delete(key);
        } });
      view.disposers.push(() => { view.pendingOps.clear(); });
      view.disposers.push(fileMenu.clear);
      view.disposers.push(quote.clear);
      view.disposers.push(() => { for (const preview of previews.values()) preview.clear(); });
      view.disposers.push(fileDrag.clear);
      view.feedback = feedback.mount(view);
      for (const reset of connectionResets) reset();
      host.mount(view, jsx(Transcript, { view }));
      return;
    }
    const view = host.current;
    if (message.serial !== view?.serial) return;
    if (message.kind === 'upsert' || message.kind === 'evict') {
      if (message.kind === 'upsert') {
        cordis.track(view, message.card.key, message.card.block);
        view.pendingOps.set(message.card.key, message.card);
      } else {
        cordis.track(view, message.key);
        view.pendingOps.set(message.key, null);
      }
      if (!view.flushScheduled) {
        view.flushScheduled = true;
        queueMicrotask(() => flushCards(view));
      }
      return;
    }
    flushCards(view);
    if (message.kind === 'appearance') {
      if (typeof message.dark !== 'boolean') return;
      view.dark = message.dark;
      view.theme = message.theme;
      view.dirtyAll = true;
      cordis.appearance(view);
      // Refresh the host styles while keeping the React keys and request scope.
      view.store.set(new Map([...view.store.getSnapshot()].map(([key, card]) => [key, { ...card }])));
      return;
    }
    if (message.kind === 'sessionStatus') return cordis.sessionStatus(view, message.status);
    if (message.kind === 'cordisClientLoad') return cordis.load(view, message);
    if (message.kind === 'cordisClientRetract') return cordis.retract(view, message);
    if (message.kind === 'scheduleCatalogChanged') return schedules.changed();
    if (message.kind === 'skillCatalogChanged') return view.skillCatalogChanged?.();
    if (message.kind === 'showFileMenu') return fileMenu.show(view, message);
    if (message.kind === 'showReview') {
      const card = view.store.getSnapshot().get(message.card);
      if (card?.changes?.seq === message.seq && card.changes.turn === message.turn) view.review.set(message);
      return;
    }
    if (message.kind === 'closeReview') return view.review.set(null);
    const docked = message.docked === true;
    if (message.kind === 'showFilePreview') {
      if (!previews.has(docked)) {
        previews.set(docked, createFilePreview(host, fileMenu, fileDrag.actions, docked));
        view.previews.set(new Map(previews));
      }
      return previews.get(docked).show(view, message);
    }
    if (message.kind === 'closeFilePreview') return previews.get(docked)?.clear();
    if (message.kind === 'showFeedback') return view.feedback.show();
    if (message.kind === 'showMessageFeedback') return view.feedback.message(message.messageId, message.rating);
    if (message.kind === 'feedbackRefresh') return view.feedback.refresh();
    if (message.kind === 'quoteSelection') return quote.show(view, message);
    if (message.kind === 'quoteClear') return quote.clear();
    if (message.kind === 'quoteEscape') return quote.dismiss(view);
    if (message.kind === 'outside') fileMenu.dismiss();
    if (message.kind === 'navigationScroll') {
      const rail = view.store.getSnapshot().get('navigation')?.navigation;
      if (rail) {
        const limit = Math.max(0, rail.items.length * 10 + 2 - rail.height);
        const offset = Math.min(limit, view.navigationViewport.getSnapshot());
        view.navigationViewport.set(Math.max(0, Math.min(limit, offset + message.delta)));
      }
      return;
    }
    host.dispatch(view, message);
  } };
}
