window.__ModuleLoader__.load({
  id: 'dshr-sidebar',
  factory(require) {
    const { useEffect } = require('react');
    return {
      apply(ctx) {
        if (globalThis.__DSHR_SHARED_DESKTOP__ === true) {
          mountSharedClientRoutes(ctx);
          // This embedded client implements desktop panels. Skip the web-only
          // notice for its lifetime without saving an acknowledgement.
          ctx.inject(['slots'], scope => scope.slots.inject('settings.onboarding', () =>
            scope.slots.register({ name: 'settings.onboarding', id: 'welcome-notice', priority: -1, order: -100 },
              function SkipWebPreview({ complete }) {
                useEffect(() => { complete(); }, [complete]);
                return null;
              })));
        }
        ctx.effect(() => {
          const style = document.createElement('style');
          style.textContent = `
            html, body { overflow: hidden; }
            html:is([data-dshr-surface="sidebar"], [data-dshr-surface="workspace-files"]) #root:not([inert]),
            html[data-dshr-surface="settings"] #root:not([inert]),
            html[data-dshr-surface="settings"] body:has([data-shortcut-modal="settings"]) #root,
            html[data-dshr-surface="schedules"] #root,
            html[data-dshr-plugin-manager] #root { visibility: hidden; }
            /* DSH-ADAPT[embedded-shell] 共享宿主已有原生左栏。锁定版 AppFrame 依次渲染左栏、中心列、右栏。
               移除整个左栏及抽屉遮罩，避免后代的 visibility:visible 在悬浮或窄屏时恢复原版导航。 */
            html[data-dshr-surface] #root div:has(> [data-shell-bottom]) > :is(
              div:has(+ div + [data-rightbar-col]), [data-sidebar-mask], [data-side="sidebar"], [data-shell-leading]
            ) { display: none !important; }
            html[data-dshr-surface="session"] #root div:has(> [data-shell-bottom]) > div:has(+ [data-rightbar-col]) {
              grid-column: 1 / 3 !important;
            }
            html:is([data-dshr-surface="sidebar"], [data-dshr-surface="workspace-files"]) #root div:has(> [data-shell-bottom]) { min-width: 1100px; }
            html:is([data-dshr-surface="sidebar"], [data-dshr-surface="workspace-files"]) #root:not([inert]) [data-sidebar-right-panel][data-sidebar-right-open],
            /* DSH-ADAPT[schedules] 只展示任务主面板，切换期间不显示上一个全局页面。 */
            html[data-dshr-surface="schedules"] #root [data-global-panel]:has([data-testid="task-manager-page"]),
            html[data-dshr-plugin-manager] #root [data-plugin-panel] {
              position: fixed !important;
              inset: 0 !important;
              width: 100% !important;
              max-width: none !important;
              visibility: visible;
              pointer-events: auto;
            }
            html:is([data-dshr-plugin-manager], [data-dshr-surface="schedules"]) #root [role="dialog"][aria-modal="true"] { visibility: visible; }
            #root [data-sidebar-right-panel] { --dsh-sidebar-width: 100vw !important; }
          `;
          document.head.append(style);
          const selectMode = event => {
            const request = event?.detail ?? globalThis.__DSHR_SIDEBAR_REQUEST__;
            document.documentElement.dataset.dshrSurface = request?.page ?? 'sidebar';
            document.documentElement.toggleAttribute('data-dshr-plugin-manager', request?.page === 'manager');
          };
          selectMode();
          window.addEventListener('dshr:sidebar-select', selectMode);
          return () => {
            window.removeEventListener('dshr:sidebar-select', selectMode);
            document.documentElement.removeAttribute('data-dshr-plugin-manager');
            delete document.documentElement.dataset.dshrSurface;
            style.remove();
          };
        }, 'DSHR displays the active original panel');
        ctx.inject(['pluginNavigation'], manager => manager.effect(() => {
          const open = () => {
            if (document.documentElement.hasAttribute('data-dshr-plugin-manager')) manager.pluginNavigation.openList();
          };
          window.addEventListener('dshr:sidebar-select', open);
          open();
          return () => window.removeEventListener('dshr:sidebar-select', open);
        }, 'DSHR opens the original plugin manager'));
        ctx.inject(['sessions', 'uiWorkspace', 'sidebarRight', 'sidebarRightTabs', 'layout'], sidebar => sidebar.effect(() => {
          let selected;
          let requested;
          let frame;
          let previousMode;
          const { sessions, uiWorkspace, sidebarRight, sidebarRightTabs } = sidebar;
          const applyRequest = () => {
            frame = undefined;
            if (!requested || !sessions.list.getSnapshot().byId[requested.sessionId]) return;
            const { sessionId, tab, page } = requested;
            if (selected !== sessionId) {
              selected = sessionId;
              uiWorkspace.openSession(sessionId);
            }
            if (sidebarRight.mounted.getSnapshot() !== sessionId) return;
            // The service publishes the selected Session before React adopts
            // its sidebar store. Wait for that Session's own seat to commit.
            if (!document.querySelector(`[data-sidebar-right-session="${CSS.escape(sessionId)}"]:not([hidden])`)) return;
            if (tab === 'files' && sidebarRightTabs.get('files')) sidebarRight.openTab('files');
            if (page !== 'session' && !sidebarRight.isExpanded()) sidebarRight.toggleExpanded();
            const workspace = sessions.list.getSnapshot().byId[sessionId]?.cwd;
            const bound = sessions.binding(sessionId)?.session;
            const current = bound?.projections.faceOf('workingDirectory').getSnapshot();
            const remaining = [];
            for (const item of requested.items ?? []) {
              if (item.sessionId !== sessionId || typeof item.path !== 'string') continue;
              if (typeof workspace !== 'string' || !bound) {
                remaining.push(item);
                continue;
              }
              const address = previewAddress(sessionId, workspace, current, item.path);
              if (!sidebarRightTabs.candidates(address).length) {
                remaining.push(item);
                continue;
              }
              sidebarRight.openResource(address, Number.isSafeInteger(item.line) && item.line > 0
                ? { params: { line: item.line } } : undefined);
            }
            requested = undefined;
            if (remaining.length) requested = { sessionId, page, items: remaining };
            globalThis.__DSHR_SIDEBAR_MOUNTED__ = sessionId;
          };
          const update = () => {
            if (frame === undefined) frame = requestAnimationFrame(applyRequest);
          };
          const select = () => {
            const request = globalThis.__DSHR_SIDEBAR_REQUEST__;
            if (['manager', 'settings', 'schedules', 'hidden'].includes(request?.page)) {
              selected = undefined;
              requested = undefined;
              return;
            }
            if (typeof request?.sessionId !== 'string') return;
            sidebar.layout.selectPanel(null);
            delete globalThis.__DSHR_SIDEBAR_REQUEST__;
            if (requested?.sessionId === request.sessionId) {
              request.items = [...(requested.items ?? []), ...(request.items ?? [])];
            }
            requested = request;
            update();
          };
          const stopList = sessions.list.subscribe(update);
          const stopMount = sidebarRight.mounted.subscribe(update);
          const stopTabs = sidebarRightTabs.subscribe(update);
          const seat = new MutationObserver(() => {
            update();
            if (requested || !selected) return;
            const panel = document.querySelector(
              `[data-sidebar-right-session="${CSS.escape(selected)}"]:not([hidden]) [data-sidebar-right-panel]`,
            );
            if (!panel) return;
            const mode = panel.hasAttribute('data-sidebar-right-open') ? panel.dataset.sidebarRightPanel : 'collapsed';
            if (mode === previousMode || (!previousMode && mode === 'collapsed')) return;
            previousMode = mode;
            window.kurogane?.invoke('dshr.sidebar.chrome', mode).catch(() => {});
          });
          const root = document.getElementById('root');
          if (root) seat.observe(root, { childList: true, subtree: true, attributes: true,
            attributeFilter: ['hidden', 'data-sidebar-right-open', 'data-sidebar-right-panel'] });
          window.addEventListener('dshr:sidebar-select', select);
          select();
          if (!document.documentElement.hasAttribute('data-dshr-plugin-manager')) {
            window.kurogane?.invoke('dshr.sidebar.ready', null).catch(() => {});
          }
          return () => {
            stopList();
            stopMount();
            stopTabs();
            seat.disconnect();
            if (frame !== undefined) cancelAnimationFrame(frame);
            window.removeEventListener('dshr:sidebar-select', select);
          };
        }, 'DSHR navigation of the original sidebar'));
        window.kurogane?.invoke('dshr.sidebar.ready', null).catch(() => {});
      },
    };
  },
});
