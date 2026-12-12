//! Apply the locked feedback protocol to the Core log. A concurrent writer
//! checks the version again at commit time. Never reopen a second writer.
use super::FeedbackOperation;
use crate::conversation::session_command_support::trim;
use dshr_agent_core::{
    DesktopFeedbackWrite as Write, InteractiveInput, InteractiveSessions, MessageFeedbackResult,
};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "反馈请求无效。")
}

fn profile(home: &Path) -> io::Result<ProfilePlan> {
    let plan = ProfilePlan::desktop_builtins(
        &home.join("official-desktop"),
        vec![
            json!({"id":"command-feedback","name":"@deepseek-ai/dsh-command-feedback"}),
            json!({"id":"message-feedback","name":"@deepseek-ai/dsh-message-feedback","config":{"maxNoteBytes":8192}}),
        ],
    )?;
    plan.enabled_config("command-feedback", "@deepseek-ai/dsh-command-feedback")?;
    Ok(plan)
}

fn config(home: &Path) -> io::Result<usize> {
    let plan = profile(home)?;
    let config = plan.enabled_config("message-feedback", "@deepseek-ai/dsh-message-feedback")?;
    config["maxNoteBytes"]
        .as_u64()
        .filter(|n| (1..(1 << 53)).contains(n))
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(invalid)
}

fn items(events: &[Value], id: &str) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    for event in events {
        let data = &event["data"];
        if data["sessionId"] != id {
            continue;
        }
        match event["type"].as_str() {
            Some("feedback/message-put") => {
                let item = &data["item"];
                if let Some(old) = items
                    .iter_mut()
                    .find(|old| old["messageId"] == item["messageId"])
                {
                    *old = item.clone();
                } else {
                    items.push(item.clone());
                }
            }
            Some("feedback/message-delete") => {
                items.retain(|v| v["messageId"] != data["messageId"])
            }
            _ => {}
        }
    }
    items
}

fn success(value: Value) -> Value {
    json!({"ok":true,"value":{"ok":true,"value":value}})
}
fn rejected(error: Value) -> Value {
    json!({"ok":true,"value":{"ok":false,"error":error}})
}

fn prepare(
    op: &FeedbackOperation,
    args: &Value,
    events: &[Value],
    limit: usize,
) -> io::Result<(Value, Option<Write>)> {
    use FeedbackOperation::*;
    let id = args["sessionId"].as_str().ok_or_else(invalid)?;
    let allowed: &[&str] = match op {
        List => &["sessionId"],
        Put => &[
            "sessionId",
            "messageId",
            "ifVersion",
            "rating",
            "category",
            "note",
        ],
        Delete => &["sessionId", "messageId", "ifVersion"],
        Record => &["sessionId", "text", "category"],
    };
    if args
        .as_object()
        .ok_or_else(invalid)?
        .keys()
        .any(|key| !allowed.contains(&key.as_str()))
    {
        return Err(invalid());
    }
    if matches!(op, Record) {
        let mut data = json!({});
        if let Some(raw) = args.get("text") {
            let text = trim(
                raw.as_str()
                    .filter(|s| s.len() <= 512 * 1024)
                    .ok_or_else(invalid)?,
            );
            if !text.is_empty() {
                data["text"] = json!(text);
            }
        }
        if let Some(category) = args.get("category") {
            data["category"] = category.clone();
        }
        return Ok((
            success(json!({"recorded":true})),
            Some(Write::Session {
                event: json!({"type":"feedback/record","data":data}),
            }),
        ));
    }
    let items = items(events, id);
    if matches!(op, List) {
        return Ok((success(json!({"items":items})), None));
    }
    let message = args["messageId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)?;
    let current = items
        .iter()
        .find(|v| v["messageId"] == message)
        .unwrap_or(&Value::Null);
    if matches!(op, Put) {
        if let Some(note) = args.get("note") {
            let note = note.as_str().ok_or_else(invalid)?;
            if trim(note).is_empty() {
                return Ok((rejected(json!({"code":"note-blank"})), None));
            }
            if note.len() > limit {
                return Ok((
                    rejected(
                        json!({"code":"note-too-large","maxBytes":limit,"actualBytes":note.len()}),
                    ),
                    None,
                ));
            }
        }
        if !events.iter().any(|e| {
            e["type"] == "assistant/message"
                && e["surfaceOp"] == "append"
                && e["data"]["message"]["id"] == message
        }) {
            return Ok((
                rejected(json!({"code":"target-not-found","sessionId":id,"messageId":message})),
                None,
            ));
        }
    } else if current.is_null() {
        return Ok((success(json!({"absent":true})), None));
    }
    if args.get("ifVersion") != Some(&current["version"]) {
        return Ok((
            rejected(json!({"code":"version-conflict","current":current})),
            None,
        ));
    }
    let expected_version = current["version"].as_str().map(str::to_owned);
    let (value, event) = if matches!(op, Delete) {
        (
            json!({"absent":true}),
            json!({"type":"feedback/message-delete","data":{"sessionId":id,"messageId":message}}),
        )
    } else {
        if !current.is_null()
            && ["rating", "note", "category"]
                .iter()
                .all(|k| current.get(*k) == args.get(*k))
        {
            return Ok((success(current.clone()), None));
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as u64;
        let mut item = json!({"messageId":message,"rating":args["rating"],"version":dshr_agent_core::new_id()?,
            "createdAt":current["createdAt"].as_u64().unwrap_or(now),
            "updatedAt":current["updatedAt"].as_u64().unwrap_or(0).max(now)});
        for key in ["note", "category"] {
            if let Some(v) = args.get(key) {
                item[key] = v.clone();
            }
        }
        let event = json!({"type":"feedback/message-put","data":{"sessionId":id,"item":item}});
        (item, event)
    };
    Ok((
        success(value),
        Some(Write::Message {
            expected_version,
            event,
        }),
    ))
}

pub(super) async fn request(
    home: &Path,
    workspace: &Path,
    id: &str,
    input: Option<InteractiveInput>,
    op: FeedbackOperation,
    args: Value,
) -> io::Result<(Value, bool)> {
    if args["sessionId"] != id {
        return Err(invalid());
    }
    let limit = config(home)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    for _ in 0..3 {
        let log = store.committed_log(workspace, id)?;
        let (response, write) = prepare(&op, &args, log.events(), limit)?;
        let Some(write) = write else {
            return Ok((response, false));
        };
        if commit(&store, workspace, id, input.as_ref(), write).await? {
            return Ok((response, true));
        }
    }
    Err(io::ErrorKind::WouldBlock.into())
}

async fn commit(
    store: &InteractiveSessions,
    workspace: &Path,
    id: &str,
    input: Option<&InteractiveInput>,
    write: Write,
) -> io::Result<bool> {
    let result = match store.commit_message_feedback(workspace, id, &write) {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            let Some(input) = input else { return Err(e) };
            input
                .commit_message_feedback(write)?
                .await
                .map_err(io::Error::other)??
        }
        result => result?,
    };
    Ok(matches!(result, MessageFeedbackResult::Committed))
}

// Same per-home identity as the pinned anonymous-user-id plugin. Persistence
// is best effort, and an unavailable home still gets a stable in-process ID.
fn anonymous_id(home: &Path) -> io::Result<String> {
    use std::{
        collections::HashMap,
        fs,
        io::Write,
        path::PathBuf,
        sync::{LazyLock, Mutex},
    };
    static IDS: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Default::default);
    let dir = home.join("official-desktop");
    let path = dir.join(".anonymous-user-id");
    let mut ids = IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = ids.get(&path) {
        return Ok(id.clone());
    }
    let read = || {
        let text = fs::read_to_string(&path).ok()?;
        let id = trim(&text);
        (id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            }))
        .then(|| id.to_owned())
    };
    let id = if let Some(id) = read() {
        id
    } else {
        let created = dshr_agent_core::new_id()?;
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut file) = fs::File::create_new(&path) {
            let _ = writeln!(file, "{created}");
        }
        read().unwrap_or(created)
    };
    ids.insert(path, id.clone());
    Ok(id)
}

pub(super) async fn command(
    home: &Path,
    workspace: &Path,
    id: &str,
    active: Option<InteractiveInput>,
    raw_input: String,
    has_attachments: bool,
) -> io::Result<Value> {
    profile(home)?;
    let command = dshr_agent_core::new_id()?;
    let mut events = vec![
        json!({"type":"command/run","data":{"commandId":command,"name":"feedback","source":{"kind":"user"}}}),
    ];
    let text = trim(&raw_input);
    let result = if has_attachments {
        json!({"kind":"error","text":"/feedback does not accept attachments"})
    } else if text.is_empty() {
        json!({"kind":"error","text":"Feedback text is required. Usage: /feedback <text>"})
    } else {
        events.push(json!({"type":"feedback/record","data":{"text":text}}));
        json!({"kind":"success","text":format!("Feedback recorded for session {id}\nAnonymous user: {}.",anonymous_id(home)?)})
    };
    let mut done = result.clone();
    done["commandId"] = json!(command);
    events.push(json!({"type":"command/done","data":done}));
    let write = Write::Command {
        execution: json!({"commandId":command,"events":events,"result":result}),
        raw_input,
        has_attachments,
    };
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    if !commit(&store, workspace, id, active.as_ref(), write).await? {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(json!({"commandId":command,"result":result}))
}
