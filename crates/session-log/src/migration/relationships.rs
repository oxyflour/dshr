use std::collections::{HashMap, HashSet};
use std::io;

use serde_json::Value;

use crate::{invalid, number};

#[cfg(windows)]
mod v4;
#[cfg(windows)]
pub(crate) use v4::validate_v4_relationships;

#[derive(Default)]
pub(super) struct TurnState {
    turn: Option<u64>,
    closed_turns: u64,
    next_step: u64,
    step: Option<u64>,
    next_turn_queued: bool,
    pending: HashMap<String, Call>,
    dispatches: HashMap<String, Dispatch>,
    surface: Vec<u64>,
    protected_head: Option<u64>,
    commands: HashSet<String>,
}

struct Call {
    name: Value,
    arguments: Value,
    started: bool,
}

struct Dispatch {
    root: String,
    parent: String,
    name: Option<Value>,
    arguments: Option<Value>,
    settled: bool,
}

impl TurnState {
    pub(super) fn interrupted_turn(&self, event: &Value) -> Option<u64> {
        self.turn.filter(|turn| {
            self.step.is_none()
                && self.next_turn_queued
                && event["type"] == "turn/start"
                && number(&event["data"], "turn") == turn.checked_add(1)
        })
    }

    pub(super) fn observe_opaque(&mut self) {
        self.next_turn_queued = false;
    }

    pub(super) fn observe(&mut self, event: &Value, prior: &[Value]) -> io::Result<()> {
        self.observe_generation(event, prior, true)
    }

    fn observe_generation(
        &mut self,
        event: &Value,
        prior: &[Value],
        legacy: bool,
    ) -> io::Result<()> {
        let kind = event["type"].as_str().expect("event kind validated");
        let data = &event["data"];
        self.next_turn_queued = kind == "agent/inbox/spliced"
            && data["target"] == "next-turn"
            && data["inserted"]
                .as_array()
                .is_some_and(|messages| !messages.is_empty());
        self.fold_surface(kind, event, prior, legacy)?;
        match kind {
            "turn/start" => {
                let turn = self.closed_turns + 1;
                if self.turn.is_some() || self.step.is_some() || number(data, "turn") != Some(turn)
                {
                    return Err(invalid("turn/start does not open the next turn"));
                }
                self.turn = Some(turn);
                self.next_step = 1;
            }
            "turn/end" => {
                self.require_turn(data)?;
                if self.step.is_some() || !self.pending.is_empty() {
                    return Err(invalid("turn ends with an open step or outstanding tool"));
                }
                if legacy
                    && !matches!(
                        data["reason"]["kind"].as_str(),
                        Some(
                            "completed"
                                | "max-tokens"
                                | "aborted"
                                | "error"
                                | "blocked"
                                | "interrupted"
                                | "forked"
                        )
                    )
                {
                    return Err(invalid("invalid turn/end reason"));
                }
                self.turn = None;
                self.closed_turns += 1;
            }
            "step/start" => {
                self.require_turn(data)?;
                if self.step.is_some() || number(data, "step") != Some(self.next_step) {
                    return Err(invalid("step/start does not open the next step"));
                }
                self.step = Some(self.next_step);
            }
            "step/end" => {
                self.require_step(data)?;
                if !self.pending.is_empty() {
                    return Err(invalid("step ends with outstanding tool calls"));
                }
                self.step = None;
                self.next_step += 1;
            }
            "system/message" | "developer/message" | "assistant/attempt" => {
                self.require_step(data)?
            }
            "assistant/message" => {
                self.require_step(data)?;
                for block in data["message"]["content"]
                    .as_array()
                    .ok_or_else(|| invalid("assistant message has no content array"))?
                {
                    if block["type"] != "tool-call" {
                        continue;
                    }
                    let id = string(block, "id")?;
                    string(block, "name")?;
                    if !block["arguments"].is_string() {
                        return Err(invalid("assistant tool arguments must be a string"));
                    }
                    if self
                        .pending
                        .insert(
                            id.to_owned(),
                            Call {
                                name: block["name"].clone(),
                                arguments: block["arguments"].clone(),
                                started: false,
                            },
                        )
                        .is_some()
                    {
                        return Err(invalid("assistant repeats a pending tool identity"));
                    }
                }
            }
            "tool/call" => {
                self.require_step(data)?;
                let id = string(data, "callId")?;
                let call = self
                    .pending
                    .get_mut(id)
                    .filter(|call| {
                        !call.started
                            && call.name == data["name"]
                            && call.arguments == data["arguments"]
                    })
                    .ok_or_else(|| invalid("tool/call does not match a pending assistant call"))?;
                call.started = true;
            }
            "tool/result" if event["surfaceOp"] == "append" => {
                self.require_step(data)?;
                let message = &data["message"];
                let id = string(message, "toolCallId")?;
                let call = self
                    .pending
                    .remove(id)
                    .ok_or_else(|| invalid("tool result has no pending assistant call"))?;
                if !call.started && !not_started_repair(event, id) {
                    return Err(invalid(
                        "tool result precedes dispatch and is not a recorded repair",
                    ));
                }
            }
            "tool/result" | "request/header" | "request/context" => {
                if self.turn.is_none() {
                    return Err(invalid("event requires an open turn"));
                }
            }
            "tool/ptc-dispatch-start" | "tool/ptc-dispatch" => {
                self.observe_dispatch(data, kind == "tool/ptc-dispatch-start", legacy)?;
            }
            "session/title" | "session/title-llm-request" => {
                validate_title_sources(kind, data, prior)?
            }
            "command/run" => {
                if !self.commands.insert(string(data, "commandId")?.to_owned()) {
                    return Err(invalid("duplicate command id"));
                }
            }
            "command/done" => {
                if !self.commands.contains(string(data, "commandId")?) {
                    return Err(invalid("command/done has no matching command/run"));
                }
                if let Some(reference) = data.get("sourceEventSeq") {
                    let event = previous(prior, reference)?;
                    if data["kind"] != "success"
                        || matches!(event["type"].as_str(), Some("command/run" | "command/done"))
                    {
                        return Err(invalid("invalid command result reference"));
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn require_turn(&self, data: &Value) -> io::Result<()> {
        if self.turn.is_none() || self.turn != number(data, "turn") {
            return Err(invalid("event does not match the open turn"));
        }
        Ok(())
    }

    fn observe_dispatch(&mut self, data: &Value, starting: bool, legacy: bool) -> io::Result<()> {
        if self.turn.is_none() {
            return Err(invalid("PTC dispatch requires an open turn"));
        }
        let id = string(data, "subCallId")?;
        let root = string(data, "rootCallId")?;
        let parent = string(data, "parentCallId")?;
        let name = data.get("name");
        let arguments = data.get("arguments");
        if legacy {
            string(data, "name")?;
            arguments.ok_or_else(|| invalid("missing PTC dispatch arguments"))?;
        }
        if parent != root
            && self
                .dispatches
                .get(parent)
                .is_none_or(|dispatch| dispatch.root != root)
        {
            return Err(invalid("PTC parent does not belong to the dispatch root"));
        }
        if starting {
            if self.dispatches.contains_key(id) {
                return Err(invalid("PTC dispatch repeats a subcall id"));
            }
            self.dispatches.insert(
                id.to_owned(),
                Dispatch {
                    root: root.to_owned(),
                    parent: parent.to_owned(),
                    name: name.cloned(),
                    arguments: arguments.cloned(),
                    settled: false,
                },
            );
        } else {
            let start = self
                .dispatches
                .get_mut(id)
                .filter(|dispatch| {
                    !dispatch.settled
                        && dispatch.root == root
                        && dispatch.parent == parent
                        && dispatch.name.as_ref() == name
                        && dispatch.arguments.as_ref() == arguments
                })
                .ok_or_else(|| invalid("PTC dispatch has no matching start"))?;
            start.settled = true;
        }
        Ok(())
    }

    fn require_step(&self, data: &Value) -> io::Result<()> {
        self.require_turn(data)?;
        if self.step.is_none() || self.step != number(data, "step") {
            return Err(invalid("event does not match the open step"));
        }
        Ok(())
    }

    fn fold_surface(
        &mut self,
        kind: &str,
        event: &Value,
        prior: &[Value],
        legacy: bool,
    ) -> io::Result<()> {
        if !matches!(
            kind,
            "user/message"
                | "system/message"
                | "developer/message"
                | "assistant/message"
                | "tool/result"
        ) {
            if event.get("surfaceOp").is_some() {
                return Err(invalid("log-only event cannot edit the message surface"));
            }
            return Ok(());
        }
        let seq = number(event, "seq").expect("validated sequence");
        let op = &event["surfaceOp"];
        if !legacy
            && kind == "system/message"
            && self.protected_head.is_none()
            && !self.surface.is_empty()
        {
            return Err(invalid("system message requires a protected surface head"));
        }
        if op == "append" {
            if kind == "system/message" && self.protected_head.is_none() {
                if !self.surface.is_empty() {
                    return Err(invalid("system message requires a protected surface head"));
                }
                self.protected_head = Some(seq);
            }
            self.surface.push(seq);
            return Ok(());
        }
        if op["op"] != "replace" {
            return Err(invalid("message requires a supported surface operation"));
        }
        let locate = |field| {
            number(op, field).and_then(|seq| self.surface.iter().position(|source| *source == seq))
        };
        let start = locate("startSeq")
            .ok_or_else(|| invalid("surface replacement start is not visible"))?;
        let end = locate("endSeq")
            .filter(|end| *end >= start)
            .ok_or_else(|| invalid("surface replacement end is not visible"))?;
        let shadowed = &self.surface[start..=end];
        let sources = event["sourceEventSeqs"]
            .as_array()
            .ok_or_else(|| invalid("surface replacement requires source references"))?;
        if shadowed
            .iter()
            .any(|seq| sources.iter().all(|source| source.as_u64() != Some(*seq)))
        {
            return Err(invalid("surface replacement omits a shadowed source"));
        }
        if legacy && kind == "tool/result" {
            let [original] = shadowed else {
                return Err(invalid(
                    "tool/result replacement must rewrite exactly one node",
                ));
            };
            let target = &prior[*original as usize];
            if target["type"] != "tool/result" {
                return Err(invalid(
                    "tool/result replacement must target a current tool/result",
                ));
            }
            let original = &target["data"];
            let replacement = &event["data"];
            if !same_except(original, replacement, "message")
                || !same_except(&original["message"], &replacement["message"], "content")
            {
                return Err(invalid(
                    "tool/result surface replacement may change only content",
                ));
            }
        }
        if self
            .protected_head
            .is_some_and(|head| shadowed.contains(&head))
        {
            if kind != "system/message" || start != end {
                return Err(invalid(
                    "surface replacement shadows the protected system head",
                ));
            }
            self.protected_head = Some(seq);
        }
        self.surface.splice(start..=end, [seq]);
        Ok(())
    }
}

fn same_except(left: &Value, right: &Value, skip: &str) -> bool {
    let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
        return false;
    };
    left.len() == right.len()
        && left
            .iter()
            .all(|(key, value)| key == skip || right.get(key) == Some(value))
}

fn validate_title_sources(kind: &str, data: &Value, prior: &[Value]) -> io::Result<()> {
    let refs = data["messageSeqs"]
        .as_array()
        .ok_or_else(|| invalid("title has no message sequences"))?;
    if kind == "session/title" && refs.is_empty() != (data["source"]["kind"] == "user") {
        return Err(invalid("only a manual title has no message references"));
    }
    let mut seen = HashSet::new();
    for reference in refs {
        let event = previous(prior, reference)?;
        if event["type"] != "user/message"
            || event["data"]["source"]["kind"] != "user"
            || !seen.insert(event["seq"].as_u64())
        {
            return Err(invalid(
                "title references must identify distinct human prompts",
            ));
        }
    }
    Ok(())
}

fn previous<'a>(prior: &'a [Value], reference: &Value) -> io::Result<&'a Value> {
    reference
        .as_u64()
        .filter(|seq| *seq < prior.len() as u64)
        .map(|seq| &prior[seq as usize])
        .ok_or_else(|| invalid("event reference must identify earlier history"))
}

fn string<'a>(data: &'a Value, key: &str) -> io::Result<&'a str> {
    data[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("missing {key}")))
}

fn not_started_repair(event: &Value, call_id: &str) -> bool {
    let message = &event["data"]["message"];
    let error = &event["data"]["error"];
    if error["name"] != "ToolNotStartedError"
        || error["code"] != "TOOL_NOT_STARTED"
        || message["isError"] != true
        || event.get("sourceEventSeqs").is_some()
    {
        return false;
    }
    let id = message["id"].as_str().unwrap_or_default();
    if id.starts_with(&format!("forked-tool-result-{call_id}-")) {
        return true;
    }
    let prefix = format!("interrupted-tool-result-{call_id}-");
    let suffix = id
        .strip_prefix(&prefix)
        .and_then(|seq| seq.parse::<u64>().ok().filter(|n| n.to_string() == seq));
    suffix.is_some_and(|seq| seq < (1 << 53)) && message["content"].as_array().is_some_and(|blocks| blocks.len() == 1
        && blocks[0]["type"] == "text"
        && blocks[0]["text"] == "The tool call was interrupted before the Harness recorded it as started. Retry it if it is still needed.")
}
