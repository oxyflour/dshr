use std::io;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::token_meter::{Node, blocks};
use crate::{Cancellation, invalid};

const MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(crate) struct ToolResultPruner {
    threshold_chars: usize,
    head_chars: usize,
    tail_chars: usize,
}

impl Default for ToolResultPruner {
    fn default() -> Self {
        Self {
            threshold_chars: 8192,
            head_chars: 4096,
            tail_chars: 1024,
        }
    }
}

impl ToolResultPruner {
    pub(crate) fn from_profile(config: &Value) -> io::Result<Self> {
        let config = if config.is_null() {
            Self::default()
        } else {
            serde_json::from_value(config.clone())?
        };
        if config
            .head_chars
            .checked_add(config.tail_chars)
            .and_then(|text| text.checked_add(MARKER.len()))
            .is_none_or(|total| total > config.threshold_chars)
        {
            return Err(invalid(
                "tool-result-pruner headChars + marker + tailChars must fit within thresholdChars",
            ));
        }
        Ok(config)
    }

    pub(crate) fn replacements(
        &self,
        nodes: &[Node],
        events: &[Value],
        cancel: &Cancellation,
    ) -> io::Result<Vec<Value>> {
        let mut replacements = Vec::new();
        for node in nodes {
            let event = &events[node.index];
            if event["type"] != "tool/result" {
                continue;
            }
            cancel.check()?;
            let Some(content) = self.prune_content(blocks(event))? else {
                continue;
            };
            let mut data = copy_except(&event["data"], "message")?;
            let mut message = copy_except(&event["data"]["message"], "content")?;
            message.insert("content".into(), Value::Array(content));
            data.insert("message".into(), Value::Object(message));
            let seq = node.index;
            replacements.push(json!({"type":"compaction/prune", "data":{
                "shadowedRange":{"start":seq,"end":seq}, "shadowedSeqs":[seq], "shadowedTokenCount":node.tokens,
            }}));
            replacements.push(
                json!({"type":"tool/result", "data":data, "sourceEventSeqs":[seq],
                    "surfaceOp":{"op":"replace","startSeq":seq,"endSeq":seq},
                }),
            );
        }
        Ok(replacements)
    }

    fn prune_content(&self, content: &[Value]) -> io::Result<Option<Vec<Value>>> {
        let text = |block: &Value| block["type"].as_str() == Some("text");
        let lengths = content
            .iter()
            .map(|block| {
                if !text(block) {
                    return Ok(0);
                }
                let value = block["text"]
                    .as_str()
                    .ok_or_else(|| invalid("tool result text block requires text"))?;
                Ok(if value.is_ascii() {
                    value.len()
                } else {
                    value.chars().count()
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let total = lengths.iter().sum::<usize>();
        if total <= self.threshold_chars {
            return Ok(None);
        }
        let tail_start = total - self.tail_chars;
        let mut start = 0;
        let mut needs_marker = true;
        let mut result = Vec::with_capacity(content.len());
        for (block, length) in content.iter().zip(lengths) {
            if !text(block) {
                result.push(block.clone());
                continue;
            }
            let value = block["text"].as_str().expect("validated tool result text");
            let prefix = self.head_chars.saturating_sub(start).min(length);
            let suffix = tail_start.saturating_sub(start).min(length);
            let end = start + length;
            let marker = if needs_marker && start < tail_start && end > self.head_chars {
                needs_marker = false;
                MARKER
            } else {
                ""
            };
            let replacement = [
                &value[..byte_offset(value, prefix)],
                marker,
                &value[byte_offset(value, suffix)..],
            ];
            if replacement.iter().any(|part| !part.is_empty()) {
                let mut block = copy_except(block, "text")?;
                block.insert("text".into(), Value::String(replacement.concat()));
                result.push(Value::Object(block));
            }
            start = end;
        }
        Ok(Some(result))
    }
}

fn byte_offset(text: &str, chars: usize) -> usize {
    if text.is_ascii() {
        chars
    } else {
        text.char_indices()
            .nth(chars)
            .map_or(text.len(), |(index, _)| index)
    }
}

fn copy_except(value: &Value, excluded: &str) -> io::Result<Map<String, Value>> {
    Ok(value
        .as_object()
        .ok_or_else(|| invalid("tool result must contain an object"))?
        .iter()
        .filter(|(key, _)| *key != excluded)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_preserves_rich_blocks_and_unicode_boundaries() -> io::Result<()> {
        let pruner = ToolResultPruner::from_profile(&json!({
            "thresholdChars": MARKER.len() + 4, "headChars": 2, "tailChars": 2,
        }))?;
        let image = json!({"type":"image","attachment":{"attachmentId":"fixture"}});
        let result = pruner.prune_content(&[
            json!({"type":"text", "text":format!("中😀{}", "x".repeat(50)), "fixture":"retained"}),
            image.clone(),
            json!({"type":"text", "text":"discarded尾🦀"}),
        ])?;
        assert_eq!(
            result,
            Some(vec![
                json!({"type":"text", "text":format!("中😀{MARKER}"), "fixture":"retained"}),
                image,
                json!({"type":"text", "text":"尾🦀"}),
            ])
        );
        assert!(ToolResultPruner::from_profile(&json!({"thresholdChars": 1})).is_err());
        Ok(())
    }
}
