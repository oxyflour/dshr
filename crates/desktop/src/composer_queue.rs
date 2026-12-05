use std::{cell::Cell, rc::Rc};

use dshr_agent_core::{
    InputPlacement, InteractiveInput, QueueAction, SubmittedContent, SubmittedPrompt,
};
use gpui::{Context, Div, Entity, SharedString, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName, InputState, Textarea};
use serde_json::Value;

use crate::compatibility_turns::{ActionReply, ActionResult};

use super::Conversation;
use super::composer_attachments::NativeDraft;

#[derive(Default)]
pub(super) struct ComposerQueue {
    rows: Vec<Value>,
    staged: Vec<StagedInput>,
    expanded: bool,
    editor: Option<(String, Entity<InputState>)>,
    operation: Option<QueueOperation>,
}

struct StagedInput {
    id: String,
    text: String,
    placement: InputPlacement,
    draft: Option<NativeDraft>,
}

struct QueueOperation {
    editing: bool,
    state: Rc<Cell<QueueOperationState>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueOperationState {
    Pending,
    Applied,
    Failed(&'static str),
}

impl QueueOperation {
    fn closes_editor(&self) -> bool {
        self.editing && self.state.get() == QueueOperationState::Applied
    }
}

impl ComposerQueue {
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
        self.staged.push(StagedInput {
            id,
            text,
            placement,
            draft,
        });
    }

    pub(super) fn replace(&mut self, rows: Vec<Value>) {
        self.staged
            .retain(|pending| !rows.iter().any(|row| row["id"] == pending.id));
        self.rows = rows;
        self.reconcile_editor();
    }

    pub(super) fn apply(&mut self, splice: &Value) {
        let Some(inserted) = splice["inserted"].as_array() else {
            return;
        };
        self.staged
            .retain(|pending| !inserted.iter().any(|item| item["id"] == pending.id));
        if splice["target"] == "next-turn" {
            let Some(start) = splice["start"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
            else {
                return;
            };
            let removed = splice["removedCount"].as_u64().unwrap_or(0);
            if let Ok(removed) = usize::try_from(removed)
                && let Some(end) = start.checked_add(removed)
                && end <= self.rows.len()
            {
                self.rows.splice(start..end, inserted.iter().cloned());
            }
        }
        self.reconcile_editor();
    }

    pub(super) fn take_unsubmitted(&mut self) -> impl Iterator<Item = NativeDraft> + use<> {
        std::mem::take(&mut self.staged)
            .into_iter()
            .filter_map(|item| item.draft)
    }

    pub(super) fn steer_all(&mut self, input: &InteractiveInput) {
        let ids: Vec<_> = self.queued().map(|(id, _, _, _)| id.to_owned()).collect();
        for id in ids {
            if input.update(id.clone(), QueueAction::Steer).is_err() {
                break;
            }
            if let Some(pending) = self.staged.iter_mut().find(|item| item.id == id) {
                pending.placement = InputPlacement::Steer;
            }
        }
    }

    fn queued(&self) -> impl Iterator<Item = (&str, String, bool, bool)> {
        let persisted = self.rows.iter().filter_map(|item| {
            if item["source"]["kind"] != "user" {
                return None;
            }
            let editable = item["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().all(|block| block["type"] == "text"));
            Some((item["id"].as_str()?, message_text(item), editable, false))
        });
        let staged = self
            .staged
            .iter()
            .filter(|item| item.placement == InputPlacement::Queue)
            .map(|item| (item.id.as_str(), item.text.clone(), false, true));
        persisted.chain(staged)
    }

    fn operation_state(&self) -> Option<QueueOperationState> {
        self.operation
            .as_ref()
            .map(|operation| operation.state.get())
    }

    fn active_editor(&self) -> Option<&(String, Entity<InputState>)> {
        self.editor.as_ref().filter(|_| {
            !self
                .operation
                .as_ref()
                .is_some_and(QueueOperation::closes_editor)
        })
    }

    fn reconcile_editor(&mut self) {
        if self.active_editor().is_none_or(|(id, _)| {
            !self
                .queued()
                .any(|(row, _, editable, _)| row == id && editable)
        }) {
            self.editor = None;
        }
        if self.rows.is_empty() && self.staged.is_empty() {
            self.expanded = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_edit_closes_only_after_the_owning_operation_is_applied() {
        let state = Rc::new(Cell::new(QueueOperationState::Pending));
        let operation = QueueOperation {
            editing: true,
            state: state.clone(),
        };
        let owner = ComposerQueue {
            operation: Some(operation),
            ..ComposerQueue::default()
        };
        let neighbor = ComposerQueue::default();

        assert!(owner.operation_state() == Some(QueueOperationState::Pending));
        assert!(!owner.operation.as_ref().unwrap().closes_editor());
        state.set(QueueOperationState::Failed("队列消息保存失败"));
        assert!(!owner.operation.as_ref().unwrap().closes_editor());
        state.set(QueueOperationState::Applied);
        assert!(owner.operation.as_ref().unwrap().closes_editor());
        assert!(neighbor.operation_state().is_none());
    }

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
        assert_eq!(
            queue.queued().next(),
            Some(("pending", "original".into(), false, true))
        );
        queue.replace(vec![serde_json::json!({
            "id": "pending", "source": {"kind": "user"},
            "content": [{"type": "text", "text": "original"}]
        })]);
        assert!(!queue.submission_pending());
        assert_eq!(
            queue.queued().collect::<Vec<_>>(),
            vec![("pending", "original".into(), true, false)]
        );
    }
}

impl Conversation {
    pub(super) fn queue_dock(
        &self,
        enabled: bool,
        running: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let colors = cx.theme().colors.clone();
        let rows: Vec<_> = self.queue.queued().collect();
        let count = rows.len();
        let state = self.queue.operation_state();
        let error = match state {
            Some(QueueOperationState::Failed(message)) => Some(div().text_sm().child(message)),
            _ => None,
        };
        if count == 0 {
            return error;
        }
        let busy = state == Some(QueueOperationState::Pending);
        let interacting = busy || self.queue.active_editor().is_some();
        let expanded = count == 1 || self.queue.expanded || interacting;
        let controls_enabled = enabled && !busy;
        let toggle = (count > 1).then(|| {
            let status = if !expanded && rows.iter().any(|(_, _, _, staged)| *staged) {
                " · 发送中…"
            } else {
                ""
            };
            Button::new("expand-queued-input")
                .label(format!("{count} 条排队消息{status}"))
                .small()
                .ghost()
                .disabled(interacting)
                .icon(if expanded {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.queue.expanded = !this.queue.expanded;
                    cx.notify();
                }))
        });
        let dock = div()
            .flex()
            .flex_col()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(colors.input)
            .bg(colors.card)
            .px_2()
            .py_1()
            .children(toggle)
            .children(error);
        if !expanded {
            return Some(dock);
        }
        let mut list = div()
            .id("queued-input-list")
            .max_h(px(180.))
            .overflow_y_scroll();
        for (id, text, editable, staged) in rows {
            let row = div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .min_h(px(36.))
                .text_sm()
                .when(count == 1, |row| {
                    row.child(Icon::new(IconName::Inbox).color(colors.muted_foreground))
                });
            if let Some((_, editor)) = self
                .queue
                .active_editor()
                .filter(|(editing, _)| editing == id)
            {
                let can_save = controls_enabled && !editor.read(cx).text().trim().is_empty();
                list = list.child(
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(editor).disabled(!controls_enabled)),
                    )
                    .child(
                        queue_button(id, "save", IconName::Check, "保存", can_save)
                            .on_click(cx.listener(|this, _, _, cx| this.save_queued_edit(cx))),
                    )
                    .child(
                        queue_button(id, "cancel", IconName::Close, "取消编辑", controls_enabled)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.queue.editor = None;
                                this.queue.operation = None;
                                cx.notify();
                            })),
                    ),
                );
                continue;
            }
            let row = row
                .child(div().flex_1().truncate().child(text.clone()))
                .when(staged, |row| {
                    row.child(div().text_color(colors.muted_foreground).child("发送中…"))
                });
            let edit_id = id.to_owned();
            let remove_id = edit_id.clone();
            let steer_id = edit_id.clone();
            let row_enabled = controls_enabled && !staged;
            let can_edit = row_enabled && editable && !text.trim().is_empty();
            list = list.child(
                row.child(
                    queue_button(id, "edit", IconName::Pencil, "编辑", can_edit).on_click(
                        cx.listener(move |this, _, window, cx| {
                            let state = cx.new(|cx| InputState::new(cx).with_multiline(true));
                            state.update(cx, |input, cx| {
                                input.set_text(text.clone(), cx);
                                window.focus(input.focus_handle_ref());
                            });
                            cx.observe(&state, |_, _, cx| cx.notify()).detach();
                            this.queue.editor = Some((edit_id.clone(), state));
                            this.queue.operation = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    queue_button(id, "remove", IconName::Trash, "移除", row_enabled).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.update_native_queue(&remove_id, QueueAction::Remove, cx)
                        }),
                    ),
                )
                .child(
                    queue_button(
                        id,
                        "steer",
                        IconName::Send,
                        "插入当前回合",
                        row_enabled && running,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_native_queue(&steer_id, QueueAction::Steer, cx)
                    })),
                ),
            );
        }
        Some(dock.child(list))
    }

    fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        let Some((id, editor)) = self.queue.active_editor() else {
            return;
        };
        let text = editor.read(cx).text().to_string();
        if !text.trim().is_empty() {
            let id = id.clone();
            self.update_native_queue(&id, QueueAction::edit(text), cx);
        }
    }

    fn update_native_queue(&mut self, item: &str, action: QueueAction, cx: &mut Context<Self>) {
        if self.queue.operation_state() == Some(QueueOperationState::Pending) {
            return;
        }
        self.queue.reconcile_editor();
        let state = Rc::new(Cell::new(QueueOperationState::Pending));
        let steering = action == QueueAction::Steer;
        self.queue.operation = Some(QueueOperation {
            editing: matches!(action, QueueAction::Edit { .. }),
            state: state.clone(),
        });
        self.dispatch_queue_action(
            item,
            action,
            move |result| {
                state.set(match result {
                    ActionResult::Accepted => QueueOperationState::Applied,
                    ActionResult::SteerUnavailable | ActionResult::QueueItemNotFound
                        if steering =>
                    {
                        QueueOperationState::Applied
                    }
                    ActionResult::QueueItemNotFound => {
                        QueueOperationState::Failed("该消息已离开队列")
                    }
                    ActionResult::SteerUnavailable => {
                        QueueOperationState::Failed("当前回合无法插入消息")
                    }
                    ActionResult::UnsupportedQueueContent => {
                        QueueOperationState::Failed("只能编辑纯文本队列消息")
                    }
                    _ => QueueOperationState::Failed("队列操作失败，请重试"),
                });
            },
            cx,
        );
    }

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

    fn dispatch_queue_action(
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
                        if let Some(journal) = this.current_session_journal() {
                            journal.refresh();
                        }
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

fn queue_button(
    id: &str,
    action: &str,
    icon: IconName,
    title: &'static str,
    enabled: bool,
) -> Button {
    Button::new(SharedString::from(format!("{action}-{id}")))
        .small()
        .ghost()
        .icon(icon)
        .tooltip(title)
        .disabled(!enabled)
}

fn message_text(message: &Value) -> String {
    let blocks = message["content"].as_array().into_iter().flatten();
    let mut text: String = blocks
        .clone()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    for block in blocks {
        match block["type"].as_str() {
            Some("image") => append_attachment_label(&mut text, "[图片]", &block["attachment"]),
            Some("file") => append_attachment_label(&mut text, "[文件]", &block["attachment"]),
            _ => (),
        }
    }
    text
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
