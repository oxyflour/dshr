use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Take};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use dshr_agent_core::{Cancellation, Session};
use dshr_plugin_host::{UpstreamInstructions, profile::ProfilePlan};
use serde_json::{Value, json};

use crate::fs_search::{ToolBackend, encode_hex, open_scoped_text};
use crate::workspace_context::{project_root, resolve_home, working_directory};

mod native;

const ID: &str = "agent-instructions";
const GLOBAL_NAME: &str = "AGENTS.md";

pub(crate) struct InstructionSettings {
    config: Value,
    markers: Vec<String>,
    base_candidates: Vec<String>,
    local_candidates: Vec<String>,
    max_source_bytes: u64,
    dsh_home: PathBuf,
    agents_home: PathBuf,
}

impl InstructionSettings {
    pub(crate) fn select(
        plan: Option<&ProfilePlan>,
        requested: bool,
        dsh_home: Option<&Path>,
    ) -> io::Result<Option<Self>> {
        let config = if let Some(plan) = plan {
            let entry = plan.entries.iter().rev().find(|entry| entry["id"] == ID);
            if entry.is_none_or(|entry| entry["disabled"] == true) {
                if requested {
                    return Err(invalid(
                        "agent-instructions is unavailable in this DSH profile",
                    ));
                }
                return Ok(None);
            }
            plan.enabled_config(ID, "@deepseek-ai/dsh-agent-instructions")?
                .clone()
        } else if requested {
            json!({"maxBytes": 65_536})
        } else {
            return Ok(None);
        };
        if !config.is_object() || config.get("__jsExpr").is_some() {
            return Err(invalid("agent-instructions requires literal configuration"));
        }
        let max = config["maxBytes"]
            .as_f64()
            .ok_or_else(|| invalid("agent-instructions.maxBytes must be a number"))?;
        if max <= 0.0 {
            return Ok(None);
        }
        let max_source_bytes = match config.get("maxSourceBytes") {
            None => 1_048_576,
            Some(value) => value
                .as_f64()
                .filter(|n| *n >= 1.0 && *n < (1_u64 << 53) as f64 && n.fract() == 0.0)
                .ok_or_else(|| {
                    invalid("agent-instructions.maxSourceBytes must be a positive safe integer")
                })? as u64,
        };
        let markers = names(&config, "projectRootMarkers", &[".git"])?;
        let base_candidates = names(
            &config,
            "instructionFileCandidates",
            &["AGENTS.md", "CLAUDE.md"],
        )?;
        let local_candidates = names(
            &config,
            "localInstructionFileCandidates",
            &["AGENTS.local.md", "CLAUDE.local.md"],
        )?;
        Ok(Some(Self {
            config,
            markers,
            base_candidates,
            local_candidates,
            max_source_bytes,
            dsh_home: resolve_home(dsh_home.map(Path::to_owned), ".dsh")?,
            agents_home: resolve_home(
                std::env::var_os("DSH_AGENTS_HOME").map(PathBuf::from),
                ".agents",
            )?,
        }))
    }

    fn global_roots(&self) -> [&Path; 2] {
        [&self.dsh_home, &self.agents_home]
    }

    fn candidates(&self) -> impl Iterator<Item = &String> {
        self.base_candidates.iter().chain(&self.local_candidates)
    }
}

fn names(config: &Value, key: &str, defaults: &[&str]) -> io::Result<Vec<String>> {
    let Some(value) = config.get(key) else {
        return Ok(defaults.iter().map(|name| (*name).to_owned()).collect());
    };
    let candidates: Vec<String> = serde_json::from_value(value.clone()).map_err(|_| {
        invalid(format!(
            "agent-instructions.{key} expects an array of file names"
        ))
    })?;
    if key == "projectRootMarkers" && candidates.iter().any(|name| !safe_name(name)) {
        return Err(invalid(
            "agent-instructions project root markers must be plain file names",
        ));
    }
    Ok(candidates
        .into_iter()
        .filter(|name| safe_name(name))
        .collect())
}

fn safe_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved_port = ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            suffix.chars().count() == 1
                && suffix.contains(|c: char| c.is_ascii_digit() || "¹²³".contains(c))
        })
    });
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', ':', '\0'])
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !reserved_port
}

pub(crate) struct WorkspaceInstructions<'a> {
    runtime: &'a tokio::runtime::Runtime,
    install: Option<PathBuf>,
    settings: InstructionSettings,
    backend: Option<ToolBackend>,
    node: Option<UpstreamInstructions>,
}

impl<'a> WorkspaceInstructions<'a> {
    pub(crate) fn new(
        runtime: &'a tokio::runtime::Runtime,
        install: Option<PathBuf>,
        settings: InstructionSettings,
        backend: Option<ToolBackend>,
    ) -> io::Result<Self> {
        if backend == Some(ToolBackend::Dsh) && install.is_none() {
            return Err(invalid("--instructions-backend dsh requires --dsh-install"));
        }
        Ok(Self {
            runtime,
            install,
            settings,
            backend,
            node: None,
        })
    }

    pub(crate) fn compose(
        &mut self,
        session: &Session,
        step: u64,
        touches: &[String],
        cancel: &Cancellation,
    ) -> io::Result<Option<Value>> {
        cancel.check()?;
        let cwd = working_directory(session)?;
        let (root, marker) = project_root(&cwd, &self.settings.markers, cancel)?;
        let prior = |event: &Value| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == ID
        };
        let visible: Vec<_> = if session.events().iter().any(prior) {
            session
                .visible_events()?
                .into_iter()
                .filter(|event| prior(event))
                .map(|event| &event["data"])
                .collect()
        } else {
            Vec::new()
        };
        let mut fs = InstructionAccess {
            settings: &self.settings,
            root,
            marker,
            files: HashMap::new(),
            cancel,
        };
        if visible.is_empty() && !fs.has_candidate(&cwd, touches) {
            return Ok(None);
        }
        if self.node.is_none() && self.backend != Some(ToolBackend::Dsh) {
            match native::compose(&fs, &cwd, &visible, touches) {
                Err(error)
                    if self.backend.is_none() && error.kind() == io::ErrorKind::Unsupported =>
                {
                    if self.install.is_none() {
                        return Err(invalid(format!(
                            "{error}. Supply --dsh-install for the original backend"
                        )));
                    }
                }
                result => return result,
            }
        }
        let install = self
            .install
            .as_deref()
            .expect("DSH instruction backend has an installation");
        let args = json!({ "cwd": cwd, "visible": visible, "step": step, "touches": touches });
        let result = self.runtime.block_on(async {
            tokio::select! {
                result = async {
                    if self.node.is_none() {
                        self.node = Some(UpstreamInstructions::open(
                            install, &self.settings.dsh_home, &self.settings.agents_home,
                            self.settings.config.clone(),
                        ).await?);
                    }
                    self.node.as_ref().expect("started instruction executor")
                        .compose(args, |operation, payload| fs.respond(operation, payload)).await
                } => result,
                () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
            }
        })?;
        if result.is_null() {
            return Ok(None);
        }
        let source = &result["source"];
        if result["role"] != "user"
            || result["id"].as_str().is_none_or(str::is_empty)
            || source["kind"] != ID
            || source["form"] != "instructions"
            || !source["changes"].is_array()
            || !result["content"].as_array().is_some_and(|blocks| {
                !blocks.is_empty()
                    && blocks
                        .iter()
                        .all(|block| block["type"] == "text" && block["text"].is_string())
            })
        {
            return Err(invalid(
                "original instruction plugin returned an invalid message",
            ));
        }
        Ok(Some(result))
    }

    pub(crate) fn close(self) {
        if let Some(node) = self.node {
            self.runtime.block_on(node.close());
        }
    }
}

struct InstructionAccess<'a> {
    settings: &'a InstructionSettings,
    root: PathBuf,
    marker: Option<PathBuf>,
    files: HashMap<PathBuf, Take<File>>,
    cancel: &'a Cancellation,
}

impl InstructionAccess<'_> {
    fn has_candidate(&self, cwd: &Path, touches: &[String]) -> bool {
        let mut dirs = HashSet::new();
        dirs.extend(
            cwd.ancestors()
                .take_while(|path| path.starts_with(&self.root)),
        );
        for path in touches {
            dirs.extend(
                Path::new(path)
                    .ancestors()
                    .skip(1)
                    .take_while(|dir| dir.starts_with(cwd)),
            );
        }
        self.settings
            .global_roots()
            .iter()
            .any(|root| root.join(GLOBAL_NAME).is_file())
            || dirs.into_iter().any(|dir| {
                self.settings
                    .candidates()
                    .any(|name| dir.join(name).is_file())
            })
    }

    fn respond(&mut self, operation: &str, args: Value) -> io::Result<Value> {
        self.cancel.check()?;
        let path = args["path"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("invalid instruction file request"))?;
        let result = match operation {
            "instructions/stat" => self.stat(path),
            "instructions/chunk" => self.chunk(path),
            _ => return Err(invalid("unexpected instruction callback")),
        };
        self.cancel.check()?;
        Ok(result.unwrap_or_else(
            |_| json!({"error": "Instruction target is unavailable", "code": "FS_IO_ERROR"}),
        ))
    }

    fn stat(&mut self, path: &Path) -> io::Result<Value> {
        let marker = self.marker.as_deref() == Some(path);
        let authorized = self
            .settings
            .global_roots()
            .into_iter()
            .find(|root| root.join(GLOBAL_NAME) == path)
            .or_else(|| {
                (path.starts_with(&self.root)
                    && self
                        .settings
                        .candidates()
                        .any(|name| path.file_name().is_some_and(|part| part == name.as_str())))
                .then_some(self.root.as_path())
            });
        self.files.remove(path);
        if let Some(directory) = authorized
            && directory.is_dir()
            && let Some((_, mut file)) = open_scoped_text(directory, path)?
        {
            let metadata = file.get_ref().metadata()?;
            let size = file.limit();
            file.set_limit(size.min(self.settings.max_source_bytes));
            if size <= self.settings.max_source_bytes {
                self.files.insert(path.to_owned(), file);
            }
            return Ok(
                json!({"type": "file", "size": size, "version": format!("{}:{}:{size}",
                metadata.creation_time(), metadata.last_write_time())}),
            );
        }
        if marker {
            Ok(json!({"type": "other"}))
        } else if authorized.is_none()
            && !self
                .settings
                .markers
                .iter()
                .any(|name| path.file_name().is_some_and(|part| part == name.as_str()))
        {
            Err(io::ErrorKind::PermissionDenied.into())
        } else {
            Ok(Value::Null)
        }
    }

    fn chunk(&mut self, path: &Path) -> io::Result<Value> {
        let file = self
            .files
            .get_mut(path)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let mut buffer = [0; 32 * 1024];
        let count = file.read(&mut buffer)?;
        if count == 0 {
            self.files.remove(path);
            Ok(Value::Null)
        } else {
            Ok(Value::String(encode_hex(&buffer[..count])))
        }
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
