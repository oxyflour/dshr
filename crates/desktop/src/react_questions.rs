use std::{rc::Rc, sync::mpsc};

use dshr_agent_core::{PlanReviewDecision, QuestionAnswer, QuestionClaim, QuestionDecision};
use gpui::{Context, Div, Subscription, Window, div, prelude::*};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use rok_ui::prelude::{ActiveTheme, Button, InputEvent};
use serde_json::{Value, json};

use crate::{
    compat_question_drafts::Progress as QuestionProgress, compatibility_turns::ActionResult,
};

use super::{
    Conversation, TurnScope,
    markdown_view::Markdown,
    react_host::{
        Event as HostedEvent, Focus, FocusStyle, Keyboard, Presentation, ReactClient, Scroll,
        Surface, TextField,
    },
    react_protocol::{HostedClient, HostedSurfaceState, ProtocolEnvelope, ProtocolFrame},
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

pub(super) struct ReactQuestions {
    client: HostedClient,
    surface: HostedSurfaceState,
    viewport_width: f32,
    selected: Option<Selection>,
    lease: Option<QuestionClaim>,
    input: TextField,
    activation: Option<Subscription>,
    markdown: Markdown,
}

impl ReactQuestions {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let input = TextField::new(true, cx);
        cx.subscribe(&input.state, |this, _, event, _| {
            let client = &mut this.react_questions;
            if let InputEvent::Changed(value) = event
                && let Some(id) = client.input.edited(value)
                && client.selected.is_some()
            {
                client.client.event(
                    client.client.serial,
                    id,
                    "change",
                    json!({ "value": value.as_ref() }),
                );
            }
        })
        .detach();
        Self {
            client: HostedClient::default(),
            surface: HostedSurfaceState::default(),
            viewport_width: 0.,
            selected: None,
            lease: None,
            input,
            activation: None,
            markdown: Markdown::default(),
        }
    }

    fn clear_view(&mut self, cx: &mut Context<Conversation>) {
        self.lease = None;
        self.surface.clear();
        self.input.bind(None, cx);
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
        if self.react_questions.selected == selected {
            return;
        }
        self.react_questions.client.bump_serial();
        self.react_questions.clear_view(cx);
        self.react_questions.selected = selected;
        if self.react_questions.selected.is_none() || self.react_questions.client.worker.is_some() {
            self.show_question_client();
        } else {
            HostedClient::ensure_started(
                self,
                ReactClient::Questions,
                "原版提问 Client 已退出",
                |this| &mut this.react_questions.client,
                cx,
                |this, _| this.show_question_client(),
                |this, envelope, cx| {
                    this.apply_question_frame(envelope, cx);
                    true
                },
                |this, cx| this.react_questions.clear_view(cx),
            );
        }
    }

    fn show_question_client(&mut self) {
        let client = &mut self.react_questions;
        let Some(selected) = &client.selected else {
            client.client.hide();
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
        let mut show = json!({ "kind": "show", "viewportWidth": client.viewport_width, "session": selected.scope.1, "dark": selected.dark });
        show.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        client.client.send_scoped(show);
    }

    fn apply_question_frame(&mut self, envelope: ProtocolEnvelope, cx: &mut Context<Self>) {
        let serial = self.react_questions.client.serial;
        let Some(selection) = self
            .react_questions
            .selected
            .as_ref()
            .filter(|selection| envelope.matches(serial) && self.is_turn_scope(&selection.scope))
            .cloned()
        else {
            return;
        };
        let Some(frame) = self
            .react_questions
            .surface
            .apply_standard_primitive(envelope.frame, cx)
        else {
            return;
        };
        match frame {
            ProtocolFrame::Frame { tree, .. } => {
                let client = &mut self.react_questions;
                client
                    .surface
                    .set_tree_with_input(tree.map(|node| *node), &mut client.input, cx);
                cx.notify();
            }
            ProtocolFrame::Invoke(invoke) if invoke.service == "questions" => {
                match invoke.method.as_str() {
                    "draft" => {
                        let Ok(progress) = serde_json::from_value::<QuestionProgress>(
                            invoke.params["progress"].clone(),
                        ) else {
                            return;
                        };
                        if let Card::Question { id, .. } = selection.card
                            && let Some(panel) = self
                                .questions
                                .iter_mut()
                                .find(|panel| panel.request.call_id == id)
                        {
                            panel.set_progress(progress);
                        }
                    }
                    "answer" => {
                        let Ok(answers) = serde_json::from_value::<Vec<QuestionAnswer>>(
                            invoke.params["answers"].clone(),
                        ) else {
                            return;
                        };
                        match selection.card {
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
                                let Some(request) = invoke.request else { return };
                                let (reply, result) = mpsc::channel();
                                let task = cx.background_executor().spawn(async move {
                                    matches!(result.recv(), Ok(ActionResult::Accepted))
                                });
                                self.answer_continued_question(id, answers, Some(reply), cx);
                                cx.spawn(async move |view, cx| {
                                    let accepted = task.await;
                                    let _ = view.update(cx, |this, _| {
                                        this.react_questions.client.reply(
                                            serial,
                                            request,
                                            json!({
                                                "accepted": accepted,
                                                "text": "当前会话未接收这份答复。",
                                            }),
                                        );
                                    });
                                })
                                .detach();
                            }
                        }
                    }
                    "cancel" => {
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
                    "dismiss" => {
                        if let Card::Question { id, .. } = selection.card
                            && let Some(index) = self.questions.iter().position(|panel| {
                                panel.request.call_id == id && panel.request.keyed
                            })
                        {
                            self.questions[index].visible = false;
                            if self.questions[index].reply.is_none() {
                                self.save_question_draft(&self.questions[index]);
                            }
                            cx.notify();
                        }
                    }
                    "expire" => {
                        if let Card::Question {
                            id,
                            continued: false,
                        } = selection.card
                        {
                            self.decide_question(&id, QuestionDecision::Expire);
                            self.react_questions.lease = None;
                        }
                    }
                    _ => {}
                }
            }
            ProtocolFrame::Error { text } => {
                self.react_questions.clear_view(cx);
                self.react_questions.client.error = Some(text);
                cx.notify();
            }
            _ => {}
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
                client
                    .client
                    .send_scoped(json!({ "kind": "viewport", "viewportWidth": width }));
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
        if client.surface.tree.is_none() {
            let status = client.client.error.as_ref().map_or_else(
                || "正在加载原版卡片…".into(),
                |error| format!("无法加载原版卡片：{error}"),
            );
            return Some(div().text_sm().child(status));
        }
        client.activation.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, _| {
                let client = &this.react_questions;
                if client.selected.is_some() {
                    client.client.send_scoped(
                        json!({ "kind": "window", "active": window.is_window_active() }),
                    );
                }
            })
        });
        let serial = client.client.serial;
        let input_focus = client.input.state.read(cx).focus_handle_ref().clone();
        client.surface.sync_controls(
            &input_focus,
            |node| !node.disabled && (node.input.is_some() || node.handles("click")),
            false,
            window,
            cx,
            move |this, id, event| {
                if this.react_questions.selected.is_some() {
                    this.react_questions.client.event(serial, id, event, Value::Null);
                }
            },
        );
        client.surface.flush_requested_focus(false, window, cx);
        let client = &self.react_questions;
        let tree = client.surface.tree.as_ref()?;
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
                            .surface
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
                            scroll: client.surface.scroll.get(&node.id).map(|handle| Scroll {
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
                        if client.selected.is_none() {
                            return;
                        }
                        match event {
                            HostedEvent::Click => {
                                client.client.event(serial, id, "click", Value::Null)
                            }
                            HostedEvent::Key(key)
                                if !key.modifiers.control
                                    && !key.modifiers.platform
                                    && !key.modifiers.alt
                                    && !key.modifiers.shift
                                    && !key.repeat
                                    && matches!(key.key, "Enter" | " ") =>
                            {
                                client.client.event(serial, id, "key", json!({ "key": key.key }));
                                cx.stop_propagation();
                            }
                            HostedEvent::SubmitText if client.input.id == Some(id) => {
                                client.client.event(serial, id, "key", json!({ "key": "Enter" }));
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
