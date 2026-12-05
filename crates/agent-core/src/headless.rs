//! One-shot CLI output compatible with dsh-headless 0.2.2-rc.5.
//! The event projection follows dsh-headless under the Apache 2.0 license.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use dshr_agent_core::{
    Agent, Cancellation, Notification, PersistenceBackend, Session, SessionLocation, TurnOutcome,
    new_id,
};
use serde_json::{Value, json};

pub(crate) const TASK_REQUIRED: &str =
    "a task is required, for example: dshr --profile headless \"run the tests\"";

pub(crate) const NAMED_HELP: &str = "\
Usage: dshr --profile headless [options] [task...]

Answer one task and exit; the answer goes to stdout and diagnostics to stderr.

Arguments:
  task...                     the task text; multiple words are joined by spaces, and `-` reads stdin

Options:
  --json                      write newline-delimited run events to stdout instead of the final message
  --session-id <id>           adopt the persisted Session with this id; an unknown id is an error
  --permission-mode <preset>  select a configured permission preset for this task, including on resume
  --approval-policy <policy>  set approval behavior after selecting the permission preset
  --add-dir <path>             allow an additional physical absolute directory under workspace-write (repeatable)
  --data-dir <path>            use this DSHR session directory
  --dsh-install <path>         use the locked DSH installation for profile composition
  -h, --help                  show this help";

fn named_option_value(flag: &str) -> Option<&'static str> {
    match flag {
        "--session-id" => Some("<id>"),
        "--permission-mode" => Some("<preset>"),
        "--approval-policy" => Some("<policy>"),
        "--add-dir" | "--data-dir" | "--dsh-install" => Some("<path>"),
        _ => None,
    }
}

pub(crate) fn named_requests_json(args: &[OsString]) -> bool {
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--json") => return true,
            Some("--") => break,
            Some(flag) if named_option_value(flag).is_some() => {
                args.next();
            }
            _ => {}
        }
    }
    false
}

/// Normalize the launcher form to the existing Headless options. In the locked
/// app, options can occur on either side of the task and `--` ends parsing.
pub(crate) fn named_args(args: &[OsString]) -> io::Result<Option<Vec<OsString>>> {
    let mut args = args.iter();
    let mut options = Vec::new();
    let mut words = Vec::new();
    while let Some(argument) = args.next() {
        let Some(text) = argument.to_str() else {
            return Err(invalid("task and options must be Unicode"));
        };
        match text {
            "--" => {
                words.extend(args.cloned());
                break;
            }
            "--help" | "-h" => return Ok(None),
            "--json" => options.push(argument.clone()),
            flag if flag.starts_with('-') && flag != "-" => {
                let (flag, inline) = flag
                    .split_once('=')
                    .map_or((flag, None), |(flag, value)| (flag, Some(value)));
                let placeholder = named_option_value(flag)
                    .ok_or_else(|| invalid(format!("unknown option '{text}'")))?;
                let value = if let Some(value) = inline {
                    value.into()
                } else {
                    args.next().cloned().ok_or_else(|| {
                        invalid(format!("option '{flag} {placeholder}' argument missing"))
                    })?
                };
                let value = match flag {
                    "--add-dir" => {
                        if !Path::new(&value).is_absolute() {
                            return Err(invalid(
                                "--add-dir requires an absolute directory path in the execution environment",
                            ));
                        }
                        value
                    }
                    "--permission-mode" => {
                        let value = value
                            .to_str()
                            .ok_or_else(|| invalid("permission preset must be Unicode"))?
                            .trim();
                        if value.is_empty() {
                            return Err(invalid(
                                "--permission-mode requires a non-empty preset name",
                            ));
                        }
                        value.into()
                    }
                    _ => value,
                };
                options.extend([flag.into(), value]);
            }
            _ => words.push(argument.clone()),
        }
    }
    if words.len() > 1 && words.iter().any(|word| word == "-") {
        return Err(invalid("`-` must be the only task argument"));
    }
    let task = task(words.into_iter())?;
    if task.as_ref().is_some_and(|task| task.trim().is_empty())
        || (task.is_none() && io::stdin().is_terminal())
    {
        return Err(invalid(TASK_REQUIRED));
    }
    options.push("--".into());
    options.extend(task.map(OsString::from));
    Ok(Some(options))
}

pub(crate) fn task(args: impl Iterator<Item = OsString>) -> io::Result<Option<String>> {
    let words = args
        .map(|word| {
            word.into_string()
                .map_err(|_| invalid("task must be Unicode"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    if words.len() > 1 && words.iter().any(|word| word == "-") {
        return Err(invalid("- must be the only task argument"));
    }
    Ok((!words.is_empty()).then(|| words.join(" ")))
}

pub(crate) fn read_task(
    task: Option<String>,
    required_message: &'static str,
) -> io::Result<String> {
    let stdin = io::stdin();
    let text = match task {
        Some(text) if text != "-" => text,
        None if stdin.is_terminal() => return Err(invalid(required_message)),
        _ => {
            let mut bytes = Vec::new();
            stdin.lock().read_to_end(&mut bytes)?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    if text.trim().is_empty() {
        return Err(invalid(required_message));
    }
    Ok(text)
}

pub(crate) fn requests_json(args: &[OsString]) -> bool {
    // This also runs on usage errors, when normal argument parsing may have stopped.
    let mut args = args.iter();
    while let Some(flag) = args.next().and_then(|flag| flag.to_str()) {
        match flag {
            "--json" => return true,
            "--" | "-" => break,
            "--data-dir"
            | "--profile"
            | "--persistence"
            | "--workspace"
            | "--session-id"
            | "--dsh-install"
            | "--script"
            | "--model"
            | "--reasoning-effort"
            | "--attach-image"
            | "--image-ingest"
            | "--image-projection"
            | "--image-transport"
            | "--working-directory-backend"
            | "--skill-backend"
            | "--instructions-backend"
            | "--search-backend"
            | "--read-backend"
            | "--mutation-backend"
            | "--todo-backend"
            | "--mcp-backend"
            | "--ptc-startup"
            | "--allow-tool"
            | "--permission-mode"
            | "--approval-policy"
            | "--cancel-after-ms" => {
                args.next();
            }
            _ if !flag.starts_with('-') => break,
            _ => {}
        }
    }
    false
}

pub(crate) fn open_session(
    store: PersistenceBackend,
    workspace: Option<&Path>,
    id: Option<String>,
) -> io::Result<Session> {
    let workspace = match workspace {
        Some(path) => std::path::absolute(path)?,
        None => std::env::current_dir()?,
    };
    if !workspace.is_dir() {
        return Err(invalid("workspace must be an existing directory"));
    }
    let Some(id) = id else {
        let location =
            SessionLocation::new(store, &workspace, format!("session-{}", new_id()?), true)?;
        return Session::open(location);
    };
    let location = SessionLocation::new(store, &workspace, id.clone(), false)?;
    // Examine the log held by the writer, so an earlier observation cannot race adoption.
    let session = Session::open_existing(location).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            invalid(format!(
                "session \"{id}\" does not exist; omit --session-id to start a new Session"
            ))
        } else {
            error
        }
    })?;
    assert_adoptable(&session, &workspace)?;
    Ok(session)
}

fn assert_adoptable(session: &Session, workspace: &Path) -> io::Result<()> {
    let header = session.header();
    let id = session.id();
    let mut preset = header["agentPreset"].as_str();
    for event in session
        .events()
        .iter()
        .filter(|event| event["type"] == "agent-preset/selected")
    {
        preset = Some(
            event["data"]["agentPreset"]
                .as_str()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| invalid(format!(
                    "session \"{id}\" records a malformed agent-preset/selected event and cannot be adopted"
                )))?,
        );
    }
    if let Some(preset) = preset {
        return Err(invalid(format!(
            "session \"{id}\" runs under agent preset \"{preset}\", which the one-shot runner does not compose"
        )));
    }
    if header["origin"] == "subagent" {
        return Err(invalid(format!(
            "session \"{id}\" is a subagent session and cannot be driven directly"
        )));
    }
    let cwd = header["cwd"].as_str().ok_or_else(|| {
        invalid(format!(
            "session \"{id}\" recorded no working directory, so it cannot be adopted"
        ))
    })?;
    if Path::new(cwd) != workspace {
        return Err(invalid(format!(
            "session \"{id}\" was recorded in \"{cwd}\", not \"{}\"",
            workspace.display()
        )));
    }
    Ok(())
}

pub(crate) fn report_error(error: &io::Error) -> io::Result<()> {
    write_bounded(
        &mut io::stdout().lock(),
        json!({"type":"error", "message":error.to_string()}),
    )
}

pub(crate) fn drive(
    agent: &mut Agent<'_>,
    session: &mut Session,
    prompt: &str,
    images: &[std::path::PathBuf],
    cancel: &Cancellation,
    json: bool,
) -> io::Result<ExitCode> {
    project(session, json, |session, notify| {
        agent
            .run(session, prompt, images, cancel, &mut |event| {
                if let Notification::Committed { event, .. } = event {
                    notify(event)?;
                }
                Ok(())
            })
            .map(|outcome| matches!(outcome, TurnOutcome::Aborted))
    })
}

pub(crate) fn project(
    session: &mut Session,
    json: bool,
    run: impl FnOnce(&mut Session, &mut dyn FnMut(&Value) -> io::Result<()>) -> io::Result<bool>,
) -> io::Result<ExitCode> {
    let mut out = io::stdout().lock();
    if json {
        write_bounded(
            &mut out,
            json!({"type":"session", "sessionId":session.id(), "cwd":session.workspace()}),
        )?;
    }
    let mut projection = Projection::default();
    let outcome = run(session, &mut |event| {
        projection.observe(event, json.then_some(&mut out))
    });
    match outcome {
        Ok(true) => projection.reason = json!({"kind":"aborted","reason":{"kind":"user"}}),
        Err(error) if projection.reason.is_null() || projection.reason["kind"] == "completed" => {
            return Err(error);
        }
        _ => (),
    }
    let Projection { reason, text, .. } = projection;
    if json {
        write_line(
            &mut out,
            &json!({"type":"final", "sessionId":session.id(), "reason":reason, "text":text}),
        )?;
    } else {
        writeln!(out, "{text}")?;
    }
    if reason["kind"] == "error" {
        let error = &reason["error"];
        let code = error["code"].as_str().unwrap_or("ERROR");
        let message = error["message"].as_str().unwrap_or("model request failed");
        eprintln!("dshr: {code}: {message}");
    }
    Ok(if reason["kind"] == "completed" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[derive(Default)]
struct Projection {
    started: bool,
    reason: Value,
    text: String,
    usage: Option<Value>,
    missing_usage: bool,
}

impl Projection {
    fn observe(&mut self, event: &Value, out: Option<&mut impl Write>) -> io::Result<()> {
        let kind = event["type"].as_str().unwrap_or_default();
        let data = &event["data"];
        if kind == "turn/start" {
            self.started = true;
            self.reason = Value::Null;
        }
        if !self.started {
            return Ok(());
        }
        if kind == "turn/end" {
            self.reason = data["reason"].clone();
        }
        if kind == "assistant/message" {
            let text = join_text(&data["message"]["content"]);
            if !text.is_empty() {
                self.text = text;
            }
        }
        let Some(out) = out else { return Ok(()) };
        let projected = match kind {
            "turn/start" => json!({"type":"status", "phase":"turn_start", "turn":data["turn"]}),
            "step/start" => {
                json!({"type":"status", "phase":"step_start", "turn":data["turn"], "step":data["step"]})
            }
            "assistant/attempt" | "assistant/message" => {
                self.accumulate_usage(data);
                if let Some(blocks) = data["message"]["content"].as_array() {
                    for block in blocks {
                        let output_kind = match block["type"].as_str() {
                            Some("text") => "text",
                            Some("reasoning") => "thinking",
                            _ => continue,
                        };
                        write_bounded(out, json!({"type":output_kind, "text":block["text"]}))?;
                    }
                }
                return Ok(());
            }
            "step/end" => {
                let mut step = json!({"type":"status", "phase":"step_end", "turn":data["turn"], "step":data["step"]});
                if let Some(usage) = self.usage.take()
                    && !self.missing_usage
                {
                    step["usage"] = usage;
                }
                self.missing_usage = false;
                step
            }
            "turn/end" => {
                json!({"type":"status", "phase":"turn_end", "turn":data["turn"], "reason":self.reason})
            }
            "tool/call" => {
                let raw = data["arguments"].as_str().unwrap_or_default();
                let input = if raw.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(raw).unwrap_or_else(|_| json!(raw))
                };
                json!({"type":"tool_call", "callId":data["callId"], "tool":data["name"], "input":input})
            }
            "tool/result" if event["surfaceOp"] == "append" => {
                let message = &data["message"];
                let status = if message["isError"] == true {
                    "error"
                } else {
                    "completed"
                };
                let mut result = json!({"type":"tool_result", "callId":message["toolCallId"],
                    "status":status, "result":join_text(&message["content"])});
                if let Some(error) = data.get("error") {
                    result["error"] = error.clone();
                }
                result
            }
            _ => return Ok(()),
        };
        write_bounded(out, projected)
    }

    fn accumulate_usage(&mut self, data: &Value) {
        let Some(next) = data
            .get("usage")
            .or_else(|| {
                data["stream"]
                    .as_array()?
                    .iter()
                    .rev()
                    .find(|record| record["type"] == "usage")?
                    .get("usage")
            })
            .and_then(Value::as_object)
        else {
            self.missing_usage = true;
            return;
        };
        if let Some(total) = self.usage.as_mut().and_then(Value::as_object_mut) {
            total.retain(|key, count| {
                let Some(sum) = count
                    .as_u64()
                    .zip(next.get(key).and_then(Value::as_u64))
                    .and_then(|(count, next)| count.checked_add(next))
                else {
                    return false;
                };
                *count = json!(sum);
                true
            });
        } else {
            self.usage = Some(Value::Object(next.clone()));
        }
    }
}

fn join_text(blocks: &Value) -> String {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect()
}

const MAX_STRING_BYTES: usize = 8 * 1024;
const MAX_EVENT_BYTES: usize = 32 * 1024;
const MAX_DEPTH: usize = 64;

fn write_bounded(out: &mut impl Write, mut event: Value) -> io::Result<()> {
    let mut truncated = false;
    bound(&mut event, 0, &mut truncated);
    if truncated {
        event["truncated"] = json!(true);
    }
    let mut line = serde_json::to_vec(&event)?;
    if line.len() >= MAX_EVENT_BYTES {
        event
            .as_object_mut()
            .expect("projected event")
            .retain(|_, value| !value.is_object() && !value.is_array());
        event["truncated"] = json!(true);
        line = serde_json::to_vec(&event)?;
        if line.len() >= MAX_EVENT_BYTES {
            line = serde_json::to_vec(&json!({"type":event["type"], "truncated":true}))?;
        }
    }
    out.write_all(&line)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn bound(value: &mut Value, depth: usize, truncated: &mut bool) {
    match value {
        Value::String(text) => bound_string(text, truncated),
        Value::Array(_) | Value::Object(_) if depth >= MAX_DEPTH => {
            *value = json!("[truncated: depth]");
            *truncated = true;
        }
        Value::Array(array) => {
            for item in array {
                bound(item, depth + 1, truncated);
            }
        }
        Value::Object(object) => {
            for (mut key, mut item) in std::mem::take(object) {
                bound_string(&mut key, truncated);
                bound(&mut item, depth + 1, truncated);
                object.insert(key, item);
            }
        }
        _ => {}
    }
}

fn bound_string(text: &mut String, truncated: &mut bool) {
    if text.len() > MAX_STRING_BYTES {
        let end = text.floor_char_boundary(MAX_STRING_BYTES);
        text.truncate(end);
        if end == MAX_STRING_BYTES && text.ends_with('\u{fffd}') {
            text.pop();
        }
        *truncated = true;
    }
}

fn write_line(out: &mut impl Write, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
