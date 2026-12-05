use std::io;

use serde_json::{Value, json};

use crate::session::{surface_operation, visible_surface};
use crate::{Session, new_id};

const OWNER: &str = "dshrPromptVersion";

pub(crate) struct UpdateMode {
    pub(crate) in_history: bool,
    pub(crate) starts_series: bool,
    pub(crate) adopt_foreign: bool,
}

impl Session {
    pub(crate) fn latest_system_prompt(&self) -> io::Result<Option<&str>> {
        Ok(self
            .visible_events()?
            .into_iter()
            .rev()
            .find(|event| event["type"] == "system/message")
            .and_then(text))
    }
    /// The most recent complete system prompt from an original runner.
    pub fn foreign_system_prompt(&self) -> io::Result<Option<&str>> {
        let latest = self.visible_events()?.into_iter().rev().find(|event| {
            event["type"] == "system/message" && text(event).is_some_and(|text| !text.is_empty())
        });
        Ok(latest.filter(|event| !managed(event)).and_then(text))
    }
}

pub(crate) fn head(text: Option<&str>, turn: u64, step: u64) -> io::Result<Value> {
    match text {
        Some(text) => message(text, turn, step, None),
        None => Ok(dshr_session_log::empty_system_message(
            &new_id()?,
            turn,
            step,
        )),
    }
}

/// Reconcile the prompt, retaining a foreign prefix unless its rebased text is supplied.
/// Returns whether replacements changed the request prefix.
pub(crate) fn update(
    events: &[Value],
    drafts: &mut Vec<Value>,
    rendered: &str,
    mode: UpdateMode,
    turn: u64,
    step: u64,
) -> io::Result<bool> {
    let UpdateMode {
        mut in_history,
        starts_series,
        adopt_foreign,
    } = mode;
    let mut replaced = false;
    let last_event = events.iter().rev().find(|event| {
        replaced |= surface_operation(event).is_some_and(|op| op != "append");
        event["type"] == "system/message"
    });
    let Some(last_event) = last_event else {
        return Ok(false);
    };
    if !replaced
        && ((!managed(last_event) && !adopt_foreign)
            || (text(last_event) == Some(rendered)
                && ((in_history && !rendered.is_empty())
                    || events
                        .iter()
                        .find(|event| event["type"] == "system/message")
                        .is_some_and(|head| std::ptr::eq(head, last_event)))))
    {
        return Ok(false);
    }

    let nodes = visible_surface(events)?
        .into_iter()
        .filter(|event| event["type"] == "system/message")
        .collect::<Vec<_>>();
    let Some((head, tail)) = nodes.split_first() else {
        return Ok(false);
    };
    let foreign = nodes.iter().any(|event| !managed(event));
    if foreign {
        if !adopt_foreign {
            return Ok(false);
        }
        // Publish the merged prompt as a complete new request prefix.
        in_history = false;
    }
    let latest = nodes
        .iter()
        .rev()
        .find(|event| text(event) != Some(""))
        .unwrap_or(head);
    let effective = text(latest);
    if in_history && !rendered.is_empty() && (!starts_series || effective == Some(rendered)) {
        if effective != Some(rendered) {
            drafts.push(message(rendered, turn, step, None)?);
        }
        return Ok(false);
    }
    let from = drafts.len();
    for event in tail
        .iter()
        .filter(|event| text(event) != Some("") || foreign && !managed(event))
    {
        drafts.push(message("", turn, step, event["seq"].as_u64())?);
    }
    if text(head) != Some(rendered) || foreign {
        drafts.push(message(rendered, turn, step, head["seq"].as_u64())?);
    }
    Ok(drafts.len() != from)
}

fn managed(event: &Value) -> bool {
    event["data"][OWNER] == 1
}

fn text(event: &Value) -> Option<&str> {
    match event["data"]["message"]["content"].as_array()?.as_slice() {
        [] => Some(""),
        [block] if block["type"] == "text" => block["text"].as_str(),
        _ => None,
    }
}

fn message(text: &str, turn: u64, step: u64, replaces: Option<u64>) -> io::Result<Value> {
    let mut event = dshr_session_log::empty_system_message(&new_id()?, turn, step);
    event["data"][OWNER] = json!(1);
    if !text.is_empty() {
        event["data"]["message"]["content"] = json!([{"type":"text", "text": text}]);
    }
    if let Some(seq) = replaces {
        event["surfaceOp"] = json!({"op":"replace","startSeq":seq,"endSeq":seq});
        event["sourceEventSeqs"] = json!([seq]);
    }
    Ok(event)
}
