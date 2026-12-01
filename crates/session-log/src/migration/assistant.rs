use std::collections::HashMap;
use std::io;

use serde_json::{Value, json};

use crate::{MAX_SAFE_INTEGER, invalid, number};

pub(super) fn verify(event: &Value, kind: &str) -> io::Result<()> {
    if !matches!(kind, "assistant/message" | "assistant/attempt") {
        return Ok(());
    }
    let data = &event["data"];
    let records = data["stream"]
        .as_array()
        .ok_or_else(|| invalid("invalid Assistant stream"))?;
    let mut state = Assembly::default();
    for record in records {
        state.read(record)?;
    }
    if records.is_empty() || kind == "assistant/attempt" {
        return Ok(());
    }
    let blocks = state.blocks(data["interrupted"] == true)?;
    if data["message"]["content"].as_array() != Some(&blocks) {
        return Err(invalid(
            "Assistant content disagrees with its embedded stream",
        ));
    }
    if data.get("usage") != state.usage {
        return Err(invalid(
            "Assistant usage disagrees with its embedded stream",
        ));
    }
    let replay = state.replay()?;
    if data["message"]["source"].get("replayState") != replay.as_ref() {
        return Err(invalid(
            "Assistant replay state disagrees with its embedded stream",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Assembly<'a> {
    positions: HashMap<u64, usize>,
    partials: Vec<Partial<'a>>,
    usage: Option<&'a Value>,
    replay_state: Option<&'a Value>,
    capped: bool,
}

struct Partial<'a> {
    index: u64,
    kind: &'a str,
    text: String,
    tool_id: Option<&'a str>,
    tool_name: Option<&'a str>,
    arguments: String,
    closed: Option<&'a Value>,
}

impl<'a> Assembly<'a> {
    fn read(&mut self, record: &'a Value) -> io::Result<()> {
        let tag = string(record, "type")?;
        if tag == "chunk" {
            exact_len(record, 3)?;
            safe_time(&record["time"])?;
            return self.chunk(&record["chunk"]);
        }
        let kind = match tag {
            "text-chunks" => "text",
            "reasoning-chunks" => "reasoning",
            "tool-call-chunks" => "tool-call",
            _ => return Err(invalid("unknown compact Assistant record")),
        };
        let index = index(record)?;
        let tool = kind == "tool-call";
        exact_len(
            record,
            if tool {
                6 + usize::from(record.get("name").is_some())
            } else {
                5
            },
        )?;
        let members_key = if tool { "args" } else { "texts" };
        let members = record[members_key]
            .as_array()
            .filter(|members| !members.is_empty())
            .ok_or_else(|| invalid("invalid compact Assistant member list"))?;
        let gaps = record["dt"]
            .as_array()
            .filter(|gaps| gaps.len() + 1 == members.len())
            .ok_or_else(|| invalid("invalid compact Assistant time gaps"))?;
        let mut timestamp = safe_time(&record["time0"])?;
        for gap in gaps {
            timestamp += safe_time(gap)?;
            if timestamp.unsigned_abs() > MAX_SAFE_INTEGER {
                return Err(invalid("Assistant stream timestamp overflows"));
            }
        }
        let partial = self.current(index, kind);
        if tool {
            let id = string(record, "id")?;
            let name = record
                .get("name")
                .map(|_| string(record, "name"))
                .transpose()?;
            if id.is_empty() || name == Some("") {
                return Err(invalid("invalid compact Assistant tool identity"));
            }
            partial.tool(id, name);
        }
        for member in members {
            let fragment = member
                .as_str()
                .ok_or_else(|| invalid("Assistant delta must be a string"))?;
            partial.delta(tool, fragment);
        }
        Ok(())
    }

    fn chunk(&mut self, chunk: &'a Value) -> io::Result<()> {
        match string(chunk, "type")? {
            "block-start" => {
                self.current(index(chunk)?, string(chunk, "blockType")?);
            }
            "block-end" => {
                let block = &chunk["block"];
                self.current(index(chunk)?, string(block, "type")?)
                    .closed
                    .get_or_insert(block);
            }
            "text-delta" | "reasoning-delta" => {
                let kind = if chunk["type"] == "text-delta" {
                    "text"
                } else {
                    "reasoning"
                };
                self.current(index(chunk)?, kind)
                    .delta(false, string(chunk, "text")?);
            }
            "tool-call-delta" => {
                let block = self.current(index(chunk)?, "tool-call");
                let name = chunk
                    .get("name")
                    .map(|_| string(chunk, "name"))
                    .transpose()?;
                block.tool(string(chunk, "id")?, name);
                block.delta(true, string(chunk, "argumentsDelta")?);
            }
            "usage" => {
                let usage = &chunk["usage"];
                if !usage.is_object() {
                    return Err(invalid("Assistant usage must be an object"));
                }
                self.usage = Some(usage);
            }
            "finish" => {
                self.capped = string(&chunk["reason"], "kind")? == "max-tokens";
                self.replay_state = chunk.get("replayState");
            }
            _ => return Err(invalid("unsupported raw Assistant chunk")),
        }
        Ok(())
    }

    fn current(&mut self, index: u64, kind: &'a str) -> &mut Partial<'a> {
        let position = *self.positions.entry(index).or_insert_with(|| {
            let position = self.partials.len();
            self.partials.push(Partial {
                index,
                kind,
                text: String::new(),
                tool_id: None,
                tool_name: None,
                arguments: String::new(),
                closed: None,
            });
            position
        });
        &mut self.partials[position]
    }

    fn blocks(&self, interrupted: bool) -> io::Result<Vec<Value>> {
        let mut blocks = Vec::new();
        for partial in &self.partials {
            let kind = partial.kind();
            if interrupted && !matches!(kind, "text" | "reasoning") {
                continue;
            }
            let block = partial.finish()?;
            if interrupted && string(&block, "text")?.chars().all(js_space)
                || self.capped && kind == "tool-call"
            {
                continue;
            }
            blocks.push(block);
        }
        Ok(blocks)
    }

    fn replay(&self) -> io::Result<Option<Value>> {
        if self.partials.iter().any(|partial| {
            partial.closed.is_none() && !matches!(partial.kind, "text" | "reasoning" | "tool-call")
        }) {
            return Err(invalid(
                "cannot assemble an incomplete Assistant block of this type",
            ));
        }
        let Some(replay) = self.replay_state else {
            return Ok(None);
        };
        let Some(blocks) = replay.get("blocks") else {
            return Ok(Some(replay.clone()));
        };
        let blocks = blocks
            .as_array()
            .ok_or_else(|| invalid("assistant replay blocks must be an array"))?;
        if blocks.len() != self.partials.len() {
            return Ok(None);
        }
        if !self.capped
            || self
                .partials
                .iter()
                .all(|partial| partial.kind() != "tool-call")
        {
            return Ok(Some(replay.clone()));
        }
        let keep: Vec<_> = blocks
            .iter()
            .zip(&self.partials)
            .filter(|(_, partial)| partial.kind() != "tool-call")
            .map(|(block, _)| block)
            .collect();
        let mut rewritten = json!({"blocks": keep});
        if let Some(response) = replay.get("response") {
            rewritten["response"] = response.clone();
        }
        Ok(Some(rewritten))
    }
}

impl<'a> Partial<'a> {
    fn kind(&self) -> &str {
        self.closed
            .and_then(|block| block["type"].as_str())
            .unwrap_or(self.kind)
    }

    fn delta(&mut self, tool: bool, fragment: &str) {
        if self.closed.is_none() {
            if tool {
                &mut self.arguments
            } else {
                &mut self.text
            }
            .push_str(fragment);
        }
    }

    fn tool(&mut self, id: &'a str, name: Option<&'a str>) {
        if self.closed.is_none() {
            self.tool_id = Some(id);
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                self.tool_name = Some(name);
            }
        }
    }

    fn finish(&self) -> io::Result<Value> {
        if let Some(block) = self.closed {
            return Ok(block.clone());
        }
        match self.kind {
            "text" | "reasoning" => Ok(json!({"type": self.kind, "text": self.text})),
            "tool-call" => {
                let generated;
                let id = if let Some(id) = self.tool_id {
                    id
                } else {
                    generated = format!("call-{}", self.index);
                    &generated
                };
                Ok(
                    json!({"type": "tool-call", "id": id, "name": self.tool_name.unwrap_or_default(),
                    "arguments": self.arguments}),
                )
            }
            _ => Err(invalid(
                "cannot assemble an incomplete Assistant block of this type",
            )),
        }
    }
}

fn exact_len(record: &Value, count: usize) -> io::Result<()> {
    if record.as_object().is_none_or(|keys| keys.len() != count) {
        return Err(invalid("unexpected compact Assistant record members"));
    }
    Ok(())
}

pub(super) fn safe_time(value: &Value) -> io::Result<i64> {
    value
        .as_i64()
        .filter(|value| value.unsigned_abs() <= MAX_SAFE_INTEGER)
        .ok_or_else(|| invalid("Assistant timestamp or gap must be a safe integer"))
}

fn index(record: &Value) -> io::Result<u64> {
    number(record, "index")
        .ok_or_else(|| invalid("Assistant chunk index must be a nonnegative count"))
}

fn string<'a>(record: &'a Value, key: &str) -> io::Result<&'a str> {
    record[key]
        .as_str()
        .ok_or_else(|| invalid(format!("Assistant {key} must be a string")))
}

fn js_space(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000D}' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
        | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}
