window.__ModuleLoader__.load({
  id: 'dshr-sidebar',
  factory(require) {
    const { useEffect } = require('react');
    return {
      apply(ctx) {
        if (globalThis.__DSHR_SHARED_DESKTOP__ === true) {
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
            html[data-dshr-surface]:not([data-dshr-surface="session"]) #root:not([inert]) { visibility: hidden; }
            /* DSH-ADAPT[embedded-shell] 共享宿主已有原生左栏。锁定版 AppFrame 依次渲染左栏、中心列、右栏。
               移除整个左栏及抽屉遮罩，避免后代的 visibility:visible 在悬浮或窄屏时恢复原版导航。 */
            html[data-dshr-surface] #root div:has(> [data-shell-bottom]) > :is(
              div:has(+ div + [data-rightbar-col]), [data-sidebar-mask], [data-side="sidebar"], [data-shell-leading]
            ) { display: none !important; }
            html[data-dshr-surface="session"] #root div:has(> [data-shell-bottom]) > div:has(+ [data-rightbar-col]) {
              grid-column: 1 / 3 !important;
            }
            html:is([data-dshr-surface="sidebar"], [data-dshr-surface="workspace-files"]) #root div:has(> [data-shell-bottom]) { min-width: 1100px; }
            html:is([data-dshr-surface="sidebar"], [data-dshr-surface="workspace-files"]) #root:not([inert]) [data-sidebar-right-panel][data-sidebar-right-open] {
              position: fixed !important;
              inset: 0 !important;
              width: 100% !important;
              max-width: none !important;
              visibility: visible;
              pointer-events: auto;
            }
            #root [data-sidebar-right-panel] { --dsh-sidebar-width: 100vw !important; }
          `;
          document.head.append(style);
          const selectMode = event => {
            const request = event?.detail ?? globalThis.__DSHR_SIDEBAR_REQUEST__;
            document.documentElement.dataset.dshrSurface = request?.page ?? 'sidebar';
          };
          selectMode();
          window.addEventListener('dshr:sidebar-select', selectMode);
          return () => {
            window.removeEventListener('dshr:sidebar-select', selectMode);
            delete document.documentElement.dataset.dshrSurface;
            style.remove();
          };
        }, 'DSHR displays the active original panel');
        ctx.inject(['sessions', 'uiWorkspace', 'sidebarRight', 'layout'], sidebar => sidebar.effect(() => {
          let selected;
          let requested;
          let frame;
          let previousMode;
          const { sessions, uiWorkspace, sidebarRight } = sidebar;
          const applyRequest = () => {
            frame = undefined;
            if (!requested || !sessions.list.getSnapshot().byId[requested.sessionId]) return;
            const { sessionId, page } = requested;
            if (selected !== sessionId) {
              selected = sessionId;
              uiWorkspace.openSession(sessionId);
            }
            if (sidebarRight.mounted.getSnapshot() !== sessionId) return;
            // The service publishes the selected Session before React adopts
            // its sidebar store. Wait for that Session's own seat to commit.
            if (!document.querySelector(`[data-sidebar-right-session="${CSS.escape(sessionId)}"]:not([hidden])`)) return;
            if (page !== 'session' && !sidebarRight.isExpanded()) sidebarRight.toggleExpanded();
            requested = undefined;
            globalThis.__DSHR_SIDEBAR_MOUNTED__ = sessionId;
          };
          const update = () => {
            if (frame === undefined) frame = requestAnimationFrame(applyRequest);
          };
          const select = () => {
            const request = globalThis.__DSHR_SIDEBAR_REQUEST__;
            if (request?.page === 'hidden') {
              selected = undefined;
              requested = undefined;
              return;
            }
            if (typeof request?.sessionId !== 'string') return;
            sidebar.layout.selectPanel(null);
            delete globalThis.__DSHR_SIDEBAR_REQUEST__;
            requested = request;
            update();
          };
          const stopList = sessions.list.subscribe(update);
          const stopMount = sidebarRight.mounted.subscribe(update);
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
          window.kurogane?.invoke('dshr.sidebar.ready', null).catch(() => {});
          return () => {
            stopList();
            stopMount();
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
