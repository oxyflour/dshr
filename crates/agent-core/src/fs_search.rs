mod directory;
mod mutation;
mod observation;
mod office;
pub(crate) use office::OfficeInput;
mod paths;
pub(crate) mod program;
mod read;
pub(crate) mod read_image;
mod read_language;
mod read_window;
mod render;
mod spill;

pub(crate) use mutation::Selection as FileMutations;
pub use mutation::{FileDiffLine, chat_file_diff};
use observation::FileObservations;
pub use observation::desktop_file_version;
pub(crate) use paths::unprefixed;
pub(crate) use read::encode_hex;
pub(crate) use spill::SpillStore;

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use dshr_agent_core::{Cancellation, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{ToolWorker, UpstreamFileTools, profile::ProfilePlan};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const VCS_DIRECTORIES: [&str; 6] = [".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];
const RIPGREP_PACKAGE_VERSION: &str = "1.18.0";

pub(crate) fn presented_file(session: &mut Session, path: &Path) -> io::Result<PathBuf> {
    let directory = paths::SearchDirectory::read(session)
        .map_err(|failure| io::Error::new(io::ErrorKind::PermissionDenied, failure.text))?;
    resolve_presentation(&directory, path)
}

pub(crate) fn workspace_capture_path(session: &Session, path: &Path) -> io::Result<PathBuf> {
    let cwd = crate::workspace_context::working_directory(session)?;
    let unrestricted = session.sandbox_mode()? == dshr_agent_core::SandboxMode::FullAccess;
    let directory = paths::SearchDirectory::at(session.workspace(), &cwd, unrestricted)?;
    let (display, checked) = directory.file_target(&read::expand_home(
        path.to_str()
            .ok_or_else(|| invalid("invalid workspace change path"))?,
    ))?;
    paths::unprefixed(checked.as_deref().unwrap_or(&display))
}

pub(crate) fn presented_file_at(workspace: &Path, cwd: &Path, path: &Path) -> io::Result<PathBuf> {
    resolve_presentation(&paths::SearchDirectory::at(workspace, cwd, false)?, path)
}

fn resolve_presentation(directory: &paths::SearchDirectory, path: &Path) -> io::Result<PathBuf> {
    let (display, checked) = directory.file_target(path)?;
    let checked = checked.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !display.symlink_metadata()?.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    paths::unprefixed(&checked)
}

pub(crate) fn open_scoped_text(
    root: &Path,
    path: &Path,
) -> io::Result<Option<(String, io::Take<std::fs::File>)>> {
    let directory = paths::SearchDirectory::at(root, root, false)?;
    let display = path
        .to_str()
        .ok_or_else(|| invalid("context path is not Unicode"))?;
    let target = read::open_target(&directory, None, path, display).map_err(|error| {
        io::Error::other(
            error.wire()["error"]["message"]
                .as_str()
                .unwrap_or("cannot read context"),
        )
    })?;
    match target.kind {
        read::FileKind::Regular(handle) => Ok(Some((target.canonical, handle))),
        _ => Ok(None),
    }
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolBackend {
    #[default]
    Rust,
    Dsh,
}

#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    sample_over_cap_glob_results: bool,
    glob_max_results: usize,
    grep_max_matches: usize,
    grep_max_line_bytes: usize,
    search_meta_max_bytes: usize,
    raw_output_max_bytes: usize,
    grace_ms: u64,
    stderr_max_bytes: usize,
    timeout_ms: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sample_over_cap_glob_results: false,
            glob_max_results: 100,
            grep_max_matches: 250,
            grep_max_line_bytes: 2000,
            search_meta_max_bytes: 65_536,
            raw_output_max_bytes: 20_000_000,
            grace_ms: 3000,
            stderr_max_bytes: 65_536,
            timeout_ms: 30_000,
        }
    }
}

impl Settings {
    fn from_profile(profile: &ProfilePlan) -> io::Result<Self> {
        let config = profile.enabled_config("tool-fs-search", "@deepseek-ai/dsh-tool-fs-search")?;
        Self::from_config(config)
    }

    fn from_config(config: &Value) -> io::Result<Self> {
        if !config["sampleOverCapGlobResults"].is_boolean() {
            return Err(invalid(
                "tool-fs-search requires boolean sampleOverCapGlobResults",
            ));
        }
        let settings = Self::deserialize(config)
            .map_err(|error| invalid(format!("tool-fs-search config: {error}")))?;
        for (name, value) in [
            ("globMaxResults", settings.glob_max_results),
            ("grepMaxMatches", settings.grep_max_matches),
            ("grepMaxLineBytes", settings.grep_max_line_bytes),
            ("searchMetaMaxBytes", settings.search_meta_max_bytes),
            ("rawOutputMaxBytes", settings.raw_output_max_bytes),
            ("stderrMaxBytes", settings.stderr_max_bytes),
        ] {
            if value == 0 || value >= isize::MAX as usize {
                return Err(invalid(format!("invalid tool-fs-search {name}: {value}")));
            }
        }
        if settings.grace_ms == 0 || settings.grace_ms > i32::MAX as u64 || settings.timeout_ms == 0
        {
            return Err(invalid("invalid tool-fs-search graceMs or timeoutMs"));
        }
        Ok(settings)
    }
}

#[derive(Clone, Copy)]
enum SearchKind {
    Glob,
    Grep,
}

impl SearchKind {
    fn named(name: &str) -> Option<Self> {
        match name {
            "glob" => Some(Self::Glob),
            "grep" => Some(Self::Grep),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Glob => "glob",
            Self::Grep => "grep",
        }
    }
}

struct SearchArguments<'a> {
    pattern: &'a str,
    path: Option<&'a Path>,
    include: Option<&'a str>,
}

impl<'a> SearchArguments<'a> {
    fn parse(kind: SearchKind, input: &'a Value) -> Result<Self, Failure> {
        let fields = input
            .as_object()
            .ok_or_else(|| Failure::args("expected an object"))?;
        let pattern = string_property(fields, "pattern")?
            .ok_or_else(|| Failure::args("missing required property \"pattern\""))?;
        let empty = match kind {
            SearchKind::Glob => pattern.trim().is_empty(),
            SearchKind::Grep => pattern.is_empty(),
        };
        if empty {
            return Err(Failure::args("pattern must be a non-empty string"));
        }
        let path = string_property(fields, "path")?;
        if path.is_some_and(|path| path.trim().is_empty()) {
            return Err(Failure::args("path must be a non-empty string when given"));
        }
        let include = match kind {
            SearchKind::Glob => None,
            SearchKind::Grep => string_property(fields, "include")?.filter(|text| !text.is_empty()),
        };
        if let Some(include) = include {
            validate_include(include)?;
        }
        Ok(Self {
            pattern,
            path: path.map(Path::new),
            include,
        })
    }

    fn argv(&self, kind: SearchKind, path: Option<&Path>) -> Vec<OsString> {
        let mut argv = vec![OsString::from("--no-config")];
        match kind {
            SearchKind::Glob => glob_args(self.pattern, path.is_none(), &mut argv),
            SearchKind::Grep => {
                argv.extend(["--json".into(), format!("--regexp={}", self.pattern).into()]);
                if let Some(include) = self.include {
                    argv.push(format!("--glob={include}").into());
                }
            }
        }
        if let Some(path) = path {
            argv.extend(["--".into(), path.as_os_str().to_owned()]);
        }
        argv
    }
}

fn search_operand(path: &Path) -> &Path {
    // "./-" is a file, while "-" is ripgrep's stdin operand.
    if path == Path::new("-") {
        Path::new("./-")
    } else {
        path
    }
}

struct Search {
    executable: PathBuf,
    settings: Settings,
    enforce_timeout: bool,
    backend: ToolBackend,
}

struct ReadTool {
    settings: read::Settings,
    backend: ToolBackend,
}

pub struct FileToolSelection<'a> {
    pub program: bool,
    pub search: Option<ToolBackend>,
    pub search_config: Option<Value>,
    pub read: Option<ToolBackend>,
    pub mutations: FileMutations,
    pub mutation_backend: Option<ToolBackend>,
    pub working_directory: bool,
    pub directory_backend: Option<ToolBackend>,
    pub writable_roots: &'a [PathBuf],
}

pub struct WorkspaceFiles<'a> {
    search: Option<Search>,
    read: Option<ReadTool>,
    runtime: &'a tokio::runtime::Runtime,
    original: Option<UpstreamFileTools>,
    spill: Option<&'a SpillStore>,
    attachment_home: Option<PathBuf>,
    mutations: FileMutations,
    mutation_backend: ToolBackend,
    mutation_root: Option<PathBuf>,
    observations: Option<FileObservations>,
    directory: Option<(ToolBackend, directory::Settings)>,
    writable_roots: &'a [PathBuf],
}

impl<'a> WorkspaceFiles<'a> {
    pub fn new(
        runtime: &'a tokio::runtime::Runtime,
        data_root: &Path,
        worker: Option<&Arc<ToolWorker>>,
        profile: Option<&ProfilePlan>,
        selection: FileToolSelection<'a>,
        spill: Option<&'a SpillStore>,
        attachment_home: Option<PathBuf>,
    ) -> io::Result<Self> {
        let FileToolSelection {
            program,
            search: search_backend,
            search_config,
            read: read_backend,
            mutations,
            mutation_backend,
            working_directory,
            directory_backend,
            writable_roots,
        } = selection;
        let observations = FileObservations::from_profile(profile)?;
        let search_installation = worker
            .filter(|worker| !worker.uses_desktop_runtime())
            .map(|worker| worker.installation());
        let search = search_backend
            .map(|backend| -> io::Result<Search> {
                Ok(Search {
                    executable: ripgrep(search_installation)?,
                    settings: if let Some(config) = search_config.as_ref() {
                        Settings::from_config(config)?
                    } else {
                        profile
                            .map(Settings::from_profile)
                            .transpose()?
                            .unwrap_or_default()
                    },
                    enforce_timeout: profile.is_none_or(|profile| {
                        profile
                            .entries
                            .iter()
                            .rev()
                            .find(|entry| entry["id"] == "timeout-policy")
                            .is_some_and(|entry| entry["disabled"] != true)
                    }),
                    backend,
                })
            })
            .transpose()?;
        let read = read_backend
            .map(|backend| -> io::Result<ReadTool> {
                Ok(ReadTool {
                    settings: read::Settings::from_profile(profile)?,
                    backend,
                })
            })
            .transpose()?;
        let original_search = search
            .as_ref()
            .filter(|search| search.backend == ToolBackend::Dsh)
            .map(|search| &search.settings);
        let mut original_files = read
            .as_ref()
            .filter(|read| read.backend == ToolBackend::Dsh)
            .map_or(Value::Null, |read| read.settings.original_config());
        let mutation_backend = if !mutations.enabled() {
            ToolBackend::Dsh
        } else if program {
            mutations.configure(profile, None)?;
            ToolBackend::Rust
        } else {
            let standard = UpstreamFileTools::supports_native_dependencies(profile)?;
            let backend = mutation_backend.unwrap_or(if standard {
                ToolBackend::Rust
            } else {
                ToolBackend::Dsh
            });
            if backend == ToolBackend::Rust && !standard {
                return Err(invalid(
                    "custom tool-fs dependencies require --mutation-backend dsh",
                ));
            }
            mutations.configure(
                profile,
                (backend == ToolBackend::Dsh).then_some(&mut original_files),
            )?;
            backend
        };
        let directory = working_directory
            .then(|| {
                let settings = directory::Settings::from_profile(profile)?;
                let standard = UpstreamFileTools::supports_native_dependencies(profile)?;
                let backend = directory_backend.unwrap_or(if standard { ToolBackend::Rust } else { ToolBackend::Dsh });
                if backend == ToolBackend::Rust && !standard {
                    return Err(invalid("custom working_directory dependencies require --working-directory-backend dsh"));
                }
                Ok((backend, settings))
            })
            .transpose()?;
        let original_directory = directory
            .as_ref()
            .is_some_and(|(backend, _)| *backend == ToolBackend::Dsh);
        let original = if !program
            && (original_search.is_some() || !original_files.is_null() || original_directory)
        {
            let worker = worker.cloned().ok_or_else(|| {
                invalid("original filesystem tools require --dsh-install or profile dshInstall")
            })?;
            Some(runtime.block_on(UpstreamFileTools::open(
                worker,
                profile,
                json!({
                    "search": original_search, "file": original_files, "directory": original_directory,
                }),
            ))?)
        } else {
            None
        };
        Ok(Self {
            search,
            read,
            runtime,
            original,
            spill,
            attachment_home,
            mutations,
            mutation_backend,
            mutation_root: mutations.enabled().then(|| data_root.to_owned()),
            observations,
            directory,
            writable_roots,
        })
    }

    pub(crate) fn observations(&self) -> Option<&FileObservations> {
        self.observations.as_ref()
    }

    fn read_sources(&self) -> read::Sources<'_> {
        read::Sources {
            spill: self.spill,
            attachment_home: self.attachment_home.as_deref(),
        }
    }

    pub fn definition(&self, name: &'static str) -> io::Result<Option<ToolDefinition>> {
        let original = self
            .original
            .as_ref()
            .and_then(|original| original.schema(name));
        let native = if name == "working_directory"
            && self
                .directory
                .as_ref()
                .is_some_and(|(backend, _)| *backend == ToolBackend::Rust)
        {
            Some(UpstreamFileTools::directory_schema()?)
        } else {
            (self.mutation_backend == ToolBackend::Rust && self.mutations.contains(name))
                .then(|| UpstreamFileTools::mutation_schema(name))
                .transpose()?
        };
        if let Some(schema) = original.or(native.as_ref()) {
            return Ok(Some(ToolDefinition {
                name: name.into(),
                description: schema["description"]
                    .as_str()
                    .ok_or_else(|| invalid(format!("missing original {name} description")))?
                    .to_owned(),
                input_schema: schema["parameters"].clone(),
            }));
        }
        if name == "read" {
            return Ok(self
                .read
                .as_ref()
                .map(|read| read_window::definition(&read.settings)));
        }
        let Some(search) = &self.search else {
            return Ok(None);
        };
        let settings = &search.settings;
        let policy = if settings.sample_over_cap_glob_results {
            "is sampled across top-level entries"
        } else {
            "keeps the first paths"
        };
        Ok(Some(match name {
            "glob" => ToolDefinition {
                name: "glob".into(),
                description: format!(
                    "Find files, not directories, whose paths match a glob pattern, including hidden and ignored files. Returns up to {} paths in modification-time order; a larger result {policy} and reports where the complete list was saved.",
                    settings.glob_max_results
                ),
                input_schema: json!({"type": "object", "required": ["pattern"], "properties": {
                    "pattern": {"type": "string", "description": "Glob pattern to match file paths against (e.g. \"**/*.ts\", \"src/**/*.test.js\"). A pattern with no \"/\" matches the basename at any depth, so \"*\" and \"*.ts\" both search the whole tree; include a separator to anchor the depth."},
                    "path": {"type": "string", "description": "Directory to search in. Defaults to the session workspace; a relative path resolves against it."}
                }}),
            },
            "grep" => ToolDefinition {
                name: "grep".into(),
                description: format!(
                    "Search file contents with a ripgrep regular expression. Returns matching lines with line numbers, grouped by file. Returns up to {} matches; a larger result reports where the complete match list was saved.",
                    settings.grep_max_matches
                ),
                input_schema: json!({"type": "object", "required": ["pattern"], "properties": {
                    "pattern": {"type": "string", "description": "Regular expression to search for (ripgrep syntax)."},
                    "path": {"type": "string", "description": "File or directory to search. Defaults to the session workspace; a relative path resolves against it."},
                    "include": {"type": "string", "description": "One glob filter for which files to search (e.g. \"*.ts\", \"*.{js,jsx}\"). Not a list; negation is not supported."}
                }}),
            },
            _ => return Ok(None),
        }))
    }

    pub fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        if call.name == "working_directory" {
            return self.execute_directory(session, call, cancellation);
        }
        if matches!(call.name.as_str(), "read" | "write" | "edit") {
            return self.execute_file(session, call, cancellation);
        }
        let kind = SearchKind::named(&call.name).ok_or_else(|| invalid("unknown search tool"))?;
        let search = self
            .search
            .as_ref()
            .ok_or_else(|| invalid("workspace search is not active"))?;
        let reply = self.search(search, kind, session, call, cancellation);
        cancellation.check()?;
        Ok(reply.unwrap_or_else(Failure::reply))
    }

    fn search(
        &self,
        search: &Search,
        kind: SearchKind,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> Result<ToolReply, Failure> {
        let mut input: Value = serde_json::from_str(&call.arguments)
            .map_err(|_| Failure::args("expected a JSON object"))?;
        let args = SearchArguments::parse(kind, &input)?;
        let directory = paths::SearchDirectory::read(session)?;
        let mut _spill_target = None;
        let path = args
            .path
            .map(|path| {
                if matches!(kind, SearchKind::Grep)
                    && let Some(artifact) = self.spill.and_then(|store| store.target(session, path))
                {
                    let path = artifact.path.clone();
                    _spill_target = Some(artifact);
                    return Ok(path);
                }
                directory.target(path)
            })
            .transpose()?;
        let operand = path.as_deref().map(search_operand);
        let argv = args.argv(kind, operand);
        if let Some(operand) = operand {
            input["path"] = Value::String(
                operand
                    .to_str()
                    .ok_or_else(|| Failure::search("search path must be Unicode"))?
                    .to_owned(),
            );
        }
        let original = if search.backend == ToolBackend::Dsh {
            Some(
                self.original
                    .as_ref()
                    .ok_or_else(|| Failure::search("original search is inactive"))?,
            )
        } else {
            None
        };
        let run = search.run_ripgrep(kind, &directory.cwd, &argv, cancellation);
        let capture = self.runtime.block_on(async {
            if let Some(original) = original {
                // Search has already passed workspace and argument checks. Activate the
                // formatter while ripgrep gathers the independent search results.
                tokio::select! {
                    result = async {
                        let (capture, ()) = tokio::try_join!(run, async {
                            original.prepare_execution().await.map_err(Failure::io)
                        })?;
                        Ok(capture)
                    } => result,
                    () = cancellation.cancelled() => Err(Failure::io(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "tool execution cancelled",
                    ))),
                }
            } else {
                run.await
            }
        })?;
        let owner = session.id();
        let save = self.spill.map(|store| {
            move |content: &str| {
                cancellation.check().ok()?;
                store
                    .save(owner, kind, content)
                    .inspect_err(|error| {
                        eprintln!(
                            "dshr: could not save complete {} result: {error}",
                            kind.name()
                        )
                    })
                    .ok()
            }
        });
        if let Some(original) = original {
            let argv = argv
                .iter()
                .map(|part| {
                    part.to_str()
                        .ok_or_else(|| Failure::search("search arguments must be Unicode"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let request = json!({"session": owner, "callId": call.id, "name": call.name,
                "cwd": directory.cwd, "input": input, "argv": argv, "capture": capture, "spillEnabled": save.is_some()});
            let reply = self.runtime.block_on(async {
                tokio::select! {
                    result = original.render(request, |content| {
                        save.as_ref().and_then(|save| save(content)).and_then(|reference| serde_json::to_value(reference).ok())
                    }) => result,
                    () = cancellation.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "tool execution cancelled")),
                }
            }).map_err(Failure::io)?;
            return crate::plugins_cli::decode_tool_reply(reply, kind.name()).map_err(Failure::io);
        }
        let output = capture.output(kind)?;
        match kind {
            SearchKind::Glob => Ok(render::glob(
                output,
                path.as_deref().unwrap_or_else(|| Path::new(".")),
                &search.settings,
                save,
            )),
            SearchKind::Grep => render::grep(output, &search.settings, save),
        }
    }

    fn execute_directory(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        let (backend, settings) = self
            .directory
            .as_ref()
            .ok_or_else(|| invalid("working_directory is inactive"))?;
        let arguments = if call.arguments.is_empty() {
            json!({})
        } else {
            serde_json::from_str(&call.arguments).unwrap_or(Value::Null)
        };
        let mut access = directory::Access {
            settings,
            session,
            cancellation,
            arguments,
            used: false,
            committed: false,
        };
        if *backend == ToolBackend::Rust {
            return access.execute();
        }
        let original = self
            .original
            .as_ref()
            .ok_or_else(|| invalid("directory executor is inactive"))?;
        let request = json!({"session": access.session.id(), "callId": call.id, "name": call.name, "arguments": call.arguments});
        let result = self
            .invoke_file_tool(original, request, cancellation, |op, args| {
                access.respond(op, args)
            })
            .and_then(|reply| crate::plugins_cli::decode_tool_reply(reply, "working_directory"));
        if access.committed && !result.as_ref().is_ok_and(|reply| reply.error.is_none()) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "directory change was published but the original tool result was lost",
            ));
        }
        if !access.used && result.as_ref().is_ok_and(|reply| reply.error.is_none()) {
            return Err(invalid(
                "original directory tool returned without consulting the host",
            ));
        }
        result
    }

    fn execute_file(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        let mut directory = match paths::SearchDirectory::read(session) {
            Ok(directory) => directory,
            Err(failure) => {
                return Ok(ToolReply::failure(
                    format!("Error: {}", failure.text),
                    "FsError",
                    if failure.code == "SEARCH_PATH_DENIED" {
                        "FS_SANDBOX_DENIED"
                    } else {
                        "FS_IO_ERROR"
                    },
                ));
            }
        };
        if let Err(failure) = directory.add_file_roots(self.writable_roots, call.name != "read") {
            return Ok(failure.reply());
        }
        if call.name == "read"
            && let Some(read) = &self.read
            && read.backend == ToolBackend::Rust
        {
            let reply = read_window::execute(
                &directory,
                session,
                self.read_sources(),
                &call.arguments,
                &read.settings,
                cancellation,
                self.observations(),
            )?;
            cancellation.check()?;
            return Ok(reply);
        }
        if self.mutation_backend == ToolBackend::Rust && self.mutations.contains(&call.name) {
            let root = self
                .mutation_root
                .as_deref()
                .expect("enabled mutation data root");
            return mutation::execute(
                &directory,
                root,
                &call.name,
                &call.arguments,
                cancellation,
                self.observations(),
            );
        }
        let original = self
            .original
            .as_ref()
            .ok_or_else(|| invalid("original filesystem tool is inactive"))?;
        let cwd = paths::unprefixed(&directory.cwd)?;
        let request = json!({
            "session": session.id(), "callId": call.id, "name": call.name, "cwd": cwd,
            "arguments": call.arguments,
        });
        if call.name == "read" {
            let mut access = read::Access::new(
                &directory,
                self.read_sources(),
                cancellation,
                &call.arguments,
                self.observations(),
            );
            let reply = self.invoke_file_tool(original, request, cancellation, |op, args| {
                access.respond(session, op, args)
            })?;
            cancellation.check()?;
            let reply = crate::plugins_cli::decode_tool_reply(reply, "read")?;
            access.record_observation(reply.error.is_none());
            return Ok(reply);
        }
        let root = self
            .mutation_root
            .as_deref()
            .ok_or_else(|| invalid("original mutation is inactive"))?;
        let mut access = mutation::Access::new(
            &directory,
            root,
            &call.name,
            &call.arguments,
            cancellation,
            self.observations(),
        )?;
        let result = self
            .invoke_file_tool(original, request, cancellation, |op, args| {
                access.respond(op, args, None)
            })
            .and_then(|reply| crate::plugins_cli::decode_tool_reply(reply, &call.name));
        if let Some(denial) = access.take_denial() {
            return Ok(denial.reply());
        }
        if access.published() {
            if let Ok(reply) = result
                && reply.error.is_none()
            {
                return Ok(reply);
            }
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "file change was published but the original tool result was lost",
            ));
        }
        result
    }

    fn invoke_file_tool(
        &self,
        original: &UpstreamFileTools,
        request: Value,
        cancellation: &Cancellation,
        callback: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        self.runtime.block_on(async {
            tokio::select! {
                result = original.execute(request, callback) => result,
                () = cancellation.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "tool execution cancelled")),
            }
        })
    }
}

impl Search {
    async fn run_ripgrep(
        &self,
        kind: SearchKind,
        workspace: &Path,
        args: &[OsString],
        cancellation: &Cancellation,
    ) -> Result<Capture, Failure> {
        let name = kind.name();
        let limit = if self.enforce_timeout {
            Some(
                tokio::time::Instant::now()
                    .checked_add(Duration::from_millis(self.settings.timeout_ms))
                    .ok_or_else(|| Failure::search("tool timeout is too large"))?,
            )
        } else {
            None
        };
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .current_dir(workspace)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .creation_flags(CREATE_NO_WINDOW);
        for name in ["SystemRoot", "WINDIR", "HOME", "USERPROFILE"] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = dshr_plugin_host::with_process_spawn(|| command.spawn()).map_err(|_| {
            Failure::search(format!(
                "{name} could not start its search command (ripgrep launch failed)"
            ))
        })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Failure::search("missing ripgrep stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Failure::search("missing ripgrep stderr"))?;
        let max = self.settings.raw_output_max_bytes;
        let mut content = Vec::new();
        let output = async {
            stdout
                .take(max as u64 + 1)
                .read_to_end(&mut content)
                .await
                .map_err(Failure::io)?;
            if content.len() > max {
                return Err(Failure::new(
                    format!(
                        "{name} produced more raw output than the subprocess seam retained within the {max}-byte cap; narrow pattern, path, or include and retry"
                    ),
                    "SearchError",
                    "SEARCH_RAW_OUTPUT_OVERFLOW",
                ));
            }
            Ok(())
        };
        let capture = async {
            let (_, (stderr, truncated), status) = tokio::try_join!(
                output,
                async {
                    diagnostic_tail(stderr, self.settings.stderr_max_bytes)
                        .await
                        .map_err(Failure::io)
                },
                async { child.wait().await.map_err(Failure::io) },
            )?;
            Ok((
                status
                    .code()
                    .ok_or_else(|| Failure::search(format!("{name} search command was killed")))?,
                stderr,
                truncated,
            ))
        };
        let outcome = tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(Failure::new(format!("{name} was aborted before completion (tool timeout or caller cancellation)"), "SearchError", "SEARCH_ABORTED")),
            () = wait_until(limit) => Err(Failure::new(
                format!("tool call timed out after {}ms", self.settings.timeout_ms), "ToolTimeoutError", "TOOL_TIMEOUT")),
            status = capture => status,
        };
        if outcome.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        let (code, stderr, stderr_lossy) = outcome?;
        Ok(Capture {
            code,
            stdout: String::from_utf8_lossy(&content).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            stderr_lossy,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Capture {
    code: i32,
    stdout: String,
    stderr: String,
    stderr_lossy: bool,
}

impl Capture {
    fn output(&self, kind: SearchKind) -> Result<&str, Failure> {
        let name = kind.name();
        match self.code {
            0 => return Ok(&self.stdout),
            1 => return Ok(""),
            _ => {}
        }
        let stderr = self.stderr.trim();
        let mut tail = stderr.to_owned();
        if !tail.is_empty() && self.stderr_lossy {
            tail.push_str(" [stderr truncated]");
        }
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("regex parse error") || lower.contains("error parsing glob") {
            return Err(Failure::new(
                format!("{name} pattern rejected by ripgrep: {tail}"),
                "SearchError",
                "SEARCH_INVALID_PATTERN",
            ));
        }
        let tail = if tail.is_empty() {
            tail
        } else {
            format!(": {tail}")
        };
        Err(Failure::search(format!(
            "{name} search failed (exit {}){tail}",
            self.code
        )))
    }
}

async fn wait_until(limit: Option<tokio::time::Instant>) {
    if let Some(limit) = limit {
        tokio::time::sleep_until(limit).await;
    } else {
        std::future::pending().await
    }
}

pub(crate) fn ripgrep(installation: Option<&Path>) -> io::Result<PathBuf> {
    let executable = if let Some(installation) = installation {
        let arch = match env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            "x86" => "ia32",
            _ => return Err(invalid("no packaged ripgrep for this architecture")),
        };
        let name = format!("@vscode/ripgrep-win32-{arch}");
        let package = installation.join("node_modules").join(&name);
        let manifest = std::fs::read(package.join("package.json"))?;
        let manifest: Value = serde_json::from_slice(&manifest)?;
        if manifest["name"] != name || manifest["version"] != RIPGREP_PACKAGE_VERSION {
            return Err(invalid(format!("{name} must be {RIPGREP_PACKAGE_VERSION}")));
        }
        package.join("bin/rg.exe")
    } else {
        env::current_exe()?.with_file_name("dshr-rg.exe")
    };
    if !executable.is_file() {
        return Err(invalid(format!(
            "packaged ripgrep is missing at {}; supply --dsh-install DIR",
            executable.display()
        )));
    }
    std::fs::canonicalize(executable)
}

fn string_property<'a>(
    args: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, Failure> {
    args.get(name)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| Failure::args(format!("{name:?} must be a string")))
        })
        .transpose()
}

fn glob_args(pattern: &str, implicit_root: bool, argv: &mut Vec<OsString>) {
    argv.push("--files".into());
    if implicit_root && let Some((prefix, _)) = pattern.rsplit_once('/') {
        let mut directories: Vec<&str> = Vec::new();
        if prefix.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !VCS_DIRECTORIES.contains(&part)
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_ .-".contains(&byte))
        }) {
            for directory in prefix.split('/') {
                if !directories.contains(&directory) {
                    directories.push(directory);
                }
            }
            let prune = format!("--glob={{{}}}/", directories.join(","));
            if prune.len() + "--glob=!**".len() + 2 <= 8192 {
                argv.extend([OsString::from("--glob=!**"), prune.into()]);
            }
        }
    }
    argv.extend([
        format!("--glob={pattern}").into(),
        "--sort=modified".into(),
        "--no-ignore".into(),
        "--hidden".into(),
    ]);
    for dir in VCS_DIRECTORIES {
        argv.extend([
            format!("--glob=!**/{dir}").into(),
            format!("--glob=!**/{dir}/**").into(),
        ]);
    }
}

fn validate_include(include: &str) -> Result<(), Failure> {
    if include.trim().is_empty() {
        return Err(Failure::args("include must be a non-empty glob when given"));
    }
    if include.starts_with('!') {
        return Err(Failure::args(
            "include must be a positive glob filter; negated patterns (\"!…\") are not supported",
        ));
    }
    let mut depth = 0usize;
    for byte in include.bytes() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                return Err(Failure::args(
                    "include must be one glob, not a comma-separated list (use {a,b} alternation instead)",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

async fn diagnostic_tail(
    mut input: impl AsyncRead + Unpin,
    cap: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let mut buffer = [0; 4096];
    let mut output = Vec::new();
    let mut truncated = false;
    loop {
        let count = input.read(&mut buffer).await?;
        if count == 0 {
            return Ok((output, truncated));
        }
        output.extend_from_slice(&buffer[..count]);
        if output.len() > cap {
            output.drain(..output.len() - cap);
            truncated = true;
        }
    }
}

struct Failure {
    text: String,
    name: &'static str,
    code: &'static str,
}

impl Failure {
    fn new(text: String, name: &'static str, code: &'static str) -> Self {
        Self { text, name, code }
    }

    fn args(text: impl std::fmt::Display) -> Self {
        Self::new(
            format!("invalid arguments: {text}"),
            "ToolArgsError",
            "INVALID_ARGS",
        )
    }

    fn search(text: impl Into<String>) -> Self {
        Self::new(text.into(), "SearchError", "SEARCH_FAILED")
    }

    fn io(error: io::Error) -> Self {
        Self::search(error.to_string())
    }

    fn outside() -> Self {
        Self::new(
            "search path is outside the session workspace".to_owned(),
            "SearchPathError",
            "SEARCH_PATH_DENIED",
        )
    }

    fn reply(self) -> ToolReply {
        ToolReply::failure(format!("Error: {}", self.text), self.name, self.code)
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
