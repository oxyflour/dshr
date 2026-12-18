use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};

pub(crate) const NAME: &str = "present";
pub(crate) const EVENT: &str = "deliverables/presented";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    files: Vec<DeclaredFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclaredFile {
    path: String,
    #[serde(default)]
    description: Option<String>,
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: NAME.into(),
        description: "Declare existing files as final deliverables for the user. Call after the files are ready. The desktop may display them after the turn. For files needed earlier, link them in the response. The user opens the source files without making a copy.".into(),
        input_schema: json!({"type":"object", "required":["files"], "properties":{
            "files":{"type":"array", "description":"The most important final deliverables, usually one or two.", "items":{
                "type":"object", "additionalProperties":false, "required":["path"], "properties":{
                    "path":{"type":"string","description":"Existing regular file. Relative paths use the session working directory."},
                    "description":{"type":"string","description":"Brief description for the user."}
                }
            }}
        }}),
    }
}

pub(crate) fn execute(
    session: &mut Session,
    call: &ToolCall,
    maximum: usize,
    cancellation: &Cancellation,
) -> io::Result<ToolReply> {
    execute_with(&call.arguments, maximum, cancellation, |path| {
        crate::fs_search::presented_file(session, path)
    })
}

fn execute_with(
    arguments: &str,
    maximum: usize,
    cancellation: &Cancellation,
    mut resolve: impl FnMut(&Path) -> io::Result<PathBuf>,
) -> io::Result<ToolReply> {
    let invalid = |message: String| ToolReply::failure(message, "ToolArgsError", "INVALID_ARGS");
    let args: Arguments = match serde_json::from_str(arguments) {
        Ok(args) => args,
        Err(error) => return Ok(invalid(format!("Invalid present arguments: {error}"))),
    };
    if !(1..=maximum).contains(&args.files.len()) {
        return Ok(invalid(format!("present accepts 1 to {maximum} files")));
    }
    let mut files = Vec::with_capacity(args.files.len());
    let mut receipt = Vec::with_capacity(args.files.len());
    for file in args.files {
        cancellation.check()?;
        if file.path.trim().is_empty() {
            return Ok(invalid("present requires a non-empty file path".into()));
        }
        let path = match resolve(Path::new(&file.path)) {
            Ok(path) => path,
            Err(error) => {
                let (detail, code) = match error.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => (
                        "file not found. Check the path, create the file if needed, and retry",
                        "FS_NOT_FOUND",
                    ),
                    io::ErrorKind::InvalidInput => ("not a regular file", "FS_NOT_REGULAR_FILE"),
                    io::ErrorKind::PermissionDenied => {
                        ("not available in the session workspace", "FS_ACCESS_DENIED")
                    }
                    _ => return Err(error),
                };
                return Ok(ToolReply::failure(
                    format!("Cannot present {}: {detail}.", file.path),
                    "FsError",
                    code,
                ));
            }
        };
        let path = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "delivery file path is not Unicode",
            )
        })?;
        receipt.push(format!("Presented {path}"));
        let mut record = json!({"path":path});
        if let Some(description) = file.description {
            record["description"] = Value::String(description);
        }
        files.push(record);
    }
    cancellation.check()?;
    Ok(ToolReply::text(
        receipt.join("\n"),
        Some(Value::Array(files)),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn authorize_program_delivery(
    session: &Session,
    root: &ToolCall,
    first: usize,
    cwd: &Path,
    packet: &Value,
    maximum: usize,
    receipts: &mut BTreeMap<String, Value>,
    cancellation: &Cancellation,
) -> io::Result<Value> {
    cancellation.check()?;
    let invalid = || crate::invalid("delivery requires a committed PTC present dispatch");
    let id = packet["subCallId"].as_str().ok_or_else(invalid)?;
    let arguments = packet.get("arguments").ok_or_else(invalid)?;
    let start = session.events()[first..].iter().rev().find(|event| {
        matches!(
            event["type"].as_str(),
            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch")
        ) && event["data"]["subCallId"] == id
    });
    if receipts.contains_key(id)
        || !start.is_some_and(|event| {
            let data = &event["data"];
            event["type"] == "tool/ptc-dispatch-start"
                && data["name"] == NAME
                && data["rootCallId"] == root.id
                && data["parentCallId"] == root.id
                && data.get("arguments") == Some(arguments)
        })
    {
        return Err(invalid());
    }
    let reply = execute_with(
        &serde_json::to_string(arguments)?,
        maximum,
        cancellation,
        |path| crate::fs_search::presented_file_at(session.workspace(), cwd, path),
    )?;
    if let Some(error) = reply.error {
        receipts.insert(id.into(), Value::Null);
        return Ok(json!({"failure":error,"message":reply.content[0]["text"]}));
    }
    let files = reply.meta.ok_or_else(invalid)?;
    let turn = session.events()[..first]
        .iter()
        .rev()
        .find(|event| matches!(event["type"].as_str(), Some("turn/start" | "turn/end")))
        .filter(|event| event["type"] == "turn/start")
        .and_then(|event| event["data"]["turn"].as_u64())
        .ok_or_else(invalid)?;
    receipts.insert(id.into(), json!({"turn":turn,"callId":id,"files":files}));
    Ok(json!({"files":files}))
}
