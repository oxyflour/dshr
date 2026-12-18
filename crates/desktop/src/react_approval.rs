use std::{collections::HashMap, rc::Rc};

use async_channel::Sender;
use dshr_agent_core::ApprovalDecision;
use gpui::{App, Context, Div, FocusHandle, KeyBinding, Window, div, prelude::*};
use rok_ui::prelude::ActiveTheme;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Conversation, TurnScope,
    react_host::{
        Event, Focus, FocusStyle, Key, Keyboard, Node, Presentation, ReactClient, Scroll, Surface,
        composing,
    },
};

const APPROVAL_KEYS: &str = "DshrReactApproval";

gpui::actions!(
    dshr_react_approval,
    [NextApprovalFocus, PreviousApprovalFocus]
);

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([
        KeyBinding::new("tab", NextApprovalFocus, Some(APPROVAL_KEYS)),
        KeyBinding::new("shift-tab", PreviousApprovalFocus, Some(APPROVAL_KEYS)),
    ]);
}

#[derive(Clone, PartialEq)]
struct Selection {
    scope: TurnScope,
    approval_id: String,
    dark: bool,
}

#[derive(Default)]
pub(super) struct ReactApproval {
    worker: Option<Sender<Value>>,
    starting: bool,
    serial: u64,
    selected: Option<Selection>,
    request: Option<Value>,
    error: Option<String>,
    tree: Option<Node>,
    focus: HashMap<u32, FocusHandle>,
    focus_order: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
enum Frame {
    Frame {
        serial: u64,
        tree: Option<Box<Node>>,
    },
    Decision {
        serial: u64,
        decision: Decision,
    },
    Error {
        serial: Option<u64>,
        text: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Decision {
    AllowedOnce,
    Rejected,
}

impl ReactApproval {
    fn send(&self, message: Value) {
        if let Some(worker) = &self.worker {
            let _ = worker.try_send(message);
        }
    }

    fn event(&self, serial: u64, element: u32, event: &str) {
        if self.serial == serial && self.selected.is_some() {
            self.send(
                json!({ "kind": "event", "serial": serial, "element": element, "event": event }),
            );
        }
    }

    fn add_focus(&mut self, node: &Node, cx: &App) {
        if node.focusable() {
            self.focus
                .entry(node.id)
                .or_insert_with(|| cx.focus_handle());
            self.focus_order.push(node.id);
        }
        for child in &node.children {
            self.add_focus(child, cx);
        }
    }
}

impl Conversation {
    fn sync_approval_client(&mut self, cx: &mut Context<Self>) {
        let request = self
            .approval
            .as_ref()
            .zip(self.selected_scope())
            .filter(|_| {
                self.ui_preferences.approval_client
                    && self
                        .cancellation
                        .as_ref()
                        .is_some_and(|turn| !turn.is_cancelled())
            });
        let selected = request.as_ref().map(|(prompt, scope)| Selection {
            scope: scope.clone(),
            approval_id: prompt.id.clone(),
            dark: cx.theme().mode.is_dark(),
        });
        let client = &mut self.react_approval;
        if client.selected == selected {
            return;
        }
        client.serial += 1;
        client.tree = None;
        client.focus.clear();
        client.focus_order.clear();
        client.error = None;
        if let (Some(selected), Some((prompt, _))) = (&selected, request) {
            client.request = Some(json!({
                "kind": "show",
                "serial": client.serial,
                "session": selected.scope.1,
                "dark": selected.dark,
                "tool": prompt.tool,
                "callId": prompt.call_id,
                "reason": format!("{} · {}\n{}", prompt.mode, prompt.path.display(), prompt.justification),
                "detail": prompt.command,
            }));
        } else {
            client.request = None;
            client.send(json!({ "kind": "hide" }));
        }
        client.selected = selected;
        if let Some(request) = client.request.clone() {
            if client.worker.is_some() {
                client.send(request);
            } else if !client.starting {
                client.starting = true;
                let work = cx
                    .background_executor()
                    .spawn(async { ReactClient::Approval.open() });
                cx.spawn(async move |view, cx| {
                    let result = work.await;
                    let channel = view.update(cx, |this, cx| {
                        this.react_approval.starting = false;
                        let channel = match result {
                            Ok((worker, frames)) => {
                                this.react_approval.worker = Some(worker);
                                if let Some(request) = this.react_approval.request.clone() {
                                    this.react_approval.send(request);
                                }
                                Some(frames)
                            }
                            Err(error) => {
                                this.react_approval.error = Some(error.to_string());
                                None
                            }
                        };
                        cx.notify();
                        channel
                    });
                    if let Ok(Some(messages)) = channel {
                        while let Ok(message) = messages.recv().await {
                            let update = view.update(cx, |this, cx| match message {
                                Ok(frame) => {
                                    this.apply_react_approval(frame, cx);
                                    true
                                }
                                Err(error) => {
                                    this.react_approval.error = Some(error.to_string());
                                    false
                                }
                            });
                            if !update.unwrap_or(false) {
                                break;
                            }
                        }
                        let _ = view.update(cx, |this, cx| {
                            let client = &mut this.react_approval;
                            client.worker = None;
                            client.tree = None;
                            client
                                .error
                                .get_or_insert_with(|| "原版审批 Client 已退出".into());
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    fn apply_react_approval(&mut self, frame: Frame, cx: &mut Context<Self>) {
        let client = &mut self.react_approval;
        match frame {
            Frame::Frame { serial, tree } if client.serial == serial => {
                let tree = tree.map(|node| *node);
                client.focus_order.clear();
                if let Some(node) = &tree {
                    client.add_focus(node, cx);
                }
                client.tree = tree;
                cx.notify();
            }
            Frame::Decision { serial, decision } if client.serial == serial => {
                if let Some(selection) = client.selected.clone()
                    && self.is_turn_scope(&selection.scope)
                {
                    let decision = match decision {
                        Decision::AllowedOnce => ApprovalDecision::AllowOnce,
                        Decision::Rejected => ApprovalDecision::Reject,
                    };
                    self.decide_approval(&selection.approval_id, decision, cx);
                }
            }
            Frame::Error { serial, text }
                if serial.is_none_or(|serial| client.serial == serial) =>
            {
                client.error = Some(text);
                client.tree = None;
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn react_approval_panel(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        self.sync_approval_client(cx);
        self.react_approval.selected.as_ref()?;
        let mut panel = div()
            .id("react-approval-slot")
            .w_full()
            .tab_group()
            .key_context(APPROVAL_KEYS)
            .on_action(cx.listener(|this, _: &NextApprovalFocus, window, cx| {
                this.move_approval_focus(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousApprovalFocus, window, cx| {
                this.move_approval_focus(-1, window, cx);
            }));
        if let Some(tree) = &self.react_approval.tree {
            let client = &self.react_approval;
            let serial = client.serial;
            panel = panel.child(
                Surface {
                    namespace: "react-approval",
                    show_portals: true,
                    inline_text: false,
                    omit_native_slot: None,
                    markdown: None,
                    present: &|node| Presentation {
                        scroll: node.style.scroll.then_some(Scroll {
                            handle: None,
                            max_height: Some(244.),
                            shrink: false,
                        }),
                        focus: client.focus.get(&node.id).map(|handle| Focus {
                            handle,
                            index: client.focus_order.iter().position(|id| *id == node.id),
                            style: FocusStyle::Ring,
                        }),
                        keyboard: if node.handles("keyDown") {
                            Keyboard::Bubble
                        } else {
                            Keyboard::None
                        },
                        ..Presentation::default()
                    },
                    on_event: Rc::new(move |this, id, event, window, cx| match event {
                        Event::Click => this.react_approval.event(serial, id, "click"),
                        Event::Key(key) => this.approval_key(serial, id, key, window, cx),
                        _ => {}
                    }),
                }
                .render(tree, cx),
            );
        } else {
            let status = self.react_approval.error.as_ref().map_or_else(
                || "正在加载原版审批…".into(),
                |error| format!("无法加载原版审批：{error}"),
            );
            panel = panel.child(div().text_sm().child(status));
        }
        Some(div().child(panel))
    }

    fn move_approval_focus(&self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let client = &self.react_approval;
        let focused = client.focus_order.iter().position(|id| {
            client
                .focus
                .get(id)
                .is_some_and(|handle| handle.is_focused(window))
        });
        let next = focused
            .and_then(|index| index.checked_add_signed(step))
            .and_then(|index| client.focus_order.get(index))
            .and_then(|id| client.focus.get(id));
        if let Some(next) = next {
            window.focus(next);
        } else if step > 0 {
            window.focus(self.composer.read(cx).focus_handle_ref());
        } else {
            window.focus_prev();
        }
        cx.stop_propagation();
    }

    fn approval_key(
        &mut self,
        serial: u64,
        element: u32,
        event: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = &self.react_approval;
        if client.serial != serial || client.selected.is_none() {
            return;
        }
        let Some((&focused, _)) = client
            .focus
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
        else {
            return;
        };
        if !matches!(event.key, "Enter" | "Escape" | " ") {
            return;
        }
        let modifiers = event.modifiers;
        let composing = composing(&self.composer, window, cx);
        // Keep this physical key inside the approval UI. The caller's
        // original React handler still decides whether it can answer.
        cx.stop_propagation();
        self.react_approval.send(json!({
            "kind": "event", "serial": serial, "element": element, "event": "keyDown",
            "focused": focused, "key": event.key, "control": modifiers.control, "platform": modifiers.platform,
            "shift": modifiers.shift, "alt": modifiers.alt, "repeat": event.repeat, "composing": composing,
        }));
    }
}
