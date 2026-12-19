use std::{collections::BTreeMap, io, path::Path};

use dshr_agent_core::{Cancellation, SandboxMode, Session, ToolCall};
use serde_json::{Value, json};

use super::{
    Capture, Failure, Search, SearchArguments, SearchKind, WorkspaceFiles, invalid, mutation,
    observation::FileObservations,
    paths::SearchDirectory,
    read::{self, FsFailure},
    search_operand,
};

pub(crate) const FILE_TOOLS: [&str; 5] = ["read", "write", "edit", "glob", "grep"];

impl WorkspaceFiles<'_> {
    pub(crate) fn program_config(&self, grants: &[String]) -> Value {
        let enabled = |name: &str| grants.iter().any(|grant| grant == name);
        let mut config = self
            .read
            .as_ref()
            .map_or_else(|| json!({}), |read| read.settings.original_config());
        for (name, active) in [
            ("read", enabled("read")),
            ("write", enabled("write")),
            ("edit", enabled("edit")),
            ("glob", enabled("glob")),
            ("grep", enabled("grep")),
            ("readImage", false),
            ("applyPatch", false),
        ] {
            config[name] = json!(active);
        }
        if let Some(search) = &self.search {
            config["search"] = json!(search.settings);
        }
        config
    }
}

pub(crate) struct FileScope<'a> {
    read_directory: SearchDirectory,
    write_directory: Result<SearchDirectory, FsFailure>,
    data_root: Option<&'a Path>,
    read_sources: read::Sources<'a>,
    search: Option<&'a Search>,
    observations: Option<&'a FileObservations>,
    cancellation: &'a Cancellation,
    mode: SandboxMode,
}

impl<'a> FileScope<'a> {
    pub(crate) fn new(
        files: &'a WorkspaceFiles<'_>,
        workspace: &Path,
        cwd: &Path,
        mode: SandboxMode,
        cancellation: &'a Cancellation,
    ) -> io::Result<Self> {
        let cwd = cwd.canonicalize()?;
        let unrestricted = mode == SandboxMode::FullAccess;
        let mut read_directory = SearchDirectory::at(workspace, &cwd, unrestricted)?;
        let mut write_directory = SearchDirectory::at(workspace, &cwd, unrestricted)?;
        let _ = read_directory.add_file_roots(files.writable_roots, false);
        let write_directory = write_directory
            .add_file_roots(files.writable_roots, true)
            .map(|()| write_directory);
        Ok(Self {
            read_directory,
            write_directory,
            data_root: files.mutation_root.as_deref(),
            read_sources: files.read_sources(),
            search: files.search.as_ref(),
            observations: files.observations(),
            cancellation,
            mode,
        })
    }

    pub(crate) fn dispatches(&self) -> FileDispatches<'_> {
        FileDispatches {
            scope: self,
            calls: BTreeMap::new(),
        }
    }

    fn open(&self, name: &'static str, arguments: &Value) -> io::Result<Access<'_>> {
        if let Some(kind) = SearchKind::named(name) {
            let search = self
                .search
                .ok_or_else(|| invalid("inactive run_code search tool"))?;
            return Ok(Access::Search(Box::new(ProgramSearch {
                search,
                kind,
                input: arguments.clone(),
                capture: None,
                started: false,
                stdout_offset: 0,
                stderr_offset: 0,
            })));
        }
        let arguments = serde_json::to_string(arguments)?;
        if name == "read" {
            return Ok(Access::Read(Box::new(read::Access::new(
                &self.read_directory,
                self.read_sources,
                self.cancellation,
                &arguments,
                self.observations,
            ))));
        }
        let directory = match &self.write_directory {
            Ok(directory) => directory,
            Err(failure) => return Ok(Access::InvalidRoot(failure)),
        };
        let root = self
            .data_root
            .ok_or_else(|| invalid("inactive run_code mutation tool"))?;
        Ok(Access::Mutation(Box::new(mutation::Access::new(
            directory,
            root,
            name,
            &arguments,
            self.cancellation,
            self.observations,
        )?)))
    }
}

enum Access<'a> {
    Read(Box<read::Access<'a>>),
    Mutation(Box<mutation::Access<'a>>),
    Search(Box<ProgramSearch<'a>>),
    InvalidRoot(&'a FsFailure),
}

struct ProgramSearch<'a> {
    search: &'a Search,
    kind: SearchKind,
    input: Value,
    capture: Option<Capture>,
    started: bool,
    stdout_offset: usize,
    stderr_offset: usize,
}

impl ProgramSearch<'_> {
    fn respond(
        &mut self,
        scope: &FileScope<'_>,
        operation: &str,
        fields: &Value,
    ) -> io::Result<Value> {
        match operation {
            "search/run" if !self.started => {
                self.started = true;
                match self.run(scope, &fields["argv"]) {
                    Ok(capture) => self.capture = Some(capture),
                    Err(error) => {
                        return Ok(json!({"error":{"message":error.text,"code":error.code}}));
                    }
                }
            }
            "search/next" if self.capture.is_some() && !self.complete() => (),
            _ => return Err(invalid("unexpected nested search operation")),
        }
        let capture = self.capture.as_ref().expect("an authorized search capture");
        let stdout = capture_chunk(&capture.stdout, &mut self.stdout_offset);
        let stderr = capture_chunk(&capture.stderr, &mut self.stderr_offset);
        Ok(json!({
            "code":capture.code, "stdout":stdout, "stderr":stderr, "stderrLossy":capture.stderr_lossy,
            "more":!self.complete(),
        }))
    }

    fn run(&self, scope: &FileScope<'_>, requested: &Value) -> Result<Capture, Failure> {
        let args = SearchArguments::parse(self.kind, &self.input)?;
        let expected = args.argv(self.kind, args.path);
        let matches = requested.as_array().is_some_and(|parts| {
            parts.len() == expected.len()
                && parts
                    .iter()
                    .zip(&expected)
                    .all(|(part, arg)| part.as_str().is_some_and(|part| arg.to_str() == Some(part)))
        });
        if !matches {
            return Err(Failure::args(
                "search arguments differ from the approved PTC invocation",
            ));
        }
        let directory = &scope.read_directory;
        let path = args.path.map(|path| directory.target(path)).transpose()?;
        let argv = args.argv(self.kind, path.as_deref().map(search_operand));
        // The worker callback runs inside the program's Tokio runtime. Run the shared
        // subprocess capture on a separate thread so it cannot block that runtime's driver.
        std::thread::scope(|threads| {
            threads
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(Failure::io)?;
                    runtime.block_on(self.search.run_ripgrep(
                        self.kind,
                        &directory.cwd,
                        &argv,
                        scope.cancellation,
                    ))
                })
                .join()
                .map_err(|_| Failure::search("program search thread failed"))?
        })
    }

    fn complete(&self) -> bool {
        self.capture.as_ref().is_some_and(|capture| {
            self.stdout_offset == capture.stdout.len() && self.stderr_offset == capture.stderr.len()
        })
    }
}

fn capture_chunk<'a>(text: &'a str, offset: &mut usize) -> &'a str {
    // Leave headroom for JSON escaping beneath the executor frame size limit.
    let end = text.floor_char_boundary(text.len().min(*offset + 128 * 1024));
    let chunk = &text[*offset..end];
    *offset = end;
    chunk
}

enum Phase<'a> {
    Active(Access<'a>),
    Finished { succeeded: bool, published: bool },
}

struct FileCall<'a> {
    name: &'static str,
    phase: Phase<'a>,
}

pub(crate) struct FileDispatches<'a> {
    scope: &'a FileScope<'a>,
    calls: BTreeMap<String, FileCall<'a>>,
}

impl FileDispatches<'_> {
    pub(crate) fn callback(
        &mut self,
        method: &str,
        mut packet: Value,
        events: &[Value],
        session: &Session,
        root: &ToolCall,
        capture: Option<&dyn Fn(&Path)>,
    ) -> io::Result<Value> {
        let id = packet["subCallId"]
            .as_str()
            .ok_or_else(|| invalid("missing nested file call ID"))?
            .to_owned();
        let name = FILE_TOOLS
            .into_iter()
            .find(|name| packet["name"] == *name)
            .ok_or_else(|| invalid("unknown nested file tool"))?;
        if method == "program/file-begin" {
            self.scope.cancellation.check()?;
            let dispatch = events.iter().rev().find(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch")
                ) && event["data"]["subCallId"] == id
            });
            if self.calls.contains_key(&id)
                || !dispatch.is_some_and(|event| {
                    let data = &event["data"];
                    event["type"] == "tool/ptc-dispatch-start"
                        && data["rootCallId"] == root.id
                        && data["parentCallId"] == root.id
                        && data["name"] == name
                        && data.get("arguments") == packet.get("arguments")
                })
            {
                return Err(invalid("file access requires a committed PTC dispatch"));
            }
            self.calls.insert(
                id,
                FileCall {
                    name,
                    phase: Phase::Active(self.scope.open(name, &packet["arguments"])?),
                },
            );
            return Ok(Value::Null);
        }

        let file = self
            .calls
            .get_mut(&id)
            .filter(|file| file.name == name)
            .ok_or_else(|| invalid("no authorized nested file call"))?;
        let Phase::Active(access) = &mut file.phase else {
            return Err(invalid("nested file call already finished"));
        };
        if method == "program/file-end" {
            let succeeded = packet["success"]
                .as_bool()
                .ok_or_else(|| invalid("missing nested file result status"))?;
            if let Access::Read(access) = &*access {
                access.record_observation(succeeded);
            }
            if succeeded
                && let Access::Search(search) = &*access
                && !search.complete()
            {
                return Err(invalid(
                    "nested search completed without reading its capture",
                ));
            }
            let published = matches!(access, Access::Mutation(access) if access.published());
            file.phase = Phase::Finished {
                succeeded,
                published,
            };
            return Ok(Value::Null);
        }

        self.scope.cancellation.check()?;
        let fields = packet["fields"].take();
        if fields["session"] != session.id() || fields["callId"] != id || fields["name"] != name {
            return Err(invalid("nested filesystem operation has a different owner"));
        }
        let operation = packet["op"]
            .as_str()
            .ok_or_else(|| invalid("missing nested filesystem operation"))?;
        match access {
            Access::Read(access) => access.respond(session, operation, fields),
            Access::Search(search) => search.respond(self.scope, operation, &fields),
            Access::Mutation(_)
                if operation == "fs/change" && self.scope.mode == SandboxMode::ReadOnly =>
            {
                Ok(FsFailure::new("FS_SANDBOX_DENIED", "the session is read-only").wire())
            }
            Access::Mutation(access) => access.respond(operation, fields, capture),
            Access::InvalidRoot(failure) if operation == "fs/open" => Ok(failure.wire()),
            Access::InvalidRoot(_) => Err(invalid("nested file call has no authorized directory")),
        }
    }

    pub(crate) fn check_settlements(&self, events: &[Value]) -> io::Result<()> {
        for event in events
            .iter()
            .filter(|event| event["type"] == "tool/ptc-dispatch")
        {
            let data = &event["data"];
            let Some(name) = data["name"]
                .as_str()
                .filter(|name| FILE_TOOLS.contains(name))
            else {
                continue;
            };
            let file = data["subCallId"].as_str().and_then(|id| self.calls.get(id));
            match file.map(|file| &file.phase) {
                Some(Phase::Finished {
                    published: true, ..
                }) if data["isError"] == true => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "PTC file change was published but its result was lost",
                    ));
                }
                Some(Phase::Finished {
                    succeeded: true,
                    published,
                }) if data["isError"] == false
                    && (!matches!(name, "write" | "edit") || *published) => {}
                Some(Phase::Finished { .. }) | None if data["isError"] == true => {}
                _ => {
                    return Err(invalid(
                        "PTC settlement disagrees with the nested file call",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        if self
            .calls
            .values()
            .any(|file| matches!(file.phase, Phase::Active(_)))
        {
            return Err(invalid("PTC returned with active nested file calls"));
        }
        Ok(())
    }
}
