use std::sync::Arc;

use dshr_agent_core::Cancellation;
use gpui::{
    AnyWindowHandle, App, Context, Div, Entity, WeakEntity, WindowHandle, div, prelude::*, px, rgb,
    svg,
};
use rok_ui::prelude::{ActiveTheme, Button};
use tempfile::TempDir;
use tokio::sync::watch;
use url::Url;

use crate::compatibility_host::{ActiveSession, Host, HostEvent, PluginsPage};
use crate::compatibility_turns::{ActionResult, ApprovalNotice, TurnAction};
use crate::file_preview::{FilePreview, SidebarItem, SidebarRequest};
use crate::web_compat::{
    PluginView, ScheduleNavigation, SidebarChrome, SidebarTab, open_plugins_window,
};
use crate::workspace_state::WorkspaceAction;

use super::{ApprovalPrompt, Conversation, TurnScope, copy_io_error};

pub(super) struct SessionPlugins {
    scope: String,
    session_scope: Option<TurnScope>,
    page: PluginsPage,
    host: Host,
    ready: watch::Sender<Option<ReadyPluginHost>>,
    show_window: bool,
    window: Option<WindowHandle<PluginView>>,
    sidebar_requests: Vec<SidebarRequest>,
    schedule_active: bool,
    retained_for_schedule: bool,
}

#[derive(Clone)]
pub(super) struct ReadyPluginHost {
    pub(super) url: Url,
    files: Arc<TempDir>,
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

    pub(super) fn review(&self, seq: u64, turn: u64, cx: &mut App) {
        let _ = self.view.update(cx, |this, cx| {
            this.open_workspace_sidebar(
                &self.scope,
                SidebarItem::Review { seq, turn },
                PluginsPage::Session,
                cx,
            )
        });
    }
}

impl Conversation {
    pub(super) fn open_workspace_sidebar(
        &mut self,
        scope: &TurnScope,
        item: SidebarItem,
        page: PluginsPage,
        cx: &mut Context<Self>,
    ) {
        if !self.is_turn_scope(scope) || !self.can_open_session_plugins() {
            return;
        }
        if matches!(&item, SidebarItem::File(_)) {
            if self.open_embedded_sidebar(SidebarTab::Files, cx) {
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
            return;
        }
        let needs_session_page = matches!(
            &item,
            SidebarItem::Subagent { .. }
                | SidebarItem::SubagentCatalog { .. }
                | SidebarItem::Feedback { .. }
                | SidebarItem::Trajectory { .. }
        );
        let accepts_request = |plugins: &SessionPlugins| {
            accepts_sidebar_request(plugins, scope)
                && (!needs_session_page || plugins.page == PluginsPage::Session)
        };
        if !self.plugins.as_ref().is_some_and(accepts_request) {
            self.open_plugins(page, cx);
        } else {
            self.show_current_plugin_window(cx);
        }
        let Some(plugins) = self
            .plugins
            .as_mut()
            .filter(|plugins| accepts_request(plugins))
        else {
            return;
        };
        let request = SidebarRequest {
            session_id: scope.1.clone(),
            item,
        };
        if let Some(window) = plugins.window {
            let sent = window
                .update(cx, |view, window, _| {
                    let sent = view.open_sidebar_resource(request);
                    if sent.is_ok() {
                        window.activate_window();
                    }
                    sent
                })
                .map_err(|error| error.to_string())
                .and_then(|result| result);
            if let Err(error) = sent {
                self.status = Some(format!("无法打开会话侧栏：{error}"));
                cx.notify();
            }
        } else {
            plugins.sidebar_requests.push(request);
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
        if page != PluginsPage::Manager {
            self.open_plugins_inner(page, true, cx);
            return;
        }
        if !self.can_navigate() {
            return;
        }
        if self.embedded_plugin_manager {
            self.restore_embedded_sidebar(cx);
        } else if let Ok(home) = &self.data_home {
            self.embedded_plugin_manager = true;
            self.embedded_sidebar
                .update(cx, |view, cx| view.open_manager(home, cx));
            cx.notify();
        }
    }

    pub(super) fn open_embedded_sidebar(
        &mut self,
        tab: SidebarTab,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((workspace, id)) = self.selected_scope() else {
            return false;
        };
        if !self.can_open_session_plugins() || self.workspace_state.flags(&id).archived {
            return false;
        }
        if !self.turn_started
            && !self
                .sessions
                .iter()
                .any(|entry| entry.id == id && entry.workspace == workspace)
        {
            self.status = Some("当前会话尚未保存。打开已有会话即可使用官方会话插件。".into());
            cx.notify();
            return false;
        }
        let Ok(home) = &self.data_home else {
            return false;
        };
        self.embedded_sidebar_tab = Some(tab);
        self.embedded_plugin_manager = false;
        let selection = crate::sidebar_host::SidebarSelection {
            id,
            directory: self
                .working_directory
                .clone()
                .filter(|path| path.is_dir())
                .unwrap_or_else(|| workspace.clone()),
            workspace,
        };
        self.embedded_sidebar.update(cx, |view, cx| {
            view.open(selection, tab, home, cx)
        });
        cx.notify();
        true
    }

    pub(super) fn restore_embedded_sidebar(&mut self, cx: &mut Context<Self>) {
        if self
            .embedded_sidebar_tab
            .is_some_and(|tab| self.open_embedded_sidebar(tab, cx))
        {
            return;
        }
        if self.embedded_plugin_manager {
            self.embedded_plugin_manager = false;
            self.embedded_sidebar_tab = None;
            self.embedded_sidebar_fullscreen = false;
            self.embedded_sidebar.update(cx, |view, _| view.hide(true));
            cx.notify();
        }
    }

    pub(super) fn embedded_sidebar_trigger(&self, cx: &Context<Self>) -> Option<Button> {
        let (workspace, id) = self.selected_scope()?;
        if self.embedded_sidebar_tab.is_some()
            || self.workspace_state.flags(&id).archived
            || (!self.turn_started
                && !self
                    .sessions
                    .iter()
                    .any(|entry| entry.id == id && entry.workspace == workspace))
        {
            return None;
        }
        let theme = cx.theme();
        let icon_color = if theme.mode.is_dark() {
            rgb(0xcfd3d6).into()
        } else {
            theme.colors.muted_foreground
        };
        Some(
            Button::new("expand-right-sidebar")
                .ghost()
                .small()
                .w(px(28.))
                .h(px(28.))
                .p_0()
                .rounded(px(8.))
                .tooltip("打开侧边栏")
                .disabled(!self.can_open_session_plugins())
                .child(
                    svg()
                        .path("dsh/sidebar-right.svg")
                        .size(px(15.))
                        .text_color(icon_color),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_embedded_sidebar(SidebarTab::Current, cx);
                })),
        )
    }

    pub(super) fn update_embedded_sidebar_chrome(
        &mut self,
        chrome: SidebarChrome,
        cx: &mut Context<Self>,
    ) {
        if self.embedded_plugin_manager || self.embedded_sidebar_tab.is_none() {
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
        if !self.embedded_plugin_manager && self.embedded_sidebar_tab.is_none() {
            return None;
        }
        let full_width = self.embedded_plugin_manager || self.embedded_sidebar_fullscreen;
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
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.embedded_sidebar.clone()),
                ),
        )
    }

    pub(super) fn selected_session_host(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(watch::Receiver<Option<ReadyPluginHost>>, Cancellation)> {
        if self
            .current_session_plugins()
            .is_none_or(|plugins| plugins.host.cancellation().is_cancelled())
        {
            self.open_plugins_inner(PluginsPage::Session, false, cx);
        }
        let plugins = self.current_session_plugins()?;
        Some((plugins.ready.subscribe(), plugins.host.cancellation()))
    }

    pub(super) fn workspace_application_host(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(watch::Receiver<Option<ReadyPluginHost>>, Cancellation)> {
        if self
            .plugins
            .as_ref()
            .is_none_or(|plugins| plugins.host.cancellation().is_cancelled())
        {
            self.open_plugins_inner(PluginsPage::Session, false, cx);
        }
        let plugins = self.plugins.as_ref()?;
        Some((plugins.ready.subscribe(), plugins.host.cancellation()))
    }

    pub(super) fn turn_tool_host(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::compatibility_host::McpChannel> {
        if self
            .plugins
            .as_ref()
            .is_some_and(|plugins| plugins.host.cancellation().is_cancelled())
        {
            self.close_plugins(cx);
        }
        self.keep_scheduler_running(cx);
        self.plugins
            .as_ref()
            .map(|plugins| plugins.host.mcp_channel().with_schedule())
    }

    pub(super) fn schedule_archive_host(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::compatibility_host::McpChannel> {
        if self.plugins.is_some()
            || self
                .data_home
                .as_ref()
                .is_ok_and(|home| super::session_schedule::has_saved_schedule_work(home))
        {
            return self.turn_tool_host(cx);
        }
        None
    }

    pub(super) fn close_idle_scheduler(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.schedule_stop_pending
            && self.cancellation.is_none()
            && self.background_turns.is_empty()
            && self
                .plugins
                .as_ref()
                .is_some_and(|plugins| plugins.retained_for_schedule && !plugins.schedule_active)
        {
            self.close_plugins(cx);
            return true;
        }
        false
    }

    fn open_plugins_inner(&mut self, page: PluginsPage, show_window: bool, cx: &mut Context<Self>) {
        let available = if page == PluginsPage::Schedules {
            !self.closing && (!show_window || self.can_change_selection())
        } else if page.has_session() {
            self.can_open_session_plugins()
        } else {
            self.can_navigate()
        };
        if !available {
            return;
        }
        let schedule_scope = if page == PluginsPage::Schedules && show_window {
            self.selected_scope().filter(|(workspace, id)| {
                self.turn_started
                    || self
                        .sessions
                        .iter()
                        .any(|entry| &entry.workspace == workspace && &entry.id == id)
            })
        } else {
            None
        };
        if let Some(plugins) = &self.plugins
            && plugins.page == page
            && !plugins.host.cancellation().is_cancelled()
            && (page != PluginsPage::Schedules || plugins.session_scope == schedule_scope)
            && plugins
                .session_scope
                .as_ref()
                .is_none_or(|scope| self.is_turn_scope(scope))
        {
            if show_window {
                self.show_current_plugin_window(cx);
            }
            return;
        }
        let start = || {
            let home = self.data_home.as_ref().map_err(copy_io_error)?.clone();
            let active = if page.has_session() {
                let workspace = self.workspace.as_ref().map_err(copy_io_error)?.clone();
                let id = self.session.as_ref().map_err(copy_io_error)?.clone();
                if page != PluginsPage::Session
                    && !self.turn_started
                    && !self
                        .sessions
                        .iter()
                        .any(|entry| entry.id == id && entry.workspace == workspace)
                {
                    return Err(std::io::Error::other(
                        "当前会话尚未保存。打开已有会话即可使用官方会话插件。",
                    ));
                }
                Some(ActiveSession {
                    store: self.store()?,
                    workspace,
                    id,
                })
            } else {
                schedule_scope
                    .clone()
                    .map(|(workspace, id)| {
                        Ok::<_, std::io::Error>(ActiveSession {
                            store: self.store()?,
                            workspace,
                            id,
                        })
                    })
                    .transpose()?
            };
            let session_scope = active
                .as_ref()
                .map(|session| (session.workspace.clone(), session.id.clone()));
            let scope = dshr_agent_core::new_id()?;
            let (host, updates) = Host::start(home, active, page, self.child_turns.clone())?;
            Ok((
                SessionPlugins {
                    scope,
                    session_scope,
                    page,
                    host,
                    ready: watch::channel(None).0,
                    show_window,
                    window: None,
                    sidebar_requests: Vec::new(),
                    schedule_active: false,
                    retained_for_schedule: page == PluginsPage::Schedules && !show_window,
                },
                updates,
            ))
        };
        let (plugins, updates) = match start() {
            Ok(value) => value,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let scope = plugins.scope.clone();
        let preset_updates = plugins.host.preset_catalog_changes();
        let preset_scope = scope.clone();
        self.close_plugins(cx);
        self.plugins = Some(plugins);
        if self.current_session_plugins().is_some() {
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
        }
        if show_window {
            self.status = Some("正在启动官方插件…".into());
        }
        cx.notify();
        cx.spawn(async move |view, cx| {
            while preset_updates.recv().await.is_ok() {
                if !view
                    .update(cx, |this, cx| {
                        if !this
                            .plugins
                            .as_ref()
                            .is_some_and(|host| host.scope == preset_scope)
                        {
                            return false;
                        }
                        this.refresh_preset_menu();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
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
    }

    fn show_current_plugin_window(&mut self, cx: &mut Context<Self>) -> bool {
        let plugins = self.plugins.as_mut().expect("active plugin scope");
        plugins.show_window = true;
        plugins.retained_for_schedule = false;
        if let Some(window) = plugins.window {
            let _ = window.update(cx, |_, window, _| window.activate_window());
            return true;
        }
        let Some(ReadyPluginHost { url, files }) = plugins.ready.borrow().clone() else {
            return true;
        };
        let title = match plugins.page {
            PluginsPage::Manager => "DSHR · 插件",
            PluginsPage::Settings => "DSHR · 设置",
            PluginsPage::Schedules => "DSHR · 自动化任务",
            PluginsPage::Session => "DSHR · 会话插件",
            PluginsPage::WorkspaceFiles => "DSHR · 工作区文件",
            PluginsPage::Terminal => "DSHR · 终端",
        };
        let drafts = self
            .data_home
            .as_ref()
            .ok()
            .zip(plugins.session_scope.as_ref())
            .map(|(home, (_, id))| {
                crate::compat_question_drafts::CompatQuestionDrafts::new(home, id)
            });
        let scope = plugins.scope.clone();
        let view = cx.weak_entity();
        let navigation =
            (plugins.page == PluginsPage::Schedules).then(|| async_channel::bounded(1));
        let send_navigation = navigation.as_ref().map(|(send, _)| send.clone());
        let window_scope = scope.clone();
        match open_plugins_window(cx, url, files, drafts, send_navigation, title, move |app| {
            let _ = view.update(app, |this, cx| this.plugin_window_closed(&window_scope, cx));
        }) {
            Ok(window) => {
                plugins.window = Some(window);
                let requests = std::mem::take(&mut plugins.sidebar_requests);
                let _ = window.update(cx, |view, window, _| {
                    for request in requests {
                        if let Err(error) = view.open_sidebar_resource(request) {
                            eprintln!("dshr: cannot open the session sidebar resource: {error}");
                        }
                    }
                    window.activate_window();
                });
                if let Some((_, navigation)) = navigation {
                    cx.spawn(async move |view, cx| {
                        while let Ok(command) = navigation.recv().await {
                            if view
                                .update(cx, |this, cx| match command {
                                    ScheduleNavigation::OpenScheduledSession { session_id } => {
                                        this.open_scheduled_session(&scope, session_id, cx);
                                    }
                                    ScheduleNavigation::StartScheduleConversation { prompt } => {
                                        this.start_schedule_conversation(&scope, prompt, cx);
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                self.status = None;
                true
            }
            Err(error) => {
                self.close_plugins(cx);
                self.status = Some(error.to_string());
                cx.notify();
                false
            }
        }
    }

    pub(super) fn is_schedule_window(&self, scope: &str) -> bool {
        self.plugins.as_ref().is_some_and(|plugins| {
            plugins.scope == scope
                && plugins.page == PluginsPage::Schedules
                && plugins.window.is_some()
        })
    }

    fn plugin_window_closed(&mut self, scope: &str, cx: &mut Context<Self>) {
        let saved_work = self
            .data_home
            .as_ref()
            .is_ok_and(|path| super::session_schedule::has_saved_schedule_work(path));
        let Some(plugins) = self
            .plugins
            .as_mut()
            .filter(|plugins| plugins.scope == scope)
        else {
            return;
        };
        plugins.show_window = false;
        plugins.window = None;
        if plugins.schedule_active
            || saved_work
            || self.schedule_stop_pending
            || self.cancellation.is_some()
            || !self.background_turns.is_empty()
        {
            plugins.retained_for_schedule = true;
        } else {
            self.close_plugins(cx);
        }
        self.refresh_model_catalog(cx);
        cx.notify();
    }

    pub(super) fn close_session_plugins(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(plugins) = self
            .plugins
            .as_ref()
            .filter(|plugins| plugins.page.has_session())
        {
            let reopen = plugins.show_window;
            let needs_schedule = plugins.schedule_active || plugins.retained_for_schedule;
            self.close_plugins(cx);
            if needs_schedule && !reopen {
                let view = cx.weak_entity();
                cx.defer(move |app| {
                    let _ = view.update(app, |this, cx| this.keep_scheduler_running(cx));
                });
            }
            reopen
        } else {
            false
        }
    }

    pub(super) fn keep_scheduler_running(&mut self, cx: &mut Context<Self>) {
        if self.plugins.is_none() && !self.closing {
            self.open_plugins_inner(PluginsPage::Schedules, false, cx);
        }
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

    pub(super) fn close_plugins(&mut self, cx: &mut App) -> bool {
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
        let window = plugins.window;
        self.closing_hosts.retain(|host| !host.is_closed());
        self.closing_hosts.push(plugins.host.completion());
        drop(plugins);
        if let Some(window) = window {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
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
        if let Some(load) = self.preset_catalog_load.take() {
            self.closing_hosts.push(load.finished.clone());
        }
        self.closing_hosts.retain(|host| !host.is_closed());
        let turn = self.turn_completion.take();
        let mut background = self.child_turns.shutdown();
        background.extend(self.cancel_background_turns());
        let import = self.import_job.take();
        if let Some(job) = &import {
            job.cancel.cancel();
        }
        if let Some(signal) = &self.cancellation {
            if let Some(input) = &self.active_input {
                input.goal_activation().clear();
            }
            signal.cancel();
        }
        if self.closing_hosts.is_empty()
            && turn.is_none()
            && background.is_empty()
            && import.is_none()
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
            if let Some(job) = import {
                let _ = job.completion.recv().await;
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
        match event {
            HostEvent::Schedule {
                session_id,
                request,
                reply,
            } => {
                if matches!(
                    request,
                    crate::compatibility_turns::ScheduleRequest::Catalog
                ) && plugins.page != PluginsPage::Schedules
                {
                    let _ = reply.send(ActionResult::Unavailable);
                    return true;
                }
                self.accept_schedule_request(session_id, request, reply, cx);
                return true;
            }
            HostEvent::ScheduleActive(active) => {
                self.plugins
                    .as_mut()
                    .expect("active plugin scope")
                    .schedule_active = active;
                return !self.close_idle_scheduler(cx);
            }
            _ => (),
        }
        if let Some(session) = &plugins.session_scope
            && !self.is_turn_scope(session)
        {
            let session = session.clone();
            return self.handle_detached_plugin_event(session, event, cx);
        }
        let plugins = self.plugins.as_mut().expect("active plugin scope");
        match event {
            HostEvent::Ready { url, files } => {
                plugins
                    .ready
                    .send_replace(Some(ReadyPluginHost { url, files }));
                let show_window = plugins.show_window;
                if show_window && !self.show_current_plugin_window(cx) {
                    return false;
                }
            }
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
            HostEvent::Schedule { .. } | HostEvent::ScheduleActive(_) => unreachable!(),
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

fn accepts_sidebar_request(plugins: &SessionPlugins, scope: &TurnScope) -> bool {
    plugins.session_scope.as_ref() == Some(scope) && !plugins.host.cancellation().is_cancelled()
}
