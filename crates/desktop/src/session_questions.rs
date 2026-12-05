use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use dshr_agent_core::{
    InteractiveInput, QuestionAnswer, QuestionClaim, QuestionDecision, QuestionRequest,
    QuestionResponder,
};
use gpui::{Context, Div, Entity, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, InputState, Textarea};
use sha2::{Digest, Sha256};

use super::Conversation;
use crate::compatibility_turns::{ActionReply, ActionResult};

pub(super) struct QuestionPanel {
    pub(super) request: QuestionRequest,
    pub(super) reply: Option<QuestionResponder>,
    answers: Vec<AnswerDraft>,
    deadline: Option<Instant>,
    visible: bool,
    held: Option<QuestionClaim>,
    awaiting_checkpoint: bool,
}

struct AnswerDraft {
    choices: Vec<String>,
    custom: Entity<InputState>,
}

fn draft_path(home: &Path, session: &str, request: &QuestionRequest) -> io::Result<PathBuf> {
    let key = serde_json::to_vec(&(session, &request.call_id, &request.questions))?;
    Ok(home
        .join("question-drafts")
        .join(format!("{:x}.json", Sha256::digest(key))))
}

fn read_draft(path: &Path, request: &QuestionRequest) -> io::Result<Vec<QuestionAnswer>> {
    let decision = QuestionDecision::Submit {
        answers: serde_json::from_slice(&fs::read(path)?)?,
    };
    request.validate(&decision)?;
    let QuestionDecision::Submit { answers } = decision else {
        unreachable!()
    };
    Ok(answers)
}

fn save_draft(path: &Path, answers: &[QuestionAnswer]) -> io::Result<()> {
    if answers.iter().all(|answer| {
        answer.selected.is_empty() && answer.custom.as_ref().is_none_or(String::is_empty)
    }) {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            error => error,
        };
    }
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("missing question draft directory"))?;
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut staged, answers)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

impl QuestionPanel {
    pub(super) fn clock_is_active(&self, id: &str) -> bool {
        self.request.call_id == id
            && self
                .deadline
                .is_some_and(|deadline| deadline > Instant::now())
    }

    fn answers(&self, cx: &gpui::App, trim: bool) -> Vec<QuestionAnswer> {
        self.request
            .questions
            .iter()
            .zip(&self.answers)
            .map(|(question, draft)| {
                let custom = draft.custom.read(cx).text();
                let custom = if trim { custom.trim() } else { custom.as_ref() };
                QuestionAnswer {
                    id: question.id.clone(),
                    selected: draft.choices.clone(),
                    custom: (!custom.is_empty()).then(|| custom.to_owned()),
                }
            })
            .collect()
    }
}

pub(super) fn format_reply(text: &str) -> Option<String> {
    let payload: serde_json::Value = serde_json::from_str(text).ok()?;
    let questions = payload["questions"].as_array()?;
    let answers = payload["answers"].as_array()?;
    let lines: Vec<_> = questions
        .iter()
        .filter_map(|question| {
            let title = question["question"].as_str()?;
            let answer = answers
                .iter()
                .find(|answer| answer["id"] == question["id"])?;
            let response = answer["selected"]
                .as_array()?
                .iter()
                .filter_map(serde_json::Value::as_str)
                .chain(answer["custom"].as_str().filter(|text| !text.is_empty()))
                .collect::<Vec<_>>()
                .join(" · ");
            let response = if response.is_empty() {
                "已跳过"
            } else {
                &response
            };
            Some(format!("{title}\n{response}"))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n\n"))
}

impl Conversation {
    fn question_draft_path(&self, request: &QuestionRequest) -> Option<PathBuf> {
        draft_path(
            self.data_home.as_ref().ok()?,
            self.session.as_ref().ok()?,
            request,
        )
        .ok()
    }

    fn save_question_draft(&self, panel: &QuestionPanel, cx: &gpui::App) {
        if let Some(path) = self.question_draft_path(&panel.request) {
            let _ = save_draft(&path, &panel.answers(cx, false));
        }
    }

    pub(super) fn save_pending_question_drafts(&self, cx: &gpui::App) {
        for panel in self.questions.iter().filter(|panel| panel.reply.is_none()) {
            self.save_question_draft(panel, cx);
        }
    }

    pub(super) fn save_background_question_draft(
        &self,
        scope: &super::TurnScope,
        questions: &[QuestionPanel],
        id: &str,
        cx: &gpui::App,
    ) {
        if let Ok(home) = &self.data_home
            && let Some(panel) = questions.iter().find(|panel| panel.request.call_id == id)
            && let Ok(path) = draft_path(home, &scope.1, &panel.request)
        {
            let _ = save_draft(&path, &panel.answers(cx, false));
        }
    }

    fn question_draft(
        &self,
        request: QuestionRequest,
        reply: Option<QuestionResponder>,
        cx: &mut Context<Self>,
    ) -> QuestionPanel {
        let stored = if reply.is_none() {
            self.question_draft_path(&request)
                .and_then(|path| read_draft(&path, &request).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let answers = request
            .questions
            .iter()
            .map(|question| {
                let answer = stored.iter().find(|answer| answer.id == question.id);
                AnswerDraft {
                    choices: answer
                        .map(|answer| answer.selected.clone())
                        .unwrap_or_default(),
                    custom: cx.new(|cx| {
                        let mut input = InputState::new(cx)
                            .with_multiline(true)
                            .with_placeholder("输入自定义答案");
                        if let Some(text) = answer.and_then(|answer| answer.custom.clone()) {
                            input.set_text(text, cx);
                        }
                        input
                    }),
                }
            })
            .collect();
        let deadline = request
            .remaining_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        QuestionPanel {
            request,
            reply,
            answers,
            deadline,
            visible: true,
            held: None,
            awaiting_checkpoint: false,
        }
    }

    pub(super) fn restore_continued_questions(
        &mut self,
        requests: Vec<QuestionRequest>,
        cx: &mut Context<Self>,
    ) {
        self.questions.retain(|panel| {
            panel.reply.is_some()
                || requests
                    .iter()
                    .any(|request| request.call_id == panel.request.call_id)
        });
        for request in requests {
            if let Some(panel) = self
                .questions
                .iter_mut()
                .find(|panel| panel.request.call_id == request.call_id)
            {
                if panel.awaiting_checkpoint {
                    panel.request = request;
                    panel.awaiting_checkpoint = false;
                }
            } else {
                self.questions.push(self.question_draft(request, None, cx));
            }
        }
    }

    pub(super) fn answer_continued_question(
        &mut self,
        call_id: String,
        answers: Vec<QuestionAnswer>,
        reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) {
        if self.closing || self.is_archived() || self.loading {
            if let Some(reply) = reply {
                let _ = reply.send(ActionResult::Unavailable);
            }
            return;
        }
        let id = call_id.clone();
        let scope = self.selected_scope();
        let draft = self
            .questions
            .iter()
            .find(|panel| panel.request.call_id == id && panel.reply.is_none())
            .and_then(|panel| self.question_draft_path(&panel.request));
        let finish = move |this: &mut Self, result: io::Result<bool>, cx: &mut Context<Self>| {
            let displayed = scope.as_ref().is_none_or(|scope| this.is_turn_scope(scope));
            if matches!(result, Ok(true)) {
                if let Some(path) = draft {
                    let _ = fs::remove_file(path);
                }
                if displayed {
                    this.remove_answered_question(&id);
                } else if let Some(scope) = &scope {
                    this.receive_turn_update(scope, super::TurnUpdate::QuestionAnswered(id), cx);
                }
            }
            if let Some(reply) = reply {
                let _ = reply.send(if matches!(result, Ok(true)) {
                    ActionResult::Accepted
                } else {
                    ActionResult::Unavailable
                });
            } else if displayed && let Err(error) = result {
                this.status = Some(error.to_string());
            }
            cx.notify();
        };
        if let Some(input) = &self.active_input {
            match input.answer_question(call_id, answers) {
                Ok(receipt) => cx
                    .spawn(async move |view, cx| {
                        let result = receipt
                            .await
                            .unwrap_or_else(|error| Err(io::Error::other(error)));
                        let _ = view.update(cx, |this, cx| finish(this, result, cx));
                    })
                    .detach(),
                Err(error) => finish(self, Err(error), cx),
            }
            return;
        }
        let (Ok(store), Ok(workspace), Ok(session)) =
            (self.store(), self.workspace.as_ref(), self.session.as_ref())
        else {
            finish(self, Err(io::Error::other("无法访问选定会话。")), cx);
            return;
        };
        let (workspace, session) = (workspace.clone(), session.clone());
        let task = cx
            .background_executor()
            .spawn(async move { store.answer_question(&workspace, &session, &call_id, answers) });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                if matches!(result, Ok(true)) {
                    if let Some(journal) = this.current_session_journal() {
                        journal.refresh();
                    }
                    if !this.closing
                        && let Err(error) = this.start_session_work(
                            String::new(),
                            None,
                            None,
                            Some(InteractiveInput::default()),
                            cx,
                        )
                    {
                        this.status = Some(error.to_string());
                    }
                }
                finish(this, result, cx);
            });
        })
        .detach();
    }

    pub(super) fn remove_answered_question(&mut self, id: &str) {
        self.questions
            .retain(|panel| panel.reply.is_some() || panel.request.call_id != id);
    }

    pub(super) fn receive_question(
        &mut self,
        request: QuestionRequest,
        reply: QuestionResponder,
        cx: &mut Context<Self>,
    ) {
        if self.closing
            || self
                .cancellation
                .as_ref()
                .is_none_or(dshr_agent_core::Cancellation::is_cancelled)
        {
            return;
        }
        self.publish_question(request.clone(), reply.clone());
        if request.remaining_ms.is_some()
            && let Some(scope) = self.selected_scope()
        {
            let id = request.call_id.clone();
            let executor = cx.background_executor().clone();
            cx.spawn(async move |view, cx| {
                loop {
                    executor.timer(Duration::from_secs(1)).await;
                    let active = view
                        .update(cx, |this, cx| {
                            if this.is_turn_scope(&scope) {
                                cx.notify();
                                this.questions
                                    .iter()
                                    .any(|panel| panel.clock_is_active(&id))
                            } else {
                                this.background_turns
                                    .get(&scope)
                                    .is_some_and(|turn| turn.question_clock_is_active(&id))
                            }
                        })
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            })
            .detach();
        }
        self.questions
            .push(self.question_draft(request, Some(reply), cx));
    }

    pub(super) fn settle_question(&mut self, id: &str, continued: bool, cx: &gpui::App) {
        if !continued {
            self.close_question(id);
            return;
        }
        self.publish_question_closed(id);
        if let Some(index) = self
            .questions
            .iter()
            .position(|panel| panel.request.call_id == id)
        {
            self.save_question_draft(&self.questions[index], cx);
            let panel = &mut self.questions[index];
            panel.reply = None;
            panel.held = None;
            panel.deadline = None;
            panel.awaiting_checkpoint = true;
        }
    }

    pub(super) fn close_question(&mut self, id: &str) {
        self.questions.retain(|panel| panel.request.call_id != id);
        self.publish_question_closed(id);
    }

    pub(super) fn close_all_questions(&mut self) {
        let foreground: Vec<_> = self
            .questions
            .iter()
            .filter(|panel| panel.reply.is_some())
            .map(|panel| panel.request.call_id.clone())
            .collect();
        for id in foreground {
            self.close_question(&id);
        }
    }

    pub(super) fn decide_question(&mut self, id: &str, decision: QuestionDecision) -> bool {
        let expiring = matches!(decision, QuestionDecision::Expire);
        let Some(panel) = self
            .questions
            .iter()
            .find(|panel| panel.request.call_id == id)
        else {
            return false;
        };
        if panel.request.validate(&decision).is_err()
            || panel
                .reply
                .as_ref()
                .is_none_or(|reply| reply.send(decision).is_err())
        {
            return false;
        }
        if !expiring {
            self.close_question(id);
        }
        true
    }

    pub(super) fn question_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let panel = match self
            .questions
            .iter()
            .rfind(|panel| panel.visible && !panel.awaiting_checkpoint)
        {
            Some(panel) => panel,
            None => {
                let id = self
                    .questions
                    .iter()
                    .rfind(|panel| !panel.awaiting_checkpoint)?
                    .request
                    .call_id
                    .clone();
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
        };
        let continued = panel.reply.is_none();
        let can_hide = panel.request.keyed;
        let id = panel.request.call_id.clone();
        let colors = cx.theme().colors.clone();
        let rows = panel
            .request
            .questions
            .iter()
            .zip(&panel.answers)
            .enumerate();
        let mut contents = div()
            .id("question-items")
            .max_h(px(320.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3();
        for (index, (question, draft)) in rows {
            let mut row = div()
                .flex()
                .flex_col()
                .gap_1()
                .children(question.header.clone().map(|header| {
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(header)
                }))
                .child(div().text_sm().child(question.question.clone()));
            for (position, option) in question.options.iter().flatten().enumerate() {
                let label = option.label.clone();
                let selected = draft.choices.contains(&label);
                let call_id = id.clone();
                let multi = question.multi_select == Some(true);
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(gpui::SharedString::from(format!(
                                "question-choice-{index}-{position}"
                            )))
                            .small()
                            .outline()
                            .when(selected, |button| {
                                button.icon(rok_ui::prelude::IconName::Check)
                            })
                            .label(label.clone())
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(panel) = this
                                        .questions
                                        .iter_mut()
                                        .find(|panel| panel.request.call_id == call_id)
                                    {
                                        let choices = &mut panel.answers[index].choices;
                                        if choices.contains(&label) {
                                            choices.retain(|value| value != &label);
                                        } else {
                                            if !multi {
                                                choices.clear();
                                            }
                                            choices.push(label.clone());
                                        }
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                        .children(option.description.clone().map(|description| {
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(description)
                        })),
                );
            }
            contents = contents.child(row.child(Textarea::new(&draft.custom)));
        }
        let dismiss_id = id.clone();
        let remaining = panel.deadline.map(|deadline| {
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis();
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(if panel.held.is_some() {
                    "会一直等你回答".into()
                } else {
                    format!("还剩 {} 秒", ms.div_ceil(1000))
                })
        });
        let hold_id = id.clone();
        let hold = (panel.deadline.is_some() && panel.held.is_none()).then(|| {
            Button::new("hold-question")
                .label("慢慢回答")
                .small()
                .outline()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(panel) = this
                        .questions
                        .iter_mut()
                        .find(|panel| panel.request.call_id == hold_id)
                        && let Some((claim, _)) =
                            panel.reply.as_ref().and_then(QuestionResponder::claim)
                    {
                        panel.held = Some(claim);
                        cx.notify();
                    }
                }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .bg(colors.card)
                .p_3()
                .children(remaining)
                .child(contents)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .children(hold)
                        .child(
                            Button::new("close-questions")
                                .label("关闭")
                                .small()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if can_hide {
                                        if let Some(panel) = this
                                            .questions
                                            .iter()
                                            .find(|panel| panel.request.call_id == dismiss_id)
                                            && panel.reply.is_none()
                                        {
                                            this.save_question_draft(panel, cx);
                                        }
                                        if let Some(panel) = this
                                            .questions
                                            .iter_mut()
                                            .find(|panel| panel.request.call_id == dismiss_id)
                                        {
                                            panel.visible = false;
                                        }
                                    } else {
                                        this.decide_question(
                                            &dismiss_id,
                                            QuestionDecision::Dismiss,
                                        );
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("submit-questions")
                                .label("提交")
                                .small()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(panel) = this
                                        .questions
                                        .iter()
                                        .find(|panel| panel.request.call_id == id)
                                    else {
                                        return;
                                    };
                                    let answers = panel.answers(cx, true);
                                    if continued {
                                        this.answer_continued_question(
                                            id.clone(),
                                            answers,
                                            None,
                                            cx,
                                        );
                                    } else {
                                        this.decide_question(
                                            &id,
                                            QuestionDecision::Submit { answers },
                                        );
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timed_question_drafts_are_scoped_and_retained_for_continuation() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let request: QuestionRequest = serde_json::from_value(json!({
            "callId":"shared-tool-id", "keyed":true, "remainingMs":1000,
            "questions":[{"id":"answer","question":"Choose one.","options":[{"label":"Option A"}]}],
        }))?;
        let foreground = draft_path(home.path(), "session-a", &request)?;
        let answer = QuestionAnswer {
            id: "answer".into(),
            selected: vec!["Option A".into()],
            custom: Some("未发送  ".into()),
        };
        save_draft(&foreground, &[answer])?;
        let mut continued = request.clone();
        continued.remaining_ms = None;
        let reopened = draft_path(home.path(), "session-a", &continued)?;
        assert_eq!(reopened, foreground);
        let answer = read_draft(&reopened, &continued)?.remove(0);
        assert_eq!(answer.selected, ["Option A"]);
        assert_eq!(answer.custom.as_deref(), Some("未发送  "));
        let other_session = draft_path(home.path(), "session-b", &continued)?;
        assert!(!other_session.exists());
        continued.questions[0].question = "A different question.".into();
        assert!(!draft_path(home.path(), "session-a", &continued)?.exists());
        save_draft(&reopened, &[])?;
        assert!(!reopened.exists());
        Ok(())
    }
}
