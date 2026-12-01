use std::io;

use serde_json::{Value, json};

use super::unsupported;
use crate::invalid;

pub(super) fn rewrite(event: &mut Value, kind: &str) -> io::Result<()> {
    let data = &mut event["data"];
    match kind {
        "user/message" => rewrite_message(data, "user")?,
        "system/message" => rewrite_message(message(data)?, "system")?,
        "assistant/message" => rewrite_message(message(data)?, "assistant")?,
        "agent/inbox/spliced" | "session/title-llm-request" => {
            let field = if kind == "agent/inbox/spliced" {
                "inserted"
            } else {
                "messages"
            };
            for message in data
                .get_mut(field)
                .and_then(Value::as_array_mut)
                .ok_or_else(|| invalid(format!("{field} must be an array of messages")))?
            {
                let role = if kind == "agent/inbox/spliced" {
                    "user"
                } else {
                    match message["role"].as_str() {
                        Some("user") => "user",
                        Some("assistant") => "assistant",
                        Some("system") => "system",
                        _ => return Err(invalid("unsupported V3 title request message role")),
                    }
                };
                rewrite_message(message, role)?;
            }
        }
        "tool/result" => lift_tool_result(data)?,
        "compaction/summary" => {
            rewrite_content(field(data, "summary")?)?;
            if let Some(raw) = data.get_mut("rawOutput") {
                rewrite_content(raw)?;
            }
        }
        "tool/ptc-dispatch" => rewrite_content(field(data, "content")?)?,
        "team/message/queued" => {
            let message = message(data)?;
            rewrite_content(field(message, "content")?)?;
        }
        "request/header" => {
            let header = field(data, "header")?
                .as_object()
                .ok_or_else(|| invalid("request header must be an object"))?;
            if header.contains_key("system") {
                return Err(unsupported("request/header contains retired header.system"));
            }
            if header
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|tools| tools.iter().any(|tool| tool.get("deferLoading").is_some()))
            {
                return Err(unsupported(
                    "request tool uses the V4-only deferLoading field",
                ));
            }
        }
        _ => (),
    }
    if matches!(kind, "assistant/message" | "assistant/attempt") {
        let stream = field(data, "stream")?
            .as_array_mut()
            .ok_or_else(|| invalid("assistant stream must be an array"))?;
        for entry in stream.iter_mut().filter(|entry| entry["type"] == "chunk") {
            let chunk = field(entry, "chunk")?;
            match chunk["type"].as_str() {
                Some("block-start") => rewrite_tag(field(chunk, "blockType")?)?,
                Some("block-end") => rewrite_block(field(chunk, "block")?)?,
                _ => (),
            }
        }
    }
    Ok(())
}

fn message(data: &mut Value) -> io::Result<&mut Value> {
    field(data, "message")
}

fn field<'a>(value: &'a mut Value, name: &str) -> io::Result<&'a mut Value> {
    value
        .get_mut(name)
        .ok_or_else(|| invalid(format!("missing V3 field {name}")))
}

fn rewrite_message(message: &mut Value, role: &str) -> io::Result<()> {
    validate_message(message, role)?;
    rewrite_source(field(message, "source")?, role)?;
    rewrite_content(field(message, "content")?)
}

fn validate_message(message: &Value, role: &str) -> io::Result<()> {
    if message["role"] != role
        || message["id"].as_str().is_none_or(str::is_empty)
        || !message["source"].is_object()
    {
        return Err(invalid(format!("invalid identified {role} message")));
    }
    Ok(())
}

fn rewrite_source(source: &mut Value, role: &str) -> io::Result<()> {
    let object = source
        .as_object_mut()
        .ok_or_else(|| invalid("message source must be an object"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty())
        .ok_or_else(|| invalid("message source has no kind"))?;
    if kind != "plugin" {
        return Ok(());
    }
    let owner = object
        .remove("plugin")
        .and_then(|owner| owner.as_str().map(str::to_owned))
        .ok_or_else(|| invalid("legacy plugin source has no producer name"))?;
    let kind = match owner.as_str() {
        "compact" => "compact-checkpoint",
        "tools-code-mode" | "tools-ptc" => "ptc-mode",
        "dsh-compaction-basic" => "compact-basic",
        "@deepseek-ai/dsh-system-prompt" if role == "system" => "system-prompt",
        "@deepseek-ai/dsh-system-prompt" => "runtime-context",
        "agent-instructions"
        | "session-reference"
        | "team-message"
        | "goal"
        | "skill-invocation"
        | "skill-catalog"
        | "coordinator"
        | "subagent-report"
        | "subagent-settled"
        | "webhook"
        | "agent-message"
        | "model-selection"
        | "plan-mode"
        | "time-context"
        | "tmux-context"
        | "user-approval"
        | "repeat-tool-reminder"
        | "tool-cordis"
        | "cordis-host-runner"
        | "tool-goal"
        | "tool-jobs"
        | "hooks-codex"
        | "hooks-claude-code"
        | "schedule"
        | "dsh-session-title-llm" => &owner,
        _ => {
            object.insert("kind".into(), json!(format!("plugin:{owner}")));
            return Ok(());
        }
    };
    object.insert("kind".into(), json!(kind));
    Ok(())
}

fn lift_tool_result(data: &mut Value) -> io::Result<()> {
    let has_error = data.get("error").is_some();
    let message = message(data)?;
    validate_message(message, "user")?;
    rewrite_source(field(message, "source")?, "user")?;
    let source = &message["source"];
    let call_id = source["callId"].as_str().filter(|id| !id.is_empty());
    let Some(call_id) = call_id.filter(|_| source["kind"] == "tool") else {
        return Err(invalid(
            "tool result does not identify its originating call",
        ));
    };
    let Some([wrapper]) = message["content"].as_array().map(Vec::as_slice) else {
        return Err(invalid("expected one V3 tool-result wrapper"));
    };
    if wrapper["type"] != "tool-result"
        || wrapper["toolCallId"] != call_id
        || wrapper
            .get("isError")
            .is_some_and(|flag| !flag.is_boolean())
        || (has_error && wrapper["isError"] != true)
    {
        return Err(invalid("invalid V3 tool-result wrapper"));
    }
    let mut content = wrapper["content"].clone();
    rewrite_content(&mut content)?;
    let mut target = json!({"id": message["id"], "role": "tool", "source": source, "toolCallId": call_id, "content": content});
    if let Some(flag) = wrapper.get("isError") {
        target["isError"] = flag.clone();
    }
    for (key, value) in message.as_object().expect("validated message") {
        if !matches!(key.as_str(), "id" | "role" | "source" | "content") {
            target[format!("plugin:message:{key}")] = value.clone();
        }
    }
    for (key, value) in wrapper.as_object().expect("validated wrapper") {
        if !matches!(key.as_str(), "type" | "toolCallId" | "content" | "isError") {
            target[format!("plugin:result:{key}")] = value.clone();
        }
    }
    *message = target;
    Ok(())
}

fn rewrite_content(value: &mut Value) -> io::Result<()> {
    let contents = value
        .as_array_mut()
        .ok_or_else(|| invalid("V3 content must be an array"))?;
    for block in contents {
        rewrite_block(block)?;
    }
    Ok(())
}

fn rewrite_block(block: &mut Value) -> io::Result<()> {
    rewrite_tag(field(block, "type")?)
}

fn rewrite_tag(tag: &mut Value) -> io::Result<()> {
    let name = tag
        .as_str()
        .ok_or_else(|| invalid("content type must be a string"))?;
    match name {
        "text" | "reasoning" | "image" | "file" | "tool-call" => (),
        "tool-result" => return Err(unsupported("nested or misplaced V3 tool-result wrapper")),
        _ => *tag = json!(format!("plugin:{name}")),
    }
    Ok(())
}
