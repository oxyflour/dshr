use std::io;

use serde_json::Value;

use crate::{invalid, number};

use super::super::unsupported;

pub(super) fn validate(event: &Value, kind: &str) -> io::Result<()> {
    let (required, optional) = disposition(kind)
        .ok_or_else(|| unsupported(format!("unclassified V2 event type {kind:?}")))?;
    let data = &event["data"];
    exact(data, required, optional, kind)?;
    match kind {
        "user/message" | "tool/result" | "assistant/message" => {
            let op = event
                .get("surfaceOp")
                .ok_or_else(|| invalid("V2 message requires surfaceOp"))?;
            if *op != "append" {
                exact(op, &["op", "start", "end"], &[], "V2 surface replacement")?;
                if op["op"] != "replace" {
                    return Err(invalid("invalid V2 surface replacement"));
                }
            }
            if event.get("sourceEventSeqs").is_some_and(|sources| {
                kind == "assistant/message" || sources.as_array().is_none_or(Vec::is_empty)
            }) {
                return Err(invalid("invalid V2 message source references"));
            }
        }
        _ if event.get("surfaceOp").is_some() || event.get("sourceEventSeqs").is_some() => {
            return Err(invalid("V2 log-only event has message surface metadata"));
        }
        _ => (),
    }
    match kind {
        "request/header" => request_header(data),
        "tool/result" => tool_result(data),
        "assistant/message" | "assistant/attempt" => assistant_stream(&data["stream"]),
        "compaction/summary" => {
            content(&data["summary"])?;
            if let Some(raw) = data.get("rawOutput") {
                content(raw)?;
            }
            Ok(())
        }
        "tool/code-dispatch" => content(&data["content"]),
        "team/message/queued" => content(&data["message"]["content"]),
        "session/end-seed" if data.get("inherited").is_some_and(|marker| marker != true) => {
            Err(invalid("V2 inherited marker must be true"))
        }
        "agent-preset/selected" if !data["agentPreset"].is_string() => {
            Err(invalid("V2 preset id must be a string"))
        }
        _ => Ok(()),
    }
}

pub(super) fn message<'a>(value: &'a Value, role: Option<&str>) -> io::Result<&'a str> {
    exact(
        value,
        &["id", "role", "source", "content"],
        &[],
        "V2 message",
    )?;
    let actual = value["role"].as_str();
    if role.map_or_else(
        || !matches!(actual, Some("user" | "system" | "assistant")),
        |role| actual != Some(role),
    ) {
        return Err(invalid("invalid V2 message role"));
    }
    let id = text(value, "id")?;
    let source = &value["source"];
    let kind = text(source, "kind")?;
    if !matches!(
        kind,
        "user"
            | "plugin"
            | "model"
            | "tool"
            | "agent-instructions"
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
    ) {
        return Err(unsupported("unclassified V2 message source"));
    }
    if kind == "plugin" {
        text(source, "plugin")?;
    }
    if actual == Some("assistant") && kind != "model" {
        return Err(invalid("V2 assistant message requires a model source"));
    }
    content(&value["content"])?;
    Ok(id)
}

fn request_header(data: &Value) -> io::Result<()> {
    let header = &data["header"];
    exact(
        header,
        &["config"],
        &["adapterDefaults", "system", "tools"],
        "V2 request header",
    )?;
    let config = &header["config"];
    exact(
        config,
        &["provider", "model"],
        &["reasoningEffort", "temperature", "maxTokens", "stop"],
        "V2 request config",
    )?;
    text(config, "provider")?;
    text(config, "model")?;
    if !matches!(
        data["reason"].as_str(),
        Some("initial" | "resume" | "change" | "series")
    ) || data.get("startsSeries").is_some_and(|value| value != true)
        || header.get("system").is_some_and(|value| !value.is_string())
        || config
            .get("reasoningEffort")
            .is_some_and(|value| value.as_str().is_none_or(str::is_empty))
        || config
            .get("temperature")
            .is_some_and(|value| !value.is_number())
        || config
            .get("maxTokens")
            .is_some_and(|_| number(config, "maxTokens").is_none_or(|value| value == 0))
        || config.get("stop").is_some_and(|value| {
            value
                .as_array()
                .is_none_or(|stops| stops.iter().any(|stop| !stop.is_string()))
        })
    {
        return Err(invalid("invalid V2 request configuration"));
    }
    if let Some(defaults) = header.get("adapterDefaults") {
        exact(
            defaults,
            &[],
            &["reasoningEffort", "maxTokens"],
            "V2 adapter defaults",
        )?;
        for (key, marker) in defaults.as_object().expect("validated defaults") {
            if marker != true || config.get(key).is_none() {
                return Err(invalid("V2 adapter default lacks its request config value"));
            }
        }
    }
    if let Some(tools) = header.get("tools") {
        let tools = tools
            .as_array()
            .ok_or_else(|| invalid("V2 header tools must be an array"))?;
        for tool in tools {
            exact(
                tool,
                &["name", "description", "parameters"],
                &[],
                "V2 tool schema",
            )?;
            text(tool, "name")?;
            if !tool["description"].is_string() || !tool["parameters"].is_object() {
                return Err(invalid("invalid V2 tool schema"));
            }
        }
    }
    Ok(())
}

fn tool_result(data: &Value) -> io::Result<()> {
    let message = &data["message"];
    let id = text(message, "id")?;
    let source = &message["source"];
    exact(source, &["kind", "callId"], &[], "V2 tool-result source")?;
    let call_id = text(source, "callId")?;
    let inner = message["content"]
        .as_array()
        .and_then(|items| {
            let [result] = items.as_slice() else {
                return None;
            };
            Some(result)
        })
        .ok_or_else(|| invalid("V2 tool result requires one legacy tool-result block"))?;
    if source["kind"] != "tool" || inner["type"] != "tool-result" || inner["toolCallId"] != call_id
    {
        return Err(invalid("V2 result and tool-call identities disagree"));
    }
    if let Some(error) = data.get("error") {
        exact(error, &["name", "code"], &[], "V2 tool-result error")?;
        text(error, "name")?;
        if inner["isError"] != true {
            return Err(invalid("V2 error metadata requires an error result"));
        }
        if text(error, "code")? == "TOOL_NOT_STARTED" {
            let prefix = format!("interrupted-tool-result-{call_id}-");
            let suffix = id
                .strip_prefix(&prefix)
                .ok_or_else(|| invalid("invalid V2 interrupted tool result id"))?;
            if (suffix.len() > 1 && suffix.starts_with('0'))
                || !suffix.bytes().all(|byte| byte.is_ascii_digit())
                || suffix
                    .parse::<u64>()
                    .ok()
                    .is_none_or(|seq| seq > crate::MAX_SAFE_INTEGER)
            {
                return Err(invalid("invalid V2 interrupted tool result id"));
            }
        }
    }
    Ok(())
}

fn assistant_stream(value: &Value) -> io::Result<()> {
    let stream = value
        .as_array()
        .ok_or_else(|| invalid("V2 assistant stream must be an array"))?;
    for item in stream {
        if !item.is_object() {
            return Err(invalid("invalid V2 assistant stream entry"));
        }
        let chunk = &item["chunk"];
        if item["type"] == "chunk" {
            match chunk["type"].as_str() {
                Some("block-start") => content_kind(&chunk["blockType"])?,
                Some("block-end") => block(&chunk["block"])?,
                Some(_) => (),
                None => return Err(invalid("invalid V2 assistant chunk")),
            }
        }
    }
    Ok(())
}

fn content(value: &Value) -> io::Result<()> {
    for item in value
        .as_array()
        .ok_or_else(|| invalid("V2 content must be an array"))?
    {
        block(item)?;
    }
    Ok(())
}

fn content_kind(value: &Value) -> io::Result<()> {
    if !matches!(
        value.as_str(),
        Some("text" | "reasoning" | "image" | "file" | "tool-call" | "tool-result")
    ) {
        return Err(unsupported("unclassified V2 content type"));
    }
    Ok(())
}

fn block(value: &Value) -> io::Result<()> {
    content_kind(&value["type"])?;
    match value["type"].as_str() {
        Some("text" | "reasoning") => {
            exact(value, &["type", "text"], &[], "V2 text block")?;
            if !value["text"].is_string() {
                return Err(invalid("V2 text block must carry text"));
            }
        }
        Some("tool-call") => {
            exact(
                value,
                &["type", "id", "name", "arguments"],
                &[],
                "V2 tool call block",
            )?;
            text(value, "id")?;
            text(value, "name")?;
            if !value["arguments"].is_string() {
                return Err(invalid("V2 tool call arguments must be a string"));
            }
        }
        Some("tool-result") => {
            exact(
                value,
                &["type", "toolCallId", "content"],
                &["isError"],
                "V2 tool result block",
            )?;
            text(value, "toolCallId")?;
            if value.get("isError").is_some_and(|flag| !flag.is_boolean()) {
                return Err(invalid("invalid V2 tool result flag"));
            }
            content(&value["content"])?;
        }
        Some("file") => {
            exact(value, &["type", "attachment"], &[], "V2 file block")?;
            let attachment = &value["attachment"];
            exact(
                attachment,
                &["attachmentId", "name", "bytes"],
                &[],
                "V2 file attachment",
            )?;
            text(attachment, "attachmentId")?;
            if !attachment["name"].is_string() || number(attachment, "bytes").is_none() {
                return Err(invalid("invalid V2 file attachment"));
            }
        }
        Some("image") => image(value)?,
        _ => (),
    }
    Ok(())
}

fn image(value: &Value) -> io::Result<()> {
    exact(value, &["type", "attachment"], &[], "V2 image block")?;
    let attachment = &value["attachment"];
    exact(
        attachment,
        &["attachmentId", "mediaType", "bytes", "width", "height"],
        &["name", "originalDimensions"],
        "V2 image attachment",
    )?;
    text(attachment, "attachmentId")?;
    if !matches!(
        attachment["mediaType"].as_str(),
        Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
    ) || number(attachment, "bytes").is_none()
        || attachment.get("name").is_some_and(|name| !name.is_string())
    {
        return Err(invalid("invalid V2 image attachment"));
    }
    super::positive(attachment, "width")?;
    super::positive(attachment, "height")?;
    if let Some(original) = attachment.get("originalDimensions") {
        exact(
            original,
            &["width", "height"],
            &[],
            "V2 original image dimensions",
        )?;
        super::positive(original, "width")?;
        super::positive(original, "height")?;
    }
    Ok(())
}

fn text<'a>(value: &'a Value, field: &str) -> io::Result<&'a str> {
    value[field]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid(format!("V2 field {field} requires a nonempty string")))
}

pub(in crate::migration) fn exact(
    value: &Value,
    required: &[&str],
    optional: &[&str],
    subject: &str,
) -> io::Result<()> {
    let value = value
        .as_object()
        .ok_or_else(|| invalid(format!("{subject} must be an object")))?;
    if let Some(field) = required.iter().find(|field| !value.contains_key(**field)) {
        return Err(invalid(format!("{subject} lacks required field {field}")));
    }
    if let Some(field) = value
        .keys()
        .find(|field| !required.contains(&field.as_str()) && !optional.contains(&field.as_str()))
    {
        return Err(unsupported(format!(
            "{subject} has unclassified field {field:?}"
        )));
    }
    Ok(())
}

type Disposition = (&'static [&'static str], &'static [&'static str]);

pub(in crate::migration) fn known_in_v1(kind: &str) -> bool {
    !matches!(
        kind,
        "assistant/attempt" | "feedback/message-put" | "feedback/message-delete"
    ) && (kind == "assistant/chunk" || disposition(kind).is_some())
}

fn disposition(kind: &str) -> Option<Disposition> {
    Some(match kind {
        "agent-preset/selected" => (&["agentPreset"], &[]),
        "agent/inbox/spliced" => (
            &["target", "start", "inserted"],
            &["removedCount", "outcome"],
        ),
        "approval/asked" => (&["id", "toolName"], &["callId", "reason"]),
        "approval/decided" => (&["id", "outcome"], &[]),
        "approval/policy" => (&["policy"], &["source"]),
        "assistant/attempt" => (&["turn", "step", "stream"], &[]),
        "assistant/message" => (
            &["turn", "step", "message", "stream"],
            &["usage", "interrupted"],
        ),
        "command/done" => (&["commandId", "kind"], &["text", "sourceEventSeq"]),
        "command/run" => (&["commandId", "name", "source"], &["args"]),
        "compaction/end" => (&["compactionId", "turn"], &["sourceCommandId", "error"]),
        "compaction/prune" => (
            &["shadowedRange", "shadowedSeqs", "shadowedTokenCount"],
            &[],
        ),
        "compaction/start" => (&["compactionId", "turn"], &["sourceCommandId"]),
        "compaction/summary" => (
            &[
                "compactionId",
                "summary",
                "shadowedRange",
                "shadowedSeqs",
                "shadowedTokenCount",
                "provider",
                "model",
            ],
            &[
                "sourceCommandId",
                "maxTokens",
                "usage",
                "rawOutput",
                "llmStreamCall",
            ],
        ),
        "feedback/message-delete" => (&["sessionId", "messageId"], &[]),
        "feedback/message-put" => (&["sessionId", "item"], &[]),
        "feedback/record" => (&["text"], &[]),
        "goal/change" => (
            &["kind", "version", "operation"],
            &[
                "goal",
                "roundsStarted",
                "createdAt",
                "updatedAt",
                "cleared",
                "clearedAt",
            ],
        ),
        "hook/invoked" => (&["turn", "point", "dialect", "handlerId"], &["matcher"]),
        "hook/result" => (
            &["turn", "point", "handlerId", "decision", "durationMs"],
            &["exitCode", "stderrSummary"],
        ),
        "llm/retry" => (
            &[
                "retryId",
                "turn",
                "step",
                "provider",
                "mode",
                "policyKey",
                "retry",
                "delayMs",
                "failure",
            ],
            &["maxRetries"],
        ),
        "llm/retry-started" => (&["retryId", "turn", "step", "retry"], &[]),
        "model/selection" => (&["provider", "model"], &["reasoningEffort"]),
        "permission/preset" => (&["preset"], &[]),
        "plan/mode" => (&["active"], &[]),
        "request/context" => (&["provider", "model"], &["contextWindow"]),
        "request/header" => (&["header", "reason"], &["startsSeries"]),
        "sandbox/mode" => (&["mode"], &["source"]),
        "schedule/change" => (&["version", "operation"], &["schedule", "id", "acceptedAt"]),
        "session/end-seed" => (&[], &["inherited"]),
        "session-log-deepseek/delivery-accepted" => {
            (&["sessionId", "throughSeq"], &["sessionFormatVersion"])
        }
        "session/title" => (&["title", "messageSeqs", "source"], &[]),
        "session/title-llm-request" => (
            &[
                "titleProvider",
                "messageSeqs",
                "route",
                "system",
                "messages",
                "maxTokens",
            ],
            &[],
        ),
        "step/end" | "step/start" => (&["turn", "step"], &[]),
        "subagent/descriptor" => (
            &["version", "provider"],
            &[
                "mode",
                "label",
                "agentProvider",
                "agentModel",
                "agentReasoningEffort",
                "persona",
                "toolFilter",
            ],
        ),
        "subagent/model-selection-policy" => (&["allowedModels"], &[]),
        "team/member" => (&["version", "teamId", "member"], &[]),
        "team/message/delivered" => (&["version", "teamId", "messageId", "targetId"], &[]),
        "team/message/queued" => (&["version", "teamId", "message"], &[]),
        "team/task" => (&["version", "teamId", "task"], &[]),
        "todo/write" => (&["todos"], &[]),
        "tool-workflow/agent-end" => (&["runId", "seq", "outcome"], &[]),
        "tool-workflow/agent-start" => (&["runId", "seq", "label", "childId"], &["phase"]),
        "tool-workflow/run-end" => (&["runId", "stopReason"], &[]),
        "tool-workflow/run-start" => (&["runId", "name"], &[]),
        "tool/call" => (&["turn", "step", "callId", "name", "arguments"], &[]),
        "tool/code-dispatch" => (
            &[
                "rootCallId",
                "parentCallId",
                "subCallId",
                "name",
                "arguments",
                "isError",
                "content",
            ],
            &[],
        ),
        "tool/code-dispatch-start" => (
            &[
                "rootCallId",
                "parentCallId",
                "subCallId",
                "name",
                "arguments",
            ],
            &[],
        ),
        "tool/result" => (&["turn", "step", "message"], &["error", "meta"]),
        "turn/end" => (&["turn", "reason"], &[]),
        "turn/start" => (&["turn"], &[]),
        "user/message" => (&["role", "id", "content", "source"], &[]),
        "web/deepseek-search-llm-request" => (&["endpoint", "apiVersion", "body"], &[]),
        _ => return None,
    })
}
