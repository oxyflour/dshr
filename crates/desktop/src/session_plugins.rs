use gpui::{AnyWindowHandle, App, Context, Div, Entity, WeakEntity, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button};

use super::{Conversation, TurnScope};
use crate::compatibility_host::PluginsPage;
use crate::file_preview::FilePreview;
use crate::schedule_worker::ScheduleEvent;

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
            this.open_workspace_sidebar(&self.scope, file, cx)
        });
    }

    pub(super) fn file_menu(
        &self,
        file: FilePreview,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut App,
    ) {
        let _ = self.view.update(cx, |this, cx| {
            this.show_transcript_file_menu(&self.scope, file, Some(position), cx)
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

    pub(super) fn open_schedule_task(
        &mut self,
        scope: TurnScope,
        task: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_turn_scope(&scope) && self.can_open_session_plugins() {
            self.open_main_panel(PluginsPage::Schedules, Some((scope, task)), cx);
        }
    }

    pub(super) fn open_workspace_sidebar(
        &mut self,
        scope: &TurnScope,
        file: FilePreview,
        cx: &mut Context<Self>,
    ) {
        if !self.is_turn_scope(scope) || !self.can_open_session_plugins() {
            return;
        }
        self.open_docked_file(scope, &file, cx);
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
            self.show_session_catalog(cx);
            return;
        }
        if !self.can_change_selection() {
            return;
        }
        self.open_main_panel(page, None, cx);
    }

    pub(super) fn open_main_panel(
        &mut self,
        page: PluginsPage,
        task: Option<(TurnScope, String)>,
        cx: &mut Context<Self>,
    ) {
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        self.panel_generation += 1;
        self.react_workspace.settings =
            (page == PluginsPage::Settings).then(|| (self.panel_generation, Default::default()));
        self.schedule_task = task;
        self.embedded_plugin_page = Some(page);
        cx.notify();
    }

    pub(super) fn settings_generation(&self) -> Option<u64> {
        self.react_workspace
            .settings
            .as_ref()
            .map(|(generation, _)| *generation)
            .filter(|_| self.embedded_plugin_page == Some(PluginsPage::Settings))
    }

    pub(super) fn manager_panel_open(&self) -> bool {
        self.embedded_plugin_page == Some(PluginsPage::Manager)
    }

    pub(super) fn schedule_panel_open(&self) -> bool {
        self.embedded_plugin_page == Some(PluginsPage::Schedules)
    }

    pub(super) fn current_schedule_task(&self) -> Option<&str> {
        self.schedule_task
            .as_ref()
            .filter(|(scope, _)| self.schedule_panel_open() && self.is_turn_scope(scope))
            .map(|(_, id)| id.as_str())
    }

    pub(super) fn open_embedded_sidebar(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(scope) = self.selected_scope() else {
            return false;
        };
        if !self.can_open_session_plugins()
            || self.workspace_state.flags(&scope.1).archived
            || (!self.turn_started
                && !self
                    .sessions
                    .iter()
                    .any(|s| s.id == scope.1 && s.workspace == scope.0))
        {
            return false;
        }
        if !self
            .workspace_panel
            .as_ref()
            .is_some_and(|p| p.scope == scope)
        {
            self.show_folder(scope, Default::default(), cx);
        }
        cx.notify();
        self.workspace_panel.is_some()
    }

    pub(super) fn restore_embedded_sidebar(&mut self, cx: &mut Context<Self>) {
        self.child_panel = None;
        self.dismiss_plugin_panel(cx);
    }

    pub(super) fn dismiss_plugin_panel(&mut self, cx: &mut Context<Self>) {
        self.embedded_plugin_page = None;
        self.react_workspace.settings = None;
        if self.child_panel.is_some() || self.document_fullscreen().is_some() {
            self.embedded_sidebar.update(cx, |view, _| view.hide(false));
            cx.notify();
            return;
        }
        if self.embedded_sidebar_open && self.open_embedded_sidebar(cx) {
            return;
        }
        self.hide_workspace_panel();
        self.embedded_sidebar.update(cx, |view, _| view.hide(true));
        cx.notify();
    }

    pub(super) fn render_embedded_sidebar(&self, cx: &Context<Self>) -> Option<Div> {
        if self.embedded_plugin_page.is_none()
            && let Some(panel) = self.child_sidebar(cx)
        {
            return Some(panel);
        }
        if self.embedded_plugin_page.is_none()
            && let Some(review) = self.document_panel(cx)
        {
            return Some(review);
        }
        if self.embedded_plugin_page.is_none() {
            return self.workspace_view(cx);
        }
        if self.embedded_plugin_page == Some(PluginsPage::Settings) {
            return None;
        }

        let full_width = self.current_schedule_task().is_none()
            && (self.embedded_plugin_page.is_some() || self.embedded_sidebar_fullscreen);
        let colors = &cx.theme().colors;
        Some(
            div()
                .when(full_width, |panel| panel.flex_1().min_w_0())
                .when(!full_width, |panel| panel.w(px(420.)))
                .flex_shrink_0()
                .min_h_0()
                .overflow_hidden()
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
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .children(self.react_main_panel(cx)),
                ),
        )
    }

    pub(super) fn settings_overlay(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        if self.embedded_plugin_page != Some(PluginsPage::Settings) {
            return None;
        }
        let overlay = div().id("desktop-settings-overlay");
        let content = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000055))
            .p_4()
            .child(
                div()
                    .id("core-settings-panel")
                    .occlude()
                    .size_full()
                    .max_w(px(880.))
                    .max_h(px(640.))
                    .rounded_xl()
                    .overflow_hidden()
                    .bg(cx.theme().colors.background)
                    .text_sm()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.react_settings_panel(cx)),
            );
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
                request.resolve(|| {
                    view.update(cx, |this, cx| this.schedule_service(cx))
                        .ok()
                        .flatten()
                });
            }
        })
        .detach();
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

    pub(super) fn schedule_service(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::compatibility_host::McpChannel> {
        if self.closing {
            return None;
        }
        let home = self.data_home.as_ref().ok()?;
        if let Some(service) = &self.scheduler
            && !service.finished.is_closed()
        {
            return Some(service.channel.clone());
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
        let owner = service.finished.clone();
        self.scheduler = Some(service);
        cx.spawn(async move |view, cx| {
            while let Ok(event) = updates.recv().await {
                if view
                    .update(cx, |this, cx| {
                        let Some(current) = this
                            .scheduler
                            .as_mut()
                            .filter(|s| owner.same_channel(&s.finished))
                        else {
                            return;
                        };
                        match event {
                            ScheduleEvent::Reconnected(commands) => {
                                current.channel.commands = commands;
                                this.schedule_revision += 1;
                                cx.notify();
                            }
                            ScheduleEvent::Request {
                                session_id,
                                request,
                                reply,
                            } => {
                                this.accept_schedule_request(session_id, request, reply, cx);
                            }
                            ScheduleEvent::Changed => {
                                this.schedule_revision += 1;
                                cx.notify();
                            }
                            ScheduleEvent::Closed(Err(error)) => {
                                this.status = Some(format!(
                                    "自动化任务服务已停止，请重新打开任务列表。错误详情为 {error}"
                                ));
                                cx.notify();
                            }
                            _ => {}
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Some(channel)
    }

    pub(super) fn is_schedule_window(&self, scope: &str) -> bool {
        scope == "desktop" && self.embedded_plugin_page == Some(PluginsPage::Schedules)
    }

    pub(super) fn close_session_plugins(&mut self, cx: &mut Context<Self>) {
        self.embedded_sidebar.update(cx, |v, _| v.hide(false));
        self.hide_workspace_panel();
        self.child_panel = None;
        self.close_documents(cx);
    }

    pub(super) fn keep_scheduler_running(&mut self, cx: &mut Context<Self>) {
        self.schedule_service(cx);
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
        self.embedded_sidebar.update(cx, |v, _| v.hide(false));
        self.hide_workspace_panel();
        if let Some(service) = self.terminal_service.take() {
            self.closing_hosts.push(service.finished);
        }
        if let Some(finished) = self
            .embedded_sidebar
            .update(cx, |view, cx| view.shutdown(cx))
        {
            self.closing_hosts.push(finished);
        }
        if let Some(service) = self.scheduler.take() {
            self.closing_hosts.push(service.finished.clone());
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
        if self.closing_hosts.is_empty() && turn.is_none() && background.is_empty() {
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
}
