use std::io;

use dshr_agent_core::{
    GoalAction, GoalActionResult, GoalCommand, GoalCommandReceipt, GoalCommandResult, GoalSettings,
    InteractiveInput, SubmittedContent, SubmittedPrompt,
};
use gpui::Context;
use serde_json::Value;

use crate::compatibility_turns::{ActionReply, ActionResult};

use super::{Conversation, Message, TurnUpdate, composer_attachments::NativeDraft};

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
            let goal = store.goal(&workspace, &session, &activation);
            Ok::<_, io::Error>((receipt, goal))
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                let result = result.map(|(receipt, goal)| {
                    match goal {
                        Ok(goal) => this.goal = goal,
                        Err(error) => this.status = Some(error.to_string()),
                    }
                    this.apply(TurnUpdate::Activity(receipt.run.clone()), cx);
                    if let Some(result) = Message::command_event(&receipt.done, "goal") {
                        this.apply(TurnUpdate::Command(result), cx);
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
                        if should_drive
                            && !this.closing
                            && matches!(result, GoalActionResult::Applied(_))
                            && let Err(error) = this.start_session_work(
                                String::new(),
                                None,
                                None,
                                Some(goal_input),
                                cx,
                            )
                        {
                            this.status = Some(error.to_string());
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
        if let Some(goal) = self.goal.as_mut() {
            let active = live.as_ref().is_some_and(|reference| {
                goal["id"] == reference.id && goal["revision"] == reference.revision
            });
            let state = if active { "armed" } else { "disarmed" };
            goal["activation"] = state.into();
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn native_goal_command_input_follows_its_durable_run_and_result() -> io::Result<()> {
    use std::{sync::mpsc, time::Duration};

    use super::{
        TurnWorker,
        session_transcript::{Row, TranscriptRows},
    };
    use crate::compatibility_journal::TurnJournal;
    use dshr_agent_core::{Cancellation, InteractiveSessions};
    use gpui::AppContext;

    fn assert_command(rows: &TranscriptRows, index: usize, run: &Value, done: &Value) {
        let Some(Row::GoalCommandInput { seq, event }) = rows.get(index) else {
            panic!("missing goal input before its result");
        };
        assert_eq!(Some(*seq), run["seq"].as_u64());
        assert_eq!(event, run);
        let Some(Row::Message(result)) = rows.get(index + 1) else {
            panic!("missing goal result");
        };
        let command = result.command.as_ref().unwrap();
        assert_eq!(command.seq, done["seq"].as_u64());
        assert_eq!(command.result["kind"], done["data"]["kind"]);
        assert_eq!(command.result["commandId"], run["data"]["commandId"]);
    }

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    let owner = "native-goal-input";
    let neighbor = "neighbor";
    for id in [owner, neighbor] {
        store.set_permission(&workspace, id, "read-only")?;
    }
    let settings = GoalSettings::desktop_profile(&home.join("official-desktop"))?
        .expect("the Desktop goal plugin is enabled");
    let (complete, outcome) = mpsc::channel();
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop =
            app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
        let (reply, response) = mpsc::channel();
        desktop.update(app, |this, cx| {
            this.session = Ok(owner.into());
            this.submit_goal_command(
                GoalCommand {
                    raw_input: "".into(),
                    attachments: Vec::new(),
                    attachment_error: None,
                },
                Some(reply),
                None,
                cx,
            );
        });
        let receipt = app.background_executor().spawn(async move {
            response
                .recv_timeout(Duration::from_secs(12))
                .map_err(io::Error::other)
        });
        app.spawn(async move |cx| {
            let receipt = receipt.await;
            let _ = cx.update(|app| {
                let result = desktop.update(app, |this, cx| -> io::Result<()> {
                    let ActionResult::GoalCommand(first) = receipt? else {
                        panic!("expected goal receipt");
                    };
                    assert_eq!(this.messages.len(), 2);
                    assert_command(&this.messages, 0, &first.run, &first.done);
                    assert!(!this.is_blank_conversation());

                    let (_finish, completion) = async_channel::bounded(1);
                    let input = InteractiveInput::default();
                    this.activate_worker(
                        TurnWorker {
                            cancellation: Cancellation::default(),
                            input: input.clone(),
                            journal: TurnJournal::new(),
                            completion,
                        },
                        true,
                    );
                    let scope = this.selected_scope().unwrap();
                    this.suspend_selected_turn(cx);
                    this.restore(
                        workspace.clone(),
                        neighbor.into(),
                        store.history(&workspace, neighbor)?,
                        cx,
                    );
                    let second = store.execute_goal_command(
                        &workspace,
                        owner,
                        GoalCommand {
                            raw_input: " edit".into(),
                            attachments: Vec::new(),
                            attachment_error: None,
                        },
                        &input.goal_activation(),
                        settings,
                    )?;
                    assert!(matches!(second.result, GoalCommandResult::Error(_)));
                    this.receive_turn_update(&scope, TurnUpdate::Activity(second.run.clone()), cx);
                    this.receive_turn_update(
                        &scope,
                        TurnUpdate::Command(Message::command_event(&second.done, "goal").unwrap()),
                        cx,
                    );
                    assert_eq!(this.messages.len(), 0);
                    this.open_session(workspace.clone(), owner.into(), cx);
                    assert_eq!(this.messages.len(), 4);
                    assert_command(&this.messages, 2, &second.run, &second.done);
                    let restored = TranscriptRows::restore(&store.history(&workspace, owner)?);
                    assert_eq!(restored.len(), 4);
                    assert_command(&restored, 0, &first.run, &first.done);
                    assert_command(&restored, 2, &second.run, &second.done);
                    Ok(())
                });
                let _ = complete.send(result);
                app.quit();
            });
        })
        .detach();
    });
    outcome.recv().map_err(io::Error::other)?
}
