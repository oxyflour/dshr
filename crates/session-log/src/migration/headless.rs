use std::io;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{SessionLog, Tail, invalid};

use super::{references, relationships};

/// Reserve the system surface used by Headless without adding model instructions.
pub fn empty_system_message(id: &str, turn: u64, step: u64) -> Value {
    json!({
        "type": "system/message", "surfaceOp": "append",
        "data": {"turn": turn, "step": step, "message": {
            "id": id, "role": "system", "source": {"kind": "system-prompt"}, "content": [],
        }},
    })
}

/// Prepare a standalone V4 session for the pinned Headless runner.
pub fn export_headless(log: &SessionLog) -> io::Result<(SessionLog, bool)> {
    let header = log.header();
    let events = log.events();
    if log.tail() != Tail::Complete {
        return Err(invalid("Headless export requires a complete source log"));
    }
    if !header["cwd"].is_string() {
        return Err(invalid("Headless export requires a recorded workspace"));
    }
    if header["isSeeded"] == true
        || header.get("parentSession").is_some()
        || header.get("origin").is_some()
        || header.get("agentPreset").is_some()
        || events.iter().any(|event| {
            matches!(
                event["type"].as_str(),
                Some("agent-preset/selected" | "subagent/catalog" | "subagent/descriptor")
            )
        })
    {
        return Err(invalid(
            "Headless export requires a standalone session without an agent preset",
        ));
    }
    let first_surface = events
        .iter()
        .position(|event| event.get("surfaceOp").is_some());
    let Some(first_surface) =
        first_surface.filter(|&index| events[index]["type"] != "system/message")
    else {
        relationships::validate_v4_relationships(header, events)?;
        return Ok((
            SessionLog::from_snapshot(header.clone(), events.to_vec())?,
            false,
        ));
    };
    let anchor = events[..first_surface]
        .iter()
        .rposition(|event| event["type"] == "step/start")
        .ok_or_else(|| {
            invalid("cannot add the Headless system message before the first visible event")
        })?;
    let opening = &events[anchor];
    let turn = opening["data"]["turn"]
        .as_u64()
        .ok_or_else(|| invalid("invalid initial turn"))?;
    let step = opening["data"]["step"]
        .as_u64()
        .ok_or_else(|| invalid("invalid initial step"))?;
    let identity = serde_json::to_vec(&("dshr-headless-export", &header["id"], anchor))?;
    let id = format!("dshr-system-{:x}", Sha256::digest(identity));
    let mut head = empty_system_message(&id, turn, step);
    head["seq"] = json!(anchor + 1);
    head["time"] = opening["time"].clone();

    let mut copied = Vec::with_capacity(events.len() + 1);
    let mut mapping = Vec::with_capacity(events.len());
    for (index, source) in events.iter().enumerate() {
        let kind = source["type"]
            .as_str()
            .ok_or_else(|| invalid("missing source event type"))?;
        check_rebase_event(source, kind, &id)?;
        let mut event = source.clone();
        let seq = copied.len() as u64;
        if index > anchor {
            references::remap(&mut event, kind, &mapping)?;
            event["seq"] = json!(seq);
        }
        copied.push(event);
        mapping.push(seq);
        if index == anchor {
            copied.push(head.clone());
        }
    }
    relationships::validate_v4_relationships(header, &copied)?;
    Ok((SessionLog::from_snapshot(header.clone(), copied)?, true))
}

fn check_rebase_event(event: &Value, kind: &str, system_id: &str) -> io::Result<()> {
    // An export with a shifted log has to account for every event's coordinates.
    // This list covers the current standalone Rust runner and its built-in tools.
    if !matches!(
        kind,
        "turn/start"
            | "turn/end"
            | "step/start"
            | "step/end"
            | "user/message"
            | "assistant/message"
            | "assistant/attempt"
            | "request/header"
            | "llm/retry"
            | "llm/retry-started"
            | "tool/call"
            | "tool/result"
            | "todo/write"
            | "session/title"
            | "agent/inbox/spliced"
            | "working-directory/change"
    ) {
        return Err(super::unsupported(format!(
            "cannot add a Headless system message to a log with {kind}"
        )));
    }
    let data = &event["data"];
    if data["id"] == system_id
        || data["message"]["id"] == system_id
        || data["inserted"]
            .as_array()
            .is_some_and(|messages| messages.iter().any(|message| message["id"] == system_id))
    {
        return Err(invalid("prepared system message ID already exists"));
    }
    Ok(())
}
