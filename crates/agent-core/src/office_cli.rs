use std::{
    io,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use base64::Engine;
use dshr_plugin_host::OriginalOffice;
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::Mutex};

use crate::{
    Cancellation, Model, Session, ToolCall, ToolDefinition, ToolReply, fs_search::OfficeInput,
};

pub(crate) const NAMES: [&str; 6] = [
    "office_render",
    "office_convert",
    "office_recalculate",
    "document_render",
    "document_convert",
    "document_recalculate",
];

pub(crate) fn in_latest_header(session: &Session) -> bool {
    session
        .events()
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .and_then(|event| event["data"]["header"]["tools"].as_array())
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool["name"]
                    .as_str()
                    .is_some_and(|name| NAMES.contains(&name))
            })
        })
}

pub(crate) fn skill_activated(session: &Session, skills: &[String]) -> bool {
    let matches = |name: &Value| {
        name.as_str()
            .is_some_and(|name| skills.iter().any(|skill| skill == name))
    };
    session.open_turn_events().is_some_and(|events| {
        events.iter().rev().any(|event| {
            let data = &event["data"];
            match event["type"].as_str() {
                Some("user/message") => {
                    data["source"]["kind"] == "skill-invocation" && matches(&data["source"]["name"])
                }
                Some("tool/ptc-dispatch") => {
                    data["name"] == "skill"
                        && data["isError"] == false
                        && matches(&data["arguments"]["name"])
                }
                Some("tool/result") if data["message"]["isError"] == false => {
                    event["sourceEventSeqs"][0]
                        .as_u64()
                        .and_then(|seq| session.events().get(seq as usize))
                        .is_some_and(|call| {
                            call["type"] == "tool/call"
                                && call["data"]["name"] == "skill"
                                && call["data"]["callId"] == data["message"]["toolCallId"]
                                && call["data"]["arguments"]
                                    .as_str()
                                    .and_then(|args| serde_json::from_str::<Value>(args).ok())
                                    .is_some_and(|args| matches(&args["name"]))
                        })
                }
                _ => false,
            }
        })
    })
}

#[derive(Clone)]
pub struct DesktopOffice {
    pub executable: PathBuf,
    pub home: PathBuf,
    pub settings: Value,
    workers: Arc<DesktopOfficeWorkers>,
}

impl DesktopOffice {
    /// Use the selected Office Kit for a read-only client preview. The executor
    /// can request chunks of this exact buffer. It never receives a source path,
    /// an agent or permission to write an attachment or a workspace file.
    pub fn preview_pdf(
        executable: PathBuf,
        home: PathBuf,
        kit: Value,
        extension: &str,
        source: &[u8],
        cancel: &Cancellation,
    ) -> io::Result<Vec<u8>> {
        const CHUNK: usize = 128 * 1024;
        const OUTPUT_LIMIT: usize = 100 * 1024 * 1024;
        if !matches!(extension, "doc" | "docx" | "ppt" | "pptx") || !kit.is_object() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let config = Self::new(executable, home, json!({"kit":kit}));
        let mut pdf = Vec::new();
        let codec = base64::engine::general_purpose::STANDARD;
        let mut callback = |operation: &str, args: Value| -> io::Result<Value> {
            if operation == "office/cancelled" {
                return Ok(json!(cancel.is_cancelled()));
            }
            cancel.check()?;
            let invalid = || io::Error::other("invalid Office preview chunk");
            match operation {
                "office/read" => {
                    let offset = args["offset"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or_else(invalid)?;
                    let length = args["length"]
                        .as_u64()
                        .filter(|&n| n > 0 && n <= CHUNK as u64)
                        .ok_or_else(invalid)? as usize;
                    let bytes = source
                        .get(offset..offset.checked_add(length).ok_or_else(invalid)?)
                        .ok_or_else(invalid)?;
                    Ok(Value::String(codec.encode(bytes)))
                }
                "office/page-data" => {
                    let value = args
                        .as_str()
                        .filter(|s| s.len() <= CHUNK.div_ceil(3) * 4)
                        .ok_or_else(invalid)?;
                    let data = codec.decode(value).map_err(|_| invalid())?;
                    if data.is_empty()
                        || data.len() > CHUNK
                        || pdf.len() + data.len() > OUTPUT_LIMIT
                    {
                        return Err(invalid());
                    }
                    pdf.extend_from_slice(&data);
                    Ok(Value::Null)
                }
                _ => Err(io::ErrorKind::PermissionDenied.into()),
            }
        };
        let id = crate::new_id()?;
        let args = json!({"callId":id,"preview":{"extension":extension,"bytes":source.len()}});
        let result = config
            .workers
            .execute(&config, &Value::Null, args, &mut callback, cancel)?;
        cancel.check()?;
        if result["bytes"] != pdf.len() || !pdf.starts_with(b"%PDF-") {
            return Err(io::Error::other("invalid Office preview output"));
        }
        Ok(pdf)
    }

    pub fn new(executable: PathBuf, home: PathBuf, settings: Value) -> Self {
        Self {
            executable,
            home,
            settings,
            workers: Arc::default(),
        }
    }

    pub fn with_workers(mut self, workers: Arc<DesktopOfficeWorkers>) -> Self {
        self.workers = workers;
        self
    }
}

/// Keeps the original Office Kit and its output store live for the desktop profile.
#[derive(Default)]
pub struct DesktopOfficeWorkers {
    runtime: OnceLock<io::Result<Runtime>>,
    worker: Mutex<Option<OfficeProcess>>,
}

struct OfficeProcess {
    executable: PathBuf,
    kit: Value,
    original: OriginalOffice,
}

impl DesktopOfficeWorkers {
    fn execute(
        &self,
        config: &DesktopOffice,
        schemas: &Value,
        args: Value,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        let runtime = self
            .runtime
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
            })
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        let mut kit = config.settings["kit"].clone();
        kit["outputDirectory"] = json!(config.home.join("official-desktop/office-kit/outputs"));
        runtime.block_on(async {
            let mut slot = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
                slot = self.worker.lock() => slot,
            };
            if let Some(previous) = slot.as_ref()
                && (previous.executable != config.executable || previous.kit != kit)
            {
                slot.take()
                    .expect("active Office worker")
                    .original
                    .close()
                    .await;
            }
            if slot.is_none() {
                let settings = json!({ "kit":kit, "schemas":schemas });
                let profile = config.home.join("official-desktop");
                let original = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
                    opened = OriginalOffice::open(crate::plugin_runtime(), &config.executable, &profile, settings) => opened?,
                };
                *slot = Some(OfficeProcess {
                    executable: config.executable.clone(),
                    kit,
                    original,
                });
            }
            cancel.check()?;
            // Once a request starts, the worker polls its own cancellation.
            // Dropping its transport would also discard the live output store.
            let result = slot
                .as_ref()
                .expect("active Office worker")
                .original
                .execute(args, callback)
                .await;
            if result.is_err()
                && let Some(worker) = slot.take()
            {
                worker.original.close().await;
            }
            result
        })
    }
}

impl Drop for DesktopOfficeWorkers {
    fn drop(&mut self) {
        if let (Some(Ok(runtime)), Some(worker)) =
            (self.runtime.get(), self.worker.get_mut().take())
        {
            runtime.block_on(worker.original.close());
        }
    }
}

pub(crate) struct WorkspaceOffice {
    config: DesktopOffice,
    writable_roots: Vec<PathBuf>,
    schemas: Value,
    activation_skills: Vec<String>,
}

impl WorkspaceOffice {
    pub(crate) fn new(config: &DesktopOffice, writable_roots: &[PathBuf]) -> io::Result<Self> {
        let document = config.settings["document"] == true;
        let activation_skills = match config.settings["tool"].get("activationSkills") {
            Some(value) => serde_json::from_value(value.clone())?,
            None if document => vec!["office".to_owned()],
            None => ["office", "office-docx", "office-xlsx", "office-pptx"]
                .map(str::to_owned)
                .to_vec(),
        };
        Ok(Self {
            config: config.clone(),
            writable_roots: writable_roots.to_vec(),
            schemas: serde_json::from_str(if document {
                include_str!("document-schemas.json")
            } else {
                include_str!("office-schemas.json")
            })?,
            activation_skills,
        })
    }

    pub(crate) fn definitions(&self) -> impl Iterator<Item = ToolDefinition> + '_ {
        self.schemas
            .as_array()
            .expect("locked Office schemas")
            .iter()
            .map(|tool| ToolDefinition {
                name: tool["name"]
                    .as_str()
                    .expect("locked Office tool name")
                    .to_owned()
                    .into(),
                description: tool["description"]
                    .as_str()
                    .expect("locked Office tool description")
                    .to_owned(),
                input_schema: tool["parameters"].clone(),
            })
    }

    pub(crate) fn activation_skills(&self) -> &[String] {
        &self.activation_skills
    }

    pub(crate) fn execute(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<ToolReply> {
        self.execute_checked(model, session, call, cancel)
            .map(|(reply, _)| reply)
    }

    pub(crate) fn execute_program(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        tokio::task::block_in_place(|| {
            self.execute_checked(model, session, call, cancel)
                .map(|(_, result)| result)
        })
    }

    fn execute_checked(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<(ToolReply, Value)> {
        cancel.check()?;
        let route = json!({"provider":model.provider(),"model":model.name()});
        let image_limits = if matches!(call.name.as_str(), "office_render" | "document_render") {
            model
                .tool_image_limits(cancel)?
                .map(|limits| json!({"maxImageBytes":limits.max_bytes}))
        } else {
            None
        };
        let cwd = crate::workspace_context::working_directory(session)?;
        let session_id = session.id().to_owned();
        let root = crate::subagent_control::delegated_root(session, cancel)?;
        let output_owner = root
            .as_ref()
            .and_then(|log| log.header()["id"].as_str())
            .unwrap_or(&session_id);
        let arguments: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
        let requested = arguments["input"].as_str();
        let mut input = None;
        let mut image: Option<PendingImage> = None;
        let mut saved = Vec::new();
        let mut callback = |operation: &str, args: Value| -> io::Result<Value> {
            if operation == "office/cancelled" {
                return Ok(json!(cancel.is_cancelled()));
            }
            cancel.check()?;
            match operation {
                "office/stat" | "office/read" => {
                    if requested.is_none() || args["path"].as_str() != requested {
                        return Err(crate::invalid("Office tool requested a different file"));
                    }
                    if input.is_none() {
                        match OfficeInput::open(
                            session,
                            requested.unwrap(),
                            &self.config.home,
                            &self.writable_roots,
                            root.as_deref(),
                            cancel,
                        ) {
                            Ok(source) => input = Some(source),
                            Err(error) => return Ok(error),
                        }
                    }
                    let source = input.as_ref().expect("authorized Office path");
                    let result = if operation == "office/stat" {
                        source.stat()
                    } else {
                        source.read(argument(&args, "offset")?, argument(&args, "length")?)
                    };
                    Ok(result.unwrap_or_else(
                        |error| json!({"error":{"message":error.to_string(),"code":"FS_IO_ERROR"}}),
                    ))
                }
                "office/image-open" if image_limits.is_some() && image.is_none() => {
                    let name = args["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| crate::invalid("missing Office image name"))?;
                    let bytes = argument(&args, "bytes")?;
                    if args["mediaType"] != "image/png" || bytes == 0 || bytes > 32 * 1024 * 1024 {
                        return Err(crate::invalid("invalid Office image declaration"));
                    }
                    image = Some(PendingImage {
                        name: name.to_owned(),
                        length: bytes as usize,
                        bytes: Vec::new(),
                    });
                    Ok(Value::Null)
                }
                "office/image-chunk" => {
                    let pending = image
                        .as_mut()
                        .ok_or_else(|| crate::invalid("unexpected Office image chunk"))?;
                    let encoded = args
                        .as_str()
                        .filter(|value| value.len() <= (128_usize * 1024).div_ceil(3) * 4)
                        .ok_or_else(|| crate::invalid("invalid Office image chunk"))?;
                    let chunk = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(io::Error::other)?;
                    if pending.bytes.len() + chunk.len() > pending.length {
                        return Err(crate::invalid("Office image exceeds the declared length"));
                    }
                    pending.bytes.extend(chunk);
                    Ok(Value::Null)
                }
                "office/image-save" => {
                    let pending = image
                        .take()
                        .filter(|image| image.bytes.len() == image.length)
                        .ok_or_else(|| crate::invalid("incomplete Office image"))?;
                    let result = tokio::task::block_in_place(|| {
                        model.save_tool_image(pending.bytes, &pending.name, "image/png", cancel)
                    })?;
                    if let Some(reference) = result.get("attachment") {
                        saved.push(reference.clone());
                        Ok(reference.clone())
                    } else {
                        Ok(result)
                    }
                }
                _ => Err(crate::invalid("unexpected Office tool callback")),
            }
        };
        let args = json!({
                "sessionId":session_id, "outputOwner":output_owner, "cwd":cwd,
                "callId":call.id, "name":call.name,
                "arguments":call.arguments, "route":route, "imageLimits":image_limits,
                "tool":self.config.settings["tool"],
        });
        let result = self.config.workers.execute(
            &self.config,
            &self.schemas,
            args,
            &mut callback,
            cancel,
        )?;
        cancel.check()?;
        let mut clean = result.clone();
        let content = result["content"]
            .as_array()
            .ok_or_else(|| crate::invalid("missing Office tool output"))?;
        clean["content"] = Value::Array(
            content
                .iter()
                .filter(|part| part["type"] == "text")
                .cloned()
                .collect(),
        );
        let mut reply = crate::plugins_cli::decode_tool_reply(clean, &call.name)?;
        let images: Vec<_> = content
            .iter()
            .filter(|part| part["type"] == "image")
            .map(|part| &part["attachment"])
            .collect();
        if reply.error.is_none()
            && (images.len() != saved.len()
                || images.into_iter().zip(&saved).any(|(actual, expected)| {
                    !actual.as_object().is_some_and(|fields| {
                        fields.get("attachmentId").is_some()
                            && fields
                                .iter()
                                .all(|(key, value)| expected.get(key) == Some(value))
                    })
                }))
        {
            return Err(crate::invalid(
                "Office tool output does not match its stored images",
            ));
        }
        reply.content = content.clone();
        Ok((reply, result))
    }
}

struct PendingImage {
    name: String,
    length: usize,
    bytes: Vec<u8>,
}

fn argument(args: &Value, name: &str) -> io::Result<u64> {
    args[name]
        .as_u64()
        .ok_or_else(|| crate::invalid(format!("missing Office callback {name}")))
}
