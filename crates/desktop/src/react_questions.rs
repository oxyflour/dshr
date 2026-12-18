use std::{collections::HashMap, rc::Rc, sync::mpsc};

use async_channel::Sender;
use dshr_agent_core::{PlanReviewDecision, QuestionAnswer, QuestionClaim, QuestionDecision};
use gpui::{
    Context, Div, FocusHandle, ScrollHandle, Subscription, Window, div, point, prelude::*, px,
};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use rok_ui::prelude::{ActiveTheme, Button, InputEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    compat_question_drafts::Progress as QuestionProgress, compatibility_turns::ActionResult,
};

use super::{
    Conversation, TurnScope,
    markdown_view::Markdown,
    react_host::{
        Event as HostedEvent, Focus, FocusStyle, Keyboard, Node, Presentation, ReactClient, Scroll,
        Surface, TextField,
    },
};

#[derive(Clone, PartialEq)]
enum Card {
    Plan(String),
    Question { id: String, continued: bool },
}

#[derive(Clone, PartialEq)]
struct Selection {
    scope: TurnScope,
    card: Card,
    dark: bool,
    preview: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
enum Frame {
    Frame {
        serial: u64,
        tree: Option<Box<Node>>,
    },
    Draft {
        serial: u64,
        progress: QuestionProgress,
    },
    Answer {
        serial: u64,
        receipt: Option<u64>,
        answers: Vec<QuestionAnswer>,
    },
    Cancel {
        serial: u64,
    },
    Dismiss {
        serial: u64,
    },
    Expire {
        serial: u64,
    },
    Focus {
        serial: u64,
        id: u32,
    },
    Scroll {
        serial: u64,
        id: u32,
    },
    Error {
        serial: Option<u64>,
        text: String,
    },
}

struct Control {
    handle: FocusHandle,
    _subscriptions: [Subscription; 2],
}

pub(super) struct ReactQuestions {
    worker: Option<Sender<Value>>,
    starting: bool,
    viewport_width: f32,
    serial: u64,
    selected: Option<Selection>,
    lease: Option<QuestionClaim>,
    tree: Option<Node>,
    error: Option<String>,
    input: TextField,
    requested_focus: Option<u32>,
    controls: HashMap<u32, Control>,
    activation: Option<Subscription>,
    scroll: HashMap<u32, ScrollHandle>,
    markdown: Markdown,
}

impl ReactQuestions {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let input = TextField::new(true, cx);
        cx.subscribe(&input.state, |this, _, event, _| {
            let client = &mut this.react_questions;
            if let InputEvent::Changed(value) = event
                && let Some(id) = client.input.edited(value)
            {
                client.event(
                    client.serial,
                    id,
                    "change",
                    json!({ "value": value.as_ref() }),
                );
            }
        })
        .detach();
        Self {
            worker: None,
            starting: false,
            viewport_width: 0.,
            serial: 0,
            selected: None,
            lease: None,
            tree: None,
            error: None,
            input,
            requested_focus: None,
            controls: HashMap::new(),
            activation: None,
            scroll: HashMap::new(),
            markdown: Markdown::default(),
        }
    }

    fn send(&self, message: Value) {
        if let Some(worker) = &self.worker {
            let _ = worker.try_send(message);
        }
    }

    fn event(&self, serial: u64, id: u32, event: &str, fields: Value) {
        if serial != self.serial || self.selected.is_none() {
            return;
        }
        let mut message = json!({ "kind": "event", "serial": serial, "id": id, "event": event });
        message.as_object_mut().unwrap().extend(
            fields
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.send(message);
    }

    fn clear_view(&mut self, cx: &mut Context<Conversation>) {
        self.lease = None;
        self.tree = None;
        self.input.bind(None, cx);
        self.requested_focus = None;
        self.controls.clear();
        self.scroll.clear();
        self.markdown = Markdown::default();
    }
}

fn plan_summary(markdown: &str) -> (String, String) {
    let mut title = String::new();
    let mut block = String::new();
    let mut inside = false;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Paragraph | Tag::Heading { .. }) => inside = true,
            Event::Text(text) | Event::Code(text) if inside => block.push_str(&text),
            Event::SoftBreak | Event::HardBreak if inside => block.push(' '),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_)) => {
                inside = false;
                let text = block.split_whitespace().collect::<Vec<_>>().join(" ");
                block.clear();
                if text.is_empty() {
                    continue;
                }
                if title.is_empty() {
                    title = text.clone();
                }
                if matches!(event, Event::End(TagEnd::Paragraph)) {
                    return (title, text);
                }
            }
            _ => {}
        }
    }
    (title, String::new())
}

impl Conversation {
    fn sync_question_client(&mut self, cx: &mut Context<Self>) {
        let selected = (self.ui_preferences.question_client && !self.closing)
            .then(|| {
                let scope = self.selected_scope()?;
                let card = if let Some(review) = &self.plan_review {
                    Card::Plan(review.request.call_id.clone())
                } else {
                    let panel = self
                        .questions
                        .iter()
                        .rfind(|panel| panel.visible && !panel.awaiting_checkpoint)?;
                    Card::Question {
                        id: panel.request.call_id.clone(),
                        continued: panel.reply.is_none(),
                    }
                };
                Some(Selection {
                    scope,
                    card,
                    dark: cx.theme().mode.is_dark(),
                    preview: self.ui_preferences.plan_client,
                })
            })
            .flatten();
        let client = &mut self.react_questions;
        if client.selected == selected {
            return;
        }
        client.serial += 1;
        client.clear_view(cx);
        client.error = None;
        client.selected = selected;
        if client.selected.is_none() || client.worker.is_some() {
            self.show_question_client();
        } else if !client.starting {
            client.starting = true;
            let start = cx
                .background_executor()
                .spawn(async { ReactClient::Questions.open::<Frame>() });
            cx.spawn(async move |view, cx| {
                let result = start.await;
                let channel = view.update(cx, |this, cx| {
                    let client = &mut this.react_questions;
                    client.starting = false;
                    let channel = match result {
                        Ok((worker, frames)) => {
                            client.worker = Some(worker);
                            this.show_question_client();
                            Some(frames)
                        }
                        Err(error) => {
                            client.error = Some(error.to_string());
                            None
                        }
                    };
                    cx.notify();
                    channel
                });
                if let Ok(Some(frames)) = channel {
                    while let Ok(Ok(frame)) = frames.recv().await {
                        if view
                            .update(cx, |this, cx| this.apply_question_frame(frame, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    let _ = view.update(cx, |this, cx| {
                        let client = &mut this.react_questions;
                        client.clear_view(cx);
                        client.worker = None;
                        client
                            .error
                            .get_or_insert_with(|| "原版提问 Client 已退出".into());
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    fn show_question_client(&mut self) {
        let client = &mut self.react_questions;
        let Some(selected) = &client.selected else {
            client.send(json!({ "kind": "hide" }));
            return;
        };
        let fields = match &selected.card {
            Card::Plan(id) => {
                let Some(plan) = self
                    .plan_review
                    .as_ref()
                    .filter(|review| &review.request.call_id == id)
                else {
                    return;
                };
                let (title, description) = plan_summary(&plan.request.plan);
                json!({ "plan": true, "preview": selected.preview, "title": title, "description": description,
                    "markdown": plan.request.plan, "request": { "callId": id, "questions": [{
                        "id": "plan-review", "header": "计划审阅", "question": "批准此计划并退出计划模式？",
                        "detail": plan.request.plan,
                        "options": [{ "label": "Approve", "description": "退出计划模式并从下一步开始执行。" },
                            { "label": "Keep planning", "description": "留在计划模式。" }],
                        "intent": { "kind": "plan-review", "approve": "Approve", "callId": id },
                    }] } })
            }
            Card::Question { id, continued } => {
                let Some(panel) = self
                    .questions
                    .iter()
                    .find(|panel| &panel.request.call_id == id)
                else {
                    return;
                };
                let mut request = panel.request.clone();
                if request.remaining_ms.is_some() && !continued {
                    if let Some((lease, remaining)) =
                        panel.reply.as_ref().and_then(|reply| reply.claim())
                    {
                        client.lease = Some(lease);
                        request.remaining_ms = Some(remaining.saturating_add(1));
                    } else {
                        request.remaining_ms = Some(0);
                    }
                }
                json!({ "request": request, "continued": continued, "progress": panel.progress })
            }
        };
        let mut show = json!({ "kind": "show", "viewportWidth": client.viewport_width, "serial": client.serial, "session": selected.scope.1, "dark": selected.dark });
        show.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        client.send(show);
    }

    fn apply_question_frame(&mut self, frame: Frame, cx: &mut Context<Self>) {
        let serial = match &frame {
            Frame::Frame { serial, .. }
            | Frame::Draft { serial, .. }
            | Frame::Answer { serial, .. }
            | Frame::Cancel { serial }
            | Frame::Dismiss { serial }
            | Frame::Expire { serial }
            | Frame::Focus { serial, .. }
            | Frame::Scroll { serial, .. } => *serial,
            Frame::Error { serial, .. } => serial.unwrap_or(self.react_questions.serial),
        };
        let Some(selection) = self
            .react_questions
            .selected
            .as_ref()
            .filter(|selection| {
                serial == self.react_questions.serial && self.is_turn_scope(&selection.scope)
            })
            .cloned()
        else {
            return;
        };
        match frame {
            Frame::Frame { tree, .. } => {
                let tree = tree.map(|node| *node);
                let client = &mut self.react_questions;
                let input = tree
                    .as_ref()
                    .and_then(|tree| tree.find(|node| node.input.is_some()))
                    .and_then(|node| node.input.as_ref().map(|field| (node.id, field)));
                if let Some(id) = client.input.bind(input, cx) {
                    client.requested_focus = Some(id);
                }
                client.tree = tree;
                cx.notify();
            }
            Frame::Draft { progress, .. } => {
                if let Card::Question { id, .. } = selection.card
                    && let Some(panel) = self
                        .questions
                        .iter_mut()
                        .find(|panel| panel.request.call_id == id)
                {
                    panel.set_progress(progress);
                }
            }
            Frame::Answer {
                receipt, answers, ..
            } => match selection.card {
                Card::Plan(id) => {
                    if let [answer] = answers.as_slice()
                        && answer.id == "plan-review"
                        && answer.selected == ["Approve"]
                        && answer.custom.is_none()
                    {
                        self.decide_plan(&id, PlanReviewDecision::Approve);
                    }
                    cx.notify();
                }
                Card::Question {
                    id,
                    continued: false,
                } => {
                    self.decide_question(&id, QuestionDecision::Submit { answers });
                    cx.notify();
                }
                Card::Question {
                    id,
                    continued: true,
                } => {
                    let Some(receipt) = receipt else { return };
                    let (reply, result) = mpsc::channel();
                    let task = cx
                        .background_executor()
                        .spawn(async move { matches!(result.recv(), Ok(ActionResult::Accepted)) });
                    self.answer_continued_question(id, answers, Some(reply), cx);
                    cx.spawn(async move |view, cx| {
                        let accepted = task.await;
                        let _ = view.update(cx, |this, _| {
                            if this.react_questions.serial == serial {
                                this.react_questions.send(json!({ "kind": "receipt", "serial": serial,
                                    "receipt": receipt, "accepted": accepted, "text": "当前会话未接收这份答复。" }));
                            }
                        });
                    }).detach();
                }
            },
            Frame::Cancel { .. } => {
                match selection.card {
                    Card::Plan(id) => {
                        self.decide_plan(&id, PlanReviewDecision::Dismiss);
                    }
                    Card::Question {
                        id,
                        continued: false,
                    } => {
                        self.decide_question(&id, QuestionDecision::Dismiss);
                    }
                    _ => {}
                }
                cx.notify();
            }
            Frame::Dismiss { .. } => {
                if let Card::Question { id, .. } = selection.card
                    && let Some(index) = self
                        .questions
                        .iter()
                        .position(|panel| panel.request.call_id == id && panel.request.keyed)
                {
                    self.questions[index].visible = false;
                    if self.questions[index].reply.is_none() {
                        self.save_question_draft(&self.questions[index]);
                    }
                    cx.notify();
                }
            }
            Frame::Expire { .. } => {
                if let Card::Question {
                    id,
                    continued: false,
                } = selection.card
                {
                    self.decide_question(&id, QuestionDecision::Expire);
                    self.react_questions.lease = None;
                }
            }
            Frame::Focus { id, .. } => {
                self.react_questions.requested_focus = Some(id);
                cx.notify();
            }
            Frame::Scroll { id, .. } => {
                if let Some(scroll) = self.react_questions.scroll.get(&id) {
                    scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }
            Frame::Error { text, .. } => {
                self.react_questions.clear_view(cx);
                self.react_questions.error = Some(text);
                cx.notify();
            }
        }
    }

    pub(super) fn react_question_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let width = f32::from(window.viewport_size().width);
        let client = &mut self.react_questions;
        if client.viewport_width != width {
            client.viewport_width = width;
            if client.selected.is_some() {
                client.send(
                    json!({ "kind": "viewport", "serial": client.serial, "viewportWidth": width }),
                );
            }
        }
        self.sync_question_client(cx);
        let client = &mut self.react_questions;
        if client.selected.is_none() {
            if !self.ui_preferences.question_client {
                return None;
            }
            let hidden = self
                .questions
                .iter()
                .rfind(|panel| !panel.visible && !panel.awaiting_checkpoint)?;
            let id = hidden.request.call_id.clone();
            return Some(
                div().child(
                    Button::new("reopen-question")
                        .label("继续答复")
                        .small()
                        .outline()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(panel) = this
                                .questions
                                .iter_mut()
                                .find(|panel| panel.request.call_id == id)
                            {
                                panel.visible = true;
                                cx.notify();
                            }
                        })),
                ),
            );
        }
        let Some(tree) = &client.tree else {
            let status = client.error.as_ref().map_or_else(
                || "正在加载原版卡片…".into(),
                |error| format!("无法加载原版卡片：{error}"),
            );
            return Some(div().text_sm().child(status));
        };
        client.activation.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, _| {
                let client = &this.react_questions;
                if client.selected.is_some() {
                    client.send(json!({ "kind": "window", "serial": client.serial,
                        "active": window.is_window_active() }));
                }
            })
        });
        let serial = client.serial;
        let mut current_controls = Vec::new();
        let mut current_scroll = Vec::new();
        tree.visit(&mut |node| {
            if !node.disabled && (node.input.is_some() || node.handles("click")) {
                current_controls.push(node.id);
                client.controls.entry(node.id).or_insert_with(|| {
                    let id = node.id;
                    let handle = if node.input.is_some() {
                        client.input.state.read(cx).focus_handle_ref().clone()
                    } else {
                        cx.focus_handle()
                    };
                    let focus = cx.on_focus(&handle, window, move |this, _, _| {
                        this.react_questions.event(serial, id, "focus", Value::Null);
                    });
                    let blur = cx.on_blur(&handle, window, move |this, _, _| {
                        this.react_questions.event(serial, id, "blur", Value::Null);
                    });
                    Control {
                        handle,
                        _subscriptions: [focus, blur],
                    }
                });
            }
            if node.style.scroll && node.input.is_none() {
                current_scroll.push(node.id);
                client.scroll.entry(node.id).or_default();
            }
        });
        client
            .controls
            .retain(|id, _| current_controls.contains(id));
        client.scroll.retain(|id, _| current_scroll.contains(id));
        if let Some(control) = client
            .requested_focus
            .take()
            .and_then(|id| client.controls.get(&id))
        {
            let focus = control.handle.clone();
            window.defer(cx, move |window, _| window.focus(&focus));
        }
        let client = &self.react_questions;
        let tree = client.tree.as_ref()?;
        Some(
            div().w_full().child(
                Surface {
                    namespace: "react-question-card",
                    show_portals: true,
                    inline_text: true,
                    omit_native_slot: None,
                    markdown: Some(&client.markdown),
                    present: &|node| {
                        let control = client
                            .controls
                            .get(&node.id)
                            .filter(|_| node.input.is_none());
                        Presentation {
                            focus: control.map(|control| Focus {
                                handle: &control.handle,
                                index: None,
                                style: FocusStyle::Fill,
                            }),
                            keyboard: if control.is_some() {
                                Keyboard::Capture
                            } else {
                                Keyboard::None
                            },
                            scroll: client.scroll.get(&node.id).map(|handle| Scroll {
                                handle: Some(handle),
                                max_height: None,
                                shrink: false,
                            }),
                            input: node.input.as_ref().map(|_| &client.input.state),
                            ..Presentation::default()
                        }
                    },
                    on_event: Rc::new(move |this, id, event, _, cx| {
                        let client = &this.react_questions;
                        match event {
                            HostedEvent::Click => client.event(serial, id, "click", Value::Null),
                            HostedEvent::Key(key)
                                if !key.modifiers.control
                                    && !key.modifiers.platform
                                    && !key.modifiers.alt
                                    && !key.modifiers.shift
                                    && !key.repeat
                                    && matches!(key.key, "Enter" | " ") =>
                            {
                                client.event(serial, id, "key", json!({ "key": key.key }));
                                cx.stop_propagation();
                            }
                            HostedEvent::SubmitText if client.input.id == Some(id) => {
                                client.event(serial, id, "key", json!({ "key": "Enter" }));
                            }
                            _ => {}
                        }
                    }),
                }
                .render(tree, cx),
            ),
        )
    }
}
