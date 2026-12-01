use std::collections::HashMap;
use std::io;

use serde_json::{Value, json};

use crate::{invalid, number};

use super::{unsupported, v2::exact_keys, validate_delivery};

#[derive(Default)]
pub(super) struct Normalization {
    message_ids: HashMap<u64, String>,
    retry_ids: HashMap<(u64, u64, String, String), String>,
    compaction_id: Option<String>,
}

impl Normalization {
    pub(super) fn apply(&mut self, event: &mut Value, header: &Value, cut: u64) -> io::Result<()> {
        let seq = event["seq"].as_u64().expect("validated source sequence");
        let session = header["id"].as_str().expect("validated session id");
        let kind = match event["type"].as_str().expect("validated source type") {
            "compact/start" => "compaction/start",
            "compact/summary" => "compaction/summary",
            "compact/end" => "compaction/end",
            "compact/prune" => "compaction/prune",
            "request/header-delta" | "mode/set" => {
                return Err(unsupported(format!(
                    "unsupported V0 event {}",
                    event["type"]
                )));
            }
            current => current,
        }
        .to_owned();
        event["type"] = json!(kind);
        if !event["data"].is_object() {
            return Err(invalid("V0 event data must be an object"));
        }
        let data = &mut event["data"];
        match kind.as_str() {
            "turn/start" if data.get("trigger").is_some() => {
                exact_keys(data, &["turn", "trigger"], &[], "V0 turn/start")?;
                require_turn(data)?;
                text(&data["trigger"], "kind")?;
                data.as_object_mut()
                    .expect("validated event data")
                    .remove("trigger");
            }
            "turn/end" => turn_end(data)?,
            "request/header" => request_header(data)?,
            "steering/message" => {
                steering(data, session, seq)?;
                event["type"] = json!("user/message");
            }
            "llm/retry" => self.retry(data, session, seq)?,
            "session/end-seed" => self.compaction_id = None,
            "compaction/start" => {
                if let Some(existing) = data.get("compactionId") {
                    self.compaction_id = Some(text_string(existing, "compactionId")?.to_owned());
                } else {
                    let generated = format!("legacy-compaction:{session}:{seq}");
                    data["compactionId"] = json!(generated);
                    self.compaction_id = Some(generated);
                }
            }
            "compaction/summary" | "compaction/end" => {
                if let Some(id) = &self.compaction_id
                    && data.get("compactionId").is_none()
                {
                    data["compactionId"] = json!(id);
                }
                if kind == "compaction/end" {
                    self.compaction_id = None;
                }
            }
            "subagent/descriptor" if !matches!(number(data, "version"), Some(1..=3)) => {
                return Err(unsupported("unsupported V0 subagent descriptor version"));
            }
            "session-log-deepseek/delivery-accepted" => {
                exact_keys(
                    data,
                    &["sessionId", "throughSeq"],
                    &[],
                    "V0 delivery marker",
                )?;
                validate_delivery(event, header, cut, 0)?;
            }
            _ => (),
        }
        self.message(event, session, seq)
    }

    fn retry(&mut self, data: &mut Value, session: &str, seq: u64) -> io::Result<()> {
        let chain = (
            positive(data, "turn")?,
            positive(data, "step")?,
            text(data, "provider")?.to_owned(),
            text(data, "policyKey")?.to_owned(),
        );
        if let Some(id) = data.get("retryId") {
            self.retry_ids
                .insert(chain, text_string(id, "retryId")?.to_owned());
        } else {
            let id = self
                .retry_ids
                .entry(chain)
                .or_insert_with(|| format!("legacy-retry:{session}:{seq}"));
            data["retryId"] = json!(id);
        }
        Ok(())
    }

    fn message(&mut self, event: &mut Value, session: &str, seq: u64) -> io::Result<()> {
        let kind = event["type"].as_str().expect("normalized type").to_owned();
        let msg_id = || format!("legacy-message:{session}:{seq}");
        let replacement = if kind == "tool/result" && event["surfaceOp"]["op"] == "replace" {
            Some(count(&event["surfaceOp"], "start")?)
        } else {
            None
        };
        let data = &mut event["data"];
        match kind.as_str() {
            "user/message" => {
                if let Some(id) = &self.compaction_id
                    && let Some(source) = data.get_mut("source")
                    && source["kind"] == "plugin"
                    && source["plugin"] == "compact"
                    && source.get("compactionId").is_none()
                {
                    source["compactionId"] = json!(id);
                }
                if ["id", "role", "message"]
                    .iter()
                    .all(|key| data.get(*key).is_none())
                    && data.get("content").is_some()
                    && data.get("source").is_some()
                {
                    data["id"] = json!(msg_id());
                    data["role"] = json!("user");
                }
            }
            "assistant/message"
                if data.get("message").is_none()
                    && data.get("content").is_some()
                    && data.get("provenance").is_some() =>
            {
                let fields = data.as_object_mut().expect("validated event data");
                let content = fields.remove("content").expect("legacy content");
                let mut source = fields.remove("provenance").expect("legacy model source");
                let source = source
                    .as_object_mut()
                    .ok_or_else(|| invalid("V0 Assistant provenance must be an object"))?;
                source.insert("kind".to_owned(), json!("model"));
                data["message"] = json!({"id": msg_id(), "role": "assistant", "source": source, "content": content});
            }
            "tool/result"
                if data.get("message").is_none()
                    && ["callId", "content", "isError"]
                        .iter()
                        .all(|key| data.get(*key).is_some()) =>
            {
                let id = match replacement {
                    None => msg_id(),
                    Some(origin) => self.message_ids.get(&origin).cloned().ok_or_else(|| {
                        invalid("V0 tool result replacement cites a message without identity")
                    })?,
                };
                let call_id = text(data, "callId")?.to_owned();
                let is_error = data["isError"]
                    .as_bool()
                    .ok_or_else(|| invalid("V0 tool result requires a boolean error flag"))?;
                let fields = data.as_object_mut().expect("validated event data");
                let content = fields.remove("content").expect("legacy result content");
                fields.remove("isError");
                fields.remove("callId");
                data["message"] = json!({"id": id, "role": "user", "source": {"kind": "tool", "callId": call_id},
                    "content": [{"type": "tool-result", "toolCallId": call_id, "content": content, "isError": is_error}]});
            }
            _ => (),
        }
        let message = if kind == "user/message" {
            &*data
        } else {
            &data["message"]
        };
        if let Some(id) = message["id"].as_str() {
            self.message_ids.insert(seq, id.to_owned());
        }
        Ok(())
    }
}

fn steering(data: &mut Value, session: &str, seq: u64) -> io::Result<()> {
    count(data, "turn")?;
    if data.get("message").is_some() {
        exact_keys(
            data,
            &["turn", "message"],
            &[],
            "V0 wrapped steering message",
        )?;
        *data = data
            .as_object_mut()
            .expect("validated event data")
            .remove("message")
            .expect("wrapped message");
    } else {
        exact_keys(
            data,
            &["turn", "content", "source"],
            &[],
            "V0 steering message",
        )?;
        data.as_object_mut()
            .expect("validated event data")
            .remove("turn");
        data["role"] = json!("user");
        data["id"] = json!(format!("legacy-message:{session}:{seq}"));
    }
    Ok(())
}

fn request_header(data: &mut Value) -> io::Result<()> {
    if data["reason"] == "fallback" {
        return Err(unsupported("unsupported V0 request/header fallback reason"));
    }
    let header = data["header"]
        .as_object_mut()
        .ok_or_else(|| invalid("V0 request header must be an object"))?;
    if let Some(prefix) = header.remove("messagePrefix")
        && !prefix.is_array()
    {
        return Err(invalid("malformed V0 request/header messagePrefix"));
    }
    Ok(())
}

fn turn_end(data: &mut Value) -> io::Result<()> {
    exact_keys(data, &["turn", "reason"], &[], "V0 turn/end")?;
    require_turn(data)?;
    let reason = &data["reason"];
    let kind = text(reason, "kind")?;
    let replacement = match kind {
        "completed" | "blocked" | "max-tokens" | "interrupted" => {
            exact_keys(reason, &["kind"], &[], "V0 turn/end reason")?;
            return Ok(());
        }
        "aborted" if reason.get("reason").is_none() => {
            exact_keys(reason, &["kind"], &[], "V0 turn/end reason")?;
            json!({"kind": "aborted", "reason": {"kind": "legacy"}})
        }
        "disposed" => {
            exact_keys(reason, &["kind"], &[], "V0 turn/end reason")?;
            json!({"kind": "aborted", "reason": {"kind": "disposed"}})
        }
        "aborted" => {
            exact_keys(reason, &["kind", "reason"], &[], "V0 turn/end reason")?;
            let cause = &reason["reason"];
            match text(cause, "kind")? {
                "hook" => {
                    exact_keys(cause, &["kind", "reason"], &[], "V0 hook abort")?;
                    if !cause["reason"].is_string() {
                        return Err(invalid("V0 hook abort reason must be a string"));
                    }
                }
                "legacy" | "disposed" | "user" | "parent" => {
                    exact_keys(cause, &["kind"], &[], "V0 abort cause")?;
                }
                _ => return Err(invalid("unknown V0 abort cause")),
            }
            return Ok(());
        }
        "error" if reason.get("error").is_some() => {
            exact_keys(reason, &["kind", "error"], &[], "V0 turn/end error")?;
            validate_failure(&reason["error"])?;
            return Ok(());
        }
        "error" => {
            count(reason, "step")?;
            let error = if let Some(failure) = reason.get("failure") {
                exact_keys(
                    reason,
                    &["kind", "step", "failure"],
                    &[],
                    "V0 turn/end failure",
                )?;
                validate_failure(failure)?;
                failure.clone()
            } else {
                exact_keys(
                    reason,
                    &["kind", "step", "message"],
                    &["code"],
                    "V0 turn/end error",
                )?;
                let message = text(reason, "message")?;
                let code = reason
                    .get("code")
                    .map(|code| text_string(code, "code"))
                    .transpose()?
                    .unwrap_or("UNKNOWN");
                json!({"message": message, "code": code})
            };
            json!({"kind": "error", "error": error})
        }
        _ => return Ok(()),
    };
    data["reason"] = replacement;
    Ok(())
}

fn validate_failure(failure: &Value) -> io::Result<()> {
    exact_keys(
        failure,
        &["message", "code"],
        &["status", "providerRetryAfterMs", "requestId"],
        "V0 failure",
    )?;
    text(failure, "message")?;
    text(failure, "code")?;
    if failure.get("status").is_some_and(|status| {
        status
            .as_u64()
            .is_none_or(|value| !(100..=599).contains(&value))
    }) || failure
        .get("providerRetryAfterMs")
        .is_some_and(|retry| retry.as_f64().is_none_or(|value| value <= 0.0))
    {
        return Err(invalid("invalid V0 failure status or retry time"));
    }
    if let Some(id) = failure.get("requestId") {
        text_string(id, "requestId")?;
    }
    Ok(())
}

fn require_turn(data: &Value) -> io::Result<()> {
    positive(data, "turn").map(|_| ())
}

fn positive(data: &Value, key: &str) -> io::Result<u64> {
    count(data, key).and_then(|value| {
        if value > 0 {
            Ok(value)
        } else {
            Err(invalid(format!("V0 {key} must be positive")))
        }
    })
}

fn count(data: &Value, key: &str) -> io::Result<u64> {
    number(data, key).ok_or_else(|| invalid(format!("V0 {key} must be a nonnegative count")))
}

fn text<'a>(data: &'a Value, key: &str) -> io::Result<&'a str> {
    text_string(&data[key], key)
}

fn text_string<'a>(value: &'a Value, label: &str) -> io::Result<&'a str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("V0 {label} must be a nonempty string")))
}
