use std::borrow::Cow;
use std::collections::HashSet;
use std::io;

use serde::Serialize;
use serde::ser::{SerializeSeq, Serializer};
use serde_json::{Value, json, value::RawValue};

mod prefix;
pub(super) use prefix::PrefixCache;
use prefix::RequestPrefix;

use super::files::{Mappings, Upload};
use super::images::Images;
use super::tools::{Projection, WireTool};
use super::{DeepSeekRequestOptions, ReasoningEffort};
use crate::image_offload::ImageOffloads;
use crate::session::visible_surface;
use crate::{Cancellation, ModelInput, Session, SummaryInput, invalid};

struct History<'a> {
    input: ModelInput<'a>,
    surface: &'a [&'a Value],
    saved_header: Option<&'a Value>,
    prefix: Option<&'a RequestPrefix>,
}

pub(super) struct RequestImages<'a> {
    pub images: &'a mut Images,
    pub upload: Option<Upload<'a>>,
}

pub(super) struct PreparedRequest {
    pub body: Vec<u8>,
    pub files: Mappings,
    pub tool_changes: bool,
}

pub(super) fn request(
    input: ModelInput<'_>,
    model: &str,
    effort: ReasoningEffort,
    options: DeepSeekRequestOptions,
    images: RequestImages<'_>,
    cache: Option<(&Session, &mut PrefixCache)>,
    cancel: &Cancellation,
) -> io::Result<PreparedRequest> {
    let (mut events, offloads) = crate::measure_phase!(history_surface, {
        if cache
            .as_ref()
            .is_some_and(|(session, _)| !session.has_image_offloads())
        {
            (visible_surface(input.events)?, ImageOffloads::default())
        } else {
            ImageOffloads::surface(input.events)?
        }
    });
    let prefix = match cache {
        Some((session, cache)) => crate::measure_phase!(
            request_cache,
            cache.resolve(&session.shared_header(), session.events(), &events)
        )?,
        None => None,
    };
    offloads.project(&mut events);
    request_for_surface(
        History {
            input,
            surface: &events,
            saved_header: None,
            prefix,
        },
        model,
        effort,
        options,
        images,
        cancel,
    )
}

pub(super) fn summary(
    input: SummaryInput<'_>,
    effort: ReasoningEffort,
    options: DeepSeekRequestOptions,
    images: RequestImages<'_>,
    cancel: &Cancellation,
) -> io::Result<PreparedRequest> {
    let (_, offloads) = ImageOffloads::surface(input.conversation.events)?;
    let mut surface = input.surface.to_vec();
    offloads.project(&mut surface);
    request_for_surface(
        History {
            input: input.conversation,
            surface: &surface,
            saved_header: input.saved_header,
            prefix: None,
        },
        input.model,
        effort,
        options,
        images,
        cancel,
    )
}

fn request_for_surface(
    history: History<'_>,
    model: &str,
    effort: ReasoningEffort,
    options: DeepSeekRequestOptions,
    images: RequestImages<'_>,
    cancel: &Cancellation,
) -> io::Result<PreparedRequest> {
    let RequestImages { images, upload } = images;
    let mut messages = Vec::<WireMessage>::new();
    let mut system = None;
    let mut updates = Vec::new();
    let mut tool_changes = false;
    let in_history = options.system_prompt_in_history;
    #[cfg(feature = "agent-phase-timings")]
    let projection_timer =
        crate::diagnostics::Timer::start(|timings| &mut timings.request_projection);
    let History {
        input,
        surface: events,
        saved_header,
        prefix,
    } = history;
    let (leading, remaining, encoded) = prefix.map_or((&[][..], events, &[][..]), |prefix| {
        (
            &events[..prefix.start],
            &events[prefix.end..],
            prefix.messages.as_slice(),
        )
    });
    let declarations = if let Some(header) = saved_header {
        header["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tool| {
                WireTool::logged(tool)
                    .ok_or_else(|| invalid("invalid saved compaction tool declaration"))
            })
            .collect::<io::Result<Vec<_>>>()?
    } else {
        input
            .tools
            .iter()
            .map(|tool| WireTool::current(tool))
            .collect()
    };
    let projection =
        Projection::resolve(options.tool_update, input.events, remaining, declarations);
    let refs = remaining
        .iter()
        .filter_map(|event| match event["type"].as_str() {
            Some("user/message") => event["data"]["content"].as_array(),
            Some("tool/result") => event["data"]["message"]["content"].as_array(),
            _ => None,
        })
        .flatten()
        .filter(|block| block["type"] == "image");
    let files = images.prepare(refs, model, upload, cancel)?;
    for (index, event) in leading.iter().chain(remaining).enumerate() {
        let data = &event["data"];
        let (role, content) = match event["type"].as_str() {
            Some("system/message") => {
                let blocks = content(&data["message"])?;
                // Replaced system nodes can remain on the v4 surface without
                // contributing a provider message.
                if blocks.is_empty() {
                    continue;
                }
                let text = system_text(blocks)?;
                let before_messages =
                    messages.is_empty() && (encoded.is_empty() || index < leading.len());
                if before_messages || !in_history {
                    system = (!text.is_empty()).then_some([WireBlock::Text { text }]);
                } else if text.is_empty() {
                    return Err(invalid("empty DeepSeek in-history system update"));
                } else {
                    updates.push(WireMessage {
                        role: "system",
                        content: vec![WireBlock::Text { text }],
                    });
                }
                continue;
            }
            Some("developer/message") => {
                let content =
                    developer_blocks(&data["message"], event["seq"].as_u64(), &projection)?;
                tool_changes |= content.iter().any(|block| {
                    matches!(
                        block,
                        WireBlock::ToolAddition { .. } | WireBlock::ToolRemoval { .. }
                    )
                });
                if !content.is_empty() {
                    updates.push(WireMessage {
                        role: "system",
                        content,
                    });
                }
                continue;
            }
            Some("user/message") => ("user", input_blocks(data, images, &files, model)?),
            Some("assistant/message") => ("assistant", assistant(&data["message"], model)?),
            Some("tool/result") => {
                let message = &data["message"];
                (
                    "user",
                    vec![WireBlock::ToolResult {
                        tool_use_id: string(message, "toolCallId")?,
                        is_error: message["isError"].as_bool().unwrap_or(false),
                        content: input_blocks(message, images, &files, model)?,
                    }],
                )
            }
            _ => {
                return Err(invalid(
                    "unsupported event on the DeepSeek conversation surface",
                ));
            }
        };
        if content.is_empty() {
            continue;
        }
        if role == "assistant" {
            flush_updates(&mut messages, &mut updates)?;
        }
        if let Some(last) = messages.last_mut().filter(|last| last.role == role) {
            last.content.extend(content);
        } else {
            messages.push(WireMessage { role, content });
        }
    }
    flush_updates(&mut messages, &mut updates)?;
    if encoded.is_empty()
        && messages
            .first()
            .is_none_or(|message| message.role != "user")
    {
        return Err(invalid(
            "DeepSeek conversation must begin with a user message",
        ));
    }
    order_results(&mut messages)?;
    #[cfg(feature = "agent-phase-timings")]
    drop(projection_timer);

    // Serialize the request directly while the history still owns its text.
    let enabled = effort != ReasoningEffort::Off;
    let body = crate::measure_phase!(request_json, {
        // Reserve enough space to serialize the cached prefix without growing the buffer.
        let capacity = prefix.map_or(128, |prefix| prefix.encoded_bytes.next_power_of_two());
        let mut body = Vec::with_capacity(capacity);
        serde_json::to_writer(
            &mut body,
            &WireRequest {
                model,
                stream: true,
                max_tokens: options.max_tokens,
                thinking: json!({"type": if enabled { "enabled" } else { "disabled" }}),
                output_config: enabled.then_some(OutputConfig {
                    effort: effort.name(),
                }),
                messages: WireMessages {
                    encoded,
                    projected: messages,
                },
                system,
                tools: projection.declarations,
            },
        )?;
        body
    });
    Ok(PreparedRequest {
        body,
        files,
        tool_changes,
    })
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    stream: bool,
    max_tokens: u64,
    thinking: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
    messages: WireMessages<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<[WireBlock<'a>; 1]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: &'static str,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: Vec<WireBlock<'a>>,
}

struct WireMessages<'a> {
    encoded: &'a [Box<RawValue>],
    projected: Vec<WireMessage<'a>>,
}

impl Serialize for WireMessages<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.encoded.len() + self.projected.len()))?;
        for message in self.encoded {
            seq.serialize_element(message)?;
        }
        for message in &self.projected {
            seq.serialize_element(message)?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireBlock<'a> {
    Text {
        text: Cow<'a, str>,
    },
    Thinking {
        thinking: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        signature: Option<&'a str>,
    },
    Image {
        source: ImageSource<'a>,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: Value,
    },
    ToolResult {
        tool_use_id: &'a str,
        is_error: bool,
        content: Vec<WireBlock<'a>>,
    },
    ToolAddition {
        tool: WireToolRef<'a>,
    },
    ToolRemoval {
        tool: WireToolRef<'a>,
    },
}

#[derive(Serialize)]
struct WireToolRef<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ImageSource<'a> {
    Base64 { media_type: &'a str, data: &'a str },
    File { file_id: &'a str },
}

fn flush_updates<'a>(
    messages: &mut Vec<WireMessage<'a>>,
    updates: &mut Vec<WireMessage<'a>>,
) -> io::Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    if messages.last().is_none_or(|message| message.role != "user") {
        return Err(invalid(
            "DeepSeek system updates require a preceding user or tool-result turn",
        ));
    }
    messages.append(updates);
    Ok(())
}
fn content(message: &Value) -> io::Result<&[Value]> {
    message["content"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid("conversation message lacks content"))
}

fn input_blocks<'a>(
    message: &'a Value,
    images: &'a Images,
    files: &'a Mappings,
    model: &str,
) -> io::Result<Vec<WireBlock<'a>>> {
    let mut output = Vec::new();
    for block in content(message)? {
        match block["type"].as_str() {
            Some("text") => {
                let text = string(block, "text")?;
                if !text.is_empty() {
                    output.push(WireBlock::Text {
                        text: Cow::Borrowed(text),
                    });
                }
            }
            Some("image") => {
                let rendered = images.projection(model, block)?;
                output.push(WireBlock::Text {
                    text: Cow::Borrowed(&rendered.text),
                });
                if let Some(image) = &rendered.image {
                    let id = block["attachment"]["attachmentId"].as_str();
                    let source = id.and_then(|id| files.get(id)).map_or(
                        ImageSource::Base64 {
                            media_type: &image.media_type,
                            data: &image.data,
                        },
                        |mapping| ImageSource::File {
                            file_id: &mapping.file_id,
                        },
                    );
                    output.push(WireBlock::Image { source });
                }
            }
            Some("file") => output.push(WireBlock::Text {
                text: Cow::Owned(crate::file_attachments::request_text(
                    &block["attachment"],
                    images.attachment_home(),
                )),
            }),
            _ => return Err(invalid("unsupported content in the DeepSeek request")),
        }
    }
    Ok(output)
}

fn developer_blocks<'a>(
    message: &'a Value,
    seq: Option<u64>,
    projection: &Projection<'_>,
) -> io::Result<Vec<WireBlock<'a>>> {
    let mut output = Vec::new();
    for (index, block) in content(message)?.iter().enumerate() {
        match block["type"].as_str() {
            Some("text") => {
                let text = string(block, "text")?;
                if !text.is_empty() {
                    output.push(WireBlock::Text {
                        text: Cow::Borrowed(text),
                    });
                }
            }
            Some("tool-addition" | "tool-removal") => {
                let name = string(block, "toolName")?;
                if projection.includes(seq, index) {
                    let tool = WireToolRef {
                        kind: "tool_reference",
                        name,
                    };
                    output.push(if block["type"] == "tool-addition" {
                        WireBlock::ToolAddition { tool }
                    } else {
                        WireBlock::ToolRemoval { tool }
                    });
                }
            }
            _ => return Err(invalid("unsupported DeepSeek developer content")),
        }
    }
    Ok(output)
}

fn system_text(blocks: &[Value]) -> io::Result<Cow<'_, str>> {
    let mut texts = blocks.iter().map(|block| {
        if block["type"] != "text" {
            return Err(invalid("non-text DeepSeek system message"));
        }
        string(block, "text")
    });
    let first = texts.next().transpose()?.unwrap_or_default();
    let Some(second) = texts.next().transpose()? else {
        return Ok(Cow::Borrowed(first));
    };
    let mut joined = first.to_owned();
    joined.push_str(second);
    for text in texts {
        joined.push_str(text?);
    }
    Ok(Cow::Owned(joined))
}

fn assistant<'a>(message: &'a Value, model: &str) -> io::Result<Vec<WireBlock<'a>>> {
    let blocks = content(message)?;
    let replay = native_replay(message, blocks, model);
    let mut output = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block["type"].as_str() {
            Some("text") => {
                let text = string(block, "text")?;
                if !text.is_empty() {
                    output.push(WireBlock::Text {
                        text: Cow::Borrowed(text),
                    });
                }
            }
            Some("reasoning") => output.push(WireBlock::Thinking {
                thinking: string(block, "text")?,
                signature: replay.and_then(|blocks| blocks[index]["signature"].as_str()),
            }),
            Some("tool-call") => {
                let input: Value = serde_json::from_str(string(block, "arguments")?)?;
                if !input.is_object() {
                    return Err(invalid("tool input is not a JSON object"));
                }
                output.push(WireBlock::ToolUse {
                    id: string(block, "id")?,
                    name: string(block, "name")?,
                    input,
                });
            }
            _ => {
                return Err(invalid("unsupported assistant content in DeepSeek history"));
            }
        }
    }
    Ok(output)
}

fn native_replay<'a>(message: &'a Value, content: &[Value], model: &str) -> Option<&'a [Value]> {
    let source = &message["source"];
    let state = &source["replayState"];
    let response = &state["response"];
    if source["kind"] != "model"
        || source["model"] != model
        || response["kind"] != "deepseek-messages"
        || response["version"] != 1
        || response["model"] != model
    {
        return None;
    }
    let blocks = state["blocks"].as_array()?;
    (blocks.len() == content.len()
        && blocks.iter().zip(content).all(|(state, block)| {
            let kind = state["type"].as_str();
            kind == block["type"].as_str()
                && matches!(kind, Some("text" | "reasoning" | "tool-call"))
                && state
                    .get("signature")
                    .is_none_or(|value| kind == Some("reasoning") && value.is_string())
        }))
    .then_some(blocks.as_slice())
}

fn order_results(messages: &mut [WireMessage<'_>]) -> io::Result<()> {
    let mut pending = HashSet::new();
    for message in messages {
        if message.role == "user" {
            message
                .content
                .sort_by_key(|block| !matches!(block, WireBlock::ToolResult { .. }));
            for block in message
                .content
                .iter()
                .take_while(|block| matches!(block, WireBlock::ToolResult { .. }))
            {
                if let WireBlock::ToolResult { tool_use_id, .. } = block
                    && !pending.remove(tool_use_id)
                {
                    return Err(invalid("history tool result has no matching call"));
                }
            }
        }
        if !pending.is_empty() {
            return Err(invalid("history tool calls require immediate results"));
        }
        if message.role == "assistant" {
            for block in &message.content {
                if let WireBlock::ToolUse { id, .. } = block
                    && !pending.insert(*id)
                {
                    return Err(invalid("history contains duplicate tool call ids"));
                }
            }
        }
    }
    if !pending.is_empty() {
        return Err(invalid("history ends before tool results"));
    }
    Ok(())
}

pub(super) fn string<'a>(value: &'a Value, name: &str) -> io::Result<&'a str> {
    value[name]
        .as_str()
        .ok_or_else(|| invalid(format!("missing DeepSeek {name}")))
}
