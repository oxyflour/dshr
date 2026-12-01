use std::borrow::Cow;
use std::io;

use serde_json::Value;

use crate::migration::{
    decode_references, known_v4, validate_envelope, validate_header, validate_v4_relationships,
};
use crate::{
    Encoding, SessionLog, Tail, VERSION, frames, invalid, measure_read, number, valid_event,
};

pub(crate) struct ResumeScan {
    pub log: SessionLog,
    pub repair: Option<RepairBoundary>,
}

pub(crate) struct RepairBoundary {
    pub bytes: usize,
    pub committed_events: usize,
}

pub(crate) fn scan(bytes: &[u8], encoding: Encoding) -> io::Result<ResumeScan> {
    let frames = (encoding == Encoding::Zstandard)
        .then(|| measure_read!(DecodeFrames, frames::decode_with_layout(bytes)))
        .transpose()?;
    let plaintext = frames
        .as_ref()
        .map_or(bytes, |frames| frames.plaintext.as_slice());
    let header_end = plaintext
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .ok_or_else(|| invalid("session log is missing a complete header"))?;
    let header: Value = serde_json::from_slice(&plaintext[..header_end])
        .map_err(|error| invalid(format!("invalid session header JSON: {error}")))?;
    validate_header(&header, VERSION)?;
    let mut scanner = Scanner {
        header,
        events: Vec::new(),
        committed: header_end,
        issue: None,
    };
    let (tail, repair) = measure_read!(
        DecodeRows,
        scan_rows(&mut scanner, frames.as_ref(), plaintext, header_end)
    )?;
    measure_read!(
        ValidateEvents,
        scanner.events.iter().try_for_each(validate_stored_event)
    )?;
    measure_read!(
        ValidateRelationships,
        validate_v4_relationships(&scanner.header, &scanner.events)
    )?;
    Ok(ResumeScan {
        log: SessionLog {
            header: scanner.header,
            events: scanner.events,
            tail,
        },
        repair,
    })
}

fn scan_rows(
    scanner: &mut Scanner,
    frames: Option<&frames::DecodedFrames>,
    plaintext: &[u8],
    header_end: usize,
) -> io::Result<(Tail, Option<RepairBoundary>)> {
    Ok(match frames {
        None => {
            scanner.rows(&plaintext[header_end..])?;
            let tail = if scanner.issue.is_some() {
                Tail::InvalidRecords
            } else if scanner.committed < plaintext.len() {
                Tail::IncompleteRecord
            } else {
                Tail::Complete
            };
            let repair = (tail != Tail::Complete).then_some(RepairBoundary {
                bytes: scanner.committed,
                committed_events: scanner.events.len(),
            });
            (tail, repair)
        }
        Some(frames) => {
            let complete = frames
                .torn
                .as_ref()
                .map_or(plaintext.len(), |torn| torn.plaintext_offset);
            scanner.rows(&plaintext[header_end..complete])?;
            require_complete_frames(scanner, complete)?;
            if let Some(torn) = &frames.torn {
                let repair = RepairBoundary {
                    bytes: torn.offset,
                    committed_events: scanner.events.len(),
                };
                scanner.rows(&plaintext[complete..])?;
                (Tail::IncompleteFrame, Some(repair))
            } else {
                (Tail::Complete, None)
            }
        }
    })
}

/// Recover only physical fragments of an immutable historical generation.
pub(crate) fn legacy_prefix(bytes: &[u8], encoding: Encoding) -> io::Result<Cow<'_, [u8]>> {
    let data = match encoding {
        Encoding::Jsonl => Cow::Borrowed(bytes),
        Encoding::Zstandard => {
            let frames = frames::decode_with_layout(bytes)?;
            let complete = frames
                .torn
                .as_ref()
                .map_or(frames.plaintext.len(), |torn| torn.plaintext_offset);
            if !frames.plaintext[..complete].ends_with(b"\n") {
                return Err(invalid(
                    "corrupt complete Zstandard frame contains a partial record",
                ));
            }
            Cow::Owned(frames.plaintext)
        }
    };
    let end = data
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .ok_or_else(|| invalid("session log is missing a complete header"))?;
    Ok(match data {
        Cow::Borrowed(bytes) => Cow::Borrowed(&bytes[..end]),
        Cow::Owned(mut bytes) => {
            bytes.truncate(end);
            Cow::Owned(bytes)
        }
    })
}

struct Scanner {
    header: Value,
    events: Vec<Value>,
    committed: usize,
    issue: Option<io::Error>,
}

impl Scanner {
    fn rows(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut end = self.committed;
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let Some(record) = line.strip_suffix(b"\n") else {
                break;
            };
            end += line.len();
            let mut event: Value = match serde_json::from_slice(record) {
                Ok(event) => event,
                Err(error) => {
                    self.issue.get_or_insert_with(|| {
                        invalid(format!("invalid JSON record ending at byte {end}: {error}"))
                    });
                    continue;
                }
            };
            check_admission(&event)?;
            let closes_turn = event["type"] == "turn/end";
            if self.issue.is_none() {
                let seq = self.events.len() as u64;
                let decoded = if valid_event(&event, seq) {
                    validate_envelope(&event).and_then(|()| decode_references(&mut event, seq))
                } else {
                    Err(invalid(format!(
                        "invalid event envelope or sequence ending at byte {end}"
                    )))
                };
                match decoded {
                    Ok(()) => {
                        self.events.push(event);
                        self.committed = end;
                    }
                    Err(error) => self.issue = Some(error),
                }
            }
            if closes_turn && let Some(error) = self.issue.take() {
                return Err(invalid(format!(
                    "corrupt committed history before or at turn/end: {error}"
                )));
            }
        }
        Ok(())
    }
}

fn require_complete_frames(scanner: &Scanner, end: usize) -> io::Result<()> {
    if scanner.committed != end {
        return Err(invalid(
            "complete Zstandard frames contain an incomplete or invalid JSONL record",
        ));
    }
    Ok(())
}

fn check_admission(event: &Value) -> io::Result<()> {
    let Some(kind) = event["type"].as_str() else {
        return Ok(());
    };
    if matches!(kind, "tool/code-dispatch-start" | "tool/code-dispatch")
        && event["ignorable"] != true
    {
        return Err(unsupported(format!("retired V4 event type {kind:?}")));
    }
    let data = &event["data"];
    match kind {
        "request/header" => {
            let header = &data["header"];
            if !header.is_object() || header.get("system").is_some() {
                return Err(invalid(
                    "V4 request/header requires an object and rejects retired header.system",
                ));
            }
            if header["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|tool| {
                    tool.get("deferLoading")
                        .is_some_and(|deferred| deferred != true)
                })
            }) {
                return Err(invalid("V4 tool deferLoading must be true when present"));
            }
        }
        "user/message" => message(data, false)?,
        "system/message" | "assistant/message" | "tool/result" | "developer/message" => {
            let value = &data["message"];
            message(value, kind == "developer/message")?;
            match kind {
                "tool/result" => {
                    let id = value["toolCallId"].as_str().filter(|id| !id.is_empty());
                    if value["role"] != "tool"
                        || !nonempty(&value["id"])
                        || id.is_none()
                        || value["source"]["callId"].as_str() != id
                        || value["source"]["kind"] != "tool"
                        || !value["content"].is_array()
                        || value.get("isError").is_some_and(|flag| !flag.is_boolean())
                        || (data.get("error").is_some() && value["isError"] != true)
                    {
                        return Err(invalid("invalid first-class V4 tool result"));
                    }
                    fork_result(event, value, id.expect("validated call id"))?;
                }
                "system/message" | "developer/message" => {
                    let role = if kind == "system/message" {
                        "system"
                    } else {
                        "developer"
                    };
                    if value["role"] != role
                        || !nonempty(&value["id"])
                        || !value["content"].is_array()
                        || number(data, "turn").is_none_or(|turn| turn == 0)
                        || number(data, "step").is_none_or(|step| step == 0)
                    {
                        return Err(invalid(format!("invalid V4 {kind} fields")));
                    }
                    if kind == "developer/message" {
                        developer_fields(data, value)?;
                    } else {
                        system_blocks(&value["content"])?;
                    }
                }
                _ => (),
            }
        }
        "agent/inbox/spliced" | "session/title-llm-request" => {
            let values = if kind == "agent/inbox/spliced" {
                &data["inserted"]
            } else {
                &data["messages"]
            };
            for value in values.as_array().into_iter().flatten() {
                message(value, false)?;
            }
        }
        "compaction/summary" => {
            blocks(&data["summary"], false)?;
            blocks(&data["rawOutput"], false)?;
        }
        "team/message/queued" => blocks(&data["message"]["content"], false)?,
        "tool/ptc-dispatch" => blocks(&data["content"], false)?,
        _ => (),
    }
    if matches!(kind, "assistant/message" | "assistant/attempt") {
        for record in data["stream"].as_array().into_iter().flatten() {
            if record["type"] != "chunk" {
                continue;
            }
            let chunk = &record["chunk"];
            if chunk["type"] == "block-start" {
                block_type(&chunk["blockType"], false)?;
            } else if chunk["type"] == "block-end" {
                block_type(&chunk["block"]["type"], false)?;
            }
        }
    }
    Ok(())
}

/// Validate logical events before the writable backend encodes them.
pub(crate) fn validate_write_event(event: &Value) -> io::Result<()> {
    if !number(event, "seq").is_some_and(|seq| valid_event(event, seq)) {
        return Err(invalid("invalid event envelope for append"));
    }
    validate_envelope(event)?;
    check_admission(event)?;
    if event.get("sourceEventSeqs").is_some() {
        let mut references = std::collections::HashSet::new();
        let seq = number(event, "seq").expect("validated write sequence");
        let valid = event["sourceEventSeqs"].as_array().is_some_and(|values| {
            values.iter().all(|value| {
                value
                    .as_u64()
                    .is_some_and(|source| source < seq && references.insert(source))
            })
        });
        if !valid {
            return Err(invalid(
                "source references must be unique earlier event sequences",
            ));
        }
    }
    validate_stored_event(event)
}

fn validate_stored_event(event: &Value) -> io::Result<()> {
    let kind = event["type"].as_str().expect("decoded event type");
    if !known_v4(kind) {
        return if event["ignorable"] == true {
            Ok(())
        } else {
            Err(unsupported(format!(
                "unsupported required V4 event type {kind:?}"
            )))
        };
    }
    let data = &event["data"];
    let message_role = match kind {
        "user/message" => Some("user"),
        "system/message" => Some("system"),
        "developer/message" => Some("developer"),
        "assistant/message" => Some("assistant"),
        "tool/result" => Some("tool"),
        _ => None,
    };
    if let Some(role) = message_role {
        validate_surface(event, kind)?;
        let message = if role == "user" {
            data
        } else {
            &data["message"]
        };
        let source = &message["source"];
        if message["role"] != role
            || !nonempty(&message["id"])
            || !message["content"].is_array()
            || !nonempty(&source["kind"])
            || source["kind"] == "plugin"
            || (role == "system" && source["kind"] != "system-prompt")
            || (role == "assistant"
                && (source["kind"] != "model"
                    || !nonempty(&source["provider"])
                    || !nonempty(&source["model"])))
        {
            return Err(invalid(format!(
                "invalid {role} message identity, source or content"
            )));
        }
    } else if event.get("surfaceOp").is_some() || event.get("sourceEventSeqs").is_some() {
        return Err(invalid("log-only event cannot carry surface metadata"));
    }
    if kind == "request/header" {
        if data["reason"] == "fallback" {
            return Err(unsupported("retired V4 request/header fallback reason"));
        }
        let header = &data["header"];
        if header["tools"].as_array().is_some_and(Vec::is_empty)
            || header["adapterDefaults"]
                .as_object()
                .is_some_and(serde_json::Map::is_empty)
        {
            return Err(invalid(
                "request/header must omit empty tools and adapter defaults",
            ));
        }
    }
    if matches!(kind, "agent/inbox/spliced" | "session/title-llm-request") && data.is_object() {
        let field = if kind == "agent/inbox/spliced" {
            "inserted"
        } else {
            "messages"
        };
        if data[field].as_array().is_none_or(|messages| {
            messages.iter().any(|message| {
                !nonempty(&message["source"]["kind"]) || message["source"]["kind"] == "plugin"
            })
        }) {
            return Err(invalid(format!(
                "{kind} requires messages with producer sources"
            )));
        }
    }
    Ok(())
}

fn validate_surface(event: &Value, kind: &str) -> io::Result<()> {
    if event.get("sourceEventSeqs").is_some_and(|refs| {
        kind == "assistant/message" || refs.as_array().is_none_or(Vec::is_empty)
    }) {
        return Err(invalid("invalid message surface source references"));
    }
    let operation = &event["surfaceOp"];
    if operation == "append" {
        return Ok(());
    }
    let seq = number(event, "seq").expect("decoded event sequence");
    if operation["op"] != "replace"
        || operation.as_object().is_none_or(|op| op.len() != 3)
        || ["startSeq", "endSeq"]
            .into_iter()
            .any(|field| number(operation, field).is_none_or(|ref_seq| ref_seq >= seq))
    {
        return Err(invalid(
            "message requires an append or a replacement of earlier events",
        ));
    }
    Ok(())
}

fn developer_fields(data: &Value, value: &Value) -> io::Result<()> {
    let source = &value["source"]["kind"];
    let additions = value["content"]
        .as_array()
        .expect("validated content")
        .iter()
        .any(|block| block["type"] == "tool-addition");
    let valid_header = if additions {
        number(data, "headerSeq").is_some()
    } else {
        data.get("headerSeq").is_none()
    };
    if !nonempty(source) || source == "plugin" || !valid_header {
        return Err(invalid(
            "developer message requires a producer source and headerSeq only for tool additions",
        ));
    }
    Ok(())
}

fn system_blocks(content: &Value) -> io::Result<()> {
    for block in content.as_array().expect("validated system content") {
        let valid = match block["type"].as_str().filter(|tag| !tag.is_empty()) {
            Some("text" | "reasoning") => block["text"].is_string(),
            Some("tool-call") => {
                nonempty(&block["id"]) && nonempty(&block["name"]) && block["arguments"].is_string()
            }
            Some("image") => system_image(&block["attachment"]),
            Some(_) => true,
            None => false,
        };
        if !valid {
            return Err(invalid("invalid V4 system message content block"));
        }
    }
    Ok(())
}

fn system_image(attachment: &Value) -> bool {
    let has_dimensions = |image| {
        ["width", "height"]
            .into_iter()
            .all(|axis| number(image, axis).is_some_and(|n| n > 0))
    };
    nonempty(&attachment["attachmentId"])
        && matches!(
            attachment["mediaType"].as_str(),
            Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
        )
        && number(attachment, "bytes").is_some()
        && has_dimensions(attachment)
        && attachment.get("name").is_none_or(Value::is_string)
        && attachment
            .get("originalDimensions")
            .is_none_or(has_dimensions)
}

fn fork_result(row: &Value, message: &Value, call_id: &str) -> io::Result<()> {
    let id = message["id"].as_str().expect("validated tool message id");
    let error = &row["data"]["error"];
    if error["code"] != "TOOL_NOT_STARTED" || !id.starts_with("forked-tool-result-") {
        return Ok(());
    }
    let prefix = format!("forked-tool-result-{call_id}-");
    let suffix = id.strip_prefix(&prefix).unwrap_or("");
    let seq = suffix
        .parse::<u64>()
        .ok()
        .filter(|seq| *seq <= crate::MAX_SAFE_INTEGER && seq.to_string() == suffix);
    let event_seq = number(row, "seq");
    let op = &row["surfaceOp"];
    let valid_identity = if op["op"] == "replace" {
        seq.zip(event_seq).is_some_and(|(original, current)| original < current
            && matches!(row["sourceEventSeqs"].as_array().map(Vec::as_slice), Some([source]) if source.as_u64() == Some(original)))
    } else {
        seq.is_some() && seq == event_seq && op == "append" && row.get("sourceEventSeqs").is_none()
    };
    if !valid_identity
        || error["name"] != "ToolNotStartedError"
        || message["isError"] != true
        || !matches!(message["content"].as_array().map(Vec::as_slice), Some([block]) if block["type"] == "text" && block["text"].is_string())
    {
        return Err(invalid("invalid V4 not-started fork result"));
    }
    Ok(())
}

fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

fn message(value: &Value, developer: bool) -> io::Result<()> {
    if value["source"]["kind"] == "plugin" {
        return Err(invalid("V4 message rejects retired plugin source"));
    }
    if !developer && value["role"] == "developer" {
        return Err(invalid("V4 developer role requires developer/message"));
    }
    blocks(&value["content"], developer)
}

fn blocks(content: &Value, developer: bool) -> io::Result<()> {
    for block in content.as_array().into_iter().flatten() {
        block_type(&block["type"], developer)?;
        if matches!(
            block["type"].as_str(),
            Some("tool-addition" | "tool-removal")
        ) && (!nonempty(&block["toolName"])
            || (block["type"] == "tool-addition" && block.get("tool").is_some()))
        {
            return Err(invalid("invalid V4 developer tool-change block"));
        }
    }
    Ok(())
}

fn block_type(kind: &Value, developer: bool) -> io::Result<()> {
    match kind.as_str() {
        Some("tool-result") => Err(invalid("V4 content rejects retired tool-result wrapper")),
        Some("tool-addition" | "tool-removal") if !developer => {
            Err(invalid("V4 tool changes require developer role"))
        }
        _ => Ok(()),
    }
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|value| !value.is_empty())
}
