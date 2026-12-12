use std::io;

use dshr_agent_core::SubmittedPrompt;
use gpui::{App, Context, Div, Entity, div, prelude::*};
use rok_ui::prelude::{Button, IconName};

use crate::file_preview::FeedbackRating;
use reqwest::header;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Conversation;
use super::session_export::{authenticated_host, selected_command};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum FeedbackOperation {
    List,
    Put,
    Delete,
    Record,
}

impl FeedbackOperation {
    fn method(&self) -> &'static str {
        match self {
            Self::List => "messageFeedback/list",
            Self::Put => "messageFeedback/put",
            Self::Delete => "messageFeedback/delete",
            Self::Record => "sessionFeedback/record",
        }
    }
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
        if !self.can_open_feedback() || !self.is_turn_scope(&scope) || args["sessionId"] != scope.1 {
            reply(feedback_unavailable());
            return;
        }
        let Some((mut ready, cancellation)) = self.selected_session_host(cx) else {
            reply(feedback_unavailable());
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let host = ready.wait_for(Option::is_some).await.ok()?.as_ref()?.url.clone();
            tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?.block_on(async {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => None,
                    result = async {
                        let method = operation.method();
                        let (client, cookie) = authenticated_host(&host).await.ok()?;
                        let response = client.post(host.join(&format!("/api/{method}")).ok()?)
                            .header(header::ORIGIN, host.origin().ascii_serialization())
                            .header(header::COOKIE, cookie)
                            .json(&json!({"type":"client-request", "method":method,
                                "rpcId":"native-feedback", "payload":{"args":{"request":args}}}))
                            .send().await.ok()?.error_for_status().ok()?;
                        let mut frame: Value = response.json().await.ok()?;
                        frame.as_object_mut()?.remove("result")
                    } => result,
                }
            })
        });
        cx.spawn(async move |_, _| reply(task.await.unwrap_or_else(feedback_unavailable))).detach();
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
        let Some((mut ready, cancellation)) = self.selected_session_host(cx) else {
            return;
        };
        let attachments = submitted
            .into_iter()
            .flat_map(|prompt| prompt.content)
            .filter(|part| !matches!(part, dshr_agent_core::SubmittedContent::Text { .. }))
            .collect();
        let input = raw_input.to_owned();
        let id = scope.1.clone();
        let draft = self.take_native_draft(line.into(), cx);
        self.composer.update(cx, |input, cx| input.set_text("", cx));
        let worker = cx.background_executor().spawn(async move {
            let url = ready
                .wait_for(Option::is_some)
                .await
                .map_err(|_| io::Error::other("无法启动原版反馈插件。"))?
                .as_ref()
                .expect("ready session Host")
                .url
                .clone();
            tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    result = selected_command(&url, &id, "feedback", &input, attachments) => result,
                }
            })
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

pub(super) fn actions(
    entity: &Entity<Conversation>,
    row: usize,
    id: &str,
    cx: &App,
) -> Option<Div> {
    let this = entity.read(cx);
    let scope = this.selected_scope().filter(|_| this.can_open_feedback())?;
    let current = this.messages.feedback_rating(id);
    Some(
        div().flex().items_center().gap_1().children(
            [
                (FeedbackRating::Positive, IconName::CircleCheck, "好的回答"),
                (FeedbackRating::Negative, IconName::CircleX, "有问题的回答"),
            ]
            .into_iter()
            .map(|(rating, icon, label)| {
                let active = current == Some(rating);
                let scope = scope.clone();
                let this = entity.downgrade();
                let message_id = id.to_owned();
                let button = Button::new((label, row))
                    .icon_only(icon)
                    .small()
                    .tooltip(if active { "取消标记" } else { label })
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            if this.is_turn_scope(&scope) && this.can_open_feedback()
                                && !this.open_hosted_feedback(Some((&message_id, rating)), cx)
                            {
                                this.status = Some("无法打开原版反馈表单。".into());
                                cx.notify();
                            }
                        });
                    });
                if active {
                    button.secondary()
                } else {
                    button.ghost()
                }
            }),
        ),
    )
}
