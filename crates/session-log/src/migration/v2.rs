mod admission;

pub(super) use admission::{exact as exact_keys, known_in_v1};

use std::collections::HashSet;
use std::io;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{SessionLog, invalid, number};

use super::{inherited_cut, references, unsupported, validate_delivery, validate_envelope};

pub(super) fn to_v3(mut source: SessionLog) -> io::Result<SessionLog> {
    let cut = inherited_cut(&source.header, &source.events)?;
    let id = source.header["id"].as_str().expect("validated session id");
    let mut stage = Stage {
        session_id: id,
        events: Vec::with_capacity(source.events.len()),
        mapping: Vec::with_capacity(source.events.len()),
        ..Stage::default()
    };
    for (index, event) in source.events.into_iter().enumerate() {
        validate_delivery(&event, &source.header, cut as u64, 2)
            .and_then(|()| stage.push(event, index))
            .map_err(|error| io::Error::new(error.kind(), format!("V2 event {index}: {error}")))?;
    }
    source.events = stage.events;
    source.header["version"] = json!(3);
    if source.header["agentPreset"] == "code" {
        source.header["agentPreset"] = json!("ptc");
    }
    Ok(source)
}

#[derive(Default)]
struct Stage<'a> {
    session_id: &'a str,
    events: Vec<Value>,
    mapping: Vec<u64>,
    original_ids: HashSet<String>,
    generated_ids: HashSet<String>,
    step: Option<(u64, u64)>,
    head: Option<u64>,
    prompt: String,
}

impl Stage<'_> {
    fn push(&mut self, mut event: Value, index: usize) -> io::Result<()> {
        let kind = event["type"]
            .as_str()
            .expect("validated event type")
            .to_owned();
        validate_envelope(&event)?;
        references::expand_source_references(&mut event, index as u64)?;
        admission::validate(&event, &kind)?;
        self.observe_messages(&mut event, &kind)?;
        let time = event["time"].as_i64().expect("validated timestamp");

        if kind == "request/header" {
            let header = event["data"]["header"]
                .as_object_mut()
                .expect("validated request header");
            let prompt = header
                .remove("system")
                .and_then(|prompt| prompt.as_str().map(str::to_owned))
                .unwrap_or_default();
            if prompt != self.prompt {
                self.emit_system(prompt, index, &kind, time)?;
            }
            if header
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                header.remove("tools");
            }
            if header
                .get("adapterDefaults")
                .and_then(Value::as_object)
                .is_some_and(serde_json::Map::is_empty)
            {
                header.remove("adapterDefaults");
            }
        }
        if let Some(op) = event.get_mut("surfaceOp") {
            if self.head.is_none() {
                return Err(unsupported(
                    "V2 surface before first step cannot acquire a system head without changing chronology",
                ));
            }
            if *op != "append" {
                *op = json!({"op": "replace", "startSeq": op["start"], "endSeq": op["end"]});
            }
        }
        references::remap(&mut event, &kind, &self.mapping)?;
        match kind.as_str() {
            "agent-preset/selected" if event["data"]["agentPreset"] == "code" => {
                event["data"]["agentPreset"] = json!("ptc");
            }
            "tool/code-dispatch-start" => event["type"] = json!("tool/ptc-dispatch-start"),
            "tool/code-dispatch" => event["type"] = json!("tool/ptc-dispatch"),
            "step/start" => {
                let data = &event["data"];
                self.step = Some((positive(data, "turn")?, positive(data, "step")?));
            }
            "step/end" | "turn/end" => self.step = None,
            _ => (),
        }
        let seq = self.events.len() as u64;
        event["seq"] = json!(seq);
        self.mapping.push(seq);
        self.events.push(event);
        if kind == "step/start" && self.head.is_none() {
            self.emit_system(String::new(), index, &kind, time)?;
        }
        Ok(())
    }

    fn emit_system(
        &mut self,
        prompt: String,
        anchor: usize,
        kind: &str,
        time: i64,
    ) -> io::Result<()> {
        let (turn, step) = self
            .step
            .ok_or_else(|| unsupported("V2 request prompt changed outside an open step"))?;
        let identity =
            serde_json::to_vec(&("session-format-v2-to-v3", self.session_id, anchor, kind))?;
        let id = format!("v2-to-v3-system-{:x}", Sha256::digest(identity));
        if self.original_ids.contains(&id) || !self.generated_ids.insert(id.clone()) {
            return Err(unsupported(
                "generated system message id collides with an existing message id",
            ));
        }
        let seq = self.events.len() as u64;
        let content = if prompt.is_empty() {
            json!([])
        } else {
            json!([{"type": "text", "text": prompt}])
        };
        let mut event = json!({
            "type": "system/message", "seq": seq, "time": time,
            "data": {"turn": turn, "step": step, "message": {
                "id": id, "role": "system",
                "source": {"kind": "plugin", "plugin": "@deepseek-ai/dsh-system-prompt"},
                "content": content,
            }},
        });
        if let Some(head) = self.head {
            event["surfaceOp"] = json!({"op": "replace", "startSeq": head, "endSeq": head});
            event["sourceEventSeqs"] = json!([head]);
        } else {
            event["surfaceOp"] = json!("append");
        }
        self.events.push(event);
        self.head = Some(seq);
        self.prompt = prompt;
        Ok(())
    }

    fn observe_messages(&mut self, event: &mut Value, kind: &str) -> io::Result<()> {
        let data = &mut event["data"];
        match kind {
            "user/message" => self.observe_message(data, Some("user"), true),
            "assistant/message" => {
                self.observe_message(&mut data["message"], Some("assistant"), false)
            }
            "tool/result" => self.observe_message(&mut data["message"], Some("user"), false),
            "agent/inbox/spliced" | "session/title-llm-request" => {
                let (key, role) = if kind == "agent/inbox/spliced" {
                    ("inserted", Some("user"))
                } else {
                    ("messages", None)
                };
                let list = data[key]
                    .as_array_mut()
                    .ok_or_else(|| invalid("V2 event must contain an array of messages"))?;
                for message in list {
                    self.observe_message(message, role, true)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn observe_message(
        &mut self,
        message: &mut Value,
        role: Option<&str>,
        rename: bool,
    ) -> io::Result<()> {
        let id = admission::message(message, role)?;
        if self.generated_ids.contains(id) {
            return Err(unsupported(
                "source message id collides with a generated system message id",
            ));
        }
        self.original_ids.insert(id.to_owned());
        let source = &mut message["source"];
        if rename && source["kind"] == "plugin" && source["plugin"] == "tools-code-mode" {
            source["plugin"] = json!("tools-ptc");
        }
        Ok(())
    }
}

fn positive(data: &Value, key: &str) -> io::Result<u64> {
    number(data, key)
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid(format!("invalid positive V2 coordinate {key}")))
}
