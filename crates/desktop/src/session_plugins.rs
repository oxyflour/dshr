use std::sync::Arc;

use gpui::{AnyWindowHandle, App, Context, Div, Entity, WeakEntity, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button};
use tempfile::TempDir;

use crate::compatibility_host::{ActiveSession, Host, HostEvent, PluginsPage};
use crate::compatibility_turns::{ActionResult, ApprovalNotice, TurnAction};
use crate::file_preview::{FilePreview, SidebarItem, SidebarRequest};
use crate::web_compat::{SidebarChrome, SidebarTab};
use crate::schedule_worker::ScheduleEvent;
use crate::workspace_state::WorkspaceAction;

use super::{ApprovalPrompt, Conversation, TurnScope, copy_io_error};

pub(super) struct SessionPlugins {
    scope: String,
    session_scope: Option<TurnScope>,
    host: Host,
    files: Option<Arc<TempDir>>,
}

#[derive(Clone)]
pub(super) struct SessionResourceTarget {
    view: WeakEntity<Conversation>,
    scope: TurnScope,
}

impl SessionResourceTarget {
    pub(super) fn new(view: &Entity<Conversation>, cx: &App) -> Option<Self> {
        Some(Self {
            view: view.downgrade(),
            scope: view.read(cx).selected_scope()?,
        })
    }

    pub(super) fn open(&self, file: FilePreview, cx: &mut App) {
        let _ = self.view.update(cx, |this, cx| {
            this.open_workspace_sidebar(
                &self.scope,
                SidebarItem::File(file),
                PluginsPage::WorkspaceFiles,
                cx,
            )
        });
    }

    pub(super) fn file_menu(&self, file: FilePreview, position: gpui::Point<gpui::Pixels>, cx: &mut App) {
        let _ = self.view.update(cx, |this, cx| {
            this.show_transcript_file_menu(&self.scope, file, Some(position), cx)
        });
    }

    pub(super) fn open_subagent(&self, id: &str, cx: &mut App) {
        let _ = self.view.update(cx, |this, cx| {
            this.open_subagent_sidebar(&self.scope, id, cx)
        });
    }

    pub(super) fn workspace(&self) -> &std::path::Path {
        &self.scope.0
    }

    pub(super) fn preview_markdown_image(
        &self,
        image: super::markdown_images::MarkdownImage,
        alt: String,
        cx: &mut App,
    ) {
        let _ = self.view.update(cx, |this, cx| {
            if this.is_turn_scope(&self.scope) {
                this.markdown_image_preview = Some((self.scope.clone(), image, alt));
                cx.notify();
            }
        });
    }

}

impl Conversation {
    pub(super) fn open_hosted_desktop_settings(&mut self, cx: &mut Context<Self>) {
        if self.embedded_plugin_page == Some(PluginsPage::Settings) {
            return;
        }
        self.open_plugins(PluginsPage::Settings, cx);
        if self.embedded_plugin_page == Some(PluginsPage::Settings)
            && let Some(window) = self.main_window
        {
            let focus = self.settings_focus.clone();
            let _ = window.update(cx, |_, window, _| {
                window.on_next_frame(move |window, _| window.focus(&focus));
            });
        }
    }

    pub(super) fn close_hosted_desktop_settings(&mut self, cx: &mut Context<Self>) -> bool {
        self.dismiss_plugin_panel(cx);
        self.request_sidebar_settings_focus()
    }

    pub(super) fn open_schedule_task(&mut self, scope: TurnScope, task: String, cx: &mut Context<Self>) {
        if self.is_turn_scope(&scope) && self.can_open_session_plugins() {
            self.open_main_panel(PluginsPage::Schedules, Some((scope, task)), cx);
        }
    }

    pub(super) fn open_workspace_sidebar(
        &mut self,
        scope: &TurnScope,
        item: SidebarItem,
        _page: PluginsPage,
        cx: &mut Context<Self>,
    ) {
        if !self.is_turn_scope(scope) || !self.can_open_session_plugins() {
            return;
        }
        let opened = match item {
            SidebarItem::File(_) => self.open_embedded_sidebar(SidebarTab::Files, cx),
            SidebarItem::Subagent { open_in_conversation: true, .. } => {
                self.show_session_panel(Some(PluginsPage::Session), SidebarTab::Current, cx)
            }
            SidebarItem::Review { .. } | SidebarItem::Subagent { .. } => {
                self.open_embedded_sidebar(SidebarTab::Current, cx)
            }
        };
        if opened {
            self.embedded_sidebar.update(cx, |view, cx| {
                view.queue(
                    SidebarRequest {
                        session_id: scope.1.clone(),
                        item,
                    },
                    cx,
                )
            });
        }
    }

    pub(super) fn can_open_session_plugins(&self) -> bool {
        self.can_navigate()
            || (!self.closing
                && self.turn_started
                && self
                    .cancellation
                    .as_ref()
                    .is_some_and(|turn| !turn.is_cancelled()))
    }

    pub(super) fn open_plugins(&mut self, page: PluginsPage, cx: &mut Context<Self>) {
        if self.embedded_plugin_page == Some(page) {
            self.dismiss_plugin_panel(cx);
            return;
        }
        if page.has_session() {
            self.show_session_panel(Some(page), SidebarTab::Current, cx);
            return;
        }
        if !self.can_change_selection() {
            return;
        }
        if matches!(page, PluginsPage::Schedules | PluginsPage::Manager) {
            self.open_main_panel(page, None, cx);
            return;
        }
        if page == PluginsPage::Settings && self.ensure_desktop_host(cx) {
            self.embedded_plugin_page = Some(page);
            self.embedded_sidebar
                .update(cx, |view, cx| view.open_settings(cx));
            cx.notify();
        }
    }

    pub(super) fn open_main_panel(&mut self, page: PluginsPage, task: Option<(TurnScope, String)>, cx: &mut Context<Self>) {
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        self.panel_generation += 1;
        self.react_workspace.settings = (page == PluginsPage::Settings)
            .then(|| (self.panel_generation, Default::default()));
        self.schedule_task = task;
        self.embedded_plugin_page = Some(page);
        self.release_idle_sidebar(cx);
        cx.notify();
    }

    pub(super) fn settings_generation(&self) -> Option<u64> {
        self.react_workspace.settings.as_ref().map(|(generation, _)| *generation)
            .filter(|_| self.embedded_plugin_page == Some(PluginsPage::Settings))
    }

    pub(super) fn manager_panel_open(&self) -> bool {
        self.embedded_plugin_page == Some(PluginsPage::Manager)
    }

    pub(super) fn schedule_panel_open(&self) -> bool {
        self.embedded_plugin_page == Some(PluginsPage::Schedules)
    }

    pub(super) fn current_schedule_task(&self) -> Option<&str> {
        self.schedule_task.as_ref().filter(|(scope, _)| self.schedule_panel_open() && self.is_turn_scope(scope))
            .map(|(_, id)| id.as_str())
    }

    pub(super) fn open_embedded_sidebar(
        &mut self,
        tab: SidebarTab,
        cx: &mut Context<Self>,
    ) -> bool {
        self.show_session_panel(None, tab, cx)
    }

    fn show_session_panel(
        &mut self,
        page: Option<PluginsPage>,
        tab: SidebarTab,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((workspace, id)) = self.selected_scope() else {
            return false;
        };
        if !self.can_open_session_plugins() || self.workspace_state.flags(&id).archived {
            return false;
        }
        if page.is_none()
            && !self.turn_started
            && !self
                .sessions
                .iter()
                .any(|entry| entry.id == id && entry.workspace == workspace)
        {
            self.status = Some("当前会话尚未保存。打开已有会话即可使用官方会话插件。".into());
            cx.notify();
            return false;
        }
        if !self.ensure_session_host(cx) {
            return false;
        }
        if page.is_none() {
            self.embedded_sidebar_tab = Some(tab);
        }
        self.embedded_plugin_page = page;
        let selection = crate::sidebar_host::SidebarSelection {
            id,
            attach_blank_workspace: page == Some(PluginsPage::Session) && !self.turn_started,
            directory: self
                .working_directory
                .clone()
                .filter(|path| path.is_dir())
                .unwrap_or_else(|| workspace.clone()),
            workspace,
        };
        self.embedded_sidebar
            .update(cx, |view, cx| view.open(selection, tab, page, cx));
        cx.notify();
        true
    }

    pub(super) fn restore_embedded_sidebar(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.embedded_plugin_page.take() {
            if page == PluginsPage::Session
                && self.show_session_panel(Some(page), SidebarTab::Current, cx)
            {
                return;
            }
        }
        self.dismiss_plugin_panel(cx);
    }

    // A settings page must not pin an invisible Host for later
    // turns. Session windows may own terminals even while their tab is hidden.
    pub(super) fn release_idle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.desktop_host.is_none() || self.plugins.is_some()
            || self.embedded_sidebar_tab.is_some()
            || self.embedded_plugin_page.is_some_and(|page| !matches!(page, PluginsPage::Schedules | PluginsPage::Manager))
            || !self.embedded_sidebar.read(cx).global_only()
            || self.turn_completion.is_some() || !self.background_turns.is_empty()
        {
            return;
        }
        self.child_turns.mcp.publish(None);
        self.closing_hosts.retain(|host| !host.is_closed());
        if let Some(host) = self.desktop_host.take() {
            self.closing_hosts.push(host.completion());
        }
        // Replace the entity and all subscriptions together. Late page events
        // from the closing CEF instance cannot reach a newly opened page.
        let old = self.embedded_sidebar.clone();
        (self.embedded_sidebar, self._embedded_sidebar_subscriptions) = Self::new_sidebar(cx);
        if let Some(done) = old.update(cx, |view, cx| view.shutdown(cx)) {
            self.closing_hosts.push(done.clone());
            cx.spawn(async move |_, _| {
                let _ = done.recv().await;
                drop(old);
            }).detach();
        }
        self.refresh_preset_menu();
    }

    pub(super) fn dismiss_plugin_panel(&mut self, cx: &mut Context<Self>) {
        self.embedded_plugin_page = None;
        self.react_workspace.settings = None;
        if self
            .embedded_sidebar_tab
            .is_some_and(|tab| self.open_embedded_sidebar(tab, cx))
        {
            return;
        }
        self.embedded_sidebar_tab = None;
        self.embedded_sidebar_fullscreen = false;
        self.embedded_sidebar.update(cx, |view, _| view.hide(true));
        self.release_idle_sidebar(cx);
        cx.notify();
    }

    pub(super) fn update_embedded_sidebar_chrome(
        &mut self,
        chrome: SidebarChrome,
        cx: &mut Context<Self>,
    ) {
        if self.embedded_plugin_page.is_some() || self.embedded_sidebar_tab.is_none() {
            return;
        }
        match chrome {
            SidebarChrome::Collapsed => {
                self.embedded_sidebar_tab = None;
                self.embedded_sidebar_fullscreen = false;
                self.embedded_sidebar.update(cx, |view, _| view.hide(true));
            }
            SidebarChrome::Docked => self.embedded_sidebar_fullscreen = false,
            SidebarChrome::Fullscreen => self.embedded_sidebar_fullscreen = true,
        }
        cx.notify();
    }

    pub(super) fn render_embedded_sidebar(&self, cx: &Context<Self>) -> Option<Div> {
        if self.embedded_plugin_page == Some(PluginsPage::Settings)
            || (self.embedded_plugin_page.is_none() && self.embedded_sidebar_tab.is_none())
        {
            return None;
        }
        let main = self.schedule_panel_open() || self.manager_panel_open();
        let full_width = self.current_schedule_task().is_none() &&
            (self.embedded_plugin_page.is_some() || self.embedded_sidebar_fullscreen);
        let colors = &cx.theme().colors;
        Some(
            div()
                .when(full_width, |panel| panel.flex_1())
                .when(!full_width, |panel| panel.w(px(420.)))
                .flex_shrink_0()
                .min_h_0()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(colors.border)
                .bg(colors.background)
                .when(
                    self.embedded_plugin_page
                        .is_some_and(|page| page != PluginsPage::Manager),
                    |panel| {
                        panel.child(
                            div().flex().justify_end().p_1().child(
                                // DSH-ADAPT[plugin-back] 非管理页的“返回会话”与轨迹返回按钮共用次要文字色。
                                Button::new("dismiss-plugin-panel")
                                    .ghost()
                                    .small()
                                    .text_color(colors.muted_foreground)
                                    .label("返回会话")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.dismiss_plugin_panel(cx)),
                                    ),
                            ),
                        )
                    },
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex().flex_col()
                        .when(main, |panel| panel.children(self.react_main_panel(cx)))
                        .when(!main, |panel| panel.child(self.embedded_sidebar.clone())),
                ),
        )
    }

    pub(super) fn settings_overlay(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        if self.embedded_plugin_page != Some(PluginsPage::Settings) {
            return None;
        }
        let overlay = div().id("desktop-settings-overlay");
        let content = if self.settings_generation().is_some() {
            div().size_full().flex().items_center().justify_center()
                .bg(gpui::rgba(0x00000055)).p_4()
                .child(div().id("core-settings-panel").occlude().size_full()
                    .max_w(px(880.)).max_h(px(640.)).rounded_xl().overflow_hidden()
                    .bg(cx.theme().colors.background)
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.react_settings_panel(cx)))
                .into_any_element()
        } else {
            self.embedded_sidebar.clone().into_any_element()
        };
        Some(
            rok_ui::components::interaction::trap_focus(overlay, &self.settings_focus)
                .track_focus(&self.settings_focus)
                .absolute()
                .inset_0()
                .occlude()
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        if !this.close_hosted_desktop_settings(cx) {
                            window.focus(this.composer.read(cx).focus_handle_ref());
                        }
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        if !this.close_hosted_desktop_settings(cx) {
                            window.focus(this.composer.read(cx).focus_handle_ref());
                        }
                    }),
                )
                .child(content),
        )
    }

    pub(super) fn turn_tool_source(&self, cx: &mut Context<Self>) -> crate::stock_turn::ToolSource {
        let (send, requests) = async_channel::unbounded();
        let source = crate::stock_turn::ToolSource(send);
        cx.spawn(async move |view, cx| {
            while let Ok(request) = requests.recv().await {
                request.resolve(|| view.update(cx, |this, cx| this.schedule_service(cx)).ok().flatten());
            }
        }).detach();
        source
    }

    pub(super) fn schedule_archive_host(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::compatibility_host::McpChannel> {
        if self.scheduler.is_some()
            || self
                .data_home
                .as_ref()
                .is_ok_and(|home| super::session_schedule::has_saved_schedule_work(home))
        {
            return self.schedule_service(cx);
        }
        None
    }

    pub(super) fn schedule_service(&mut self, cx: &mut Context<Self>) -> Option<crate::compatibility_host::McpChannel> {
        if self.closing {
            return None;
        }
        let home = self.data_home.as_ref().ok()?;
        if let Some(service) = &self.scheduler {
            if !service.finished.is_closed() {
                return Some(service.channel.clone());
            }
        }
        let (service, updates) = match crate::schedule_worker::Scheduler::start(home) {
            Ok(value) => value,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return None;
            }
        };
        let channel = service.channel.clone();
        self.scheduler = Some(service);
        cx.spawn(async move |view, cx| {
            while let Ok(event) = updates.recv().await {
                if view.update(cx, |this, cx| match event {
                    ScheduleEvent::Request { session_id, request, reply } => {
                        this.accept_schedule_request(session_id, request, reply, cx);
                    }
                    ScheduleEvent::Changed => {
                        this.schedule_revision += 1;
                        cx.notify();
                    }
                    ScheduleEvent::Closed(Err(error)) => {
                        this.status = Some(error.to_string());
                        cx.notify();
                    }
                    _ => {}
                }).is_err() {
                    break;
                }
            }
        }).detach();
        Some(channel)
    }

    fn ensure_desktop_host(&mut self, cx: &mut Context<Self>) -> bool {
        if self.closing {
            return false;
        }
        if self
            .desktop_host
            .as_ref()
            .is_some_and(|host| !host.cancellation().is_cancelled())
        {
            return true;
        }
        let opened = (|| {
            let home = self.data_home.as_ref().map_err(copy_io_error)?.clone();
            let shared = match self.embedded_sidebar.read(cx).connection() {
                Some(shared) => shared,
                None => {
                    let binding = crate::sidebar_host::SidebarHost::start(&home, self.child_turns.mcp.clone())?;
                    let shared = binding.0.shared.clone();
                    self.embedded_sidebar.update(cx, |view, cx| view.bind(binding, home.clone(), cx));
                    shared
                }
            };
            Host::attach(shared, home, None, self.child_turns.clone())
        })();
        let (host, updates) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return false;
            }
        };
        let changes = host.preset_catalog_changes();
        self.child_turns.mcp.publish(Some(host.mcp_channel()));
        self.desktop_host = Some(host);
        cx.spawn(async move |view, cx| {
            while changes.recv().await.is_ok() {
                if view
                    .update(cx, |this, cx| {
                        this.refresh_preset_menu();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            while let Ok(event) = updates.recv().await {
                let continued = view.update(cx, |this, cx| match event {
                    HostEvent::Closed(result) => {
                        if let Err(error) = result {
                            this.status = Some(error.to_string());
                            cx.notify();
                        }
                        false
                    }
                    _ => true,
                });
                if !continued.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        true
    }

    fn ensure_session_host(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .current_session_plugins()
            .is_some_and(|plugins| !plugins.host.cancellation().is_cancelled())
        {
            return true;
        }
        if !self.ensure_desktop_host(cx) {
            return false;
        }
        let opened = (|| {
            let home = self.data_home.as_ref().map_err(copy_io_error)?.clone();
            let (workspace, id) = self
                .selected_scope()
                .ok_or_else(|| std::io::Error::other("没有选中的会话"))?;
            let shared = self
                .embedded_sidebar
                .read(cx)
                .connection()
                .ok_or_else(|| std::io::Error::other("会话侧栏未连接"))?;
            let active = ActiveSession {
                store: self.store()?,
                workspace: workspace.clone(),
                id: id.clone(),
            };
            let (host, updates) =
                Host::attach(shared, home, Some(active), self.child_turns.clone())?;
            Ok::<_, std::io::Error>((
                SessionPlugins {
                    scope: dshr_agent_core::new_id()?,
                    session_scope: Some((workspace, id)),
                    host,
                    files: None,
                },
                updates,
            ))
        })();
        let (plugins, updates) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return false;
            }
        };
        let scope = plugins.scope.clone();
        self.close_plugins(cx);
        self.plugins = Some(plugins);
        self.reflect_goal_activation();
        if let Some(journal) = &self.turn_journal {
            journal.bind(self.current_session_journal());
            self.publish_session_turn(true, false);
        }
        if let Some(prompt) = &self.approval {
            self.publish_session_approval(prompt);
        }
        if let Some(review) = &self.plan_review {
            self.publish_plan_review(review.request.clone());
        }
        for panel in &self.questions {
            if let Some(reply) = &panel.reply {
                self.publish_question(panel.request.clone(), reply.clone());
            }
        }
        cx.spawn(async move |view, cx| {
            while let Ok(event) = updates.recv().await {
                if !view
                    .update(cx, |this, cx| this.handle_plugin_event(&scope, event, cx))
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        true
    }

    pub(super) fn is_schedule_window(&self, scope: &str) -> bool {
        scope == "desktop" && self.embedded_plugin_page == Some(PluginsPage::Schedules)
    }

    pub(super) fn close_session_plugins(&mut self, cx: &mut Context<Self>) {
        self.close_plugins(cx);
    }

    pub(super) fn keep_scheduler_running(&mut self, cx: &mut Context<Self>) {
        self.schedule_service(cx);
    }

    fn current_session_plugins(&self) -> Option<&SessionPlugins> {
        self.plugins.as_ref().filter(|plugins| {
            plugins
                .session_scope
                .as_ref()
                .is_some_and(|scope| self.is_turn_scope(scope))
        })
    }

    pub(super) fn detach_session_plugins(&self) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.detach_session();
            if let Some(journal) = &self.turn_journal {
                journal.bind(None);
            }
        }
    }

    pub(super) fn publish_workspace_flags(
        &self,
        workspace: &std::path::Path,
        id: &str,
        flags: crate::workspace_state::SessionFlags,
    ) {
        if let Some(plugins) = &self.plugins
            && plugins
                .session_scope
                .as_ref()
                .is_some_and(|scope| scope.0 == workspace && scope.1 == id)
        {
            plugins.host.workspace_flags(flags);
        }
    }

    pub(super) fn publish_goal_activation(&self, goal: Option<serde_json::Value>) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.goal_activation(goal);
        }
    }

    pub(super) fn publish_plan_review(&self, request: dshr_agent_core::PlanReviewRequest) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.plan_review(request);
        }
    }

    pub(super) fn publish_plan_review_closed(&self, id: &str) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.plan_review_closed(id);
        }
    }

    pub(super) fn publish_question(
        &self,
        request: dshr_agent_core::QuestionRequest,
        reply: dshr_agent_core::QuestionResponder,
    ) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.question(request, reply);
        }
    }

    pub(super) fn publish_question_closed(&self, id: &str) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.question_closed(id);
        }
    }

    pub(super) fn current_session_journal(
        &self,
    ) -> Option<crate::compatibility_journal::JournalSender> {
        self.current_session_plugins()
            .map(|plugins| plugins.host.journal())
    }

    pub(super) fn publish_session_turn(&self, running: bool, failed: bool) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.turn_activity(running, failed);
        }
    }

    pub(super) fn publish_session_approval(&self, prompt: &ApprovalPrompt) {
        if let Some(plugins) = self.current_session_plugins() {
            let mut reason = format!(
                "{} · {}\n{}",
                prompt.mode,
                prompt.path.display(),
                prompt.justification
            );
            if let Some(command) = &prompt.command {
                reason.push_str("\n\n");
                reason.push_str(command);
            }
            plugins.host.approval(ApprovalNotice {
                id: prompt.id.clone(),
                tool_name: prompt.tool.clone(),
                call_id: prompt.call_id.clone(),
                reason,
            });
        }
    }

    pub(super) fn close_session_approval(&self, id: &str) {
        if let Some(plugins) = self.current_session_plugins() {
            plugins.host.approval_closed(id);
        }
    }

    pub(super) fn close_plugins(&mut self, _cx: &mut App) -> bool {
        let Some(plugins) = self.plugins.take() else {
            return false;
        };
        if plugins
            .session_scope
            .as_ref()
            .is_some_and(|scope| self.is_turn_scope(scope))
            && let Some(journal) = &self.turn_journal
        {
            journal.bind(None);
        }
        self.closing_hosts.retain(|host| !host.is_closed());
        self.closing_hosts.push(plugins.host.completion());
        drop(plugins);
        true
    }

    pub(in crate::conversation) fn request_close(
        &mut self,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.closing {
            return false;
        }
        self.save_pending_question_drafts(cx);
        if let Some(finished) = self
            .embedded_sidebar
            .update(cx, |view, cx| view.shutdown(cx))
        {
            self.closing_hosts.push(finished);
        }
        self.close_plugins(cx);
        if let Some(service) = self.scheduler.take() {
            self.closing_hosts.push(service.finished.clone());
        }
        self.child_turns.mcp.publish(None);
        if let Some(host) = self.desktop_host.take() {
            self.closing_hosts.push(host.completion());
        }
        if let Some(load) = self.preset_catalog_load.take() {
            self.closing_hosts.push(load.finished.clone());
        }
        self.closing_hosts.retain(|host| !host.is_closed());
        let turn = self.turn_completion.take();
        let mut background = self.child_turns.shutdown();
        background.extend(self.cancel_background_turns());
        if let Some(signal) = &self.cancellation {
            if let Some(input) = &self.active_input {
                input.goal_activation().clear();
            }
            signal.cancel();
        }
        if self.closing_hosts.is_empty()
            && turn.is_none()
            && background.is_empty()
        {
            return true;
        }
        self.closing = true;
        cx.notify();
        let hosts = std::mem::take(&mut self.closing_hosts);
        cx.spawn(async move |_, cx| {
            if let Some(turn) = turn {
                let _ = turn.recv().await;
            }
            for work in background {
                let _ = work.recv().await;
            }
            for host in hosts {
                let _ = host.recv().await;
            }
            let _ = window.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
        false
    }

    fn handle_plugin_event(
        &mut self,
        scope: &str,
        event: HostEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(plugins) = self
            .plugins
            .as_ref()
            .filter(|plugins| plugins.scope == scope)
        else {
            return false;
        };
        if let Some(session) = &plugins.session_scope
            && !self.is_turn_scope(session)
        {
            let session = session.clone();
            return self.handle_detached_plugin_event(session, event, cx);
        }
        let plugins = self.plugins.as_mut().expect("active plugin scope");
        match event {
            HostEvent::Ready { files, .. } => plugins.files = Some(files),
            HostEvent::Permission(permission) => {
                self.permission = Some(permission);
                self.inherits_default_permission = false;
            }
            HostEvent::UiPreferences(settings) => self.apply_ui_preferences(settings, cx),
            HostEvent::AgentPreset(preset) => {
                self.restore_agent_preset(Some(preset));
                self.refresh_sessions(false, cx);
            }
            HostEvent::TeamMode(enabled) => self.messages.set_team_enabled(enabled),
            HostEvent::FeedbackChanged => self.refresh_feedback(cx),
            HostEvent::Title(title) => {
                if let Ok(id) = &self.session {
                    self.record_title(&id.clone(), Some(title));
                }
            }
            HostEvent::ForkTitle { session, title } => self.record_title(&session, Some(title)),
            HostEvent::ForkCreated => self.refresh_sessions(false, cx),
            HostEvent::OpenFork(id) => {
                if self.cancellation.is_some() {
                    self.pending_fork = Some(id);
                    self.status = Some("当前回合结束后打开分叉。".into());
                } else if let Ok(workspace) = &self.workspace {
                    self.open_session(workspace.clone(), id, cx);
                }
            }
            HostEvent::Model {
                selected,
                preference_error,
            } => {
                self.apply_model_choice(selected, preference_error);
            }
            HostEvent::TurnAction { action, reply } => {
                if plugins.session_scope.is_some() {
                    self.accept_remote_action(action, reply, cx);
                } else {
                    let _ = reply.send(ActionResult::Unavailable);
                }
            }
            HostEvent::Closed(result) => {
                self.close_plugins(cx);
                self.status = result.err().map(|error| error.to_string());
                cx.notify();
                return false;
            }
            #[cfg(test)]
            HostEvent::Schedule { .. } | HostEvent::ScheduleActive(_) | HostEvent::ScheduleChanged => (),
        }
        cx.notify();
        true
    }

    fn handle_detached_plugin_event(
        &mut self,
        session: TurnScope,
        event: HostEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            HostEvent::TurnAction { action, reply } => {
                let result = match action {
                    TurnAction::Workspace {
                        action: WorkspaceAction::Unarchive,
                        ..
                    } => self.update_workspace_session(
                        &session.0,
                        &session.1,
                        WorkspaceAction::Unarchive,
                        false,
                        cx,
                    ),
                    _ if self.workspace_state.flags(&session.1).archived => {
                        ActionResult::WorkspaceArchived
                    }
                    _ => ActionResult::Unavailable,
                };
                let _ = reply.send(result);
            }
            HostEvent::UiPreferences(preferences) => self.apply_ui_preferences(preferences, cx),
            HostEvent::Closed(_) => {
                self.close_plugins(cx);
                cx.notify();
                return false;
            }
            _ => (),
        }
        true
    }
}
