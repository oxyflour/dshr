use std::io;
use std::{borrow::Cow, collections::BTreeMap};

use serde_json::{Value, json};

use crate::model_retry::RequestFailure;
use crate::{
    ModelBlock, ModelDelta, ModelFinish, ModelOutput, TextKind, TokenUsage, ToolArguments, ToolCall,
};

const FRAME_LIMIT: usize = 1024 * 1024;

fn malformed(message: impl Into<String>) -> io::Error {
    RequestFailure::local("MALFORMED_RESPONSE", io::ErrorKind::InvalidData, message)
}

fn string<'a>(value: &'a Value, name: &str) -> io::Result<&'a str> {
    super::messages::string(value, name).map_err(|error| malformed(error.to_string()))
}

#[derive(Default)]
pub(super) struct MessagesStream {
    live_tool_arguments: bool,
    line: Vec<u8>,
    frame: Vec<u8>,
    started: bool,
    blocks: BTreeMap<u64, Block>,
    finish: Option<ModelFinish>,
    usage: Usage,
}

impl MessagesStream {
    pub(super) fn new(live_tool_arguments: bool) -> Self {
        Self {
            live_tool_arguments,
            ..Self::default()
        }
    }

    pub(super) fn push(
        &mut self,
        bytes: &[u8],
        model: &str,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<Option<ModelOutput>> {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.line.len() + part.len() > FRAME_LIMIT {
                return Err(malformed("DeepSeek SSE line exceeds 1 MiB"));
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
                    return Err(malformed("DeepSeek SSE frame exceeds 1 MiB"));
                }
                self.frame.extend_from_slice(data);
                self.frame.push(b'\n');
            } else if line.is_empty() && !self.frame.is_empty() {
                let frame: Value = serde_json::from_slice(&self.frame)
                    .map_err(|_| malformed("invalid DeepSeek SSE JSON"))?;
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
            return Err(RequestFailure::provider(None, frame, None));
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
            return Err(malformed("DeepSeek SSE did not begin with message_start"));
        }
        match kind {
            Some("content_block_start") => self.start_block(frame, emit)?,
            Some("content_block_delta") => self.delta(frame, emit)?,
            Some("content_block_stop") => self.stop_block(frame, emit)?,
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
                    _ => return Err(malformed("unsupported DeepSeek stop reason")),
                };
                if self.finish.replace(finish).is_some() {
                    return Err(malformed("DeepSeek SSE contains multiple stop reasons"));
                }
            }
            Some("message_stop") => return self.settle(model).map(Some),
            _ => return Err(malformed("unexpected DeepSeek SSE event")),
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
            return Err(malformed(
                "DeepSeek content block repeated or arrived after finish",
            ));
        }
        let content = &frame["content_block"];
        let index = self.blocks.len();
        let kind = match content["type"].as_str() {
            Some("text") => {
                emit(ModelDelta::Text {
                    index,
                    kind: TextKind::Text,
                    text: string(content, "text")?,
                })?;
                Content::Text
            }
            Some("thinking") => {
                emit(ModelDelta::Text {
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
                    .ok_or_else(|| malformed("DeepSeek tool input must be an object"))?;
                let id = string(content, "id")?;
                let name = string(content, "name")?;
                if self.live_tool_arguments && !id.is_empty() && !name.is_empty() {
                    emit(ModelDelta::ToolCall {
                        index,
                        id,
                        name: Some(name),
                        arguments: ToolArguments::Fragment(""),
                    })?;
                }
                Content::Tool {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    initial: Value::Object(initial.clone()),
                    delta: String::new(),
                }
            }
            _ => return Err(malformed("unsupported block in DeepSeek stream")),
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
        let live_tool_arguments = self.live_tool_arguments;
        let block = self.open_block(frame)?;
        let data = &frame["delta"];
        let index = block.index;
        match (&mut block.kind, data["type"].as_str()) {
            (Content::Text, Some("text_delta")) => emit(ModelDelta::Text {
                index,
                kind: TextKind::Text,
                text: string(data, "text")?,
            }),
            (Content::Reasoning { .. }, Some("thinking_delta")) => emit(ModelDelta::Text {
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
            (
                Content::Tool {
                    id, name, delta, ..
                },
                Some("input_json_delta"),
            ) => {
                let fragment = string(data, "partial_json")?;
                delta.push_str(fragment);
                if live_tool_arguments && !fragment.is_empty() && !id.is_empty() && !name.is_empty()
                {
                    emit(ModelDelta::ToolCall {
                        index,
                        id,
                        name: None,
                        arguments: ToolArguments::Fragment(fragment),
                    })?;
                }
                Ok(())
            }
            _ => Err(malformed("DeepSeek delta does not match its content block")),
        }
    }

    fn stop_block(
        &mut self,
        frame: &Value,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let live_tool_arguments = self.live_tool_arguments;
        let block = self.open_block(frame)?;
        block.closed = true;
        if live_tool_arguments
            && let Content::Tool {
                id,
                name,
                initial,
                delta,
            } = &block.kind
            && !id.is_empty()
            && !name.is_empty()
        {
            let arguments = if delta.is_empty() {
                Cow::Owned(serde_json::to_string(initial)?)
            } else {
                Cow::Borrowed(delta.as_str())
            };
            emit(ModelDelta::ToolCall {
                index: block.index,
                id,
                name: Some(name),
                arguments: ToolArguments::Complete(&arguments),
            })?;
        }
        Ok(())
    }

    fn open_block(&mut self, frame: &Value) -> io::Result<&mut Block> {
        if self.finish.is_some() {
            return Err(malformed("DeepSeek delta arrived after finish"));
        }
        self.blocks
            .get_mut(&block_index(frame)?)
            .filter(|block| !block.closed)
            .ok_or_else(|| malformed("DeepSeek delta or stop lacks an open block"))
    }

    fn settle(&mut self, model: &str) -> io::Result<ModelOutput> {
        let finish = self
            .finish
            .ok_or_else(|| malformed("DeepSeek SSE stopped without a reason"))?;
        if self.blocks.values().any(|block| !block.closed) {
            return Err(malformed(
                "DeepSeek SSE stopped before closing content blocks",
            ));
        }
        let mut wire: Vec<_> = std::mem::take(&mut self.blocks).into_values().collect();
        if finish == ModelFinish::Stop && wire.is_empty() {
            return Err(RequestFailure::local(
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
                            .map_err(|_| malformed("DeepSeek returned invalid tool JSON"))?;
                        if !value.is_object() {
                            return Err(malformed("DeepSeek tool input must be an object"));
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
            return Err(malformed("DeepSeek stop reason and tool blocks disagree"));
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

#[cfg(test)]
mod tests {
    use super::*;

    const START: &[u8] = b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{}}}\n\n";

    #[test]
    fn malformed_provider_data_never_dispatches_a_tool() {
        for bad in [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"ask_user_question"}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"read","input":[]}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":42}}"#,
            "{",
        ] {
            let mut stream = MessagesStream::new(true);
            fn emit(_: ModelDelta<'_>) -> io::Result<()> {
                panic!("invalid block was emitted")
            }
            stream.push(START, "model", &mut emit).unwrap();
            let data = format!("data: {bad}\n\n");
            let error = stream
                .push(data.as_bytes(), "model", &mut emit)
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(RequestFailure::logged(&error)["code"], "MALFORMED_RESPONSE");
        }
    }

    #[test]
    fn local_consumer_failure_is_not_a_provider_error() {
        let mut stream = MessagesStream::new(false);
        stream.push(START, "model", &mut |_| Ok(())).unwrap();
        let block = r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":"hello"}}"#;
        let data = format!("data: {block}\n\n");
        let error = stream
            .push(data.as_bytes(), "model", &mut |_| {
                Err(crate::invalid("closed"))
            })
            .err()
            .unwrap();
        assert!(RequestFailure::get(&error).is_none());
        assert_eq!(error.to_string(), "closed");
    }

    #[test]
    fn tool_argument_deltas_precede_settlement_and_are_opt_in() -> io::Result<()> {
        let events = [
            json!({"type":"message_start","message":{"usage":{"input_tokens":3,"output_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"read-1","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":\"文"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"档.txt\"}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}),
            json!({"type":"message_stop"}),
        ];
        for live in [false, true] {
            let mut decoder = MessagesStream::new(live);
            let mut observations = Vec::new();
            let mut settled = None;
            for event in &events {
                let frame = format!("data: {event}\n\n");
                settled = decoder.push(frame.as_bytes(), "fixture", &mut |delta| {
                    let ModelDelta::ToolCall {
                        index: 0,
                        id: "read-1",
                        name,
                        arguments,
                    } = delta
                    else {
                        panic!("expected a delta for the named tool call");
                    };
                    let (complete, fragment) = match arguments {
                        ToolArguments::Fragment(text) => (false, text),
                        ToolArguments::Complete(text) => (true, text),
                    };
                    observations.push((name.map(str::to_owned), complete, fragment.to_owned()));
                    Ok(())
                })?;
                assert_eq!(settled.is_some(), event["type"] == "message_stop");
            }
            let output = settled.expect("final message");
            let expected = "{\"file_path\":\"文档.txt\"}";
            let call = output.calls().next().expect("settled call");
            assert_eq!(
                (&*call.id, &*call.name, &*call.arguments),
                ("read-1", "read", expected)
            );
            if live {
                assert_eq!(
                    observations,
                    [
                        (Some("read".into()), false, String::new()),
                        (None, false, "{\"file_path\":\"文".into()),
                        (None, false, "档.txt\"}".into()),
                        (Some("read".into()), true, expected.into()),
                    ]
                );
            } else {
                assert!(observations.is_empty());
            }
        }
        Ok(())
    }
}

fn block_index(frame: &Value) -> io::Result<u64> {
    frame["index"]
        .as_u64()
        .ok_or_else(|| malformed("invalid DeepSeek block index"))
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
                        .ok_or_else(|| malformed("invalid DeepSeek token usage"))?,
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
            return Err(malformed("DeepSeek total token usage is too large"));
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
