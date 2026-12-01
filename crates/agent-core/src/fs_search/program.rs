use std::{collections::BTreeMap, io, path::Path};

use dshr_agent_core::{Cancellation, SandboxMode, Session, ToolCall};
use serde_json::{Value, json};

use super::{
    WorkspaceFiles, invalid, mutation,
    observation::FileObservations,
    paths::SearchDirectory,
    read::{self, FsFailure},
    spill::SpillStore,
};

pub(crate) const FILE_TOOLS: [&str; 3] = ["read", "write", "edit"];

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
            ("readImage", false),
            ("applyPatch", false),
        ] {
            config[name] = json!(active);
        }
        config
    }
}

pub(crate) struct FileScope<'a> {
    read_directory: SearchDirectory,
    write_directory: Result<SearchDirectory, FsFailure>,
    data_root: Option<&'a Path>,
    spill: Option<&'a SpillStore>,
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
        let mut read_directory = SearchDirectory::at(workspace, &cwd)?;
        let mut write_directory = SearchDirectory::at(workspace, &cwd)?;
        let _ = read_directory.add_file_roots(files.writable_roots, false);
        let write_directory = write_directory
            .add_file_roots(files.writable_roots, true)
            .map(|()| write_directory);
        Ok(Self {
            read_directory,
            write_directory,
            data_root: files.mutation_root.as_deref(),
            spill: files.spill,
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
        let arguments = serde_json::to_string(arguments)?;
        if name == "read" {
            return Ok(Access::Read(Box::new(read::Access::new(
                &self.read_directory,
                self.spill,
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
    InvalidRoot(&'a FsFailure),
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
            Access::Mutation(_)
                if operation == "fs/change" && self.scope.mode == SandboxMode::ReadOnly =>
            {
                Ok(FsFailure::new("FS_SANDBOX_DENIED", "the session is read-only").wire())
            }
            Access::Mutation(access) => access.respond(operation, fields),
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
                }) if data["isError"] == false && (name == "read" || *published) => {}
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
