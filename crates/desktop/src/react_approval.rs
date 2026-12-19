use std::rc::Rc;

use dshr_agent_core::ApprovalDecision;
use gpui::{App, Context, Div, KeyBinding, Window, div, prelude::*};
use rok_ui::prelude::ActiveTheme;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Conversation, TurnScope,
    react_host::{
        Event, Focus, FocusStyle, Key, Keyboard, Presentation, ReactClient, Scroll, Surface,
        composing,
    },
    react_protocol::{HostedClient, HostedSurfaceState, ProtocolEnvelope, ProtocolFrame},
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
    client: HostedClient,
    surface: HostedSurfaceState,
    selected: Option<Selection>,
    request: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Decision {
    AllowedOnce,
    Rejected,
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
        if self.react_approval.selected == selected {
            return;
        }
        let serial = self.react_approval.client.bump_serial();
        self.react_approval.surface.clear();
        if let (Some(selected), Some((prompt, _))) = (&selected, request) {
            self.react_approval.request = Some(json!({
                "kind": "show",
                "serial": serial,
                "session": selected.scope.1,
                "dark": selected.dark,
                "tool": prompt.tool,
                "callId": prompt.call_id,
                "reason": format!("{} · {}\n{}", prompt.mode, prompt.path.display(), prompt.justification),
                "detail": prompt.command,
            }));
        } else {
            self.react_approval.request = None;
            self.react_approval.client.hide();
        }
        self.react_approval.selected = selected;
        if let Some(request) = self.react_approval.request.clone() {
            if self.react_approval.client.worker.is_some() {
                self.react_approval.client.send(request);
            } else {
                HostedClient::ensure_started(
                    self,
                    ReactClient::Approval,
                    "原版审批 Client 已退出",
                    |this| &mut this.react_approval.client,
                    cx,
                    |this, _| {
                        if let Some(request) = this.react_approval.request.clone() {
                            this.react_approval.client.send(request);
                        }
                    },
                    |this, envelope, cx| {
                        this.apply_react_approval(envelope, cx);
                        true
                    },
                    |this, _| this.react_approval.surface.clear(),
                );
            }
        }
    }

    fn apply_react_approval(&mut self, envelope: ProtocolEnvelope, cx: &mut Context<Self>) {
        if !envelope.matches(self.react_approval.client.serial) {
            return;
        }
        match envelope.frame {
            ProtocolFrame::Frame { tree, .. } => {
                self.react_approval
                    .surface
                    .set_tree_with_focus_order(tree.map(|node| *node), cx);
                cx.notify();
            }
            ProtocolFrame::Invoke(invoke)
                if (invoke.service.as_str(), invoke.method.as_str())
                    == ("approval", "decision") =>
            {
                let Ok(decision) = serde_json::from_value::<Decision>(invoke.params["decision"].clone())
                else {
                    return;
                };
                if let Some(selection) = self.react_approval.selected.clone()
                    && self.is_turn_scope(&selection.scope)
                {
                    let decision = match decision {
                        Decision::AllowedOnce => ApprovalDecision::AllowOnce,
                        Decision::Rejected => ApprovalDecision::Reject,
                    };
                    self.decide_approval(&selection.approval_id, decision, cx);
                }
            }
            ProtocolFrame::Error { text } => {
                self.react_approval.client.error = Some(text);
                self.react_approval.surface.clear();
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
            .min_w_0()
            .flex()
            .flex_col()
            .tab_group()
            .key_context(APPROVAL_KEYS)
            .on_action(cx.listener(|this, _: &NextApprovalFocus, window, cx| {
                this.move_approval_focus(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousApprovalFocus, window, cx| {
                this.move_approval_focus(-1, window, cx);
            }));
        if let Some(tree) = &self.react_approval.surface.tree {
            let surface = &self.react_approval.surface;
            let serial = self.react_approval.client.serial;
            panel = panel.child(
                Surface {
                    namespace: "react-approval",
                    show_portals: true,
                    inline_text: true,
                    omit_native_slot: None,
                    markdown: None,
                    present: &|node| Presentation {
                        scroll: node.style.scroll.then_some(Scroll {
                            handle: None,
                            max_height: Some(244.),
                            shrink: false,
                        }),
                        focus: surface.focus.get(&node.id).map(|handle| Focus {
                            handle,
                            index: surface.focus_order.iter().position(|id| *id == node.id),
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
                        Event::Click => this.react_approval.client.event(
                            serial,
                            id,
                            "click",
                            Value::Null,
                        ),
                        Event::Key(key) => this.approval_key(serial, id, key, window, cx),
                        _ => {}
                    }),
                }
                .render(tree, cx),
            );
        } else {
            let status = self.react_approval.client.error.as_ref().map_or_else(
                || "正在加载原版审批…".into(),
                |error| format!("无法加载原版审批：{error}"),
            );
            panel = panel.child(div().text_sm().child(status));
        }
        Some(div().w_full().min_w_0().flex().flex_col().child(panel))
    }

    fn move_approval_focus(&self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let surface = &self.react_approval.surface;
        let focused = surface.focus_order.iter().position(|id| {
            surface
                .focus
                .get(id)
                .is_some_and(|handle| handle.is_focused(window))
        });
        let next = focused
            .and_then(|index| index.checked_add_signed(step))
            .and_then(|index| surface.focus_order.get(index))
            .and_then(|id| surface.focus.get(id));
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
        if self.react_approval.client.serial != serial || self.react_approval.selected.is_none() {
            return;
        }
        let Some((&focused, _)) = self
            .react_approval
            .surface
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
        self.react_approval.client.event(
            serial,
            element,
            "keyDown",
            json!({
                "focused": focused, "key": event.key, "control": modifiers.control, "platform": modifiers.platform,
                "shift": modifiers.shift, "alt": modifiers.alt, "repeat": event.repeat, "composing": composing,
            }),
        );
    }
}
