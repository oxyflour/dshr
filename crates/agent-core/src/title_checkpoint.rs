use std::io;

use dshr_plugin_host::TitleProviderSettings;
use serde_json::{Value, json};

use crate::{invalid, title_text};

const INPUT_PREFIX: &str = "Generate the session title from this JSON array of human messages:\n";
const UPDATE_PREFIX: &str = "Update the session title from this JSON object:\n";
const AUDIT: &str = "session/title-llm-request";

pub(crate) struct TitleInput {
    seqs: Vec<u64>,
    prefix: &'static str,
    frame: Value,
}

impl TitleInput {
    pub(crate) fn byte_len(&self) -> usize {
        self.prefix.len() + self.frame.to_string().len()
    }
}

pub(crate) fn title_input(events: &[Value], all_prompts: bool, limit: usize) -> Option<TitleInput> {
    let messages = events.iter().filter_map(human_title_input);
    let messages = messages.take(if all_prompts { usize::MAX } else { 1 });
    let mut seqs = Vec::new();
    let mut framed_messages = Vec::new();
    let mut bytes = 0usize;
    for (seq, text, _) in messages {
        bytes = bytes.saturating_add(text.len());
        if bytes > limit {
            return None;
        }
        seqs.push(seq);
        framed_messages.push(json!({"seq": seq, "text": text}));
    }
    let input = if all_prompts
        && let Some(title) = current_title(events)
        && title["data"]["source"]["kind"] == "provider"
    {
        TitleInput {
            seqs,
            prefix: UPDATE_PREFIX,
            frame: json!({"currentTitle": title["data"]["title"], "messages": framed_messages}),
        }
    } else {
        TitleInput {
            seqs,
            prefix: INPUT_PREFIX,
            frame: Value::Array(framed_messages),
        }
    };
    (input.byte_len() <= limit).then_some(input)
}

pub(crate) fn current_title(events: &[Value]) -> Option<&Value> {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == "session/title")
}

pub(crate) fn human_title_input(event: &Value) -> Option<(u64, String, String)> {
    if event["type"] != "user/message" || event["data"]["source"]["kind"] != "user" {
        return None;
    }
    let text = event["data"]["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let cleaned = title_text::clean(&text);
    (!cleaned.is_empty()).then_some((event["seq"].as_u64()?, text, cleaned))
}

pub(crate) fn validate<'a>(
    snapshot: &[Value],
    emitted: impl Iterator<Item = &'a Value>,
    event: &Value,
    max_title_bytes: usize,
    settings: &TitleProviderSettings,
) -> io::Result<()> {
    let data = &event["data"];
    let is_fallback = event["type"] == "session/title" && data["source"]["kind"] == "fallback";
    let limit = if is_fallback {
        usize::MAX
    } else {
        settings.max_input_bytes()
    };
    let input = title_input(snapshot, settings.all_prompts() && !is_fallback, limit)
        .ok_or_else(|| invalid("title provider input exceeds its byte limit"))?;
    if input.seqs.is_empty() || data["messageSeqs"] != json!(input.seqs) {
        return Err(invalid(
            "title does not reference the expected human prompts",
        ));
    }
    let route = settings.route(
        snapshot
            .iter()
            .rev()
            .find(|event| event["type"] == "request/header")
            .map(|event| &event["data"]["header"]["config"])
            .unwrap_or(&Value::Null),
    );
    let mut audit = false;
    let mut fallback = false;
    for earlier in emitted {
        match earlier["type"].as_str() {
            Some(AUDIT) if earlier["data"]["messageSeqs"] == data["messageSeqs"] => audit = true,
            Some("session/title") if earlier["data"]["source"]["kind"] == "fallback" => {
                fallback = true
            }
            _ => return Err(invalid("title provider already recorded its result")),
        }
    }
    let valid = match event["type"].as_str() {
        Some("session/title") => {
            let valid_source = if audit {
                data["source"]
                    == json!({"kind": "provider", "provider": settings.provider_id(), "model": route})
            } else {
                !fallback
                    && data["source"] == json!({"kind": "fallback"})
                    && current_title(snapshot).is_none()
            };
            valid_source
                && data.as_object().is_some_and(|fields| fields.len() == 3)
                && data["title"]
                    .as_str()
                    .is_some_and(|title| !title.is_empty() && title.len() <= max_title_bytes)
        }
        Some(AUDIT) => !audit && valid_audit(data, &input, &route, settings),
        _ => false,
    };
    if !valid {
        return Err(invalid("invalid live JS title provider checkpoint"));
    }
    Ok(())
}

fn valid_audit(
    data: &Value,
    expected: &TitleInput,
    route: &Value,
    settings: &TitleProviderSettings,
) -> bool {
    let Some([message]) = data["messages"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let Some([block]) = message["content"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let Some(input) = block["text"].as_str() else {
        return false;
    };
    let framed = input
        .strip_prefix(expected.prefix)
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    let reasoning = data.get("reasoningEffort");
    data.as_object()
        .is_some_and(|fields| fields.len() == 6 + usize::from(reasoning.is_some()))
        && reasoning.is_none_or(|value| value.as_str().is_some_and(|text| !text.is_empty()))
        && data["titleProvider"] == settings.provider_id()
        && &data["route"] == route
        && route["provider"] == "deepseek-official"
        && route["model"]
            .as_str()
            .is_some_and(|model| !model.is_empty())
        && data["maxTokens"] == settings.max_output_tokens()
        && data["system"]
            .as_str()
            .is_some_and(|system| !system.is_empty())
        && message["role"] == "user"
        && message["source"] == json!({"kind": "dsh-session-title-llm"})
        && block["type"] == "text"
        && input.len() <= settings.max_input_bytes()
        && framed.as_ref() == Some(&expected.frame)
}
