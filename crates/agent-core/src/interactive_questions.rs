use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Session, ToolCall, invalid, new_id};

pub(crate) const ASK_TOOL: &str = "ask_user_question";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionRequest {
    pub call_id: String,
    pub questions: Vec<UserQuestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_ms: Option<u64>,
    #[serde(default)]
    pub keyed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserQuestion {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<QuestionOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_select: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    pub id: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum QuestionDecision {
    Submit { answers: Vec<QuestionAnswer> },
    Dismiss,
    Expire,
}

#[derive(Clone)]
pub struct QuestionResponder {
    sender: mpsc::Sender<QuestionDecision>,
    wait: Option<Arc<Mutex<TimedWait>>>,
}

struct TimedWait {
    deadline: Instant,
    claims: usize,
    finished: bool,
}

pub struct QuestionClaim(Arc<Mutex<TimedWait>>);

impl Drop for QuestionClaim {
    fn drop(&mut self) {
        if let Ok(mut wait) = self.0.lock() {
            wait.claims -= 1;
        }
    }
}

impl QuestionResponder {
    pub fn send(&self, decision: QuestionDecision) -> io::Result<()> {
        if let Some(wait) = &self.wait {
            let mut wait = wait
                .lock()
                .map_err(|_| invalid("question clock unavailable"))?;
            let expired = Instant::now() >= wait.deadline;
            if wait.finished
                || matches!(decision, QuestionDecision::Expire) && !expired
                || expired && wait.claims == 0 && !matches!(decision, QuestionDecision::Expire)
            {
                return Err(invalid(
                    "the foreground question is no longer accepting this decision",
                ));
            }
            self.sender.send(decision).map_err(io::Error::other)?;
            wait.finished = true;
            return Ok(());
        }
        if matches!(decision, QuestionDecision::Expire) {
            return Err(invalid("a blocking question cannot expire"));
        }
        self.sender.send(decision).map_err(io::Error::other)
    }

    pub fn claim(&self) -> Option<(QuestionClaim, u64)> {
        let state = self.wait.as_ref()?;
        let mut wait = state.lock().ok()?;
        let now = Instant::now();
        if wait.finished || wait.claims == 0 && now >= wait.deadline {
            return None;
        }
        wait.claims = wait.claims.checked_add(1)?;
        let remaining = wait.deadline.saturating_duration_since(now).as_millis() as u64;
        Some((QuestionClaim(state.clone()), remaining))
    }
}

impl QuestionRequest {
    pub fn validate(&self, decision: &QuestionDecision) -> io::Result<()> {
        let QuestionDecision::Submit { answers } = decision else {
            return Ok(());
        };
        if answers.len() != self.questions.len()
            || !self.questions.iter().all(|question| {
                let mut matching = answers.iter().filter(|item| item.id == question.id);
                matching.next().is_some_and(|answer| {
                    (question.multi_select == Some(true) || answer.selected.len() <= 1)
                        && answer.selected.iter().enumerate().all(|(index, label)| {
                            !answer.selected[..index].contains(label)
                                && question.options.as_ref().is_some_and(|options| {
                                    options.iter().any(|option| option.label == *label)
                                })
                        })
                }) && matching.next().is_none()
            })
        {
            return Err(invalid("the answer batch does not match the questions"));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct ForegroundQuestions {
    pending: BTreeMap<String, ForegroundQuestion>,
}

struct ForegroundQuestion {
    request: QuestionRequest,
    receiver: mpsc::Receiver<QuestionDecision>,
    wait: Option<Arc<Mutex<TimedWait>>>,
}

impl Drop for ForegroundQuestion {
    fn drop(&mut self) {
        if let Some(wait) = &self.wait
            && let Ok(mut wait) = wait.lock()
        {
            wait.finished = true;
        }
    }
}

impl ForegroundQuestions {
    pub(crate) fn open(
        &mut self,
        session: &Session,
        first: usize,
        root: &ToolCall,
        packet: &Value,
    ) -> io::Result<(QuestionRequest, QuestionResponder)> {
        let request: QuestionRequest = serde_json::from_value(packet["request"].clone())?;
        let id = &request.call_id;
        let arguments = if root.name == ASK_TOOL && root.id == *id {
            serde_json::from_str(&root.arguments)?
        } else if root.name == "run_code" {
            session.events()[first..]
                .iter()
                .rev()
                .find(|event| event["data"]["subCallId"] == *id)
                .filter(|event| {
                    event["type"] == "tool/ptc-dispatch-start"
                        && event["data"]["rootCallId"] == root.id
                        && event["data"]["name"] == ASK_TOOL
                })
                .map(|event| event["data"]["arguments"].clone())
                .ok_or_else(|| invalid("question request has no committed nested call"))?
        } else {
            return Err(invalid("question request is outside its calling tool"));
        };
        if self.pending.contains_key(id)
            || request
                .remaining_ms
                .is_some_and(|ms| !(1..=2_147_483_000).contains(&ms) || !request.keyed)
            || request.questions.is_empty()
            || request
                .questions
                .iter()
                .enumerate()
                .any(|(index, question)| {
                    request.questions[..index]
                        .iter()
                        .any(|earlier| earlier.id == question.id)
                })
            || model_questions(&arguments)? != request.questions
        {
            return Err(invalid(
                "question request disagrees with its committed arguments",
            ));
        }
        let (sender, receiver) = mpsc::channel();
        let wait = request.remaining_ms.map(|ms| {
            Arc::new(Mutex::new(TimedWait {
                deadline: Instant::now() + Duration::from_millis(ms),
                claims: 0,
                finished: false,
            }))
        });
        self.pending.insert(
            id.clone(),
            ForegroundQuestion {
                request: request.clone(),
                receiver,
                wait: wait.clone(),
            },
        );
        Ok((request, QuestionResponder { sender, wait }))
    }

    pub(crate) fn poll(&self, id: &str) -> io::Result<Option<QuestionDecision>> {
        let pending = self
            .pending
            .get(id)
            .ok_or_else(|| invalid("no foreground question with this ID"))?;
        // Hold the same lock used to admit a decision while evaluating expiration.
        let wait = pending
            .wait
            .as_ref()
            .map(|state| {
                state
                    .lock()
                    .map_err(|_| invalid("question clock unavailable"))
            })
            .transpose()?;
        match pending.receiver.try_recv() {
            Ok(decision) => {
                pending.request.validate(&decision)?;
                Ok(Some(decision))
            }
            Err(error) => match wait {
                Some(mut wait)
                    if !wait.finished && wait.claims == 0 && Instant::now() >= wait.deadline =>
                {
                    wait.finished = true;
                    Ok(Some(QuestionDecision::Expire))
                }
                Some(_) => Ok(None),
                None if error == mpsc::TryRecvError::Disconnected => {
                    Ok(Some(QuestionDecision::Dismiss))
                }
                None => Ok(None),
            },
        }
    }

    pub(crate) fn close(&mut self, id: &str) -> bool {
        self.pending.remove(id).is_some()
    }

    pub(crate) fn pending_ids(self) -> impl Iterator<Item = String> {
        self.pending.into_keys()
    }
}

fn model_questions(args: &Value) -> io::Result<Vec<UserQuestion>> {
    args["questions"]
        .as_array()
        .ok_or_else(|| invalid("missing questions"))?
        .iter()
        .map(|value| {
            let mut question = json!({"id": value["id"], "question": value["question"]});
            for (argument, property) in [
                ("header", "header"),
                ("options", "options"),
                ("multi_select", "multiSelect"),
            ] {
                if let Some(field) = value.get(argument) {
                    question[property] = field.clone();
                }
            }
            if let Some(options) = question["options"].as_array_mut() {
                for option in options.iter_mut().filter_map(Value::as_object_mut) {
                    option.retain(|key, _| matches!(key.as_str(), "label" | "description"));
                }
            }
            serde_json::from_value(question).map_err(io::Error::from)
        })
        .collect()
}

fn pending_result(content: &Value) -> bool {
    content
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "text"))
        .and_then(|block| block["text"].as_str())
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .is_some_and(|result| result["pending"] == true)
}

pub fn question_result_is_pending(event: &Value) -> bool {
    let data = &event["data"];
    match event["type"].as_str() {
        Some("tool/result") if data["message"]["isError"] != true => {
            pending_result(&data["message"]["content"])
        }
        Some("tool/ptc-dispatch") if data["name"] == ASK_TOOL && data["isError"] == false => {
            pending_result(&data["content"])
        }
        _ => false,
    }
}

pub(crate) fn continued_questions(header: &Value, events: &[Value]) -> Vec<QuestionRequest> {
    let cut = if header["isSeeded"] == true {
        events
            .iter()
            .rposition(|event| {
                event["type"] == "session/end-seed" && event["data"]["inherited"] == true
            })
            .unwrap_or_default()
    } else {
        0
    };
    let mut timed = false;
    let mut open = BTreeMap::new();
    let mut continued = Vec::<QuestionRequest>::new();
    for event in &events[cut..] {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("request/header") => {
                timed = data["header"]["tools"].as_array().is_some_and(|tools| {
                    tools.iter().any(|tool| {
                        tool["name"] == ASK_TOOL
                            && tool["parameters"]["properties"].get("timeout").is_some()
                    })
                });
            }
            Some("tool/call") if timed && data["name"] == ASK_TOOL => {
                if let (Some(id), Some(args)) =
                    (data["callId"].as_str(), data["arguments"].as_str())
                    && let Ok(args) = serde_json::from_str(args)
                    && let Ok(questions) = model_questions(&args)
                    && !questions.is_empty()
                {
                    continued.retain(|request| request.call_id != id);
                    open.insert(id, questions);
                }
            }
            Some("tool/result") => {
                let message = &data["message"];
                if let Some(id) = message["toolCallId"].as_str()
                    && let Some(questions) = open.remove(id)
                    && (pending_result(&message["content"])
                        || data["error"]["code"] == "TOOL_OUTCOME_UNKNOWN")
                {
                    continued.push(QuestionRequest {
                        call_id: id.into(),
                        questions,
                        remaining_ms: None,
                        keyed: true,
                    });
                }
            }
            Some("tool/ptc-dispatch")
                if data["name"] == ASK_TOOL
                    && data["isError"] == false
                    && pending_result(&data["content"]) =>
            {
                if let Some(id) = data["subCallId"].as_str()
                    && let Ok(questions) = model_questions(&data["arguments"])
                    && !questions.is_empty()
                {
                    continued.retain(|request| request.call_id != id);
                    continued.push(QuestionRequest {
                        call_id: id.into(),
                        questions,
                        remaining_ms: None,
                        keyed: true,
                    });
                }
            }
            Some("user/message") if data["source"]["kind"] == "user-question-reply" => {
                continued.retain(|request| data["source"]["callId"] != request.call_id);
            }
            _ => (),
        }
    }
    continued
}

impl Session {
    pub(crate) fn answer_continued_question(
        &mut self,
        call_id: &str,
        answers: Vec<QuestionAnswer>,
        queue: bool,
    ) -> io::Result<bool> {
        if self.header()["origin"] == "subagent" {
            return Err(invalid("delegated sessions cannot accept human answers"));
        }
        let Some(request) = continued_questions(self.header(), self.events())
            .into_iter()
            .find(|request| request.call_id == call_id)
        else {
            return Ok(false);
        };
        if self.inbox.has_question_reply(call_id) {
            return Err(invalid("an answer is already queued for this question"));
        }
        let decision = QuestionDecision::Submit { answers };
        request.validate(&decision)?;
        let QuestionDecision::Submit { answers } = decision else {
            unreachable!()
        };
        let payload = json!({"kind":"answer_to_pending_question", "tool":ASK_TOOL, "callId":call_id,
            "questions":request.questions, "answers":answers});
        let message = json!({
            "id":new_id()?, "role":"user", "source":{"kind":"user-question-reply", "callId":call_id, "outcome":"answered"},
            "content":[{"type":"text", "text":serde_json::to_string(&payload)?}],
        });
        self.queue_background_messages(vec![message], queue)?;
        Ok(true)
    }
}
