use std::cmp::Ordering;
use std::io;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{ToolCall, invalid, new_id};

const GENTLE: &str = "You are repeating the exact same tool call with identical arguments. Carefully analyze the previous result before calling again: if the task is not complete, try a different approach or different arguments instead of repeating the call.";

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RepeatToolReminder {
    thresholds: Vec<u64>,
    include: Vec<String>,
    exclude: Vec<String>,
    arguments_preview_chars: usize,
}

impl Default for RepeatToolReminder {
    fn default() -> Self {
        Self {
            thresholds: vec![3, 5, 8],
            include: Vec::new(),
            exclude: Vec::new(),
            arguments_preview_chars: 500,
        }
    }
}

impl RepeatToolReminder {
    pub fn from_config(config: &Value) -> io::Result<Self> {
        let mut settings = if config.is_null() {
            Self::default()
        } else {
            if config.get("__jsExpr").is_some() {
                return Err(invalid(
                    "repeat-tool-reminder requires literal configuration",
                ));
            }
            serde_json::from_value(config.clone())
                .map_err(|error| invalid(format!("invalid repeat-tool-reminder config: {error}")))?
        };
        settings.thresholds.sort_unstable();
        if settings
            .thresholds
            .first()
            .is_none_or(|&threshold| threshold < 2)
            || settings
                .thresholds
                .windows(2)
                .any(|pair| pair[0] == pair[1])
        {
            return Err(invalid(
                "repeat-tool-reminder thresholds must contain distinct integers >= 2",
            ));
        }
        if settings.arguments_preview_chars == 0 {
            return Err(invalid(
                "repeat-tool-reminder argumentsPreviewChars must be positive",
            ));
        }
        Ok(settings)
    }

    pub(crate) fn observe(
        &self,
        state: &mut Option<RepeatChain>,
        call: &ToolCall,
    ) -> io::Result<Option<Value>> {
        if (!self.include.is_empty()
            && !self
                .include
                .iter()
                .any(|pattern| matches_tool(pattern, &call.name)))
            || self
                .exclude
                .iter()
                .any(|pattern| matches_tool(pattern, &call.name))
        {
            return Ok(None);
        }

        let chain = state.get_or_insert_with(RepeatChain::default);
        if chain.name == call.name && chain.raw == call.arguments {
            chain.count = chain.count.saturating_add(1);
        } else {
            let canonical = arguments(&call.arguments)?;
            chain.count = if chain.name == call.name && chain.canonical == canonical {
                chain.count.saturating_add(1)
            } else {
                1
            };
            chain.name.clone_from(&call.name);
            chain.raw.clone_from(&call.arguments);
            chain.canonical = canonical;
        }
        let Ok(index) = self.thresholds.binary_search(&chain.count) else {
            return Ok(None);
        };
        let text = if index == 0 {
            GENTLE.to_owned()
        } else {
            format!(
                "Repeated tool call detected:\n- tool: {}\n- consecutive_calls: {}\n- arguments: {}\nThe repeated calls are not making progress. Do not call this tool with these exact arguments again. Inspect the latest result and choose a different action, different arguments, or finish the task if enough evidence has been gathered.",
                chain.name,
                chain.count,
                preview(&chain.canonical, self.arguments_preview_chars),
            )
        };
        Ok(Some(json!({
            "id": new_id()?, "role":"user",
            "source":{"kind":"repeat-tool-reminder","form":"notice","summary":format!("{} × {}", chain.name, chain.count)},
            "content":[{"type":"text","text":text}]
        })))
    }
}

#[derive(Default)]
pub(crate) struct RepeatChain {
    name: String,
    raw: String,
    canonical: String,
    count: u64,
}

fn matches_tool(pattern: &str, tool: &str) -> bool {
    let Some((first, remaining)) = pattern.split_once('*') else {
        return tool == pattern;
    };
    let Some(tool) = tool.strip_prefix(first) else {
        return false;
    };
    let Some((middle, last)) = remaining.rsplit_once('*') else {
        return tool.ends_with(remaining);
    };
    let Some(mut tool) = tool.strip_suffix(last) else {
        return false;
    };
    for part in middle.split('*') {
        let Some(index) = tool.find(part) else {
            return false;
        };
        tool = &tool[index + part.len()..];
    }
    true
}

fn arguments(raw: &str) -> io::Result<String> {
    if raw.is_empty() {
        return Ok("{}".into());
    }
    match serde_json::from_str(raw) {
        Ok(value) => {
            let mut encoded = String::new();
            encode(&mut encoded, &value)?;
            Ok(encoded)
        }
        Err(_) => Ok(serde_json::to_string(raw)?),
    }
}

fn encode(out: &mut String, value: &Value) -> io::Result<()> {
    match value {
        Value::Object(map) => {
            let mut entries = map
                .iter()
                .filter(|(key, _)| key.as_str() != "__proto__")
                .collect::<Vec<_>>();
            entries.sort_unstable_by(|(a, _), (b, _)| compare_keys(a, b));
            out.push('{');
            for (index, (key, member)) in entries.into_iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key)?);
                out.push(':');
                encode(out, member)?;
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                encode(out, item)?;
            }
            out.push(']');
        }
        Value::Number(number) => {
            let number = number.as_f64().expect("JSON number is finite");
            if number == 0.0 {
                out.push('0');
            } else if number.abs() < 0.000001 {
                out.push_str(&format!("{number:e}"));
            } else if number.abs() >= 1e21 {
                let scientific = format!("{number:e}");
                let (mantissa, exponent) = scientific.split_once('e').expect("scientific notation");
                out.push_str(mantissa);
                out.push_str("e+");
                out.push_str(exponent);
            } else {
                out.push_str(&number.to_string());
            }
        }
        _ => out.push_str(&serde_json::to_string(value)?),
    }
    Ok(())
}

// An ordinary object's array-index keys stringify before its other properties.
fn compare_keys(a: &str, b: &str) -> Ordering {
    let index = |key: &str| {
        if key.len() > 10 || key.starts_with('+') || key.len() > 1 && key.starts_with('0') {
            return None;
        }
        key.parse::<u32>().ok().filter(|key| *key != u32::MAX)
    };
    match (index(a), index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.encode_utf16().cmp(b.encode_utf16()),
    }
}

fn preview(text: &str, cap: usize) -> String {
    let mut units = 0;
    for (offset, character) in text.char_indices() {
        let next = units + character.len_utf16();
        if next > cap {
            let omitted = text[offset..].encode_utf16().count();
            return format!("{}… (+{} more chars)", &text[..offset], omitted);
        }
        units = next;
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_nested_arguments_in_javascript_property_order() -> io::Result<()> {
        let input = r#"{"\ue000":0,"\ud83d\ude00":1,"10":"ten","2":"two","nested":{"z":[1.0,-0,1e-7],"a":true},"__proto__":{"ignore":1}}"#;
        assert_eq!(
            arguments(input)?,
            r#"{"2":"two","10":"ten","nested":{"a":true,"z":[1,0,1e-7]},"😀":1,"":0}"#
        );
        assert_eq!(arguments("")?, "{}");
        assert_eq!(arguments("broken{")?, r#""broken{""#);
        Ok(())
    }
}
