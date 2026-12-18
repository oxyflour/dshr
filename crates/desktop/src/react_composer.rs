use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::mpsc, time::Duration};

use async_channel::Sender;
use dshr_agent_core::{GoalAction, GoalActionResult, InputPlacement, PlanCommand, QueueAction};
use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, Window, deferred, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    COMPOSER_PLACEHOLDER, Conversation, TurnScope,
    react_host::{
        Event, FocusStyle, HorizontalRequest, HorizontalScroll, Key, Node, PopupAnchor,
        Presentation, ReactClient, Scroll, Surface, TextField, anchored_portal, composing,
    },
    react_input::InputControlSeat,
};
use crate::compatibility_turns::ActionResult;

const EDITOR_SEATS: [&str; 2] = ["goal", "queue"];

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum QueueMutation {
    Edit { content: Vec<QueueText> },
    Remove,
    Steer,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum QueueText {
    Text { text: String },
}

impl From<QueueMutation> for QueueAction {
    fn from(mutation: QueueMutation) -> Self {
        match mutation {
            QueueMutation::Edit { content } => Self::Edit {
                texts: content
                    .into_iter()
                    .map(|QueueText::Text { text }| text)
                    .collect(),
            },
            QueueMutation::Remove => Self::Remove,
            QueueMutation::Steer => Self::Steer,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
enum Frame {
    Frame {
        serial: u64,
        tree: Option<Box<Node>>,
    },
    Goal {
        serial: u64,
        receipt: u64,
        action: GoalAction,
    },
    PlanExit {
        serial: u64,
        receipt: u64,
    },
    Queue {
        serial: u64,
        receipt: u64,
        id: String,
        action: QueueMutation,
    },
    QueueNotice {
        serial: u64,
        text: String,
    },
    Remove {
        serial: u64,
        id: String,
    },
    RemoveDraftQuote {
        serial: u64,
        id: usize,
    },
    Retry {
        serial: u64,
        id: String,
    },
    DropResult {
        serial: u64,
        token: u64,
        indices: Vec<usize>,
    },
    Focus {
        serial: u64,
        id: u32,
    },
    BarAction {
        serial: u64,
        operation: BarOperation,
        draft: String,
    },
    Scroll {
        serial: u64,
        id: u32,
        horizontal: Option<HorizontalRequest>,
    },
    Error {
        serial: Option<u64>,
        text: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BarOperation {
    Submit,
    Stop,
    Continue,
    Commands,
}

pub(super) struct ReactComposer {
    worker: Option<Sender<Value>>,
    starting: bool,
    error: Option<String>,
    serial: u64,
    tree_serial: u64,
    selection: Option<(TurnScope, bool)>,
    snapshot: Value,
    tree: Option<Node>,
    inputs: [TextField; EDITOR_SEATS.len()],
    focus: HashMap<u32, FocusHandle>,
    requested_focus: Option<u32>,
    restore_focus: Option<FocusHandle>,
    focus_after_dialog: Option<FocusHandle>,
    horizontal: HashMap<u32, HorizontalScroll>,
    anchors: HashMap<String, PopupAnchor>,
    focus_draft: bool,
    draft_placeholder: Option<String>,
    pub(super) input_anchor: PopupAnchor,
    #[cfg(test)]
    pub(super) card_bounds: gpui::ScrollHandle,
    #[cfg(test)]
    pub(super) statistics_bounds: gpui::ScrollHandle,
    dragging: bool,
    drop_token: u64,
    drops: HashMap<u64, Vec<PathBuf>>,
}

impl ReactComposer {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let inputs = std::array::from_fn(|index| {
            let input = TextField::new(true, cx);
            cx.subscribe(&input.state, move |this, _, event, _| {
                let client = &mut this.react_composer;
                if let InputEvent::Changed(value) = event
                    && let Some(id) = client.inputs[index].edited(value)
                {
                    client.event(id, "change", json!({"value":value.as_ref()}));
                }
            })
            .detach();
            input
        });
        Self {
            worker: None,
            starting: false,
            error: None,
            serial: 0,
            tree_serial: 0,
            selection: None,
            snapshot: Value::Null,
            tree: None,
            inputs,
            focus: HashMap::new(),
            requested_focus: None,
            restore_focus: None,
            focus_after_dialog: None,
            horizontal: HashMap::new(),
            anchors: HashMap::new(),
            focus_draft: false,
            draft_placeholder: None,
            input_anchor: PopupAnchor::default(),
            #[cfg(test)]
            card_bounds: gpui::ScrollHandle::new(),
            #[cfg(test)]
            statistics_bounds: gpui::ScrollHandle::new(),
            dragging: false,
            drop_token: 0,
            drops: HashMap::new(),
        }
    }

    fn send(&self, message: Value) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.try_send(message).is_ok())
    }

    fn is_tree_current(&self) -> bool {
        self.tree.is_some() && self.tree_serial == self.serial
    }

    fn event(&self, id: u32, event: &str, fields: Value) {
        if !self.is_tree_current() {
            return;
        }
        let mut message = json!({"kind":"event", "serial":self.serial, "id":id, "event":event});
        if let Value::Object(fields) = fields {
            message.as_object_mut().unwrap().extend(fields);
        }
        self.send(message);
    }

    fn show(&self) {
        if let Some(((_, session), dark)) = &self.selection {
            self.send(
                json!({"kind":"show", "serial":self.serial, "session":session,
                "dark":dark, "snapshot":self.snapshot}),
            );
        } else {
            self.send(json!({"kind":"hide"}));
        }
    }

    fn dialog(&self) -> Option<&Node> {
        if !self.is_tree_current() {
            return None;
        }
        self.tree.as_ref()?.find(|node| {
            node.portal
                && node.style.position_anchor.is_none()
                && node.dom_role.as_deref() == Some("dialog")
        })
    }

    fn apply_tree(&mut self, tree: Option<Node>, cx: &mut Context<Conversation>) {
        let had_dialog = self.dialog().is_some();
        self.tree_serial = if tree.is_some() { self.serial } else { 0 };
        self.tree = tree;
        for (field, seat) in self.inputs.iter_mut().zip(EDITOR_SEATS) {
            let editor = self
                .tree
                .as_ref()
                .and_then(|root| root.find(|node| node.seat.as_deref() == Some(seat)))
                .and_then(|seat| seat.find(|node| node.input.is_some()))
                .and_then(|node| node.input.as_ref().map(|input| (node.id, input)));
            if let Some(id) = field.bind(editor, cx) {
                self.requested_focus = Some(id);
            }
        }
        let mut focus = std::mem::take(&mut self.focus);
        let mut scroll = std::mem::take(&mut self.horizontal);
        let mut anchors = std::mem::take(&mut self.anchors);
        if let Some(root) = &self.tree {
            root.visit(&mut |node| {
                if let Some(name) = &node.style.anchor_name {
                    self.anchors
                        .insert(name.clone(), anchors.remove(name).unwrap_or_default());
                }
                if node.focusable() {
                    self.focus.insert(
                        node.id,
                        focus.remove(&node.id).unwrap_or_else(|| cx.focus_handle()),
                    );
                }
                if node.style.horizontal_scroll {
                    self.horizontal
                        .insert(node.id, scroll.remove(&node.id).unwrap_or_default());
                }
            });
        }
        if had_dialog && self.dialog().is_none() {
            self.focus_after_dialog = self.restore_focus.take();
        } else if !had_dialog
            && let Some(button) = self
                .dialog()
                .and_then(|dialog| dialog.find(Node::focusable))
        {
            self.requested_focus = Some(button.id);
        }
        cx.notify();
    }

    fn input(&self, id: u32) -> Option<&TextField> {
        self.inputs.iter().find(|input| input.id == Some(id))
    }

    #[cfg(test)]
    pub(super) fn hosted_tree(&self) -> Option<&Node> {
        assert!(
            self.error.is_none(),
            "composer Worker error: {:?}",
            self.error
        );
        self.is_tree_current()
            .then_some(self.tree.as_ref())
            .flatten()
    }

    #[cfg(test)]
    pub(super) fn activate_hosted_node(&self, id: u32) {
        self.event(id, "click", Value::Null);
    }
}

impl Conversation {
    fn hosted_bar_snapshot(&self, draft: &str) -> Value {
        let selected = self.current_model();
        let context = self.messages.stats.context_usage_for(&selected.provider, &selected.model)
            .map(|usage| json!({
                "pressure":{"projectedTokens":usage.used, "contextWindow":usage.capacity},
                "breakdown":{"systemTokens":usage.system, "toolsTokens":usage.tools, "messageTokens":usage.messages}
            }));
        json!({
            "draft":draft, "enabled":self.composer_enabled(),
            "blank":self.is_blank_conversation(),
            "running":self.cancellation.is_some(), "submitting":self.composer_submission_pending(),
            "stopping":self.cancellation.as_ref().is_some_and(|token| token.is_cancelled()),
            "canContinue":self.can_continue(), "commandMenu":self.react_input_menu_open(),
            "acceptsFiles":self.accepts_attachments(),
            "busyEnter":if self.ui_preferences.busy_enter == InputPlacement::Steer {"steer"} else {"queue"},
            "context":context,
        })
    }

    pub(super) fn sync_react_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self
            .composer_scope()
            .filter(|_| !self.closing)
            .map(|scope| (scope, cx.theme().mode.is_dark()));
        let snapshot = selected
            .as_ref()
            .map(|_| {
                let draft = self.composer_draft(cx);
                let (attachments, uploads) = self.hosted_attachments();
                let running = self
                    .cancellation
                    .as_ref()
                    .is_some_and(|token| !token.is_cancelled());
                let plan = (self.plan.active || self.plan.pending)
                    .then(|| self.plan_available().then_some(self.plan))
                    .flatten();
                json!({"goal": self.goal, "attachments":attachments, "uploads":uploads,
                    "canAcceptDrop": self.accepts_attachments(), "todos":self.todos.rows,
                    "queue":self.queue.hosted_snapshot(running, !self.is_archived()),
                    "plan":plan, "planLocked":self.is_archived(), "bar":self.hosted_bar_snapshot(&draft.serialized()),
                    "draftDecorations":draft.hosted_decorations()})
            })
            .unwrap_or(Value::Null);
        let client = &mut self.react_composer;
        if client.selection != selected {
            let keep_bar = matches!(
                (&client.selection, &selected),
                (Some((_, old_dark)), Some((_, new_dark))) if old_dark == new_dark
            ) && client.tree.is_some();
            client.serial += 1;
            client.selection = selected;
            client.snapshot = snapshot;
            client.drops.clear();
            client.dragging = false;
            client.restore_focus = None;
            if keep_bar {
                for field in &mut client.inputs {
                    field.bind(None, cx);
                }
            } else {
                client.apply_tree(None, cx);
            }
            client.requested_focus = None;
            client.focus_after_dialog = None;
            client.focus_draft = false;
            client.show();
        } else if client.snapshot != snapshot {
            client.snapshot = snapshot;
            client
                .send(json!({"kind":"update", "serial":client.serial, "snapshot":client.snapshot}));
        }
        if let Some(handle) = client.focus_after_dialog.take() {
            window.defer(cx, move |window, _| window.focus(&handle));
        }
        if std::mem::take(&mut client.focus_draft) {
            let focus = self.composer.read(cx).focus_handle_ref().clone();
            window.defer(cx, move |window, _| window.focus(&focus));
        }
        if let Some(id) = client.requested_focus.take() {
            let handle = if let Some(input) = client.input(id) {
                Some(input.state.read(cx).focus_handle_ref().clone())
            } else {
                client.focus.get(&id).cloned()
            };
            if let Some(handle) = handle {
                window.defer(cx, move |window, _| window.focus(&handle));
            }
        }
        if client.selection.is_none()
            || client.worker.is_some()
            || client.starting
            || client.error.is_some()
        {
            return;
        }
        client.starting = true;
        let start = cx
            .background_executor()
            .spawn(async { ReactClient::Composer.open::<Frame>() });
        cx.spawn(async move |view, cx| {
            let result = start.await;
            let frames = view.update(cx, |this, cx| {
                let client = &mut this.react_composer;
                client.starting = false;
                match result {
                    Ok((worker, frames)) => {
                        client.worker = Some(worker);
                        client.show();
                        Some(frames)
                    }
                    Err(error) => {
                        this.react_composer_failed(error.to_string(), cx);
                        None
                    }
                }
            });
            if let Ok(Some(frames)) = frames {
                let error = loop {
                    match frames.recv().await {
                        Ok(Ok(frame)) => {
                            if view
                                .update(cx, |this, cx| this.apply_react_composer_frame(frame, cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(Err(error)) => break error.to_string(),
                        Err(_) => break "客户端已退出".into(),
                    }
                };
                let _ = view.update(cx, |this, cx| this.react_composer_failed(error, cx));
            }
        })
        .detach();
    }

    fn react_composer_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.react_composer.worker = None;
        self.react_composer.apply_tree(None, cx);
        self.react_composer.drops.clear();
        self.react_composer.error = Some(error);
        self.set_hosted_placeholder(None, cx);
    }

    fn set_hosted_placeholder(&mut self, placeholder: Option<&str>, cx: &mut Context<Self>) {
        if self.react_composer.draft_placeholder.as_deref() != placeholder {
            let label = placeholder.unwrap_or(COMPOSER_PLACEHOLDER).to_owned();
            self.composer
                .update(cx, |input, cx| input.set_placeholder(label, cx));
            self.react_composer.draft_placeholder = placeholder.map(str::to_owned);
        }
    }

    fn apply_react_composer_frame(&mut self, frame: Frame, cx: &mut Context<Self>) {
        let serial = match &frame {
            Frame::Frame { serial, .. }
            | Frame::Goal { serial, .. }
            | Frame::PlanExit { serial, .. }
            | Frame::Queue { serial, .. }
            | Frame::QueueNotice { serial, .. }
            | Frame::Remove { serial, .. }
            | Frame::RemoveDraftQuote { serial, .. }
            | Frame::Retry { serial, .. }
            | Frame::DropResult { serial, .. }
            | Frame::Focus { serial, .. }
            | Frame::BarAction { serial, .. }
            | Frame::Scroll { serial, .. } => *serial,
            Frame::Error { serial, .. } => serial.unwrap_or(self.react_composer.serial),
        };
        let Some((scope, _)) = self.react_composer.selection.clone() else {
            return;
        };
        if serial != self.react_composer.serial || !self.is_turn_scope(&scope) || self.closing {
            return;
        }
        match frame {
            Frame::RemoveDraftQuote { id, .. } => {
                if let Some(window) = self.main_window {
                    let owner = cx.weak_entity();
                    cx.defer(move |app| {
                        let _ = window.update(app, |_, window, app| {
                            let _ = owner.update(app, |this, cx| {
                                if this.react_composer.serial == serial
                                    && this.is_turn_scope(&scope)
                                {
                                    this.remove_draft_quote(id, window, cx);
                                }
                            });
                        });
                    });
                }
            }
            Frame::Frame { tree, .. } => {
                let tree = tree.map(|node| *node);
                self.set_hosted_placeholder(
                    tree.as_ref()
                        .and_then(|root| {
                            root.find(|node| node.native_slot.as_deref() == Some("draft"))
                        })
                        .and_then(|node| node.placeholder.as_deref()),
                    cx,
                );
                self.react_composer.apply_tree(tree, cx);
            }
            Frame::BarAction {
                operation, draft, ..
            } => {
                if matches!(operation, BarOperation::Submit | BarOperation::Commands)
                    && (self.composer_draft(cx).serialized() != draft || !self.composer_enabled())
                {
                    return;
                }
                match operation {
                    BarOperation::Submit => self.send(false, cx),
                    BarOperation::Stop => self.cancel_turn(cx),
                    BarOperation::Continue => self.continue_failed_turn(cx),
                    BarOperation::Commands => self.request_composer_command_menu(cx),
                }
                self.react_composer.focus_draft = true;
                cx.notify();
            }
            Frame::PlanExit { receipt, .. } => {
                let (reply, result) = mpsc::channel();
                if self.plan.active == self.plan.pending {
                    let _ = reply.send(ActionResult::Unavailable);
                } else {
                    self.submit_plan_command(
                        PlanCommand {
                            raw_input: " off".into(),
                            attachments: Vec::new(),
                            attachment_error: None,
                        },
                        None,
                        Some(reply),
                        None,
                        cx,
                    );
                }
                let result = cx
                    .background_executor()
                    .spawn(async move { result.recv().ok() });
                cx.spawn(async move |view, cx| {
                    let result = match result.await {
                        Some(ActionResult::PlanCommand(receipt)) if receipt.result["kind"] == "success" => {
                            json!({"ok":true, "value":receipt.result})
                        }
                        Some(ActionResult::PlanCommand(receipt)) => {
                            json!({"ok":false, "error":{"code":"plan", "message":receipt.result["text"].as_str().unwrap_or("无法退出计划模式")}})
                        }
                        _ => json!({"ok":false, "error":{"code":"unavailable", "message":"无法退出计划模式"}}),
                    };
                    let _ = view.update(cx, |this, _| {
                        let client = &this.react_composer;
                        if client.serial == serial {
                            client.send(json!({"kind":"planExitResult", "serial":serial, "receipt":receipt, "result":result}));
                        }
                    });
                }).detach();
            }
            Frame::Goal {
                receipt, action, ..
            } => {
                let (send, receive) = mpsc::channel();
                if self.loading || self.is_archived() {
                    let _ = send.send(ActionResult::Busy);
                } else {
                    self.submit_goal_action(action, Some(send), cx);
                }
                let result = cx
                    .background_executor()
                    .spawn(async move { receive.recv().ok() });
                cx.spawn(async move |view, cx| {
                    let result = match result.await {
                        Some(ActionResult::Goal(GoalActionResult::Applied(value))) => json!({"ok":true, "value":value}),
                        Some(ActionResult::Goal(GoalActionResult::Rejected { code, message })) => json!({"ok":false, "error":{"code":code, "message":message}}),
                        _ => json!({"ok":false, "error":{"code":"unavailable", "message":"当前无法修改目标"}}),
                    };
                    let _ = view.update(cx, |this, _| {
                        let client = &this.react_composer;
                        if client.serial == serial {
                            client.send(json!({"kind":"goalResult", "serial":serial, "receipt":receipt, "result":result}));
                        }
                    });
                }).detach();
            }
            Frame::Remove { id, .. } => {
                if let Ok(id) = id.parse() {
                    self.remove_attachment(&scope, id, cx);
                }
            }
            Frame::Queue {
                receipt,
                id,
                action,
                ..
            } => {
                let worker = self.react_composer.worker.clone();
                let complete = move |result| {
                    if let Some(worker) = worker {
                        let ok = matches!(result, ActionResult::Accepted);
                        let _ = worker.try_send(json!({"kind":"queueResult", "serial":serial,
                            "receipt":receipt, "result":{"ok":ok}}));
                    }
                };
                if !self.accepts_attachments()
                    || self
                        .cancellation
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled())
                {
                    complete(ActionResult::Busy);
                } else if !self.queue.contains_user_row(&id) {
                    complete(ActionResult::QueueItemNotFound);
                } else {
                    self.dispatch_queue_action(&id, action.into(), complete, cx);
                }
            }
            Frame::QueueNotice { text, .. } => {
                self.status = Some(text);
                cx.notify();
            }
            Frame::Retry { id, .. } => {
                if let Ok(id) = id.parse() {
                    self.retry_attachment(scope, id, cx);
                }
            }
            Frame::DropResult { token, indices, .. } => {
                if let Some(paths) = self.react_composer.drops.remove(&token) {
                    let mut paths: Vec<_> = paths.into_iter().map(Some).collect();
                    let accepted: Vec<_> = indices
                        .into_iter()
                        .filter_map(|index| paths.get_mut(index)?.take())
                        .collect();
                    self.drop_attachments(&accepted, cx);
                }
            }
            Frame::Focus { id, .. } => {
                self.react_composer.requested_focus = Some(id);
                cx.notify();
            }
            Frame::Scroll {
                id,
                horizontal: Some(request),
                ..
            } => {
                if let Some(scroll) = self.react_composer.horizontal.get(&id) {
                    scroll.request(request);
                    cx.notify();
                }
            }
            Frame::Scroll { .. } => {}
            Frame::Error { text, .. } => self.react_composer_failed(text, cx),
        }
    }

    pub(super) fn hosted_file_drag(&mut self, cx: &mut Context<Self>) {
        let client = &mut self.react_composer;
        if client.dragging || client.selection.is_none() || client.worker.is_none() {
            return;
        }
        client.dragging = true;
        let serial = client.serial;
        client.send(json!({"kind":"fileDrag", "serial":serial, "phase":"dragenter"}));
        let clock = cx.background_executor().clone();
        // GPUI translates Windows/OLE drag entry and submit to mouse events.
        // A file drag can leave the HWND without producing a mouse-up event.
        cx.spawn(async move |view, cx| {
            loop {
                clock.timer(Duration::from_millis(50)).await;
                let keep = view.update(cx, |this, cx| {
                    let client = &mut this.react_composer;
                    if !client.dragging || client.serial != serial {
                        return false;
                    }
                    if cx.has_active_drag() {
                        return true;
                    }
                    client.dragging = false;
                    client.send(json!({"kind":"fileDrag", "serial":serial, "phase":"dragleave"}));
                    false
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn hosted_file_drop(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let client = &mut self.react_composer;
        client.dragging = false;
        client.drop_token += 1;
        let token = client.drop_token;
        let files: Vec<_> = paths.iter().enumerate().map(|(native_index, path)| {
            json!({"nativeIndex":native_index, "name":path.file_name().map(|name| name.to_string_lossy())})
        }).collect();
        if client.selection.is_some()
            && client.is_tree_current()
            && client.send(json!({"kind":"fileDrag",
            "serial":client.serial, "phase":"drop", "token":token, "files":files}))
        {
            client.drops.insert(token, paths.to_vec());
        } else {
            self.drop_attachments(paths, cx);
        }
    }

    pub(super) fn react_composer_seat(&self, name: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let client = &self.react_composer;
        if name == "attachments"
            && let Some(error) = &client.error
        {
            return Some(
                div()
                    .text_sm()
                    .child(format!("原版输入区组件加载失败 · {error}"))
                    .into_any_element(),
            );
        }
        if name != "input-bar" && !client.is_tree_current() {
            return None;
        }
        let node = client
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(name))?;
        node.children
            .iter()
            .any(|child| !child.portal)
            .then(|| self.render_react_composer(node, false, cx))
    }

    pub(super) fn react_composer_portals(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut portals = Vec::new();
        if !self.react_composer.is_tree_current() {
            return portals;
        }
        if let Some(tree) = &self.react_composer.tree {
            tree.visit(&mut |node| {
                if node.portal {
                    let content = self.render_react_composer(node, true, cx);
                    if let Some(name) = &node.style.position_anchor {
                        let client = &self.react_composer;
                        let serial = client.serial;
                        if let Some(anchor) = client.anchors.get(name)
                            && let Some(portal) = anchored_portal(
                                &cx.entity(),
                                anchor.clone(),
                                content,
                                move |this| {
                                    let client = &this.react_composer;
                                    if client.serial == serial {
                                        client.send(json!({"kind":"outside", "serial":serial}));
                                    }
                                },
                            )
                        {
                            portals.push(portal);
                        }
                    } else {
                        portals.push(deferred(content).with_priority(4).into_any_element());
                    }
                }
            });
        }
        portals
    }

    fn render_react_composer(&self, node: &Node, portal: bool, cx: &Context<Self>) -> AnyElement {
        self.render_react_composer_with_draft(node, portal, None, cx)
    }

    pub(super) fn react_draft_reference(
        &self,
        id: usize,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.react_composer.is_tree_current() {
            return None;
        }
        let seat = format!("draft-reference-{id}");
        let root = self.react_composer.tree.as_ref()?;
        let node = root.find(|node| node.seat.as_deref() == Some(seat.as_str()))?;
        Some(self.render_react_composer(node, false, cx))
    }

    pub(super) fn react_input_bar(
        &self,
        draft: AnyElement,
        cx: &Context<Self>,
    ) -> Result<AnyElement, AnyElement> {
        let bar = self
            .react_composer
            .tree
            .as_ref()
            .and_then(|root| root.find(|node| node.seat.as_deref() == Some("input-bar")))
            .filter(|bar| {
                bar.find(|node| node.native_slot.as_deref() == Some("draft"))
                    .is_some()
            });
        if let Some(bar) = bar {
            return Ok(self.render_react_composer_with_draft(bar, false, Some(draft), cx));
        }
        Err(draft)
    }

    fn render_react_composer_with_draft(
        &self,
        node: &Node,
        portal: bool,
        draft: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let client = &self.react_composer;
        let serial = client.tree_serial;
        let draft = RefCell::new(draft);
        Surface {
            namespace: "react-composer",
            show_portals: portal,
            inline_text: matches!(node.seat.as_deref(), Some("todos" | "queue")),
            omit_native_slot: None,
            markdown: None,
            present: &|node| Presentation {
                native: match node.native_slot.as_deref() {
                    Some("draft") => draft.borrow_mut().take(),
                    Some("model") => self
                        .input_control_seat(InputControlSeat::Model, cx)
                        .map(IntoElement::into_any_element),
                    Some("permission") => self
                        .input_control_seat(InputControlSeat::Permission, cx)
                        .map(IntoElement::into_any_element),
                    Some("statistics") => self.react_statistics(cx),
                    _ => None,
                },
                anchor: node
                    .style
                    .anchor_name
                    .as_ref()
                    .and_then(|name| client.anchors.get(name))
                    .cloned(),
                #[cfg(test)]
                bounds_probe: if node.native_slot.as_deref() == Some("statistics") {
                    Some(&client.statistics_bounds)
                } else if node.style.background_color.is_some()
                    && node
                        .find(|child| child.native_slot.as_deref() == Some("draft"))
                        .is_some()
                {
                    Some(&client.card_bounds)
                } else {
                    None
                },
                input: client.input(node.id).map(|input| &input.state),
                scroll: node.style.scroll.then_some(Scroll {
                    handle: None,
                    max_height: None,
                    shrink: true,
                }),
                horizontal: client
                    .horizontal
                    .get(&node.id)
                    .zip(client.worker.as_ref())
                    .map(|(scroll, worker)| (scroll, worker.clone(), serial)),
                image: node
                    .image
                    .as_ref()
                    .and_then(|image| {
                        if let Some(digest) = image.source.strip_prefix("dshr-queue-image:") {
                            if self.queue.contains_image(digest) {
                                return super::composer_attachments::thumbnail_path(
                                    self.data_home.as_ref().ok()?,
                                    digest,
                                );
                            }
                            return None;
                        }
                        self.hosted_attachment_image(&image.source)
                    })
                    .map(Into::into),
                ..Presentation::control(
                    client.focus.get(&node.id),
                    if portal {
                        FocusStyle::Ring
                    } else {
                        FocusStyle::Fill
                    },
                )
            },
            on_event: Rc::new(move |this, id, event, window, cx| {
                let client = &mut this.react_composer;
                if client.serial != serial {
                    return;
                }
                match event {
                    Event::SubmitText => client.event(id, "key", json!({"key":"Enter"})),
                    event => {
                        if let Some((name, fields)) =
                            event.control_message(&["Enter", " ", "Escape"])
                        {
                            if matches!(event, Event::Key(_)) {
                                if client
                                    .input(id)
                                    .is_some_and(|input| composing(&input.state, window, cx))
                                {
                                    return;
                                }
                                cx.stop_propagation();
                            } else if matches!(event, Event::Click) && client.dialog().is_none() {
                                client.restore_focus = window.focused(cx);
                            }
                            client.event(id, name, fields);
                        }
                    }
                }
            }),
        }
        .render(node, cx)
    }

    pub(super) fn react_composer_keyboard(
        &self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.react_composer.dialog() else {
            return false;
        };
        if let Some(key) = Key::from_event(event) {
            if key.key == "Escape" {
                self.react_composer.event(dialog.id, "key", key.fields());
            } else if key.key != "Tab" || dialog.style.position_anchor.is_some() {
                return false;
            }
            cx.stop_propagation();
            return true;
        }
        false
    }
}
