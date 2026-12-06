use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Write},
    process::Stdio,
    thread,
};

use async_channel::{Receiver, Sender};
use dshr_agent_core::ApprovalDecision;
use gpui::{
    AnyElement, App, Context, Div, EntityInputHandler, FocusHandle, FontWeight, KeyBinding,
    KeyDownEvent, MouseButton, Window, div, prelude::*, px, rgba,
};
use rok_ui::prelude::ActiveTheme;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::compatibility_host::{desktop_installation, desktop_node};

use super::{Conversation, TurnScope};

const WORKER: &str = include_str!("../compat/react-approval.bundle.cjs");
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
enum Frame {
    Frame { serial: u64, tree: Option<Node> },
    Decision { serial: u64, decision: Decision },
    Error { serial: Option<u64>, text: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Decision {
    AllowedOnce,
    Rejected,
}

#[derive(Deserialize)]
struct Node {
    id: u32,
    #[serde(default)]
    style: Style,
    text: Option<String>,
    role: Option<Role>,
    #[serde(default)]
    disabled: bool,
    children: Vec<Node>,
    events: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    Details,
    Button,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Style {
    flex_direction: Option<String>,
    align_items: Option<String>,
    justify_content: Option<String>,
    flex_wrap: Option<String>,
    #[serde(default)]
    full_width: bool,
    #[serde(default)]
    scroll: bool,
    #[serde(default)]
    monospace: bool,
    padding: Option<Vec<f32>>,
    gap: Option<f32>,
    radius: Option<f32>,
    height: Option<f32>,
    font_size: Option<f32>,
    line_height: Option<f32>,
    font_weight: Option<f32>,
    color: Option<u32>,
    background_color: Option<u32>,
    border_color: Option<u32>,
    hover_color: Option<u32>,
    focus_color: Option<u32>,
}

fn start() -> io::Result<(Sender<Value>, Receiver<io::Result<Frame>>)> {
    let executable = desktop_installation()?;
    let archive = executable
        .parent()
        .ok_or_else(|| io::Error::other("无效的 DSH 安装目录"))?
        .join("resources/app.asar");
    let directory = tempfile::Builder::new()
        .prefix("dshr-react-approval-")
        .tempdir()?;
    let script = directory.path().join("approval.cjs");
    fs::write(&script, WORKER)?;
    let mut child = desktop_node(executable)
        .arg(script)
        .arg(archive)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (commands, input) = async_channel::unbounded::<Value>();
    let (output, frames) = async_channel::bounded(32);
    thread::spawn(move || {
        while let Ok(value) = input.recv_blocking() {
            if serde_json::to_writer(&mut stdin, &value).is_err() || stdin.write_all(b"\n").is_err()
            {
                break;
            }
        }
    });
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let frame = line.and_then(|line| {
                if line.len() > 1024 * 1024 {
                    return Err(io::Error::other("审批 Client 响应过大"));
                }
                serde_json::from_str(&line).map_err(io::Error::other)
            });
            let malformed = frame.is_err();
            if output.send_blocking(frame).is_err() || malformed {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        drop(directory);
    });
    Ok((commands, frames))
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
        if node.role.is_some() && !node.disabled {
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
                let work = cx.background_executor().spawn(async { start() });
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
            panel = panel.child(self.approval_element(tree, self.react_approval.serial, cx));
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

    fn approval_element(&self, node: &Node, serial: u64, cx: &Context<Self>) -> AnyElement {
        let id = node.id;
        let style = &node.style;
        let mut element = div()
            .id(("react-approval", id))
            .min_w_0()
            .whitespace_normal();
        if let Some(direction) = &style.flex_direction {
            element = if direction == "row" {
                element.flex().flex_row()
            } else {
                element.flex().flex_col()
            };
        }
        if style.align_items.as_deref() == Some("center") {
            element = element.items_center();
        }
        match style.justify_content.as_deref() {
            Some("flex-end") => element = element.justify_end(),
            Some("center") => element = element.justify_center(),
            _ => {}
        }
        if style.flex_wrap.as_deref() == Some("wrap") {
            element = element.flex_wrap();
        }
        if style.full_width {
            element = element.w_full();
        }
        if style.scroll {
            element = element.max_h(px(244.)).overflow_y_scroll();
        }
        if style.monospace {
            element = element.font_family("Consolas");
        }
        if let Some(padding) = &style.padding {
            match padding.as_slice() {
                [all] => element = element.p(px(*all)),
                [vertical, horizontal] => element = element.py(px(*vertical)).px(px(*horizontal)),
                [top, horizontal, bottom] => {
                    element = element.pt(px(*top)).px(px(*horizontal)).pb(px(*bottom))
                }
                [top, right, bottom, left] => {
                    element = element
                        .pt(px(*top))
                        .pr(px(*right))
                        .pb(px(*bottom))
                        .pl(px(*left))
                }
                _ => {}
            }
        }
        if let Some(gap) = style.gap {
            element = element.gap(px(gap));
        }
        if let Some(radius) = style.radius {
            element = element.rounded(px(radius));
        }
        if let Some(height) = style.height {
            element = element.h(px(height));
        }
        if let Some(size) = style.font_size {
            element = element.text_size(px(size));
        }
        if let Some(line_height) = style.line_height {
            element = element.line_height(px(line_height));
        }
        if style.font_weight.is_some_and(|weight| weight >= 500.) {
            element = element.font_weight(FontWeight::MEDIUM);
        }
        if let Some(color) = style.color {
            element = element.text_color(rgba(color));
        }
        if let Some(background) = style.background_color {
            element = element.bg(rgba(background));
        }
        if let Some(border) = style.border_color {
            element = element.border_1().border_color(rgba(border));
        }
        if node.disabled {
            element = element.opacity(0.4);
        } else if let Some(hover) = style.hover_color {
            element = element.hover(move |style| style.bg(rgba(hover)));
        }
        if let Some(focus) = self
            .react_approval
            .focus
            .get(&id)
            .filter(|_| !node.disabled)
        {
            let handle = focus.clone();
            let index = self
                .react_approval
                .focus_order
                .iter()
                .position(|key| *key == id)
                .expect("enabled approval control has a focus index");
            let ring = style
                .focus_color
                .map(|color| rgba(color).into())
                .unwrap_or(cx.theme().colors.ring);
            element = element
                .track_focus(focus)
                .tab_index(index as isize)
                .focus(|style| style.border_2().border_color(ring))
                .on_mouse_down(MouseButton::Left, move |_, window, _| window.focus(&handle));
        }
        if node.events.iter().any(|event| event == "click") && !node.disabled {
            element = element.cursor_pointer().on_click(
                cx.listener(move |this, _, _, _| this.react_approval.event(serial, id, "click")),
            );
        }
        if node.events.iter().any(|event| event == "keyDown") {
            element =
                element.on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    this.approval_key(serial, id, event, window, cx);
                }));
        }
        element
            .children(node.text.iter().cloned())
            .children(
                node.children
                    .iter()
                    .map(|node| self.approval_element(node, serial, cx)),
            )
            .into_any_element()
    }

    fn approval_key(
        &mut self,
        serial: u64,
        element: u32,
        event: &KeyDownEvent,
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
        let modifiers = event.keystroke.modifiers;
        let key = match event.keystroke.key.as_str() {
            "enter" => "Enter",
            "escape" => "Escape",
            "space" | " " => " ",
            _ => return,
        };
        let composing = self.composer.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        });
        // Keep this physical key inside the approval UI. The caller's
        // original React handler still decides whether it can answer.
        cx.stop_propagation();
        self.react_approval.send(json!({
            "kind": "event", "serial": serial, "element": element, "event": "keyDown",
            "focused": focused, "key": key, "control": modifiers.control, "platform": modifiers.platform,
            "shift": modifiers.shift, "alt": modifiers.alt, "repeat": event.is_held, "composing": composing,
        }));
    }
}
