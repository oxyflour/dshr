use std::{
    fs, io,
    path::{Path, PathBuf},
};

use dshr_agent_core::{
    InteractiveInput, QuestionAnswer, QuestionClaim, QuestionDecision, QuestionRequest,
    QuestionResponder,
};
use gpui::Context;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::Conversation;
use crate::{
    compat_question_drafts::{Draft as AnswerDraft, Progress as QuestionProgress, Wait},
    compatibility_turns::{ActionReply, ActionResult},
};

pub(super) struct QuestionPanel {
    pub(super) request: QuestionRequest,
    pub(super) reply: Option<QuestionResponder>,
    pub(super) progress: Option<QuestionProgress>,
    pub(super) visible: bool,
    held: Option<QuestionClaim>,
    pub(super) awaiting_checkpoint: bool,
}

impl QuestionProgress {
    fn restore(request: &QuestionRequest, answers: Vec<QuestionAnswer>) -> Self {
        let drafts = request
            .questions
            .iter()
            .map(|question| {
                let answer = answers.iter().find(|answer| answer.id == question.id);
                AnswerDraft {
                    selected: answer
                        .map(|answer| answer.selected.clone())
                        .unwrap_or_default(),
                    custom: answer
                        .and_then(|answer| answer.custom.clone())
                        .unwrap_or_default(),
                    skipped: false,
                }
            })
            .collect();
        Self {
            index: 0,
            drafts,
            wait: None,
        }
    }

    fn answers(&self, request: &QuestionRequest) -> Vec<QuestionAnswer> {
        request
            .questions
            .iter()
            .zip(&self.drafts)
            .map(|(question, draft)| QuestionAnswer {
                id: question.id.clone(),
                selected: draft.selected.clone(),
                custom: (!draft.custom.is_empty()).then(|| draft.custom.clone()),
            })
            .collect()
    }

    fn validate(&self, request: &QuestionRequest) -> io::Result<()> {
        if self.index >= request.questions.len() || self.drafts.len() != request.questions.len() {
            return Err(io::Error::other(
                "the draft does not match the question batch",
            ));
        }
        request.validate(&QuestionDecision::Submit {
            answers: self.answers(request),
        })
    }
}

fn draft_path(home: &Path, session: &str, request: &QuestionRequest) -> io::Result<PathBuf> {
    let key = serde_json::to_vec(&(session, &request.call_id, &request.questions))?;
    Ok(home
        .join("question-drafts")
        .join(format!("{:x}.json", Sha256::digest(key))))
}

fn read_draft(path: &Path, request: &QuestionRequest) -> io::Result<QuestionProgress> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredDraft {
        Progress(QuestionProgress),
        Answers(Vec<QuestionAnswer>),
    }
    let progress = match serde_json::from_slice(&fs::read(path)?)? {
        StoredDraft::Progress(progress) => progress,
        StoredDraft::Answers(answers) => {
            request.validate(&QuestionDecision::Submit {
                answers: answers.clone(),
            })?;
            QuestionProgress::restore(request, answers)
        }
    };
    progress.validate(request)?;
    Ok(progress)
}

fn save_draft(path: &Path, progress: Option<&QuestionProgress>) -> io::Result<()> {
    let Some(progress) = progress else {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            error => error,
        };
    };
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("missing question draft directory"))?;
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut staged, progress)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

impl QuestionPanel {
    pub(super) fn set_progress(&mut self, progress: QuestionProgress) {
        if progress.validate(&self.request).is_err() {
            return;
        }
        // The hosted card owns the foreground editing claim. Only an explicit
        // choice to keep waiting needs a claim independent of that view.
        if !matches!(progress.wait, Some(Wait::Waiting)) {
            self.held = None;
        } else if self.held.is_none() {
            self.held = self
                .reply
                .as_ref()
                .and_then(QuestionResponder::claim)
                .map(|(claim, _)| claim);
        }
        self.progress = Some(progress);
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

    pub(super) fn save_question_draft(&self, panel: &QuestionPanel) {
        if let Some(path) = self.question_draft_path(&panel.request) {
            let _ = save_draft(&path, panel.progress.as_ref());
        }
    }

    pub(super) fn save_pending_question_drafts(&self, _cx: &gpui::App) {
        for panel in self.questions.iter().filter(|panel| panel.reply.is_none()) {
            self.save_question_draft(panel);
        }
    }

    pub(super) fn save_background_question_draft(
        &self,
        scope: &super::TurnScope,
        questions: &[QuestionPanel],
        id: &str,
        _cx: &gpui::App,
    ) {
        if let Ok(home) = &self.data_home
            && let Some(panel) = questions.iter().find(|panel| panel.request.call_id == id)
            && let Ok(path) = draft_path(home, &scope.1, &panel.request)
        {
            let _ = save_draft(&path, panel.progress.as_ref());
        }
    }

    fn question_draft(
        &self,
        request: QuestionRequest,
        reply: Option<QuestionResponder>,
        _cx: &mut Context<Self>,
    ) -> QuestionPanel {
        let progress = if reply.is_none() {
            self.question_draft_path(&request)
                .and_then(|path| read_draft(&path, &request).ok())
        } else {
            None
        };
        QuestionPanel {
            request,
            reply,
            progress,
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
        self.questions
            .push(self.question_draft(request, Some(reply), cx));
    }

    pub(super) fn settle_question(&mut self, id: &str, continued: bool, _cx: &gpui::App) {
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
            self.save_question_draft(&self.questions[index]);
            let panel = &mut self.questions[index];
            panel.reply = None;
            panel.held = None;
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
        fs::create_dir_all(foreground.parent().unwrap())?;
        fs::write(&foreground, serde_json::to_vec(&[answer])?)?;
        let mut continued = request.clone();
        continued.remaining_ms = None;
        let reopened = draft_path(home.path(), "session-a", &continued)?;
        assert_eq!(reopened, foreground);
        let mut progress = read_draft(&reopened, &continued)?;
        let answer = progress.answers(&continued).remove(0);
        assert_eq!(answer.selected, ["Option A"]);
        assert_eq!(answer.custom.as_deref(), Some("未发送  "));
        progress.drafts[0].selected.clear();
        progress.drafts[0].custom.clear();
        progress.drafts[0].skipped = true;
        save_draft(&foreground, Some(&progress))?;
        assert!(read_draft(&reopened, &continued)?.drafts[0].skipped);
        let other_session = draft_path(home.path(), "session-b", &continued)?;
        assert!(!other_session.exists());
        continued.questions[0].question = "A different question.".into();
        assert!(!draft_path(home.path(), "session-a", &continued)?.exists());
        save_draft(&reopened, None)?;
        assert!(!reopened.exists());
        Ok(())
    }
}
