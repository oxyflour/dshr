use std::io;

use serde_json::{Value, json};

use crate::{Session, invalid};

mod goal;
mod plan;

pub(crate) use goal::{Action as GoalCommandAction, action as goal_command_action};

pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(js_whitespace)
}

pub(crate) fn js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

struct Receipt<'a> {
    events: &'a Vec<Value>,
    done: Value,
    effect: Option<&'a Value>,
}

impl Session {
    pub(crate) fn commit_session_export(
        &mut self,
        response: &Value,
        input: &str,
        has_attachments: bool,
    ) -> io::Result<()> {
        let receipt = self.human_command_receipt(response, "export", Some(input))?;
        let expected = if has_attachments {
            json!({"kind":"error","text":"/export does not accept attachments"})
        } else if js_trim(input).is_empty() {
            json!({"kind":"success","text":"Session log download requested."})
        } else {
            json!({"kind":"error","text":"The Web /export command does not accept a path."})
        };
        if response["result"] != expected || receipt.effect.is_some() {
            return Err(invalid("unexpected Web export command result"));
        }
        self.commit(receipt.events.clone())?;
        Ok(())
    }

    fn human_command_receipt<'a>(
        &self,
        response: &'a Value,
        command: &str,
        input: Option<&str>,
    ) -> io::Result<Receipt<'a>> {
        let id = response["commandId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .filter(|id| {
                !self.events().iter().any(|event| {
                    event["type"] == "command/run" && event["data"]["commandId"] == *id
                })
            })
            .ok_or_else(|| invalid("invalid human command identity"))?;
        let mut run = json!({"commandId":id,"name":command,"source":{"kind":"user"}});
        if let Some(input) = input {
            run["args"] = json!(input);
        }
        let mut done = response["result"].clone();
        let events = response["events"]
            .as_array()
            .filter(|events| (2..=3).contains(&events.len()))
            .ok_or_else(|| invalid("unexpected human command events"))?;
        if done.as_object().is_none_or(|done| done.len() != 2)
            || !matches!(done["kind"].as_str(), Some("success" | "error"))
            || done["text"]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
        {
            return Err(invalid("invalid human command result"));
        }
        done["commandId"] = json!(id);
        if events.first() != Some(&json!({"type":"command/run","data":run}))
            || events.last() != Some(&json!({"type":"command/done","data":done}))
        {
            return Err(invalid("human command events do not match its result"));
        }
        Ok(Receipt {
            events,
            done,
            effect: (events.len() == 3).then(|| &events[1]),
        })
    }

    /// Apply only the standalone events produced by the pinned feedback handler.
    pub fn commit_feedback(
        &mut self,
        response: &Value,
        input: &str,
        has_attachments: bool,
    ) -> io::Result<Value> {
        let receipt = self.human_command_receipt(response, "feedback", None)?;
        let feedback = js_trim(input);
        let result = if has_attachments {
            json!({"kind":"error","text":"/feedback does not accept attachments"})
        } else if feedback.is_empty() {
            json!({"kind":"error","text":"Feedback text is required. Usage: /feedback <text>"})
        } else {
            let text = response["result"]["text"]
                .as_str()
                .filter(|text| {
                    text.strip_prefix(&format!(
                        "Feedback recorded for session {}\nAnonymous user: ",
                        self.id()
                    ))
                    .and_then(|value| value.strip_suffix('.'))
                    .is_some_and(|value| !value.is_empty() && !value.contains(char::is_whitespace))
                })
                .ok_or_else(|| invalid("invalid feedback acknowledgement"))?;
            if receipt.effect != Some(&json!({"type":"feedback/record","data":{"text":feedback}})) {
                return Err(invalid("incorrect feedback record"));
            }
            json!({"kind":"success","text":text})
        };
        if response["result"] != result || (result["kind"] == "error" && receipt.effect.is_some()) {
            return Err(invalid("unexpected feedback result"));
        }
        self.commit(receipt.events.clone())?;
        Ok(receipt.done)
    }
}
