use std::collections::BTreeMap;
use std::io;

use serde_json::{Value, json};

use super::messages::string;
use crate::{
    ModelBlock, ModelDelta, ModelFinish, ModelOutput, TextKind, TokenUsage, ToolCall, invalid,
};

const FRAME_LIMIT: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct MessagesStream {
    line: Vec<u8>,
    frame: Vec<u8>,
    started: bool,
    blocks: BTreeMap<u64, Block>,
    finish: Option<ModelFinish>,
    usage: Usage,
}

impl MessagesStream {
    pub(super) fn push(
        &mut self,
        bytes: &[u8],
        model: &str,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<Option<ModelOutput>> {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.line.len() + part.len() > FRAME_LIMIT {
                return Err(invalid("DeepSeek SSE line exceeds 1 MiB"));
            }
            self.line.extend_from_slice(part);
            if !self.line.ends_with(b"\n") {
                continue;
            }
            let mut line = std::mem::take(&mut self.line);
            line.pop();
            if line.ends_with(b"\r") {
                line.pop();
            }
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                if self.frame.len() + data.len() + 1 > FRAME_LIMIT {
                    return Err(invalid("DeepSeek SSE frame exceeds 1 MiB"));
                }
                self.frame.extend_from_slice(data);
                self.frame.push(b'\n');
            } else if line.is_empty() && !self.frame.is_empty() {
                let frame: Value = serde_json::from_slice(&self.frame)
                    .map_err(|_| invalid("invalid DeepSeek SSE JSON"))?;
                self.frame.clear();
                if let Some(output) = self.event(&frame, model, emit)? {
                    return Ok(Some(output));
                }
            }
            line.clear();
            self.line = line;
        }
        Ok(None)
    }

    fn event(
        &mut self,
        frame: &Value,
        model: &str,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<Option<ModelOutput>> {
        let kind = frame["type"].as_str();
        if kind == Some("error") || (kind.is_none() && frame.get("error").is_some()) {
            return Err(crate::model_retry::RequestFailure::provider(
                None, frame, None,
            ));
        }
        if kind == Some("ping") {
            return Ok(None);
        }
        if kind == Some("message_start") && !self.started {
            self.started = true;
            self.usage.update(&frame["message"]["usage"])?;
            return Ok(None);
        }
        if !self.started {
            return Err(invalid("DeepSeek SSE did not begin with message_start"));
        }
        match kind {
            Some("content_block_start") => self.start_block(frame, emit)?,
            Some("content_block_delta") => self.delta(frame, emit)?,
            Some("content_block_stop") => self.open_block(frame)?.closed = true,
            Some("message_delta") => {
                self.usage.update(&frame["usage"])?;
                let reason = &frame["delta"]["stop_reason"];
                if reason.is_null() {
                    return Ok(None);
                }
                let finish = match reason.as_str() {
                    Some("end_turn" | "stop_sequence") => ModelFinish::Stop,
                    Some("tool_use") => ModelFinish::ToolCalls,
                    Some("max_tokens") => ModelFinish::MaxTokens,
                    Some("refusal") => {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "DeepSeek refused the response",
                        ));
                    }
                    _ => return Err(invalid("unsupported DeepSeek stop reason")),
                };
                if self.finish.replace(finish).is_some() {
                    return Err(invalid("DeepSeek SSE contains multiple stop reasons"));
                }
            }
            Some("message_stop") => return self.settle(model).map(Some),
            _ => return Err(invalid("unexpected DeepSeek SSE event")),
        }
        Ok(None)
    }

    fn start_block(
        &mut self,
        frame: &Value,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let key = block_index(frame)?;
        if self.finish.is_some() || self.blocks.contains_key(&key) {
            return Err(invalid(
                "DeepSeek content block repeated or arrived after finish",
            ));
        }
        let content = &frame["content_block"];
        let index = self.blocks.len();
        let kind = match content["type"].as_str() {
            Some("text") => {
                emit(ModelDelta {
                    index,
                    kind: TextKind::Text,
                    text: string(content, "text")?,
                })?;
                Content::Text
            }
            Some("thinking") => {
                emit(ModelDelta {
                    index,
                    kind: TextKind::Reasoning,
                    text: string(content, "thinking")?,
                })?;
                let signature = content
                    .get("signature")
                    .map(|_| string(content, "signature").map(str::to_owned))
                    .transpose()?;
                Content::Reasoning { signature }
            }
            Some("tool_use") => {
                let initial = content["input"]
                    .as_object()
                    .ok_or_else(|| invalid("DeepSeek tool input must be an object"))?;
                Content::Tool {
                    id: string(content, "id")?.to_owned(),
                    name: string(content, "name")?.to_owned(),
                    initial: Value::Object(initial.clone()),
                    delta: String::new(),
                }
            }
            _ => return Err(invalid("unsupported block in DeepSeek stream")),
        };
        self.blocks.insert(
            key,
            Block {
                index,
                kind,
                closed: false,
            },
        );
        Ok(())
    }

    fn delta(
        &mut self,
        frame: &Value,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let block = self.open_block(frame)?;
        let data = &frame["delta"];
        let index = block.index;
        match (&mut block.kind, data["type"].as_str()) {
            (Content::Text, Some("text_delta")) => emit(ModelDelta {
                index,
                kind: TextKind::Text,
                text: string(data, "text")?,
            }),
            (Content::Reasoning { .. }, Some("thinking_delta")) => emit(ModelDelta {
                index,
                kind: TextKind::Reasoning,
                text: string(data, "thinking")?,
            }),
            (Content::Reasoning { signature }, Some("signature_delta")) => {
                signature
                    .get_or_insert_with(String::new)
                    .push_str(string(data, "signature")?);
                Ok(())
            }
            (Content::Tool { delta, .. }, Some("input_json_delta")) => {
                delta.push_str(string(data, "partial_json")?);
                Ok(())
            }
            _ => Err(invalid("DeepSeek delta does not match its content block")),
        }
    }

    fn open_block(&mut self, frame: &Value) -> io::Result<&mut Block> {
        if self.finish.is_some() {
            return Err(invalid("DeepSeek delta arrived after finish"));
        }
        self.blocks
            .get_mut(&block_index(frame)?)
            .filter(|block| !block.closed)
            .ok_or_else(|| invalid("DeepSeek delta or stop lacks an open block"))
    }

    fn settle(&mut self, model: &str) -> io::Result<ModelOutput> {
        let finish = self
            .finish
            .ok_or_else(|| invalid("DeepSeek SSE stopped without a reason"))?;
        if self.blocks.values().any(|block| !block.closed) {
            return Err(invalid(
                "DeepSeek SSE stopped before closing content blocks",
            ));
        }
        let mut wire: Vec<_> = std::mem::take(&mut self.blocks).into_values().collect();
        if finish == ModelFinish::Stop && wire.is_empty() {
            return Err(crate::model_retry::RequestFailure::local(
                "EMPTY_RESPONSE",
                io::ErrorKind::UnexpectedEof,
                "DeepSeek Messages returned no content",
            ));
        }
        wire.sort_unstable_by_key(|block| block.index);
        let mut blocks = Vec::with_capacity(wire.len());
        let has_reasoning = wire
            .iter()
            .any(|block| matches!(block.kind, Content::Reasoning { .. }));
        let mut replay = has_reasoning.then(|| Vec::with_capacity(wire.len()));
        let mut has_calls = false;
        for Block { index, kind, .. } in wire {
            let (block, state) = match kind {
                Content::Text => (
                    ModelBlock::Text {
                        index,
                        kind: TextKind::Text,
                    },
                    replay.as_ref().map(|_| json!({"type": "text"})),
                ),
                Content::Reasoning { signature } => {
                    let mut state = json!({"type": "reasoning"});
                    if let Some(signature) = signature {
                        state["signature"] = json!(signature);
                    }
                    (
                        ModelBlock::Text {
                            index,
                            kind: TextKind::Reasoning,
                        },
                        Some(state),
                    )
                }
                Content::Tool { .. } if finish == ModelFinish::MaxTokens => continue,
                Content::Tool {
                    id,
                    name,
                    initial,
                    delta,
                } => {
                    let arguments = if delta.is_empty() {
                        serde_json::to_string(&initial)?
                    } else {
                        let value: Value = serde_json::from_str(&delta)
                            .map_err(|_| invalid("DeepSeek returned invalid tool JSON"))?;
                        if !value.is_object() {
                            return Err(invalid("DeepSeek tool input must be an object"));
                        }
                        delta
                    };
                    has_calls = true;
                    (
                        ModelBlock::Tool(ToolCall {
                            id,
                            name,
                            arguments,
                        }),
                        replay.as_ref().map(|_| json!({"type": "tool-call"})),
                    )
                }
            };
            if let Some(replay) = &mut replay {
                replay.extend(state);
            }
            blocks.push(block);
        }
        if (finish == ModelFinish::ToolCalls) != has_calls {
            return Err(invalid("DeepSeek stop reason and tool blocks disagree"));
        }
        Ok(ModelOutput {
            blocks,
            finish,
            usage: self.usage.tokens()?,
            replay_state: replay.map(|blocks| {
                json!({
                    "response": {"kind": "deepseek-messages", "version": 1, "model": model},
                    "blocks": blocks,
                })
            }),
        })
    }
}

fn block_index(frame: &Value) -> io::Result<u64> {
    frame["index"]
        .as_u64()
        .ok_or_else(|| invalid("invalid DeepSeek block index"))
}

struct Block {
    index: usize,
    kind: Content,
    closed: bool,
}

enum Content {
    Text,
    Reasoning {
        signature: Option<String>,
    },
    Tool {
        id: String,
        name: String,
        initial: Value,
        delta: String,
    },
}

#[derive(Default)]
struct Usage {
    counts: [Option<u64>; 4],
}

impl Usage {
    fn update(&mut self, value: &Value) -> io::Result<()> {
        let keys = [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ];
        for (index, key) in keys.into_iter().enumerate() {
            if let Some(raw) = value.get(key) {
                self.counts[index] = Some(
                    raw.as_u64()
                        .filter(|n| *n < (1 << 53))
                        .ok_or_else(|| invalid("invalid DeepSeek token usage"))?,
                );
            }
        }
        Ok(())
    }

    fn tokens(&self) -> io::Result<Option<TokenUsage>> {
        let [
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        ] = self.counts;
        let total_tokens = self.counts.iter().flatten().sum();
        if total_tokens >= (1 << 53) {
            return Err(invalid("DeepSeek total token usage is too large"));
        }
        Ok(self
            .counts
            .iter()
            .any(Option::is_some)
            .then_some(TokenUsage {
                input_tokens: input_tokens.unwrap_or_default(),
                output_tokens: output_tokens.unwrap_or_default(),
                cache_read_tokens,
                cache_write_tokens,
                total_tokens,
            }))
    }
}
