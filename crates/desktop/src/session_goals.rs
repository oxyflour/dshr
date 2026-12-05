use std::io;

use dshr_agent_core::{
    GoalAction, GoalActionResult, GoalCommand, GoalCommandReceipt, GoalCommandResult, GoalRef,
    GoalSettings, InteractiveInput, SubmittedContent, SubmittedPrompt,
};
use gpui::{Context, Div, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, Button};
use serde_json::Value;

use crate::compatibility_turns::{ActionReply, ActionResult};

use super::{Conversation, Message, PluginsPage, composer_attachments::NativeDraft};

impl Conversation {
    pub(super) fn send_goal_command(
        &mut self,
        line: &str,
        raw_input: &str,
        submitted: Option<SubmittedPrompt>,
        cx: &mut Context<Self>,
    ) {
        let attachments = submitted
            .into_iter()
            .flat_map(|prompt| prompt.content)
            .filter(|part| !matches!(part, SubmittedContent::Text { .. }))
            .collect();
        let command = GoalCommand {
            raw_input: raw_input.into(),
            attachments,
            attachment_error: None,
        };
        let draft = self.take_native_draft(line.to_owned(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        self.submit_goal_command(command, None, Some(draft), cx);
    }

    pub(super) fn submit_goal_command(
        &mut self,
        command: GoalCommand,
        reply: Option<ActionReply>,
        draft: Option<NativeDraft>,
        cx: &mut Context<Self>,
    ) {
        let send = |reply: Option<ActionReply>, result| {
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        };
        let scope = self.selected_scope();
        let finish = move |this: &mut Self,
                           result: io::Result<GoalCommandReceipt>,
                           cx: &mut Context<Self>| {
            if !matches!(&result, Ok(receipt) if matches!(receipt.result, GoalCommandResult::Success(_)))
                && let Some(draft) = draft
                && let Some(scope) = &scope
            {
                this.restore_native_drafts_for(scope, vec![draft], cx);
            }
            match result {
                Ok(receipt) => send(reply, ActionResult::GoalCommand(receipt)),
                Err(error) => {
                    if scope.as_ref().is_none_or(|scope| this.is_turn_scope(scope)) {
                        this.status = Some(error.to_string());
                    }
                    send(reply, ActionResult::Unavailable);
                }
            }
            cx.notify();
        };
        let (Ok(home), Ok(workspace), Ok(session), Ok(store)) = (
            &self.data_home,
            &self.workspace,
            &self.session,
            self.store(),
        ) else {
            finish(self, Err(io::Error::other("无法访问选定会话。")), cx);
            return;
        };
        if self.is_archived() || self.closing {
            finish(
                self,
                Err(io::Error::other("当前会话无法接收目标命令。")),
                cx,
            );
            return;
        }
        let Ok(Some(settings)) = GoalSettings::desktop_profile(&home.join("official-desktop"))
        else {
            finish(self, Err(io::Error::other("当前配置未启用目标服务。")), cx);
            return;
        };
        if let Some(input) = &self.active_input {
            if self
                .cancellation
                .as_ref()
                .is_some_and(dshr_agent_core::Cancellation::is_cancelled)
            {
                finish(
                    self,
                    Err(io::Error::other("当前回合正在停止，请稍后重试。")),
                    cx,
                );
                return;
            }
            match input.execute_goal_command(command, settings) {
                Ok(result) => cx
                    .spawn(async move |view, cx| {
                        let result = result
                            .await
                            .unwrap_or_else(|error| Err(io::Error::other(error)));
                        let _ = view.update(cx, |this, cx| finish(this, result, cx));
                    })
                    .detach(),
                Err(error) => finish(self, Err(error), cx),
            }
            return;
        }
        if !self.can_navigate() {
            finish(
                self,
                Err(io::Error::other("会话正在切换，请稍后重试。")),
                cx,
            );
            return;
        }
        let workspace = workspace.clone();
        let session = session.clone();
        let goal_input = InteractiveInput::default();
        let activation = goal_input.goal_activation();
        let task = cx.background_executor().spawn(async move {
            let receipt =
                store.execute_goal_command(&workspace, &session, command, &activation, settings)?;
            if !receipt.starts_work {
                activation.clear();
            }
            let goal = store.goal(&workspace, &session, &activation)?;
            Ok::<_, io::Error>((receipt, goal))
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                let result = result.map(|(receipt, goal)| {
                    this.goal = goal;
                    this.append_message(Message::goal_command(receipt.result.clone()));
                    if let Some(journal) = this.current_session_journal() {
                        journal.refresh();
                    }
                    if receipt.starts_work
                        && !this.closing
                        && let Err(error) =
                            this.start_session_work(String::new(), None, None, Some(goal_input), cx)
                    {
                        this.status = Some(error.to_string());
                    }
                    this.reflect_goal_activation();
                    receipt
                });
                finish(this, result, cx);
            });
        })
        .detach();
    }

    pub(super) fn submit_goal_action(
        &mut self,
        action: GoalAction,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        let send = |reply: Option<ActionReply>, result| {
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        };
        if self.is_archived() {
            send(reply, ActionResult::WorkspaceArchived);
            return;
        }
        let (Ok(home), Ok(workspace), Ok(session), Ok(store)) = (
            &self.data_home,
            &self.workspace,
            &self.session,
            self.store(),
        ) else {
            send(reply, ActionResult::Unavailable);
            return;
        };
        let settings = match GoalSettings::desktop_profile(&home.join("official-desktop")) {
            Ok(Some(settings)) => settings,
            _ => {
                send(reply, ActionResult::Unavailable);
                return;
            }
        };
        if let Some(input) = &self.active_input {
            if action.may_start_driver()
                && self
                    .cancellation
                    .as_ref()
                    .is_some_and(dshr_agent_core::Cancellation::is_cancelled)
            {
                send(reply, ActionResult::Busy);
                return;
            }
            let scope = (workspace.clone(), session.clone());
            match input.mutate_goal(action, settings.max_rounds) {
                Ok(result) => cx
                    .spawn(async move |view, cx| {
                        let result = result
                            .await
                            .unwrap_or_else(|error| Err(io::Error::other(error)));
                        let _ = view.update(cx, |this, cx| {
                            let displayed = this.is_turn_scope(&scope);
                            let result = this.goal_action_reply(result, displayed);
                            send(reply, result);
                            cx.notify();
                        });
                    })
                    .detach(),
                Err(_) => send(reply, ActionResult::Busy),
            }
            return;
        }
        if !self.can_navigate() {
            send(reply, ActionResult::Busy);
            return;
        }
        let workspace = workspace.clone();
        let session = session.clone();
        let goal_input = InteractiveInput::default();
        let activation = goal_input.goal_activation();
        let should_drive = action.may_start_driver() && settings.auto_continue;
        let task = cx.background_executor().spawn(async move {
            let result = store.apply_goal(&workspace, &session, action, &activation, settings)?;
            if !should_drive {
                activation.clear();
            }
            let goal = store.goal(&workspace, &session, &activation)?;
            Ok::<_, io::Error>((result, goal))
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                let result = match result {
                    Ok((mut result, goal)) => {
                        this.goal = goal;
                        if let Some(journal) = this.current_session_journal() {
                            journal.refresh();
                        }
                        if should_drive
                            && !this.closing
                            && matches!(result, GoalActionResult::Applied(_))
                        {
                            if let Err(error) = this.start_session_work(
                                String::new(),
                                None,
                                None,
                                Some(goal_input),
                                cx,
                            ) {
                                this.status = Some(error.to_string());
                            }
                        }
                        this.reflect_goal_activation();
                        if let GoalActionResult::Applied(value) = &mut result
                            && value.get("activation").is_some()
                            && let Some(goal) = &this.goal
                        {
                            value["activation"] = goal["activation"].clone();
                        }
                        Ok(result)
                    }
                    Err(error) => Err(error),
                };
                let result = this.goal_action_reply(result, true);
                send(reply, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn goal_action_reply(
        &mut self,
        result: io::Result<GoalActionResult>,
        displayed: bool,
    ) -> ActionResult {
        match result {
            Ok(result) => {
                if displayed && let GoalActionResult::Rejected { message, .. } = result {
                    self.status = Some(message.into());
                }
                ActionResult::Goal(result)
            }
            Err(error) => {
                if displayed {
                    self.status = Some(error.to_string());
                }
                ActionResult::Unavailable
            }
        }
    }

    pub(super) fn reflect_goal_change(&mut self, change: Value) {
        self.goal = if change["operation"] == "clear" {
            None
        } else {
            let mut goal = change["goal"].clone();
            for key in ["roundsStarted", "createdAt", "updatedAt"] {
                goal[key] = change[key].clone();
            }
            Some(goal)
        };
        self.reflect_goal_activation();
    }

    pub(super) fn reflect_goal_activation(&mut self) {
        let live = self
            .active_input
            .as_ref()
            .and_then(|input| input.goal_activation().current());
        let activation = self.goal.as_mut().map(|goal| {
            let active = live.as_ref().is_some_and(|reference| {
                goal["id"] == reference.id && goal["revision"] == reference.revision
            });
            let state = if active { "armed" } else { "disarmed" };
            goal["activation"] = state.into();
            serde_json::json!({"id":goal["id"], "revision":goal["revision"], "activation":state})
        });
        self.publish_goal_activation(activation);
    }

    pub(super) fn goal_dock(&self, cx: &mut Context<Self>) -> Option<Div> {
        let goal = self.goal.as_ref()?;
        let label = match (goal["phase"].as_str(), goal["activation"].as_str()) {
            (Some("active"), Some("armed")) => "进行中的目标",
            (Some("active"), _) => "待继续的目标",
            (Some("paused"), _) => "已暂停的目标",
            (Some("blocked"), _) => "受阻的目标",
            _ => return None,
        };
        let target = GoalRef {
            id: goal["id"].as_str()?.to_owned(),
            revision: goal["revision"].as_u64()?,
        };
        let pause = goal["activation"] == "armed" && goal["phase"] == "active";
        let action = if pause {
            GoalAction::Pause { target }
        } else {
            GoalAction::Resume { target }
        };
        let can_mutate = !self.loading && !self.closing && !self.is_archived();
        let colors = &cx.theme().colors;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .text_sm()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{label} · {}", goal["objective"].as_str()?)),
                )
                .child(
                    Button::new("goal-controls")
                        .label("目标详情")
                        .small()
                        .ghost()
                        .disabled(!self.can_open_session_plugins())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins(PluginsPage::Session, cx)
                        })),
                )
                .child(
                    Button::new("goal-toggle")
                        .label(if pause {
                            "暂停目标"
                        } else {
                            "恢复目标"
                        })
                        .small()
                        .ghost()
                        .disabled(!can_mutate)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.submit_goal_action(action.clone(), None, cx)
                        })),
                ),
        )
    }
}
