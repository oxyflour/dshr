window.__ModuleLoader__.load({
  id: 'dshr-desktop-compat',
  factory() {
    return {
      inject: ['sessions', 'uiWorkspace'],
      apply(ctx) {
        const sessionId = globalThis.__DSHR_SELECTED_SESSION__;
        const page = globalThis.__DSHR_COMPAT_PAGE__;
        if (page === 'schedules') {
          ctx.inject(['layout', 'slots', 'remote'], scope => scope.effect(() => {
            const root = document.getElementById('root');
            let opened = false;
            const reveal = () => {
              if (opened || root?.inert
                || !scope.slots.entries('sidebar.panellist').some(({ options }) => options.id === 'schedules')) return;
              opened = true;
              scope.layout.selectPanel('schedules');
            };
            const unsubscribe = scope.slots.subscribe('sidebar.panellist', reveal);
            const observer = root && new MutationObserver(reveal);
            observer?.observe(root, { attributes: true, attributeFilter: ['inert'] });
            const open = scope.uiWorkspace.openSession;
            const start = scope.uiWorkspace.startSession;
            scope.uiWorkspace.openSession = function (target) {
              if (typeof target === 'string' && scope.sessions.list.getSnapshot().ids.includes(target)
                && typeof window.ipc?.postMessage === 'function') {
                window.ipc.postMessage(JSON.stringify({ kind: 'open-scheduled-session', sessionId: target }));
              } else {
                open.call(this, target);
              }
            };
            scope.uiWorkspace.startSession = function (workspaceId, options) {
              if (workspaceId === undefined && options?.whenDraftExists === 'append'
                && typeof options.prompt === 'string' && typeof window.ipc?.postMessage === 'function') {
                window.ipc.postMessage(JSON.stringify({ kind: 'start-schedule-conversation', prompt: options.prompt }));
              } else {
                start.call(this, workspaceId, options);
              }
            };
            let revision = 0;
            let refreshing = false;
            let active = true;
            const refresh = async () => {
              revision++;
              if (refreshing) return;
              refreshing = true;
              try {
                let current;
                do {
                  current = revision;
                  await scope.sessions.refresh();
                } while (active && current !== revision);
              } finally {
                refreshing = false;
              }
            };
            const changed = () => { void refresh().catch(() => {}); };
            const unsubscribeSchedule = scope.remote.$on('schedule/changed', changed);
            window.addEventListener('focus', changed);
            reveal();
            return () => {
              active = false;
              window.removeEventListener('focus', changed);
              unsubscribeSchedule();
              scope.uiWorkspace.openSession = open;
              scope.uiWorkspace.startSession = start;
              unsubscribe();
              observer?.disconnect();
            };
          }, 'DSHR opens the original task manager'));
          return;
        }
        if (sessionId === null) {
          if (page === 'settings') {
            ctx.inject(['slots'], (settingsCtx) => settingsCtx.effect(() => {
              const root = document.getElementById('root');
              let requested = false;
              const open = () => {
                // First-run onboarding can close the settings shell when it appears.
                if (root?.inert) {
                  if (!document.querySelector('[data-shortcut-modal="settings"]')) requested = false;
                  return;
                }
                if (requested) return;
                const settings = settingsCtx.slots.entries('sidebar.settings')[0]?.store;
                const models = settingsCtx.slots.entries('settings.section').some(({ options }) => options.id === 'models');
                if (!settings || !models) return;
                requested = true;
                settings.create().actions.openSection('models');
              };
              const unsubscribeShell = settingsCtx.slots.subscribe('sidebar.settings', open);
              const unsubscribeSections = settingsCtx.slots.subscribe('settings.section', open);
              const observer = new MutationObserver(open);
              if (root) observer.observe(root, { attributes: true, attributeFilter: ['inert'] });
              open();
              return () => {
                observer.disconnect();
                unsubscribeShell();
                unsubscribeSections();
              };
            }, 'DSHR opens the Models settings'));
            return;
          }
          ctx.inject(['pluginNavigation'], (pluginCtx) => pluginCtx.pluginNavigation.openList());
          return;
        }
        if (typeof sessionId !== 'string') return;
        const sidebarTab = page === 'workspace-files' ? 'files' : page === 'terminal' ? 'terminal' : undefined;
        const embedded = globalThis.__DSHR_EMBEDDED_SIDEBAR__ === true;
        ctx.inject(['sidebarRight', 'sidebarRightTabs', 'slots'], (scope) => scope.effect(() => {
          const { sidebarRight, sidebarRightTabs } = scope;
          const embeddedStyle = embedded ? mountEmbeddedSidebarStyle() : undefined;
          const observeChrome = embedded ? observeEmbeddedSidebarChrome() : undefined;
          let active = true;
          let opened = false;
          let catalogFace;
          let unsubscribeCatalog;
          let catalogRequested = false;
          let selectingCatalogRoot = false;
          let catalogObserver;
          let catalogFrame;
          let catalogSession;
          let unsubscribeCatalogSession;
          let openingTrigger;
          let confirmingPanel;
          const feedbackSlot = 'conversation.chat.assistant-actions';
          const root = document.getElementById('root');
          let selectingFeedbackRoot = false;
          let feedbackUi;
          let trajectoryRequested = false;
          const trajectory = trajectoryNavigation(
            root, sessionId, scope.slots, () => sidebarRight.mounted.getSnapshot() === sessionId,
          );
          const catalogTrigger = (root) => {
            if (root.inert || ![...root.querySelectorAll('[data-conversation-session]')].some(view =>
              view.dataset.conversationSession === sessionId && view.getClientRects().length
              && !view.closest('[data-sidebar-chat]'))) return undefined;
            return [...root.querySelectorAll('[data-subagent-count]')]
              .map(count => count.closest('button'))
              .find(button => button?.getClientRects().length && !button.closest('[data-sidebar-chat]'));
          };
          const stopCatalogWait = () => {
            catalogObserver?.disconnect();
            catalogObserver = undefined;
            unsubscribeCatalogSession?.();
            unsubscribeCatalogSession = undefined;
            catalogSession = undefined;
            openingTrigger = undefined;
            confirmingPanel = undefined;
            if (catalogFrame !== undefined) cancelAnimationFrame(catalogFrame);
            catalogFrame = undefined;
          };
          const openCatalogWhenReady = (root) => {
            catalogFrame = undefined;
            if (!active || !catalogRequested || sidebarRight.mounted.getSnapshot() !== sessionId) return;
            const trigger = catalogTrigger(root);
            if (trigger?.getAttribute('aria-expanded') !== 'true') {
              confirmingPanel = undefined;
              if (trigger && openingTrigger !== trigger) {
                openingTrigger = trigger;
                trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
              }
              return;
            }
            openingTrigger = undefined;
            const panel = document.querySelector('[data-subagent-panel]');
            if (!panel || ctx.sessions.list.getSnapshot().projectionsBySession[sessionId]?.state === 'loading') {
              confirmingPanel = undefined;
              return;
            }
            if (confirmingPanel !== panel) {
              // The original panel can be replaced when a reselected session finishes hydration.
              confirmingPanel = panel;
              catalogFrame = requestAnimationFrame(() => openCatalogWhenReady(root));
              return;
            }
            catalogRequested = false;
            selectingCatalogRoot = false;
            stopCatalogWait();
          };
          const reveal = () => queueMicrotask(() => {
            if (!active) return;
            const queue = globalThis.__DSHR_FILE_PREVIEWS__;
            if (Array.isArray(queue)) {
              for (let i = queue.length - 1; i >= 0; i--) {
                if (queue[i]?.openTrajectory === true) {
                  if (queue[i].sessionId === sessionId) trajectoryRequested = true;
                  queue.splice(i, 1);
                  continue;
                }
                if (queue[i]?.openSubagentCatalog !== true) continue;
                if (queue[i].sessionId === sessionId) catalogRequested = true;
                queue.splice(i, 1);
              }
            }
            const mounted = sidebarRight.mounted.getSnapshot() === sessionId;
            if (!mounted && !selectingFeedbackRoot && queue?.some(request => request.sessionId === sessionId && request.openFeedback)
                && ctx.sessions.list.getSnapshot().byId[sessionId]) {
              selectingFeedbackRoot = true;
              ctx.uiWorkspace.openSession(sessionId);
            }
            if (trajectoryRequested && ctx.sessions.list.getSnapshot().byId[sessionId]) {
              trajectoryRequested = false;
              if (!mounted) ctx.uiWorkspace.openSession(sessionId);
              trajectory.open();
            }
            if (catalogRequested) {
              if (!mounted && !selectingCatalogRoot && ctx.sessions.list.getSnapshot().byId[sessionId]) {
                selectingCatalogRoot = true;
                ctx.uiWorkspace.openSession(sessionId);
              }
              const root = document.getElementById('root');
              if (mounted && root) {
                const session = ctx.sessions.binding(sessionId)?.session;
                if (catalogSession !== session) {
                  unsubscribeCatalogSession?.();
                  catalogSession = session;
                  unsubscribeCatalogSession = session?.subscribe(reveal);
                }
                if (!catalogObserver) {
                  catalogObserver = new MutationObserver(reveal);
                  catalogObserver.observe(root, { childList: true, subtree: true, attributes: true,
                    attributeFilter: ['aria-expanded', 'hidden', 'inert'] });
                }
                const state = session?.getSnapshot().openState;
                if ((state === 'open' || state === 'error') && catalogFrame === undefined) {
                  catalogFrame = requestAnimationFrame(() => openCatalogWhenReady(root));
                }
              }
            }
            if (!mounted) return;
            selectingFeedbackRoot = false;
            const openingResources = Array.isArray(queue) && queue.length !== 0;
            const requestedTab = globalThis.__DSHR_SIDEBAR_TAB__;
            if (embedded && (requestedTab === 'current' || (requestedTab === 'files' && sidebarRightTabs.get('files')))) {
              delete globalThis.__DSHR_SIDEBAR_TAB__;
              if (requestedTab === 'files') {
                const existing = sidebarRight.openTabs.getSnapshot().find(tab => tab.sessionId === sessionId && tab.kind === 'files');
                if (existing) sidebarRight.focus(existing.tabId);
                else sidebarRight.openTab('files');
              }
              if (!sidebarRight.isExpanded()) sidebarRight.toggleExpanded();
            }
            if (!opened && sidebarTab !== undefined && sidebarRightTabs.get(sidebarTab)) {
              opened = true;
              if (!openingResources) {
                sidebarRight.openTab(sidebarTab);
                if (!sidebarRight.isExpanded()) sidebarRight.toggleExpanded();
              }
            }
            if (!openingResources) return;
            const workspace = ctx.sessions.list.getSnapshot().byId[sessionId]?.cwd;
            const bound = ctx.sessions.binding(sessionId)?.session;
            if (!bound || typeof workspace !== 'string') return;
            const current = bound.projections.faceOf('workingDirectory').getSnapshot();
            for (const request of queue.splice(0)) {
              if (request?.sessionId !== sessionId) continue;
              if (request.openFeedback) {
                const target = request.openFeedback;
                if (!feedbackUi || root?.inert) {
                  queue.push(request);
                  continue;
                }
                if (target.kind === 'session') {
                  feedbackUi.openSession(sessionId);
                  continue;
                }
                if (target.kind !== 'message' || typeof target.messageId !== 'string'
                    || !['positive', 'negative'].includes(target.rating)) continue;
                const entry = scope.slots.entries(feedbackSlot).find(({ options }) => options.id === 'feedback');
                if (typeof entry?.inject !== 'function') {
                  queue.push(request);
                  continue;
                }
                const actions = entry.inject(sessionId);
                void actions.ensure().then(loaded => {
                  if (!active || sidebarRight.mounted.getSnapshot() !== sessionId) return;
                  if (loaded.ok && actions.current(target.messageId)?.rating === target.rating) {
                    return actions.retract(target.messageId, target.rating);
                  }
                  actions.openDialog(target.messageId, target.rating);
                }).catch(error => console.error('DSHR feedback action:', error));
                continue;
              }
              if (request.childSessionId !== undefined) {
                const { childSessionId, mode } = request;
                if (typeof childSessionId !== 'string' || !childSessionId.trim()
                  || !['continuable', 'one-shot', 'unknown'].includes(mode)) continue;
                const face = bound.projections.faceOf('subagentCatalog');
                if (catalogFace !== face) {
                  unsubscribeCatalog?.();
                  catalogFace = face;
                  unsubscribeCatalog = face.subscribe(reveal);
                }
                const child = face.getSnapshot()?.find(entry => entry.id === childSessionId);
                if (!child) {
                  queue.push(request);
                  continue;
                }
                if (child.mode !== mode) continue;
                const query = new URLSearchParams({ parent: sessionId, mode });
                const address = `dsh-resource://subagentchat/session/${encodeURIComponent(childSessionId)}?${query}`;
                if (sidebarRightTabs.candidates(address).length === 0) {
                  queue.push(request);
                } else {
                  sidebarRight.openResource(address, { kind: 'subagentchat', preferNewPane: true });
                }
                continue;
              }
              const address = typeof request.path === 'string' && request.path
                ? previewAddress(sessionId, workspace, current, request.path)
                : Number.isSafeInteger(request.seq) && request.seq >= 0 && Number.isSafeInteger(request.turn) && request.turn > 0
                  ? `dsh-resource://changes-review/session/${encodeURIComponent(sessionId)}/${request.seq}/${request.turn}` : null;
              if (!address) continue;
              if (sidebarRightTabs.candidates(address).length === 0) {
                queue.push(request);
                continue;
              }
              if (Number.isSafeInteger(request.line) && request.line > 0) {
                sidebarRight.openResource(address, { params: { line: request.line } });
              } else {
                sidebarRight.openResource(address);
              }
            }
          });
          const unsubscribeMount = sidebarRight.mounted.subscribe(reveal);
          const unsubscribeTabs = sidebarRightTabs.subscribe(reveal);
          const unsubscribeSessions = ctx.sessions.list.subscribe(reveal);
          const unsubscribeFeedback = scope.slots.subscribe(feedbackSlot, reveal);
          const disposeFeedbackAvailability = scope.inject(['feedbackUi'], feedbackScope => feedbackScope.effect(() => {
            feedbackUi = feedbackScope.feedbackUi;
            reveal();
            return () => { feedbackUi = undefined; };
          }, 'DSHR opens the original feedback form'));
          const feedbackObserver = root && new MutationObserver(reveal);
          feedbackObserver?.observe(root, { attributes: true, attributeFilter: ['inert'] });
          window.addEventListener('dshr:open-file-preview', reveal);
          if (embedded) window.addEventListener('dshr:select-sidebar-tab', reveal);
          reveal();
          return () => {
            active = false;
            unsubscribeMount();
            unsubscribeTabs();
            unsubscribeSessions();
            unsubscribeFeedback();
            if (typeof disposeFeedbackAvailability === 'function') disposeFeedbackAvailability();
            feedbackObserver?.disconnect();
            unsubscribeCatalog?.();
            stopCatalogWait();
            trajectory.close();
            window.removeEventListener('dshr:open-file-preview', reveal);
            if (embedded) window.removeEventListener('dshr:select-sidebar-tab', reveal);
            observeChrome?.disconnect();
            embeddedStyle?.remove();
          };
        }, 'DSHR opens the selected sidebar resource'));
        ctx.effect(() => {
          let opened = false;
          const open = () => {
            if (opened || !ctx.sessions.list.getSnapshot().byId[sessionId]) return;
            opened = true;
            ctx.uiWorkspace.openSession(sessionId);
          };
          const stop = ctx.sessions.list.subscribe(open);
          open();
          return stop;
        }, 'DSHR opens the selected session');
      },
    };
  },
});

function mountEmbeddedSidebarStyle() {
  const style = document.createElement('style');
  // Keep the locked Client's workspace and Session providers mounted. Only the
  // original rightbar is visible inside the native sidebar HWND.
  style.textContent = `
    html, body { overflow: hidden; }
    #root:not([inert]) { visibility: hidden; }
    /* Let the hidden AppFrame use its desktop layout inside the narrower child HWND.
       The visible panel itself always fills the actual WebView viewport. */
    #root div:has(> [data-shell-bottom]) { min-width: 1100px; }
    #root:not([inert]) [data-sidebar-right-panel][data-sidebar-right-open] {
      position: fixed !important;
      inset: 0 !important;
      width: 100% !important;
      max-width: none !important;
      --dsh-sidebar-width: 100vw !important;
      visibility: visible;
      pointer-events: auto;
    }
  `;
  document.head.append(style);
  return style;
}

function observeEmbeddedSidebarChrome() {
  const root = document.getElementById('root');
  if (!root) return undefined;
  let previous;
  const observer = new MutationObserver(() => {
    const panel = root.querySelector('[data-sidebar-right-panel]');
    if (!panel) return;
    const mode = panel.hasAttribute('data-sidebar-right-open') ? panel.dataset.sidebarRightPanel : 'collapsed';
    if (mode === previous || (!previous && mode === 'collapsed')) return;
    previous = mode;
    window.ipc?.postMessage(`dshr-sidebar:${mode}`);
  });
  observer.observe(root, {
    subtree: true, childList: true, attributes: true,
    attributeFilter: ['data-sidebar-right-open', 'data-sidebar-right-panel'],
  });
  return observer;
}

function trajectoryNavigation(root, sessionId, slots, mounted) {
  let observer;
  let timeout;
  let message;
  let openedMenu = false;
  const currentConversation = () => {
    if (!root || root.inert || !mounted()) return undefined;
    const content = [...root.querySelectorAll('[data-conversation-session]')].find(view =>
      view.dataset.conversationSession === sessionId && view.getClientRects().length
      && !view.closest('[data-sidebar-chat]'));
    return content?.parentElement;
  };
  const stop = () => {
    observer?.disconnect();
    observer = undefined;
    clearTimeout(timeout);
    timeout = undefined;
    openedMenu = false;
  };
  const activate = (button) => {
    stop();
    if (button.getAttribute('aria-selected') !== 'true') button.click();
  };
  const select = () => {
    const view = currentConversation();
    if (!view) return;
    const entry = slots.entries('conversation.view').find(({ options }) => options.id === 'trajectory');
    const label = typeof entry?.options.label === 'function' ? entry.options.label() : entry?.options.label;
    if (typeof label !== 'string') return;
    const matchesLabel = (control) => control.getClientRects().length && control.textContent.trim() === label;
    const strip = view.querySelector('[data-conversation-tabs]');
    const tab = strip && [...strip.querySelectorAll('[role="tab"]')].find(matchesLabel);
    if (tab) return activate(tab);
    const more = strip?.parentElement.querySelector('button[aria-haspopup="menu"]');
    if (!more) return;
    const menu = [...document.querySelectorAll('[role="menu"]')].find(
      candidate => candidate.getClientRects().length && [...candidate.querySelectorAll('[role="menuitem"]')].some(matchesLabel),
    );
    const item = menu && [...menu.querySelectorAll('[role="menuitem"]')].find(matchesLabel);
    if (item) return activate(item);
    if (!openedMenu && more.getAttribute('aria-expanded') !== 'true') {
      openedMenu = true;
      more.click();
    }
  };
  return {
    open() {
      stop();
      message?.remove();
      if (!root) return;
      observer = new MutationObserver(select);
      observer.observe(document.body, {
        subtree: true, childList: true, attributes: true, attributeFilter: ['inert', 'aria-expanded'],
      });
      timeout = setTimeout(() => {
        stop();
        const view = currentConversation();
        if (!view) return;
        message = document.createElement('p');
        message.setAttribute('role', 'status');
        message.dataset.dshrTrajectoryUnavailable = '';
        message.textContent = '当前设置或插件未提供轨迹视图。';
        view.prepend(message);
      }, 4000);
      select();
    },
    close() {
      stop();
      message?.remove();
    },
  };
}
