use std::io;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Session;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DesktopFeedbackWrite {
    Message {
        expected_version: Option<String>,
        event: Value,
    },
    Session {
        event: Value,
    },
    Command {
        execution: Value,
        raw_input: String,
        has_attachments: bool,
    },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageFeedbackResult {
    Committed,
    Retry,
}

impl DesktopFeedbackWrite {
    pub(crate) fn apply(&self, session: &mut Session) -> io::Result<MessageFeedbackResult> {
        match self {
            Self::Message {
                expected_version,
                event,
            } => commit_message(session, event, expected_version.as_deref()),
            Self::Session { event } => {
                let data = &event["data"];
                if event["type"] != "feedback/record"
                    || event.as_object().is_none_or(|event| event.len() != 2)
                    || !data.as_object().is_some_and(|data| {
                        data.iter().all(|(field, value)| match field.as_str() {
                            "text" => value.as_str().is_some_and(|text| {
                                !text.is_empty() && crate::human_commands::js_trim(text) == text
                            }),
                            "category" => value.as_str().is_some_and(valid_category),
                            _ => false,
                        })
                    })
                {
                    return Err(invalid());
                }
                session.commit(vec![event.clone()])?;
                session.flush()?;
                Ok(MessageFeedbackResult::Committed)
            }
            Self::Command {
                execution,
                raw_input,
                has_attachments,
            } => {
                session.commit_feedback(execution, raw_input, *has_attachments)?;
                session.flush()?;
                Ok(MessageFeedbackResult::Committed)
            }
        }
    }
}

fn commit_message(
    session: &mut Session,
    event: &Value,
    expected_version: Option<&str>,
) -> io::Result<MessageFeedbackResult> {
    let kind = event["type"].as_str();
    let data = &event["data"];
    let (message, item) = match kind {
        Some("feedback/message-put") => (&data["item"]["messageId"], Some(&data["item"])),
        Some("feedback/message-delete") => (&data["messageId"], None),
        _ => return Err(invalid()),
    };
    let message_id = message
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(invalid)?;
    if event.as_object().is_none_or(|event| event.len() != 2)
        || data.as_object().is_none_or(|data| data.len() != 2)
        || data["sessionId"] != session.id()
    {
        return Err(invalid());
    }
    let current = session
        .events()
        .iter()
        .rev()
        .find_map(|event| {
            let data = &event["data"];
            if data["sessionId"] != session.id() {
                return None;
            }
            match event["type"].as_str() {
                Some("feedback/message-put") if data["item"]["messageId"] == message_id => {
                    Some(&data["item"])
                }
                Some("feedback/message-delete") if data["messageId"] == message_id => {
                    Some(&Value::Null)
                }
                _ => None,
            }
        })
        .unwrap_or(&Value::Null);
    if current["version"].as_str() != expected_version {
        return Ok(MessageFeedbackResult::Retry);
    }
    if let Some(item) = item {
        let valid_target = session.events().iter().any(|event| {
            event["type"] == "assistant/message"
                && event["surfaceOp"] == "append"
                && event["data"]["message"]["id"] == message_id
        });
        if !valid_target || !valid_item(item, current) {
            return Err(invalid());
        }
    } else if current.is_null() {
        return Ok(MessageFeedbackResult::Retry);
    }
    session.commit(vec![json!({"type": kind, "data": data})])?;
    session.flush()?;
    Ok(MessageFeedbackResult::Committed)
}

fn valid_category(category: &str) -> bool {
    matches!(
        category,
        "task-result"
            | "instruction-following"
            | "product-interaction"
            | "service-stability"
            | "resource-cost"
            | "security-privacy-permission"
            | "other"
    )
}
fn valid_item(item: &Value, current: &Value) -> bool {
    let time = |key: &str| {
        item[key]
            .as_u64()
            .filter(|time| *time <= 9_007_199_254_740_991)
    };
    let (Some(created), Some(updated)) = (time("createdAt"), time("updatedAt")) else {
        return false;
    };
    item.as_object().is_some_and(|item| {
        item.keys().all(|key| {
            matches!(
                key.as_str(),
                "messageId"
                    | "rating"
                    | "note"
                    | "category"
                    | "version"
                    | "createdAt"
                    | "updatedAt"
            )
        })
    }) && matches!(item["rating"].as_str(), Some("positive" | "negative"))
        && item
            .get("note")
            .is_none_or(|note| note.as_str().is_some_and(|text| !text.trim().is_empty()))
        && item
            .get("category")
            .is_none_or(|value| value.as_str().is_some_and(valid_category))
        && item["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty())
        && item["version"] != current["version"]
        && updated >= created
        && (current.is_null()
            || current["createdAt"] == created
                && current["updatedAt"]
                    .as_u64()
                    .is_some_and(|previous| updated >= previous))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid original feedback event",
    )
}
