mod assistant;
mod catalog;
#[cfg(windows)]
mod headless;
#[cfg(windows)]
pub(crate) mod publish;
mod references;
mod relationships;
mod rewrites;
mod v0;
mod v1;
mod v2;

use std::io;
use std::path::Path;

use serde_json::{Value, json};

use crate::{Encoding, SessionLog, Tail, VERSION, decode_rows, frames, invalid, number};

pub use catalog::ChildCatalogEvidence;
#[cfg(windows)]
pub use headless::{empty_system_message, export_headless};
#[cfg(windows)]
pub use publish::{upgrade_v0, upgrade_v1, upgrade_v2, upgrade_v3};
#[cfg(windows)]
pub(crate) use relationships::validate_v4_relationships;

/// Convert a released V0 log through the adjacent formats with its direct-child evidence.
pub fn migrate_v0(
    bytes: &[u8],
    encoding: Encoding,
    children: &[ChildCatalogEvidence],
) -> io::Result<SessionLog> {
    migrate_source(through_v3(decode_legacy(bytes, encoding, 0)?)?, children)
}

/// Convert a released V1 log through V2 and V3 with its direct-child evidence.
pub fn migrate_v1(
    bytes: &[u8],
    encoding: Encoding,
    children: &[ChildCatalogEvidence],
) -> io::Result<SessionLog> {
    migrate_source(through_v3(decode_legacy(bytes, encoding, 1)?)?, children)
}

/// Convert a released V2 log through V3 using the direct-child evidence from its storage root.
pub fn migrate_v2(
    bytes: &[u8],
    encoding: Encoding,
    children: &[ChildCatalogEvidence],
) -> io::Result<SessionLog> {
    migrate_source(through_v3(decode_legacy(bytes, encoding, 2)?)?, children)
}

/// Convert a released V3 log using the direct-child evidence collected from its storage root.
pub fn migrate_v3(
    bytes: &[u8],
    encoding: Encoding,
    children: &[ChildCatalogEvidence],
) -> io::Result<SessionLog> {
    let source = decode_legacy(bytes, encoding, 3)?;
    migrate_source(source, children)
}

fn migrate_source(
    mut source: SessionLog,
    children: &[ChildCatalogEvidence],
) -> io::Result<SessionLog> {
    let expected_cut = inherited_cut(&source.header, &source.events)?;
    let mut events = Vec::with_capacity(source.events.len() + children.len());
    let mut mapping = Vec::with_capacity(source.events.len());
    let mut state = relationships::TurnState::default();
    for (index, mut event) in source.events.into_iter().enumerate() {
        let source_seq = index as u64;
        let result = (|| {
            let kind = event["type"]
                .as_str()
                .expect("decoded event type")
                .to_owned();
            validate_envelope(&event)?;
            references::expand_source_references(&mut event, source_seq)?;
            let known = known_v3(&kind);
            if known {
                validate_delivery(&event, &source.header, expected_cut as u64, 3)?;
                if let Some(turn) = state.interrupted_turn(&event) {
                    let closing = json!({"type": "turn/end", "seq": events.len(), "time": event["time"],
                        "data": {"turn": turn, "reason": {"kind": "interrupted"}}});
                    state.observe(&closing, &events)?;
                    events.push(closing);
                }
                if events.len() != index {
                    references::remap(&mut event, &kind, &mapping)?;
                }
                rewrites::rewrite(&mut event, &kind)?;
                assistant::verify(&event, &kind)?;
                event["seq"] = json!(events.len());
                state.observe(&event, &events)?;
            } else if event["ignorable"] == true {
                event["type"] = json!(format!("plugin:{kind}"));
                state.observe_opaque();
            } else {
                return Err(unsupported(format!(
                    "required V3 event type {kind:?} is unknown"
                )));
            }
            let destination_seq = events.len() as u64;
            event["seq"] = json!(destination_seq);
            mapping.push(destination_seq);
            events.push(event);
            Ok::<_, io::Error>(())
        })();
        result
            .map_err(|error| io::Error::new(error.kind(), format!("V3 event {index}: {error}")))?;
    }
    let cut = if source.header["isSeeded"] == true {
        mapping[expected_cut] as usize
    } else {
        0
    };
    catalog::complete(&source.header, &mut events, cut, children)?;
    source.header["version"] = json!(VERSION);
    Ok(SessionLog {
        header: source.header,
        events,
        tail: Tail::Complete,
    })
}

fn decode_legacy(bytes: &[u8], encoding: Encoding, version: u64) -> io::Result<SessionLog> {
    if version <= 1 {
        return v1::decode(bytes, encoding, version);
    }
    let log = match encoding {
        Encoding::Jsonl => decode_rows(bytes, false, |header| validate_header(header, version)),
        Encoding::Zstandard => {
            let (plain, incomplete) = frames::decode(bytes)?;
            decode_rows(&plain, incomplete, |header| {
                validate_header(header, version)
            })
        }
    }?;
    if log.tail != Tail::Complete {
        return Err(invalid(format!(
            "V{version} migration source has an incomplete record or frame"
        )));
    }
    Ok(log)
}

fn through_v3(source: SessionLog) -> io::Result<SessionLog> {
    if source.header["version"] == 2 {
        v2::to_v3(source)
    } else {
        Ok(source)
    }
}

pub(crate) fn validate_header(header: &Value, version: u64) -> io::Result<()> {
    let Some(fields) = header.as_object() else {
        return Err(invalid("legacy session header must be an object"));
    };
    if header["type"] != "session" || number(header, "version") != Some(version) {
        return Err(unsupported(format!(
            "expected a format v{version} session header"
        )));
    }
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "type"
                | "version"
                | "id"
                | "createdAt"
                | "isSeeded"
                | "delegationDepth"
                | "cwd"
                | "parentSession"
                | "origin"
                | "agentPreset"
        )
    }) || header["id"].as_str().is_none()
        || number(header, "createdAt").is_none()
        || number(header, "delegationDepth").is_none()
        || header["isSeeded"].as_bool().is_none()
        || fields
            .get("cwd")
            .is_some_and(|cwd| cwd.as_str().is_none_or(|cwd| !Path::new(cwd).is_absolute()))
        || fields
            .get("origin")
            .is_some_and(|origin| origin != "subagent")
        || ["parentSession", "agentPreset"]
            .iter()
            .any(|name| fields.get(*name).is_some_and(|field| !field.is_string()))
    {
        return Err(invalid("invalid legacy session metadata"));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn current_header(mut header: Value, version: u64) -> io::Result<Value> {
    header = if version <= 1 {
        v1::normalize_header(header, version)?.0
    } else {
        validate_header(&header, version)?;
        header
    };
    header["version"] = json!(VERSION);
    Ok(header)
}

pub(crate) fn inherited_cut(header: &Value, events: &[Value]) -> io::Result<usize> {
    let cut = events.iter().rposition(|event| {
        event["type"] == "session/end-seed" && event["data"]["inherited"] == true
    });
    match (header["isSeeded"].as_bool(), cut) {
        (Some(true), Some(cut)) => Ok(cut),
        (Some(false), None) => Ok(0),
        _ => Err(invalid(
            "session inheritance does not match its end-seed marker",
        )),
    }
}

pub(crate) fn validate_envelope(event: &Value) -> io::Result<()> {
    let keys = event.as_object().expect("decoded event envelope").keys();
    if keys.into_iter().any(|key| {
        !matches!(
            key.as_str(),
            "type" | "seq" | "time" | "data" | "ignorable" | "sourceEventSeqs" | "surfaceOp"
        )
    }) || event.get("ignorable").is_some_and(|flag| flag != true)
    {
        return Err(invalid("invalid released event envelope"));
    }
    Ok(())
}

fn validate_delivery(
    event: &Value,
    header: &Value,
    cut: u64,
    source_version: u64,
) -> io::Result<()> {
    if event["type"] != "session-log-deepseek/delivery-accepted" {
        return Ok(());
    }
    let data = &event["data"];
    if !data.is_object() {
        return Err(invalid("delivery marker must be an object"));
    }
    let version = data
        .get("sessionFormatVersion")
        .map_or(Some(0), |_| number(data, "sessionFormatVersion"))
        .ok_or_else(|| invalid("invalid delivery generation"))?;
    if version == source_version + 1 {
        return Err(unsupported(format!(
            "a V{source_version} delivery marker claims the target generation"
        )));
    }
    if version != source_version {
        return Ok(());
    }
    let seq = event["seq"].as_u64().expect("decoded sequence");
    let own = data["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("delivery marker has no session id"))?;
    if number(data, "throughSeq").is_none_or(|through| through >= seq)
        || (header["id"] != own && (header.get("parentSession").is_none() || seq >= cut))
    {
        return Err(invalid(format!(
            "invalid ownership or coordinate for V{source_version} delivery marker"
        )));
    }
    Ok(())
}

fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

fn known_v3(kind: &str) -> bool {
    matches!(
        kind,
        "agent-preset/selected"
            | "agent/inbox/spliced"
            | "approval/asked"
            | "approval/decided"
            | "approval/policy"
            | "assistant/attempt"
            | "assistant/message"
            | "command/done"
            | "command/run"
            | "compaction/end"
            | "compaction/prune"
            | "compaction/start"
            | "compaction/summary"
            | "deliverables/presented"
            | "feedback/message-delete"
            | "feedback/message-put"
            | "feedback/record"
            | "goal/change"
            | "hook/invoked"
            | "hook/result"
            | "image/offload"
            | "llm/retry"
            | "llm/retry-started"
            | "model/selection"
            | "permission/preset"
            | "plan/mode"
            | "request/context"
            | "request/header"
            | "sandbox/mode"
            | "schedule/change"
            | "session-log-deepseek/delivery-accepted"
            | "session/end-seed"
            | "session/title"
            | "session/title-llm-request"
            | "step/end"
            | "step/start"
            | "subagent/catalog"
            | "subagent/descriptor"
            | "subagent/model-selection-policy"
            | "system/message"
            | "team/member"
            | "team/message/delivered"
            | "team/message/queued"
            | "team/task"
            | "todo/write"
            | "tool-workflow/agent-end"
            | "tool-workflow/agent-start"
            | "tool-workflow/run-end"
            | "tool-workflow/run-start"
            | "tool/call"
            | "tool/ptc-dispatch"
            | "tool/ptc-dispatch-start"
            | "tool/result"
            | "turn/end"
            | "turn/start"
            | "user/message"
            | "web/deepseek-search-llm-request"
            | "workspace/changes"
    )
}

#[cfg(windows)]
pub(crate) fn known_v4(kind: &str) -> bool {
    known_v3(kind)
        || matches!(
            kind,
            "developer/message"
                | "job/registered"
                | "job/settled"
                | "team/mode"
                | "working-directory/change"
        )
}

#[cfg(windows)]
pub(crate) fn decode_references(event: &mut Value, seq: u64) -> io::Result<()> {
    references::expand_source_references(event, seq)
}
