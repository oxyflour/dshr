mod native;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Take};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{ToolWorker, UpstreamFileTools, UpstreamSkills, profile::ProfilePlan};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::fs_search::{ToolBackend, encode_hex, open_scoped_text, unprefixed};
use crate::workspace_context::{project_root, resolve_home, working_directory};

const SCHEMA: &str = include_str!("../../plugin-host/src/skill-tool-schema.json");

#[derive(Clone)]
pub struct DesktopSkills {
    pub executable: PathBuf,
    pub home: PathBuf,
    pub config: Value,
}

impl DesktopSkills {
    /// Reuse the model's filesystem boundary, but list only user-invocable summaries.
    /// This request owns a tool scope and never opens a Session or runs a skill.
    pub async fn list_for_input(&self, id: &str, cwd: &Path) -> io::Result<Value> {
        let settings = SkillSettings::from_desktop(self)?;
        let cancel = Cancellation::default();
        let (project, marker) = project_root(cwd, &[".git"], &cancel)?;
        let mut access = SkillAccess::new(settings.roots(&project), marker, &cancel);
        let worker = ToolWorker::for_desktop_scope(
            crate::plugin_runtime(),
            &self.executable,
            &self.home,
            std::time::Duration::from_secs(8),
        )?;
        let result = async {
            let (node, _) = UpstreamSkills::open(&worker, settings.worker.clone()).await?;
            node.request("skills/list", json!({"id": id, "cwd": cwd}), |op, args| {
                access.respond(op, args)
            })
            .await
        }
        .await;
        worker.shutdown().await;
        result
    }
}

pub(crate) struct SkillSettings {
    worker: Value,
    include_defaults: bool,
    dsh_home: PathBuf,
    agents_home: PathBuf,
    custom: Vec<PathBuf>,
    bundled: Option<PathBuf>,
    native_description_limit: Option<usize>,
    packaged_providers: bool,
}

impl SkillSettings {
    pub(crate) fn from_profile(
        plan: Option<&ProfilePlan>,
        home: Option<&Path>,
    ) -> io::Result<Self> {
        let plugin = |id, name| -> io::Result<Value> {
            let config = plan.map(|plan| plan.enabled_config(id, name)).transpose()?;
            match config {
                None | Some(Value::Null) => Ok(json!({})),
                Some(value) if value.is_object() && value.get("__jsExpr").is_none() => {
                    Ok(value.clone())
                }
                Some(_) => Err(invalid(format!("{id} requires literal configuration"))),
            }
        };
        let registry = plugin("skill", "@deepseek-ai/dsh-skill")?;
        let filesystem = plugin("skill-filesystem", "@deepseek-ai/dsh-skill-filesystem")?;
        let tool = plugin("tool-skill", "@deepseek-ai/dsh-tool-skill")?;
        Self::from_configs(plan, home, registry, filesystem, tool, true)
    }

    pub(crate) fn from_desktop(desktop: &DesktopSkills) -> io::Result<Self> {
        let config = &desktop.config;
        let literal = |name: &str| -> io::Result<Option<Value>> {
            match config.get(name) {
                None => Ok(None),
                Some(value) if value.is_object() && value.get("__jsExpr").is_none() => {
                    Ok(Some(value.clone()))
                }
                Some(_) => Err(invalid(format!(
                    "invalid Desktop skill {name} configuration"
                ))),
            }
        };
        let filesystem = literal("filesystem")?;
        let filesystem_enabled = filesystem.is_some();
        let mut filesystem = filesystem.unwrap_or_else(|| json!({"includeDefaultRoots":false}));
        if filesystem.get("agentsHome").is_none() {
            filesystem["agentsHome"] = json!(desktop.home.join("agents"));
        }
        let mut settings = Self::from_configs(
            None,
            Some(&desktop.home),
            literal("registry")?.unwrap_or_else(|| json!({})),
            filesystem,
            literal("tool")?.unwrap_or_else(|| json!({})),
            false,
        )?;
        settings.native_description_limit = None;
        settings.worker["filesystemEnabled"] = json!(filesystem_enabled);
        settings.worker["aclSkill"] = json!(config["aclSkill"] != false);
        settings.worker["packagedPreset"] = json!(config["packagedPreset"] == true);
        for provider in ["office", "badge"] {
            if let Some(provider_config) = literal(provider)? {
                settings.worker[provider] = provider_config;
            }
        }
        settings.packaged_providers = settings.worker["packagedPreset"] == true
            || settings.worker["office"].is_object()
            || settings.worker["badge"].is_object();
        Ok(settings)
    }

    fn from_configs(
        plan: Option<&ProfilePlan>,
        home: Option<&Path>,
        registry: Value,
        mut filesystem: Value,
        tool: Value,
        inherit_bundled_root: bool,
    ) -> io::Result<Self> {
        for (value, minimum, name) in [
            (
                registry.get("collectCacheMaxEntries"),
                1.0,
                "skill.collectCacheMaxEntries",
            ),
            (
                tool.get("catalogDescriptionMaxLength"),
                3.0,
                "tool-skill.catalogDescriptionMaxLength",
            ),
        ] {
            if value.is_some_and(|value| {
                value
                    .as_f64()
                    .is_none_or(|n| !n.is_finite() || n < minimum || n.fract() != 0.0)
            }) {
                return Err(invalid(format!(
                    "{name} expects an integer at least {minimum}"
                )));
            }
        }
        let include_defaults = match filesystem.get("includeDefaultRoots") {
            Some(value) => value
                .as_bool()
                .ok_or_else(|| invalid("includeDefaultRoots must be boolean"))?,
            None => true,
        };
        let dsh_home = resolve_home(
            configured_path(&filesystem, "dshHome")?.or_else(|| home.map(Path::to_owned)),
            ".dsh",
        )?;
        let agents_home = resolve_home(
            configured_path(&filesystem, "agentsHome")?
                .or_else(|| std::env::var_os("DSH_AGENTS_HOME").map(PathBuf::from)),
            ".agents",
        )?;
        let custom = filesystem
            .get("customSkillDirs")
            .map(|value| {
                serde_json::from_value::<Vec<PathBuf>>(value.clone())
                    .map_err(|_| invalid("customSkillDirs must contain a list of paths"))?
                    .into_iter()
                    .map(std::path::absolute)
                    .collect::<io::Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let bundled = configured_path(&filesystem, "bundledSkillDir")?
            .or_else(|| {
                (include_defaults && inherit_bundled_root)
                    .then(|| std::env::var_os("DSH_BUNDLED_SKILL_DIR"))
                    .flatten()
                    .map(PathBuf::from)
            })
            .map(std::path::absolute)
            .transpose()?;
        let native_description_limit = if UpstreamFileTools::supports_native_dependencies(plan)?
            && has_only(&registry, &["collectCacheMaxEntries"])
            && has_only(&tool, &["catalogDescriptionMaxLength"])
            && standard_filesystem_settings(&filesystem)
        {
            Some(
                tool["catalogDescriptionMaxLength"]
                    .as_f64()
                    .unwrap_or(500.0) as usize,
            )
        } else {
            None
        };
        filesystem["dshHome"] = json!(dsh_home);
        filesystem["agentsHome"] = json!(agents_home);
        filesystem["customSkillDirs"] = json!(custom);
        if let Some(path) = &bundled {
            filesystem["bundledSkillDir"] = json!(path);
        }
        let worker = UpstreamSkills::settings(plan, registry, filesystem, tool)?;
        Ok(Self {
            worker,
            include_defaults,
            dsh_home,
            agents_home,
            custom,
            bundled,
            native_description_limit,
            packaged_providers: false,
        })
    }

    fn roots<'a>(&'a self, project: &'a Path) -> Vec<Root<'a>> {
        let mut roots: Vec<_> = self
            .custom
            .iter()
            .map(|path| Root {
                path: path.clone(),
                boundary: path,
                precedence: 300,
                skip_system: false,
            })
            .collect();
        roots.extend(self.bundled.iter().map(|path| Root {
            path: path.clone(),
            boundary: path,
            precedence: 600,
            skip_system: false,
        }));
        if self.include_defaults {
            roots.extend([
                Root {
                    path: project.join(".dsh").join("skills"),
                    boundary: project,
                    precedence: 100,
                    skip_system: false,
                },
                Root {
                    path: project.join(".agents").join("skills"),
                    boundary: project,
                    precedence: 200,
                    skip_system: false,
                },
                Root {
                    path: self.dsh_home.join("skills"),
                    boundary: &self.dsh_home,
                    precedence: 400,
                    skip_system: true,
                },
                Root {
                    path: self.agents_home.join("skills"),
                    boundary: &self.agents_home,
                    precedence: 500,
                    skip_system: false,
                },
            ]);
        }
        roots
    }
}

fn has_only(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| keys.contains(&key.as_str())))
}

fn standard_filesystem_settings(value: &Value) -> bool {
    has_only(
        value,
        &[
            "providerName",
            "includeDefaultRoots",
            "dshHome",
            "agentsHome",
            "customSkillDirs",
            "bundledSkillDir",
            "watch",
            "watchUsePolling",
            "watchFollowSymlinks",
            "watchStabilityThresholdMs",
            "watchPollIntervalMs",
            "watchMaxProjects",
        ],
    ) && value
        .get("providerName")
        .is_none_or(|name| name.as_str().is_some_and(|name| !name.is_empty()))
        && ["watch", "watchUsePolling", "watchFollowSymlinks"]
            .iter()
            .all(|key| value.get(key).is_none_or(Value::is_boolean))
        && [
            "watchStabilityThresholdMs",
            "watchPollIntervalMs",
            "watchMaxProjects",
        ]
        .iter()
        .all(|key| {
            value.get(key).is_none_or(|value| {
                value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n >= 1.0 && n.fract() == 0.0)
            })
        })
}

fn configured_path(config: &Value, name: &str) -> io::Result<Option<PathBuf>> {
    config
        .get(name)
        .map(|value| {
            value
                .as_str()
                .map(PathBuf::from)
                .ok_or_else(|| invalid(format!("skill-filesystem.{name} must be a path")))
        })
        .transpose()
}

pub(crate) struct WorkspaceSkills<'a> {
    runtime: &'a tokio::runtime::Runtime,
    worker: Option<Arc<ToolWorker>>,
    settings: SkillSettings,
    schema: Value,
    node: Mutex<Option<UpstreamSkills>>,
    backend: Option<ToolBackend>,
    native: RefCell<Option<(PathBuf, native::Catalog)>>,
}

impl<'a> WorkspaceSkills<'a> {
    pub(crate) fn new(
        runtime: &'a tokio::runtime::Runtime,
        worker: Option<Arc<ToolWorker>>,
        settings: SkillSettings,
        backend: Option<ToolBackend>,
    ) -> io::Result<Self> {
        let mut catalog: Value = serde_json::from_str(SCHEMA)?;
        let schema = catalog["schema"].take();
        if catalog["version"] != "0.3.0-rc.1"
            || schema["name"] != "skill"
            || !schema["description"].is_string()
            || !schema["parameters"].is_object()
        {
            return Err(invalid("invalid locked skill tool schema"));
        }
        if backend == Some(ToolBackend::Rust) && settings.native_description_limit.is_none() {
            return Err(invalid(
                "this skill configuration requires --skill-backend dsh",
            ));
        }
        if worker.is_none()
            && (backend == Some(ToolBackend::Dsh) || settings.native_description_limit.is_none())
        {
            return Err(invalid("the original skill backend requires --dsh-install"));
        }
        Ok(Self {
            runtime,
            worker,
            settings,
            schema,
            node: Mutex::new(None),
            backend,
            native: RefCell::new(None),
        })
    }

    pub(crate) fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "skill".into(),
            description: self.schema["description"]
                .as_str()
                .expect("validated skill description")
                .to_owned(),
            input_schema: self.schema["parameters"].clone(),
        }
    }

    pub(crate) fn compose(
        &self,
        session: &Session,
        step: u64,
        cancel: &Cancellation,
    ) -> io::Result<Vec<Value>> {
        cancel.check()?;
        let cwd = working_directory(session)?;
        let (project, marker) = project_root(&cwd, &[".git"], cancel)?;
        let roots = self.settings.roots(&project);
        let mut claimed: Vec<_> = session
            .events()
            .iter()
            .rev()
            .take_while(|event| event["type"] != "step/start")
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .map(|event| &event["data"])
            .collect();
        claimed.reverse();
        *self.native.borrow_mut() = None;
        let access = SkillAccess::new(roots, marker, cancel);
        if self.backend != Some(ToolBackend::Dsh)
            && let Some(limit) = self.settings.native_description_limit
            && let Some((catalog, messages)) = self.try_native((|| {
                let catalog = native::Catalog::discover(&access)?;
                let messages = catalog.compose(session, &claimed, limit, &access)?;
                Ok((catalog, messages))
            })())?
        {
            *self.native.borrow_mut() = Some((cwd, catalog));
            return Ok(messages);
        }
        let catalog = |event: &&Value| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "skill-catalog"
        };
        let prior: Vec<_> = session.events().iter().filter(catalog).collect();
        if prior.is_empty()
            && !self.settings.packaged_providers
            && !access
                .roots
                .iter()
                .any(|root| root.has_candidate(cancel).unwrap_or(true))
        {
            return Ok(Vec::new());
        }
        cancel.check()?;
        let visible: HashSet<_> = if prior.is_empty() {
            HashSet::new()
        } else {
            session
                .visible_events()?
                .into_iter()
                .filter(catalog)
                .filter_map(|event| event["seq"].as_u64())
                .collect()
        };
        let history = prior.into_iter().map(|event|
            json!({"data": event["data"], "visible": event["seq"].as_u64().is_some_and(|seq| visible.contains(&seq))}))
            .collect::<Vec<_>>();
        let result = self.request(
            "skills/compose",
            json!({"id":session.id(),"cwd":cwd,"step":step,
            "history":history,"claimed":claimed}),
            access,
            cancel,
        )?;
        let messages = result
            .as_array()
            .filter(|messages| {
                messages.iter().all(|message| {
                    message["role"] == "user"
                        && message["id"].as_str().is_some_and(|id| !id.is_empty())
                        && matches!(
                            message["source"]["kind"].as_str(),
                            Some("skill-catalog" | "skill-invocation")
                        )
                        && message["content"].as_array().is_some_and(|content| {
                            !content.is_empty()
                                && content.iter().all(|block| {
                                    block["type"] == "text" && block["text"].is_string()
                                })
                        })
                })
            })
            .ok_or_else(|| invalid("invalid original skill context"))?;
        Ok(messages.clone())
    }

    pub(crate) fn execute(
        &self,
        session: &Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancel.check()?;
        let cwd = working_directory(session)?;
        let (project, marker) = project_root(&cwd, &[".git"], cancel)?;
        let access = SkillAccess::new(self.settings.roots(&project), marker, cancel);
        if let Some((last_cwd, catalog)) = self.native.borrow_mut().as_mut() {
            let result = (|| {
                if *last_cwd != cwd {
                    *catalog = native::Catalog::discover(&access)?;
                    last_cwd.clone_from(&cwd);
                }
                catalog.execute(call, &access)
            })();
            if let Some(reply) = self.try_native(result)? {
                return Ok(reply);
            }
        }
        let result = self.execute_original(session, call, &cwd, access, cancel)?;
        crate::plugins_cli::decode_tool_reply(result, "skill")
    }

    pub(crate) fn execute_program(
        &self,
        session: &Session,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        tokio::task::block_in_place(|| {
            let cwd = working_directory(session)?;
            let (project, marker) = project_root(&cwd, &[".git"], cancel)?;
            let access = SkillAccess::new(self.settings.roots(&project), marker, cancel);
            self.execute_original(session, call, &cwd, access, cancel)
        })
    }

    fn execute_original(
        &self,
        session: &Session,
        call: &ToolCall,
        cwd: &Path,
        access: SkillAccess<'_>,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        let args = json!({"id":session.id(),"cwd":cwd,"callId":call.id,"arguments":call.arguments});
        let mut result = self.request("skills/execute", args, access, cancel)?;
        if result["callId"] != call.id {
            return Err(invalid("skill tool result has a different call ID"));
        }
        Ok(result["result"].take())
    }

    fn try_native<T>(&self, result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Err(error)
                if error.kind() != io::ErrorKind::Interrupted
                    && self.backend.is_none()
                    && self.worker.is_some() =>
            {
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    fn request(
        &self,
        method: &str,
        args: Value,
        mut fs: SkillAccess<'_>,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        let worker = self
            .worker
            .as_ref()
            .ok_or_else(|| invalid("the original skill backend requires --dsh-install"))?;
        self.runtime.block_on(async {
            tokio::select! {
                result = async {
                    let mut slot = self.node.lock().await;
                    if let Some(node) = slot.as_ref() && !node.is_alive().await {
                        *slot = None;
                    }
                    if slot.is_none() {
                        let (node, schema) = UpstreamSkills::open(worker, self.settings.worker.clone()).await?;
                        if schema != self.schema {
                            worker.shutdown().await;
                            return Err(invalid("original skill tool schema differs from the locked definition"));
                        }
                        *slot = Some(node);
                    }
                    slot.as_ref().expect("started skill executor")
                        .request(method, args, |operation, payload| fs.respond(operation, payload)).await
                } => result,
                () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
            }
        })
    }
}

struct Root<'a> {
    path: PathBuf,
    boundary: &'a Path,
    precedence: u16,
    skip_system: bool,
}

struct Entry {
    name: String,
    path: PathBuf,
    directory: bool,
}

impl Root<'_> {
    fn canonical(&self) -> io::Result<Option<PathBuf>> {
        match self.path.canonicalize() {
            Ok(path) if path.starts_with(self.boundary.canonicalize()?) && path.is_dir() => {
                Ok(Some(path))
            }
            Ok(_) => Ok(None),
            Err(error) if missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn has_candidate(&self, cancel: &Cancellation) -> io::Result<bool> {
        let Some(root) = self.canonical()? else {
            return Ok(false);
        };
        for entry in fs::read_dir(&root)? {
            cancel.check()?;
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && path.join("SKILL.md").is_file()
                || path.is_file()
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.ends_with(".md"))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn owns_file(&self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.path) else {
            return false;
        };
        let mut parts = relative.components();
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Component::Normal(file)), None, None) => {
                file.to_str().is_some_and(|name| name.ends_with(".md"))
            }
            (Some(Component::Normal(_)), Some(Component::Normal(file)), None) => file == "SKILL.md",
            _ => false,
        }
    }

    fn entries(&self, cancel: &Cancellation) -> io::Result<Vec<Entry>> {
        let Some(canonical_root) = self.canonical()? else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        for entry in fs::read_dir(&canonical_root)? {
            cancel.check()?;
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let actual = match entry.path().canonicalize() {
                Ok(actual) if actual.starts_with(&canonical_root) => actual,
                Ok(_) => continue,
                Err(error) if missing(&error) => continue,
                Err(error) => return Err(error),
            };
            let directory = actual.is_dir();
            if directory || actual.is_file() && name.ends_with(".md") {
                entries.push(Entry {
                    name: name.to_owned(),
                    path: self.path.join(name),
                    directory,
                });
            }
        }
        Ok(entries)
    }
}

struct SkillAccess<'a> {
    roots: Vec<Root<'a>>,
    marker: Option<PathBuf>,
    files: HashMap<PathBuf, Take<File>>,
    cancel: &'a Cancellation,
}

impl<'a> SkillAccess<'a> {
    fn new(roots: Vec<Root<'a>>, marker: Option<PathBuf>, cancel: &'a Cancellation) -> Self {
        Self {
            roots,
            marker,
            files: HashMap::new(),
            cancel,
        }
    }

    fn respond(&mut self, operation: &str, args: Value) -> io::Result<Value> {
        self.cancel.check()?;
        let path = args["path"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("invalid skill file request"))?;
        let result = match operation {
            "skills/stat" => self.stat(path),
            "skills/list" => self.list(path),
            "skills/chunk" => self.chunk(path),
            _ => return Err(invalid("unexpected skill filesystem request")),
        };
        self.cancel.check()?;
        Ok(result.unwrap_or_else(|error| {
            json!({"error":"Skill filesystem target is unavailable",
            "code": if missing(&error) { "FS_NOT_FOUND" } else { "FS_IO_ERROR" }})
        }))
    }

    fn stat(&mut self, path: &Path) -> io::Result<Value> {
        self.files.remove(path);
        if self.marker.as_deref() == Some(path) {
            return Ok(json!({"type":"other"}));
        }
        if let Some((canonical, handle)) = self.open(path)? {
            self.files.insert(path.to_owned(), handle);
            return Ok(json!({"type":"file","canonical":canonical}));
        }
        Ok(Value::Null)
    }

    fn open(&self, path: &Path) -> io::Result<Option<(String, Take<File>)>> {
        let Some(root) = self.roots.iter().find(|root| root.owns_file(path)) else {
            return Ok(None);
        };
        let Some(canonical_root) = root.canonical()? else {
            return Ok(None);
        };
        if let Some((canonical, handle)) = open_scoped_text(&canonical_root, path)?
            && Path::new(&canonical).starts_with(unprefixed(&canonical_root)?)
        {
            return Ok(Some((canonical, handle)));
        }
        Ok(None)
    }

    fn list(&self, path: &Path) -> io::Result<Value> {
        let root = self
            .roots
            .iter()
            .find(|root| root.path == path)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let entries = root
            .entries(self.cancel)?
            .into_iter()
            .map(|entry| {
                let kind = if entry.directory { "directory" } else { "file" };
                json!({"name":entry.name,"type":kind,"target":{"displayPath":entry.path}})
            })
            .collect::<Vec<_>>();
        Ok(json!(entries))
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

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
