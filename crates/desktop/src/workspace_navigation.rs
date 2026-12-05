use std::{collections::HashSet, io, path::Path, time::Duration};

use dshr_agent_core::SessionFork;
use gpui::{App, Context, Div, KeyBinding, SharedString, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button, IconName, Select};

use crate::compatibility_host::McpChannel;
use crate::compatibility_turns::{
    ActionReply, ActionResult, ScheduleArchiveItem, WorkspaceActivity,
};
use crate::workspace_state::{ArchiveFilter, WorkspaceAction, WorkspaceState};

use super::{Conversation, TurnScope};

gpui::actions!(dshr_workspace, [ForkSession, ArchiveSession]);

const ARCHIVE_OPTIONS: [(ArchiveFilter, &str, &str); 3] = [
    (ArchiveFilter::Hide, "hide", "隐藏已归档"),
    (ArchiveFilter::Include, "include", "全部对话（显示已归档）"),
    (ArchiveFilter::Only, "only", "仅显示已归档"),
];

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([
        KeyBinding::new("secondary-alt-f", ForkSession, Some("DshrConversation")),
        KeyBinding::new(
            "secondary-shift-a",
            ArchiveSession,
            Some("DshrConversation"),
        ),
    ]);
}

impl Conversation {
    pub(super) fn archive_filter_control(&self, cx: &mut Context<Self>) -> Select {
        let mut select = Select::new("sidebar-archive-filter")
            .placeholder("筛选会话")
            .small()
            .disabled(self.loading || self.closing);
        for (filter, id, label) in ARCHIVE_OPTIONS {
            select = select.option(id, label);
            if self.archive_filter == filter {
                select = select.value(Some(id));
            }
        }
        select.on_change(cx.listener(|this, value: &SharedString, _, cx| {
            if let Some((filter, _, _)) = ARCHIVE_OPTIONS
                .iter()
                .find(|(_, id, _)| *id == value.as_ref())
            {
                this.set_archive_filter(*filter, cx);
            }
        }))
    }

    fn set_archive_filter(&mut self, filter: ArchiveFilter, cx: &mut Context<Self>) {
        if filter == self.archive_filter {
            return;
        }
        if let Err(error) = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| filter.save(home))
        {
            self.status = Some(format!("无法保存会话筛选：{error}"));
        }
        self.archive_filter = filter;
        self.start_session_search(cx);
        cx.notify();
    }

    pub(super) fn empty_session_list(&self, cx: &mut Context<Self>) -> Div {
        let archived = self.archive_filter == ArchiveFilter::Only;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .text_color(cx.theme().colors.muted_foreground)
            .child(if archived {
                "暂无已归档会话"
            } else {
                "暂无会话"
            })
            .when(archived, |view| {
                view.child(
                    Button::new("leave-archived-only")
                        .label("查看其他会话")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_archive_filter(ArchiveFilter::Hide, cx)
                        })),
                )
            })
    }

    pub(super) fn unarchive_sidebar_button(
        &self,
        workspace: &Path,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Button {
        let scope = (workspace.to_owned(), id.to_owned());
        Button::new(SharedString::from(format!("sidebar-unarchive-{id}")))
            .icon(IconName::Inbox)
            .tooltip("取消归档")
            .ghost()
            .small()
            .disabled(!self.can_change_selection() || self.archive_pending.contains(&scope))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.update_workspace_session(
                    &scope.0,
                    &scope.1,
                    WorkspaceAction::Unarchive,
                    false,
                    cx,
                );
            }))
    }

    pub(super) fn archive_feedback(&self, cx: &mut Context<Self>) -> Option<Div> {
        let scope = self.archive_notice.as_ref()?.clone();
        self.workspace_state.flags(&scope.1).archived.then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .rounded_md()
                .p_2()
                .bg(cx.theme().colors.card)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child("会话已归档")
                        .child(
                            Button::new("dismiss-archive-feedback")
                                .icon(IconName::Close)
                                .tooltip("关闭通知")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archive_notice = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("undo-archive")
                                .label("撤销")
                                .ghost()
                                .small()
                                .disabled(
                                    !self.can_change_selection()
                                        || self.archive_pending.contains(&scope),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.update_workspace_session(
                                        &scope.0,
                                        &scope.1,
                                        WorkspaceAction::Unarchive,
                                        false,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("show-archived-from-feedback")
                                .label("筛选已归档会话")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archive_notice = None;
                                    this.set_archive_filter(ArchiveFilter::Include, cx);
                                    cx.notify();
                                })),
                        ),
                )
        })
    }

    pub(super) fn fork_current_session(&mut self, cx: &mut Context<Self>) {
        self.fork_session_at(None, cx);
    }

    pub(super) fn fork_after_reply(&mut self, seq: u64, cx: &mut Context<Self>) {
        self.fork_session_at(Some(seq), cx);
    }

    fn fork_session_at(&mut self, at_seq: Option<u64>, cx: &mut Context<Self>) {
        if self.forking_session || self.loading || self.closing || self.is_archived() {
            return;
        }
        if at_seq.is_none() && !self.agent_preset_locked {
            self.status = Some("当前会话没有已结束的轮次。".into());
            cx.notify();
            return;
        }
        let (Ok(store), Ok(workspace), Ok(session)) =
            (self.store(), self.workspace.as_ref(), self.session.as_ref())
        else {
            return;
        };
        let (workspace, session) = (workspace.clone(), session.clone());
        let scope = (workspace.clone(), session.clone());
        let titles: HashSet<String> = self
            .titles
            .values()
            .map(|item| item.title.clone())
            .collect();
        let limit = self.ui_preferences.max_title_bytes;
        self.forking_session = true;
        let task = cx.background_executor().spawn(async move {
            let fork = store.fork_session(&workspace, &session, at_seq, true)?;
            let SessionFork::Created(id) = fork else {
                return Ok::<_, io::Error>((fork, None));
            };
            let title = limit.and_then(|limit| {
                let source = store.title(&workspace, &session).ok().flatten()?;
                let mut candidate = next_fork_title(&source.title);
                while titles.contains(&candidate) {
                    candidate = next_fork_title(&candidate);
                }
                store.rename(&workspace, &id, &candidate, limit).ok()
            });
            Ok((SessionFork::Created(id), title))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.forking_session = false;
                match result {
                    Ok((SessionFork::Created(id), title)) => {
                        this.record_title(&id, title);
                        this.refresh_sessions(false, cx);
                        if at_seq.is_some() && this.is_turn_scope(&scope) {
                            this.open_session(scope.0, id, cx);
                        }
                    }
                    Ok(_) => this.status = Some("当前会话没有已结束的轮次。".into()),
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn is_archived(&self) -> bool {
        self.session
            .as_ref()
            .is_ok_and(|id| self.workspace_state.flags(id).archived)
    }

    pub(super) fn workspace_action(
        &mut self,
        action: WorkspaceAction,
        stop_activity: bool,
        cx: &mut Context<Self>,
    ) -> ActionResult {
        let (Ok(workspace), Ok(id)) = (self.workspace.as_ref(), self.session.as_ref()) else {
            return ActionResult::WorkspaceNotFound;
        };
        self.update_workspace_session(&workspace.clone(), &id.clone(), action, stop_activity, cx)
    }

    pub(super) fn update_workspace_session(
        &mut self,
        workspace: &Path,
        id: &str,
        action: WorkspaceAction,
        stop_activity: bool,
        cx: &mut Context<Self>,
    ) -> ActionResult {
        if self.loading || self.closing {
            return ActionResult::Unavailable;
        }
        let active = self.session.as_ref().is_ok_and(|current| current == id)
            && self
                .workspace
                .as_ref()
                .is_ok_and(|current| current == workspace);
        if active && action == WorkspaceAction::Archive && !self.can_change_selection() {
            return ActionResult::Unavailable;
        }
        let running = active && self.cancellation.is_some();
        let scope = (workspace.to_owned(), id.to_owned());
        if self.archive_pending.contains(&scope) {
            return ActionResult::Busy;
        }
        let background = self.background_turns.get(&scope);
        if action == WorkspaceAction::Archive
            && (running || background.is_some())
            && !stop_activity
            && !self.workspace_state.flags(id).archived
        {
            return ActionResult::WorkspaceActive(self.archive_activity(&scope));
        }
        if let Err(error) = self.store().and_then(|store| store.title(workspace, id)) {
            return if error.kind() == io::ErrorKind::NotFound
                || error.kind() == io::ErrorKind::InvalidInput
            {
                ActionResult::WorkspaceNotFound
            } else {
                self.status = Some(error.to_string());
                ActionResult::Unavailable
            };
        }
        let Ok(home) = self.data_home.as_ref() else {
            return ActionResult::Unavailable;
        };
        let save = || WorkspaceState::change(home, id, action);
        let result = if action == WorkspaceAction::Archive {
            self.child_turns
                .archive_root(workspace, id, stop_activity, save)
        } else {
            save().map(Ok)
        };
        match result {
            Ok(Err(items)) => {
                ActionResult::WorkspaceActive(vec![WorkspaceActivity::Subagent { items }])
            }
            Ok(Ok(state)) => {
                let flags = state.flags(id);
                let archive_changed = self.workspace_state.flags(id).archived != flags.archived;
                let completion = if active {
                    self.turn_completion.clone()
                } else {
                    background.map(|turn| turn.worker.completion.clone())
                };
                self.workspace_state = state;
                self.publish_workspace_flags(workspace, id, flags);
                if active {
                    self.archive_confirm = None;
                }
                if action == WorkspaceAction::Archive {
                    if let Some(background) = background {
                        background.worker.cancellation.cancel();
                    }
                    if running && stop_activity {
                        self.cancel_turn(cx);
                    }
                }
                self.status = None;
                if archive_changed {
                    if flags.archived {
                        self.archive_notice = Some((workspace.to_owned(), id.to_owned()));
                        if stop_activity {
                            self.stop_archive_jobs(scope, completion, cx);
                        }
                    } else if self
                        .archive_notice
                        .as_ref()
                        .is_some_and(|(path, archived)| path == workspace && archived == id)
                    {
                        self.archive_notice = None;
                    }
                    self.start_session_search(cx);
                }
                cx.notify();
                ActionResult::WorkspaceChanged(flags)
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                ActionResult::WorkspaceArchived
            }
            Err(error) => {
                self.status = Some(error.to_string());
                ActionResult::Unavailable
            }
        }
    }

    fn archive_activity(&self, scope: &TurnScope) -> Vec<WorkspaceActivity> {
        let mut activity = Vec::new();
        if (self.is_turn_scope(scope) && self.cancellation.is_some())
            || self.background_turns.contains_key(scope)
        {
            activity.push(WorkspaceActivity::Turn);
        }
        let items = self.child_turns.archive_child_items(&scope.0, &scope.1);
        if !items.is_empty() {
            activity.push(WorkspaceActivity::Subagent { items });
        }
        activity
    }

    pub(super) fn begin_archive(
        &mut self,
        stop_activity: bool,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.selected_scope() else {
            if let Some(reply) = reply {
                let _ = reply.send(ActionResult::WorkspaceNotFound);
            }
            return;
        };
        if !self.can_change_selection() || self.archive_pending.contains(&scope) {
            if let Some(reply) = reply {
                let _ = reply.send(ActionResult::Busy);
            }
            return;
        }
        let host = self.schedule_archive_host(cx);
        if stop_activity || self.is_archived() {
            self.finish_archive(scope, stop_activity, Ok(Vec::new()), host, reply, cx);
            return;
        }
        let jobs = match self.child_turns.archive_job_activity(&scope.0, &scope.1) {
            Ok(jobs) => jobs,
            Err(error) => {
                self.finish_archive(scope, false, Err(error), None, reply, cx);
                return;
            }
        };
        if jobs.is_none() && host.is_none() {
            self.finish_archive(scope, false, Ok(Vec::new()), None, reply, cx);
            return;
        }
        let schedule = host.map(|host| {
            let id = scope.1.clone();
            cx.background_executor().spawn(async move {
                let value = schedule_archive_request(&host, "schedule-archive-activity", &id)?;
                serde_json::from_value::<Vec<ScheduleArchiveItem>>(value).map_err(io::Error::other)
            })
        });
        self.archive_pending.insert(scope.clone());
        cx.spawn(async move |view, cx| {
            let activity = async {
                let mut activity = Vec::new();
                if let Some(jobs) = jobs {
                    let items = jobs.await.map_err(io::Error::other)??;
                    if !items.is_empty() {
                        activity.push(WorkspaceActivity::Job { items });
                    }
                }
                if let Some(schedule) = schedule {
                    let items = schedule.await?;
                    if !items.is_empty() {
                        activity.push(WorkspaceActivity::Schedule { items });
                    }
                }
                Ok(activity)
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.archive_pending.remove(&scope);
                this.finish_archive(scope, false, activity, None, reply, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_archive(
        &mut self,
        scope: TurnScope,
        stop_activity: bool,
        activity: io::Result<Vec<WorkspaceActivity>>,
        host: Option<McpChannel>,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        let result = if !self.is_turn_scope(&scope) || !self.can_change_selection() {
            ActionResult::Unavailable
        } else {
            match activity {
                Ok(items) if !items.is_empty() => {
                    let mut activity = self.archive_activity(&scope);
                    activity.extend(items);
                    ActionResult::WorkspaceActive(activity)
                }
                Ok(_) => self.update_workspace_session(
                    &scope.0,
                    &scope.1,
                    WorkspaceAction::Archive,
                    stop_activity,
                    cx,
                ),
                Err(error) => {
                    self.status = Some(format!("无法检查会话活动：{error}"));
                    ActionResult::Unavailable
                }
            }
        };
        if stop_activity
            && matches!(&result, ActionResult::WorkspaceChanged(flags) if flags.archived)
            && let Some(host) = host
        {
            self.schedule_stop_pending = true;
            let id = scope.1.clone();
            let stop = cx.background_executor().spawn(async move {
                schedule_archive_request(&host, "schedule-archive-stop", &id).and_then(|value| {
                    if value == serde_json::Value::Bool(true) {
                        Ok(())
                    } else {
                        Err(io::Error::other("原包未确认停止自动化任务"))
                    }
                })
            });
            cx.spawn(async move |view, cx| {
                let stopped = stop.await;
                let _ = view.update(cx, |this, cx| {
                    this.schedule_stop_pending = false;
                    this.report_archive_outcome(result, reply, cx);
                    if stopped.is_ok() {
                        this.close_idle_scheduler(cx);
                    } else if let Err(error) = stopped {
                        eprintln!("dshr: stop archived session schedules: {error}");
                        this.status = Some(format!("会话已归档，停止自动化任务时出错：{error}"));
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        self.report_archive_outcome(result, reply, cx);
    }

    fn report_archive_outcome(
        &mut self,
        result: ActionResult,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        let leave = matches!(&result, ActionResult::WorkspaceChanged(flags) if flags.archived);
        let mut keep_window = false;
        if let Some(reply) = reply {
            keep_window = reply.send(result).is_ok();
        } else if let ActionResult::WorkspaceActive(activity) = result {
            self.archive_confirm = Some(activity);
        }
        if leave {
            self.leave_archived_session(keep_window, cx);
        }
        cx.notify();
    }

    fn stop_archive_jobs(
        &mut self,
        scope: TurnScope,
        completion: Option<async_channel::Receiver<()>>,
        cx: &mut Context<Self>,
    ) {
        // The cancelled writer can still be finishing the call that registered a job.
        let children = self.child_turns.clone();
        self.archive_pending.insert(scope.clone());
        cx.spawn(async move |view, cx| {
            if let Some(completion) = completion {
                let _ = completion.recv().await;
            }
            let result = match children.stop_archived_jobs(&scope.0, &scope.1) {
                Ok(Some(task)) => task.await.map_err(io::Error::other).and_then(|value| value),
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            let _ = view.update(cx, |this, cx| {
                this.archive_pending.remove(&scope);
                if let Err(error) = result {
                    eprintln!("dshr: stop archived session jobs: {error}");
                    if this.archive_notice.as_ref() == Some(&scope) {
                        this.status = Some(format!("会话已归档，停止后台作业时出错：{error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn request_archive(&mut self, stop_activity: bool, cx: &mut Context<Self>) {
        if self.is_archived()
            || !(self.turn_started
                || self.sessions.iter().any(|entry| {
                    self.workspace
                        .as_ref()
                        .is_ok_and(|workspace| workspace == &entry.workspace)
                        && self.session.as_ref().is_ok_and(|id| id == &entry.id)
                }))
        {
            return;
        }
        self.begin_archive(stop_activity, None, cx);
    }

    pub(super) fn session_list_actions(&self, cx: &mut Context<Self>) -> Option<Div> {
        let id = self.session.as_ref().ok()?;
        let known = self.turn_started || self.sessions.iter().any(|entry| entry.id == *id);
        if !known {
            return None;
        }
        let flags = self.workspace_state.flags(id);
        let pin = if flags.pinned {
            WorkspaceAction::Unpin
        } else {
            WorkspaceAction::Pin
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_1()
                .when(!flags.archived, |row| {
                    row.child(
                        Button::new("fork-session")
                            .label("分叉会话")
                            .ghost()
                            .small()
                            .disabled(
                                self.loading
                                    || self.closing
                                    || self.forking_session
                                    || !self.agent_preset_locked,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.fork_current_session(cx))),
                    )
                    .child(
                        Button::new("pin-session")
                            .label(if flags.pinned {
                                "取消置顶"
                            } else {
                                "置顶"
                            })
                            .ghost()
                            .small()
                            .disabled(self.loading || self.closing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.workspace_action(pin, false, cx);
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Button::new("archive-session")
                        .label(if flags.archived {
                            "取消归档"
                        } else {
                            "归档"
                        })
                        .ghost()
                        .small()
                        .disabled(self.loading || self.closing)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if flags.archived {
                                this.workspace_action(WorkspaceAction::Unarchive, false, cx);
                            } else {
                                this.request_archive(false, cx);
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    pub(super) fn archive_confirmation(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.archive_confirm.as_ref().map(|activity| {
            div()
                .flex()
                .gap_3()
                .items_center()
                .p_2()
                .rounded_md()
                .bg(cx.theme().colors.secondary)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_sm()
                        .child("停止并归档此会话？")
                        .children(activity.iter().map(|activity| {
                            match activity {
                                WorkspaceActivity::Turn => div().text_xs().child("进行中的回合"),
                                WorkspaceActivity::Subagent { items } => div()
                                    .text_xs()
                                    .child(format!("{} 个运行中的子智能体", items.len())),
                                WorkspaceActivity::Job { items } => {
                                    div().text_xs().min_w_0().truncate().child(format!(
                                        "{} 个后台作业：{}",
                                        items.len(),
                                        items
                                            .iter()
                                            .take(5)
                                            .map(|job| job.label.as_str())
                                            .collect::<Vec<_>>()
                                            .join("、")
                                    ))
                                }
                                WorkspaceActivity::Schedule { items } => {
                                    div().text_xs().min_w_0().truncate().child(format!(
                                        "{} 个自动化任务：{}",
                                        items.len(),
                                        items
                                            .iter()
                                            .take(5)
                                            .map(|task| task.label.as_str())
                                            .collect::<Vec<_>>()
                                            .join("、")
                                    ))
                                }
                            }
                        })),
                )
                .child(
                    Button::new("keep-running")
                        .label("继续运行")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.archive_confirm = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("stop-and-archive")
                        .label("停止并归档")
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_archive(true, cx);
                        })),
                )
        })
    }
}

fn schedule_archive_request(
    host: &McpChannel,
    operation: &str,
    id: &str,
) -> io::Result<serde_json::Value> {
    host.request(
        serde_json::json!({"operation": operation, "session": id}),
        Some(Duration::from_secs(15)),
        &dshr_agent_core::Cancellation::default(),
    )
}

fn next_fork_title(title: &str) -> String {
    for (open, close) in [('(', ')'), ('（', '）')] {
        if let Some((stem, digits)) = title
            .strip_suffix(close)
            .and_then(|part| part.rsplit_once(open))
            && !digits.is_empty()
            && digits.bytes().all(|digit| digit.is_ascii_digit())
        {
            let mut number = digits.trim_start_matches('0').as_bytes().to_vec();
            let mut carry = true;
            for digit in number.iter_mut().rev() {
                if *digit != b'9' {
                    *digit += 1;
                    carry = false;
                    break;
                }
                *digit = b'0';
            }
            if carry {
                number.insert(0, b'1');
            }
            let suffix = String::from_utf8(number).expect("incremented decimal digits are ASCII");
            return format!("{stem}{open}{suffix}{close}");
        }
    }
    format!("{title} (1)")
}
