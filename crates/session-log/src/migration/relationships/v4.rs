use std::collections::HashSet;
use std::io;

use serde_json::Value;

use crate::{VERSION, invalid, number};

use super::super::{catalog, inherited_cut};
use super::{TurnState, previous, string};

pub(crate) fn validate_v4_relationships(header: &Value, events: &[Value]) -> io::Result<()> {
    let cut = inherited_cut(header, events)?;
    let mut state = History {
        orphan_compactions: orphan_compactions(events),
        ..History::default()
    };
    let mut child_ids = HashSet::new();
    let mut child_names = HashSet::new();
    for (index, event) in events.iter().enumerate() {
        let kind = event["type"].as_str().expect("decoded event type");
        let data = &event["data"];
        match kind {
            "session-log-deepseek/delivery-accepted" => {
                validate_delivery(header, event, index, cut)?
            }
            "subagent/catalog" if index >= cut => {
                let (id, name) = catalog_identity(data)?;
                if !child_ids.insert(id) || name.is_some_and(|name| !child_names.insert(name)) {
                    return Err(invalid("duplicate child ID or name in subagent catalog"));
                }
            }
            _ => (),
        }
        state.observe(kind, event, &events[..index])?;
    }
    Ok(())
}

fn validate_delivery(header: &Value, event: &Value, index: usize, cut: usize) -> io::Result<()> {
    let data = &event["data"];
    if !data.is_object() {
        return Err(invalid("delivery marker requires an object"));
    }
    let version = if data.get("sessionFormatVersion").is_some() {
        number(data, "sessionFormatVersion")
            .ok_or_else(|| invalid("invalid delivery generation"))?
    } else {
        0
    };
    if version == VERSION {
        let id = string(data, "sessionId")?;
        if number(data, "throughSeq").is_none_or(|seq| seq >= index as u64)
            || (index >= cut && header["id"] != id)
        {
            return Err(invalid("invalid V4 delivery coordinate or session owner"));
        }
    }
    Ok(())
}

fn catalog_identity(data: &Value) -> io::Result<(&str, Option<&str>)> {
    if data["version"] != 3 {
        return Ok((catalog::validate(data)?, data["name"].as_str()));
    }
    let id = data["childId"]
        .as_str()
        .ok_or_else(|| invalid("catalog fact lacks its child id"))?;
    let name = string(data, "name")?;
    if !matches!(data["mode"].as_str(), Some("continuable" | "external"))
        || (data["mode"] == "continuable" && !data["label"].is_string())
        || data.get("label").is_some_and(|label| !label.is_string())
        || number(data, "childCreatedAt").is_none()
        || name == "lead"
        || name.len() > 32
        || !name.as_bytes()[0].is_ascii_lowercase()
        || name
            .bytes()
            .any(|byte| !byte.is_ascii_lowercase() && !byte.is_ascii_digit() && byte != b'-')
    {
        return Err(invalid("invalid native subagent catalog fact"));
    }
    Ok((id, Some(name)))
}

#[derive(Default)]
struct History<'a> {
    turn: TurnState,
    provider: Option<&'a Value>,
    retries: Vec<&'a Value>,
    started_retries: HashSet<(&'a str, u64)>,
    compaction: Option<Compaction<'a>>,
    orphan_compactions: HashSet<usize>,
}

struct Compaction<'a> {
    id: &'a str,
    command: Option<&'a Value>,
    turn: Option<u64>,
    seq: usize,
    summarized: bool,
}

impl<'a> History<'a> {
    fn observe(&mut self, kind: &str, event: &'a Value, prior: &[Value]) -> io::Result<()> {
        if !matches!(
            kind,
            "system/message"
                | "developer/message"
                | "user/message"
                | "assistant/message"
                | "tool/result"
                | "assistant/attempt"
                | "turn/start"
                | "turn/end"
                | "step/start"
                | "step/end"
                | "tool/call"
                | "request/header"
                | "request/context"
                | "tool/ptc-dispatch-start"
                | "tool/ptc-dispatch"
                | "llm/retry"
                | "llm/retry-started"
                | "session/title"
                | "session/title-llm-request"
                | "command/run"
                | "command/done"
                | "compaction/start"
                | "compaction/summary"
                | "compaction/end"
                | "compaction/prune"
                | "session/end-seed"
        ) {
            return Ok(());
        }
        let data = &event["data"];
        if !data.is_object() {
            return Err(invalid(format!("{kind} data requires an object")));
        }
        if matches!(kind, "turn/start" | "turn/end")
            && self
                .compaction
                .as_ref()
                .is_some_and(|state| !self.orphan_compactions.contains(&state.seq))
        {
            return Err(invalid("turn boundary crosses an open compaction"));
        }
        self.turn.observe_generation(event, prior, false)?;
        match kind {
            "developer/message" => developer_tools(data, prior)?,
            "request/header" => {
                let config = &data["header"]["config"];
                if !config.is_object() {
                    return Err(invalid("request/header requires a config object"));
                }
                self.provider = config.get("provider");
            }
            "llm/retry" | "llm/retry-started" => self.retry(kind, data)?,
            "session/title" if !data["source"].is_object() => {
                return Err(invalid("title requires a source object"));
            }
            "session/title-llm-request" => title_request(data)?,
            "compaction/start" | "compaction/summary" | "compaction/end" | "compaction/prune" => {
                self.compact(kind, data, prior.len())?;
            }
            "user/message"
                if event["surfaceOp"] != "append"
                    && data["source"]["kind"] == "compact-checkpoint" =>
            {
                self.compaction_owner(&data["source"])?;
            }
            "session/end-seed" => self.compaction = None,
            _ => (),
        }
        Ok(())
    }

    fn retry(&mut self, kind: &str, data: &'a Value) -> io::Result<()> {
        let id = string(data, "retryId")?;
        let attempt = number(data, "retry").ok_or_else(|| invalid("invalid retry attempt"))?;
        if kind == "llm/retry-started" {
            let scheduled = self
                .retries
                .iter()
                .find(|other| other["retryId"] == id && other["retry"] == attempt)
                .ok_or_else(|| invalid("retry start has no scheduled attempt"))?;
            if scheduled.get("turn") != data.get("turn")
                || scheduled.get("step") != data.get("step")
                || !self.started_retries.insert((id, attempt))
            {
                return Err(invalid(
                    "retry start repeats or changes its scheduled coordinates",
                ));
            }
            return Ok(());
        }
        self.turn.require_turn(data)?;
        if number(data, "step") != Some(self.turn.step.unwrap_or(self.turn.next_step - 1))
            || data.get("provider") != self.provider
        {
            return Err(invalid(
                "retry does not match the current step or request provider",
            ));
        }
        let prior = self.retries.iter().rev().find(|other| {
            ["turn", "step", "provider", "policyKey"]
                .into_iter()
                .all(|field| other.get(field) == data.get(field))
        });
        let expected = prior.and_then(|other| number(other, "retry")).unwrap_or(0) + 1;
        if attempt != expected
            || prior.map_or_else(
                || self.retries.iter().any(|other| other["retryId"] == id),
                |other| other["retryId"] != id,
            )
        {
            return Err(invalid(
                "retry must preserve its policy identity and attempt sequence",
            ));
        }
        self.retries.push(data);
        Ok(())
    }

    fn compact(&mut self, kind: &str, data: &'a Value, seq: usize) -> io::Result<()> {
        if matches!(kind, "compaction/summary" | "compaction/prune") {
            self.check_span(data)?;
            if kind == "compaction/prune" {
                return Ok(());
            }
        }
        if kind == "compaction/start" {
            let turn = match data.get("turn") {
                Some(Value::Null) => None,
                _ => Some(number(data, "turn").ok_or_else(|| invalid("invalid compaction turn"))?),
            };
            if self.compaction.is_some() || turn != self.turn.turn {
                return Err(invalid("compaction overlaps another or has the wrong turn"));
            }
            self.compaction = Some(Compaction {
                id: string(data, "compactionId")?,
                command: data.get("sourceCommandId"),
                turn,
                seq,
                summarized: false,
            });
            return Ok(());
        }
        let current_turn = self.turn.turn;
        let state = self.compaction_owner(data)?;
        if state.turn != current_turn {
            return Err(invalid("compaction does not match the current turn"));
        }
        if kind == "compaction/summary" {
            if state.summarized {
                return Err(invalid("compaction repeats its summary"));
            }
            state.summarized = true;
        } else {
            let same_turn = if let Some(turn) = state.turn {
                number(data, "turn") == Some(turn)
            } else {
                data.get("turn") == Some(&Value::Null)
            };
            if !same_turn || (!state.summarized && data.get("error").is_none()) {
                return Err(invalid(
                    "compaction end changes owner or has no successful summary",
                ));
            }
            self.compaction = None;
        }
        Ok(())
    }

    fn compaction_owner(&mut self, data: &Value) -> io::Result<&mut Compaction<'a>> {
        self.compaction
            .as_mut()
            .filter(|state| {
                data["compactionId"] == state.id && data.get("sourceCommandId") == state.command
            })
            .ok_or_else(|| invalid("event has no matching compaction start"))
    }

    fn check_span(&self, data: &Value) -> io::Result<()> {
        let range = &data["shadowedRange"];
        let surface = &self.turn.surface;
        let locate =
            |key| number(range, key).and_then(|seq| surface.iter().position(|event| *event == seq));
        let start =
            locate("start").ok_or_else(|| invalid("compaction range start is not visible"))?;
        let end = locate("end")
            .filter(|end| *end >= start)
            .ok_or_else(|| invalid("compaction range end is not visible"))?;
        let span = &surface[start..=end];
        let refs = data["shadowedSeqs"]
            .as_array()
            .ok_or_else(|| invalid("compaction requires shadowed sequences"))?;
        if refs.len() != span.len()
            || refs
                .iter()
                .zip(span)
                .any(|(left, right)| left.as_u64() != Some(*right))
            || self
                .turn
                .protected_head
                .is_some_and(|head| span.contains(&head))
        {
            return Err(invalid(
                "compaction span does not match the surface or includes the protected system head",
            ));
        }
        Ok(())
    }
}

fn orphan_compactions(events: &[Value]) -> HashSet<usize> {
    let mut active = None;
    let mut orphaned = HashSet::new();
    for (seq, event) in events.iter().enumerate() {
        match event["type"].as_str() {
            Some("compaction/start") => active = Some(seq),
            Some("compaction/end") => active = None,
            Some("session/end-seed") => orphaned.extend(active.take()),
            _ => (),
        }
    }
    orphaned
}

fn developer_tools(data: &Value, prior: &[Value]) -> io::Result<()> {
    let Some(reference) = data.get("headerSeq") else {
        return Ok(());
    };
    let header = previous(prior, reference)?;
    if header["type"] != "request/header" {
        return Err(invalid(
            "developer tool header must identify an earlier request/header",
        ));
    }
    let tools = header["data"]["header"]["tools"].as_array();
    for block in data["message"]["content"].as_array().into_iter().flatten() {
        if block["type"] != "tool-addition" {
            continue;
        }
        let mut definitions = tools
            .into_iter()
            .flatten()
            .filter(|tool| tool["name"] == block["toolName"]);
        let definition = definitions
            .next()
            .ok_or_else(|| invalid("developer tool is absent from its request header"))?;
        if definitions.next().is_some()
            || !definition["description"].is_string()
            || !definition["parameters"].is_object()
        {
            return Err(invalid(
                "developer tool needs one complete definition in its request header",
            ));
        }
    }
    Ok(())
}

fn title_request(data: &Value) -> io::Result<()> {
    let messages = data["messages"].as_array();
    let references = data["messageSeqs"].as_array();
    if references.is_none_or(Vec::is_empty)
        || messages.and_then(|values| match values.as_slice() { [value] => Some(value), _ => None }).is_none_or(|message| {
            message["role"] != "user" || message["source"]["kind"] != "dsh-session-title-llm"
                || !matches!(message["content"].as_array().map(Vec::as_slice), Some([block]) if block["type"] == "text")
        })
    {
        return Err(invalid("title request messages do not represent their prompt references"));
    }
    Ok(())
}
