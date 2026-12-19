use dshr_agent_core::SubmittedPrompt;
use gpui::Context;

#[path = "feedback_core.rs"]
mod feedback_core;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Conversation;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum FeedbackOperation {
    List,
    Put,
    Delete,
    Record,
}

fn feedback_unavailable() -> Value {
    json!({"ok":false, "error":{"code":"gateway/service-unavailable", "message":"反馈服务不可用。"}})
}

impl Conversation {
    pub(super) fn can_open_feedback(&self) -> bool {
        self.preset_menu.session_feedback != Some(false) && self.feedback_scope().is_some()
    }

    pub(super) fn can_run_feedback_command(&self) -> bool {
        self.preset_menu.feedback_command != Some(false) && self.feedback_scope().is_some()
    }

    fn feedback_scope(&self) -> Option<super::TurnScope> {
        self.selected_scope().filter(|(workspace, id)| {
            self.can_open_session_plugins()
                && (self.turn_started
                    || self
                        .sessions
                        .iter()
                        .any(|entry| entry.id == *id && entry.workspace == *workspace))
        })
    }

    pub(super) fn open_session_feedback_form(&mut self, cx: &mut Context<Self>) {
        if !self.can_open_feedback() {
            return;
        }
        if self.open_hosted_feedback(None, cx) {
            self.composer.update(cx, |input, cx| input.set_text("", cx));
        } else {
            self.status = Some("无法打开原版反馈表单。".into());
            cx.notify();
        }
    }

    pub(super) fn request_hosted_feedback(
        &mut self,
        scope: super::TurnScope,
        operation: FeedbackOperation,
        args: Value,
        reply: impl FnOnce(Value) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_feedback() || !self.is_turn_scope(&scope) || args["sessionId"] != scope.1
        {
            reply(feedback_unavailable());
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            reply(feedback_unavailable());
            return;
        };
        let input = self.active_input.clone();
        let target = scope.clone();
        let task = cx.background_executor().spawn(async move {
            feedback_core::request(&home, &target.0, &target.1, input, operation, args).await
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let response = view
                .update(cx, |this, cx| {
                    if !this.is_turn_scope(&scope) {
                        return feedback_unavailable();
                    }
                    match result {
                        Ok((response, changed)) => {
                            if changed {
                                this.refresh_feedback(cx);
                            }
                            response
                        }
                        Err(_) => feedback_unavailable(),
                    }
                })
                .unwrap_or_else(|_| feedback_unavailable());
            reply(response);
        })
        .detach();
    }

    pub(super) fn input_feedback_command(
        &self,
        input: String,
        attachments: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Task<std::io::Result<Value>>> {
        let (workspace, id) = self
            .feedback_scope()
            .filter(|_| self.can_run_feedback_command())?;
        let home = self.data_home.as_ref().ok()?.clone();
        let active = self.active_input.clone();
        Some(cx.background_executor().spawn(async move {
            feedback_core::command(&home, &workspace, &id, active, input, attachments).await
        }))
    }

    pub(super) fn send_feedback_command(
        &mut self,
        line: &str,
        raw_input: &str,
        submitted: Option<SubmittedPrompt>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self
            .feedback_scope()
            .filter(|_| self.can_run_feedback_command())
        else {
            self.status = Some("当前会话无法使用 /feedback。".into());
            cx.notify();
            return;
        };
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let active = self.active_input.clone();
        let workspace = scope.0.clone();
        let attachments = submitted
            .into_iter()
            .flat_map(|prompt| prompt.content)
            .any(|part| !matches!(part, dshr_agent_core::SubmittedContent::Text { .. }));
        let input = raw_input.to_owned();
        let id = scope.1.clone();
        let draft = self.take_native_draft(line.into(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        let worker = cx.background_executor().spawn(async move {
            feedback_core::command(&home, &workspace, &id, active, input, attachments)
                .await
                .map(|mut execution| execution["result"].take())
        });
        cx.spawn(async move |view, cx| {
            let result = worker.await;
            let _ = view.update(cx, |this, cx| {
                if !matches!(&result, Ok(result) if result["kind"] == "success") {
                    this.restore_native_drafts_for(&scope, vec![draft], cx);
                }
                if this.is_turn_scope(&scope) {
                    this.status = match result {
                        Ok(result) => result["text"].as_str().map(str::to_owned),
                        Err(error) => Some(error.to_string()),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_feedback(&mut self, cx: &mut Context<Self>) {
        self.refresh_hosted_feedback();
        let (Some(scope), Ok(store)) = (self.selected_scope(), self.store()) else {
            return;
        };
        let read_scope = scope.clone();
        let read = cx
            .background_executor()
            .spawn(async move { store.committed_log(&read_scope.0, &read_scope.1) });
        cx.spawn(async move |view, cx| {
            if let Ok(log) = read.await {
                let _ = view.update(cx, |this, cx| {
                    if this.is_turn_scope(&scope) {
                        this.messages.restore_feedback(&scope.1, log.events());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}
