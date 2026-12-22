use dshr_agent_core::{
    InputPlacement, InteractiveInput, QueueAction, SubmittedContent, SubmittedPrompt,
};
use gpui::Context;
use serde_json::{Value, json};

#[cfg(test)]
use crate::compatibility_turns::ActionReply;
use crate::compatibility_turns::ActionResult;

use super::Conversation;
use super::composer_attachments::NativeDraft;

#[derive(Default)]
pub(super) struct ComposerQueue {
    rows: Vec<Value>,
    next_step: Vec<Value>,
    staged: Vec<StagedInput>,
}

struct StagedInput {
    id: String,
    text: String,
    placement: InputPlacement,
    draft: Option<NativeDraft>,
    echo: Option<Value>,
}

impl ComposerQueue {
    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.next_step.is_empty() && self.staged.is_empty()
    }

    pub(super) fn submission_pending(&self) -> bool {
        !self.staged.is_empty()
    }

    pub(super) fn stage(
        &mut self,
        id: String,
        text: String,
        placement: InputPlacement,
        draft: Option<NativeDraft>,
    ) {
        let echo = draft
            .as_ref()
            .and_then(|draft| draft.submission_echo(&id, "steering"));
        self.staged.push(StagedInput {
            id,
            text,
            placement,
            draft,
            echo,
        });
    }

    pub(super) fn replace(&mut self, rows: Vec<Value>) {
        self.staged
            .retain(|pending| !rows.iter().any(|row| row["id"] == pending.id));
        self.rows = rows;
    }

    pub(super) fn restore(&mut self, rows: Vec<Value>, next_step: Vec<Value>) {
        self.replace(rows);
        self.staged
            .retain(|pending| !next_step.iter().any(|row| row["id"] == pending.id));
        self.next_step = next_step;
    }

    pub(super) fn apply(&mut self, splice: &Value) {
        let Some(inserted) = splice["inserted"].as_array() else {
            return;
        };
        let rows = match splice["target"].as_str() {
            Some("next-turn") => &mut self.rows,
            Some("next-step") => &mut self.next_step,
            _ => return,
        };
        let start = splice["start"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok());
        let removed = usize::try_from(splice["removedCount"].as_u64().unwrap_or(0));
        if let (Some(start), Ok(removed)) = (start, removed)
            && let Some(end) = start.checked_add(removed)
            && end <= rows.len()
        {
            rows.splice(start..end, inserted.iter().cloned());
            self.staged
                .retain(|pending| !inserted.iter().any(|item| item["id"] == pending.id));
        }
    }

    fn staged_steering(&self) -> impl Iterator<Item = &StagedInput> {
        self.staged
            .iter()
            .filter(|row| row.placement == InputPlacement::Steer)
    }

    fn pending_step_users(&self) -> impl Iterator<Item = &Value> {
        self.next_step
            .iter()
            .filter(|row| row["source"]["kind"] == "user")
    }

    pub(super) fn steering_inputs(&self) -> impl Iterator<Item = &Value> {
        self.pending_step_users()
            .chain(self.staged_steering().filter_map(|row| row.echo.as_ref()))
    }

    pub(super) fn steering_image_name(&self, id: &str) -> Option<&str> {
        self.staged_steering()
            .find_map(|row| row.draft.as_ref()?.image_name(id))
            .or_else(|| {
                self.pending_step_users()
                    .flat_map(|row| row["content"].as_array().into_iter().flatten())
                    .find(|part| {
                        part["type"] == "image" && part["attachment"]["attachmentId"] == id
                    })
                    .and_then(|part| part["attachment"]["name"].as_str())
            })
    }

    pub(super) fn take_unsubmitted(&mut self) -> impl Iterator<Item = NativeDraft> + use<> {
        std::mem::take(&mut self.staged)
            .into_iter()
            .filter_map(|item| item.draft)
    }

    pub(super) fn steer_all(&mut self, input: &InteractiveInput) {
        let ids: Vec<_> = self
            .committed()
            .filter_map(|row| row["id"].as_str())
            .chain(self.pending().map(|row| row.id.as_str()))
            .map(str::to_owned)
            .collect();
        for id in ids {
            if input.update(id.clone(), QueueAction::Steer).is_err() {
                break;
            }
            if let Some(pending) = self.staged.iter_mut().find(|item| item.id == id) {
                pending.placement = InputPlacement::Steer;
            }
        }
    }

    fn committed(&self) -> impl Iterator<Item = &Value> {
        self.rows
            .iter()
            .filter(|row| row["source"]["kind"] == "user")
    }

    fn pending(&self) -> impl Iterator<Item = &StagedInput> {
        self.staged
            .iter()
            .filter(|row| row.placement == InputPlacement::Queue)
    }

    pub(super) fn hosted_snapshot(&self, running: bool, mutable: bool) -> Value {
        let rows: Vec<_> = self.committed().collect();
        let pending: Vec<_> = self.pending().map(|row| {
            json!({"requestId":row.id, "placement":"queued", "text":row.text, "attachments":[]})
        }).collect();
        json!({"rows":rows, "pending":pending, "running":running, "mutable":mutable})
    }

    pub(super) fn contains_user_row(&self, id: &str) -> bool {
        self.committed().any(|row| row["id"] == id)
    }

    pub(super) fn contains_image(&self, id: &str) -> bool {
        self.committed()
            .flat_map(|row| row["content"].as_array().into_iter().flatten())
            .any(|block| block["type"] == "image" && block["attachment"]["attachmentId"] == id)
    }
}

impl Conversation {
    #[cfg(test)]
    pub(super) fn update_queued(
        &mut self,
        item: &str,
        action: QueueAction,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_queue_action(
            item,
            action,
            move |result| {
                let _ = reply.send(result);
            },
            cx,
        );
    }

    pub(super) fn dispatch_queue_action(
        &mut self,
        item: &str,
        action: QueueAction,
        complete: impl FnOnce(ActionResult) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = &self.active_input {
            match input.update_confirmed(item.to_owned(), action) {
                Ok(confirmation) => cx
                    .spawn(async move |view, cx| {
                        complete(
                            confirmation
                                .await
                                .map_or(ActionResult::Unavailable, ActionResult::from),
                        );
                        let _ = view.update(cx, |_, cx| cx.notify());
                    })
                    .detach(),
                Err(_) => {
                    complete(ActionResult::Busy);
                }
            }
            cx.notify();
            return;
        }
        if !self.can_navigate() {
            complete(ActionResult::Busy);
            cx.notify();
            return;
        }
        let (Ok(store), Ok(workspace), Ok(session)) =
            (self.store(), self.workspace.as_ref(), self.session.as_ref())
        else {
            complete(ActionResult::Unavailable);
            cx.notify();
            return;
        };
        let (workspace, session, item) = (workspace.clone(), session.clone(), item.to_owned());
        let task = cx
            .background_executor()
            .spawn(async move { store.update_queue(&workspace, &session, &item, action) });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let result = view.update(cx, |this, cx| {
                this.loading = false;
                let action_result = match result {
                    Ok((outcome, rows)) => {
                        this.queue.replace(rows);
                        ActionResult::from(outcome)
                    }
                    Err(error) => {
                        this.status = Some(error.to_string());
                        ActionResult::Unavailable
                    }
                };
                cx.notify();
                action_result
            });
            complete(result.unwrap_or(ActionResult::Unavailable));
        })
        .detach();
    }
}

pub(super) fn submitted_preview(prompt: &SubmittedPrompt) -> String {
    let mut preview = prompt.text();
    for part in &prompt.content {
        match part {
            SubmittedContent::Text { .. } => (),
            SubmittedContent::Image { attachment } => {
                append_attachment_label(&mut preview, "[图片]", attachment)
            }
            SubmittedContent::File { attachment } => {
                append_attachment_label(&mut preview, "[文件]", attachment)
            }
        }
    }
    preview
}

fn append_attachment_label(text: &mut String, label: &str, attachment: &Value) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(label);
    if let Some(name) = attachment["name"].as_str() {
        text.push(' ');
        text.push_str(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_echo_is_not_editable_until_the_row_is_committed() {
        let mut queue = ComposerQueue::default();
        queue.stage(
            "pending".into(),
            "original".into(),
            InputPlacement::Queue,
            None,
        );
        assert!(queue.submission_pending());
        assert!(!queue.contains_user_row("pending"));
        assert_eq!(
            queue.hosted_snapshot(true, true)["pending"][0]["text"],
            "original"
        );
        queue.replace(vec![serde_json::json!({
            "id": "pending", "source": {"kind": "user"},
            "content": [{"type": "text", "text": "original"}]
        })]);
        assert!(!queue.submission_pending());
        assert!(queue.contains_user_row("pending"));
        assert_eq!(
            queue.hosted_snapshot(true, true)["rows"][0]["content"][0]["text"],
            "original"
        );
    }
}
