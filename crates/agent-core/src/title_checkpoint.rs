use std::io;

use dshr_plugin_host::TitleProviderSettings;
use serde_json::{Value, json};

use crate::invalid;

const PROVIDER: &str = "session-title-first-prompt-llm";
pub(crate) const INPUT_PREFIX: &str =
    "Generate the session title from this JSON array of human messages:\n";
const AUDIT: &str = "session/title-llm-request";

pub(crate) fn validate<'a>(
    snapshot: &[Value],
    emitted: impl Iterator<Item = &'a Value>,
    event: &Value,
    max_title_bytes: usize,
    settings: &TitleProviderSettings,
) -> io::Result<()> {
    let data = &event["data"];
    let Some([reference]) = data["messageSeqs"].as_array().map(Vec::as_slice) else {
        return Err(invalid("expected exactly one title message sequence"));
    };
    let source = reference
        .as_u64()
        .and_then(|seq| usize::try_from(seq).ok())
        .and_then(|seq| snapshot.get(seq))
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .ok_or_else(|| invalid("title references an unknown human prompt"))?;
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
        if earlier["data"]["messageSeqs"] != data["messageSeqs"] {
            return Err(invalid("title provider changed its source prompt"));
        }
        match earlier["type"].as_str() {
            Some(AUDIT) => audit = true,
            Some("session/title") if earlier["data"]["source"]["kind"] == "fallback" => {
                fallback = true
            }
            _ => return Err(invalid("title provider already recorded its result")),
        }
    }
    let valid = match event["type"].as_str() {
        Some("session/title") => {
            let valid_source = if audit {
                data["source"] == json!({"kind": "provider", "provider": PROVIDER, "model": route})
            } else {
                !fallback
                    && data["source"] == json!({"kind": "fallback"})
                    && !snapshot
                        .iter()
                        .any(|event| event["type"] == "session/title")
            };
            valid_source
                && data.as_object().is_some_and(|fields| fields.len() == 3)
                && data["title"]
                    .as_str()
                    .is_some_and(|title| !title.is_empty() && title.len() <= max_title_bytes)
        }
        Some(AUDIT) => !audit && valid_audit(data, source, &route, settings),
        _ => false,
    };
    if !valid {
        return Err(invalid("invalid live JS title provider checkpoint"));
    }
    Ok(())
}

fn valid_audit(
    data: &Value,
    source: &Value,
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
    let human_text = source["data"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let framed = input
        .strip_prefix(INPUT_PREFIX)
        .and_then(|value| serde_json::from_str::<Value>(value).ok());
    let reasoning = data.get("reasoningEffort");
    data.as_object()
        .is_some_and(|fields| fields.len() == 6 + usize::from(reasoning.is_some()))
        && reasoning.is_none_or(|value| value.as_str().is_some_and(|text| !text.is_empty()))
        && data["titleProvider"] == PROVIDER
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
        && !human_text.is_empty()
        && framed == Some(json!([{"seq": source["seq"], "text": human_text}]))
}
