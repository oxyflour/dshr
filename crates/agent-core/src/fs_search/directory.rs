use std::io;
use std::path::{Path, PathBuf};

use dshr_agent_core::{Cancellation, Session, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};

use super::invalid;
use super::paths::{self, SearchDirectory};
use super::read::{FsFailure, expand_home};

pub(super) struct Settings {
    default: Option<PathBuf>,
}

impl Settings {
    pub(super) fn from_profile(profile: Option<&ProfilePlan>) -> io::Result<Self> {
        let mut default = None;
        if let Some(profile) = profile {
            profile.enabled_config(
                "tool-working-directory",
                "@deepseek-ai/dsh-tool-working-directory",
            )?;
            let config = profile
                .enabled_config("working-directory", "@deepseek-ai/dsh-working-directory")?;
            if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
                return Err(invalid("working-directory requires literal configuration"));
            }
            if let Some(value) = config.get("defaultDirectory") {
                let path = value
                    .as_str()
                    .map(Path::new)
                    .filter(|path| path.is_absolute())
                    .ok_or_else(|| {
                        invalid("working-directory.defaultDirectory must be absolute")
                    })?;
                default = Some(path.to_owned());
            }
        }
        Ok(Self { default })
    }
}

pub(super) struct Access<'a> {
    pub(super) settings: &'a Settings,
    pub(super) session: &'a mut Session,
    pub(super) cancellation: &'a Cancellation,
    pub(super) arguments: Value,
    pub(super) used: bool,
    pub(super) committed: bool,
}

impl Access<'_> {
    pub(super) fn execute(&mut self) -> io::Result<ToolReply> {
        self.cancellation.check()?;
        let Some(arguments) = self.arguments.as_object() else {
            return Ok(invalid_args("\"arguments\" must be an object"));
        };
        let requested = match arguments.get("cd") {
            None => None,
            Some(Value::String(path)) if path.is_empty() => {
                return Ok(invalid_args(
                    "cd must not be empty; omit it to read the current directory",
                ));
            }
            Some(Value::String(path)) => Some(path.as_str()),
            Some(_) => return Ok(invalid_args("\"cd\" must be a string")),
        };
        match self.plan(requested) {
            Ok(plan) => {
                let cwd = self.record(plan)?;
                let text = cwd
                    .to_str()
                    .ok_or_else(|| invalid("working directory is not Unicode"))?;
                Ok(ToolReply::text(text.to_owned(), None))
            }
            Err(failure) if failure.code.starts_with("FS_") => Ok(failure.reply()),
            Err(failure) => Ok(ToolReply::failure(
                format!("Error: {}", failure.message),
                "WorkingDirectoryError",
                failure.code,
            )),
        }
    }

    pub(super) fn respond(&mut self, operation: &str, args: Value) -> io::Result<Value> {
        if self.used {
            return Err(invalid("directory tool repeated its filesystem callback"));
        }
        let requested = match operation {
            "cwd/ensure" if self.arguments.get("cd").is_none() => None,
            "cwd/set" if self.arguments["cd"] == args["cd"] => Some(
                args["cd"]
                    .as_str()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| invalid("directory tool requested an invalid path"))?,
            ),
            _ => {
                return Err(invalid(
                    "directory callback does not match the tool arguments",
                ));
            }
        };
        self.used = true;
        self.cancellation.check()?;
        match self.plan(requested) {
            Ok(directory) => Ok(json!({"cwd": self.record(directory)?})),
            Err(failure) => Ok(failure.wire()),
        }
    }

    fn record(&mut self, directory: Plan) -> io::Result<PathBuf> {
        self.cancellation.check()?;
        if let Some(change) = directory.change {
            let (previous, recovered) = match change {
                Change::Initialize => (None, false),
                Change::Requested(previous) => (Some(previous), false),
                Change::Recovered(previous) => (Some(previous), true),
            };
            self.session.record_working_directory(
                &directory.cwd,
                previous.as_deref(),
                recovered,
            )?;
            self.committed = true;
        }
        Ok(directory.cwd)
    }

    fn plan(&self, requested: Option<&str>) -> Result<Plan, FsFailure> {
        let initial = self.session.header()["cwd"]
            .as_str()
            .map(Path::new)
            .or(self.settings.default.as_deref())
            .unwrap_or_else(|| self.session.workspace());
        let recorded = self
            .session
            .recorded_working_directory()
            .map_err(io_failure)?;
        let current = recorded.unwrap_or(initial);
        let unrestricted = self.session.sandbox_mode().map_err(io_failure)?
            == dshr_agent_core::SandboxMode::FullAccess;
        let search = SearchDirectory::at(self.session.workspace(), current, unrestricted).map_err(
            |error| {
                FsFailure::new(
                    "WORKING_DIRECTORY_UNAVAILABLE",
                    format!("working-directory: original workspace is unavailable: {error}"),
                )
            },
        )?;
        if let Some(requested) = requested {
            let target =
                existing_directory(&search, &expand_home(requested))?.ok_or_else(|| {
                    FsFailure::new(
                        "WORKING_DIRECTORY_NOT_FOUND",
                        format!(
                            "working-directory: directory does not exist: {}",
                            json!(requested)
                        ),
                    )
                })?;
            let change = (target != current).then(|| Change::Requested(current.to_owned()));
            return Ok(Plan {
                cwd: target,
                change,
            });
        }
        let display = paths::unprefixed(current).map_err(io_failure)?;
        if existing_directory(&search, &display)?.is_some() {
            let initialize = recorded.is_none() && self.session.header()["cwd"].is_null();
            return Ok(Plan {
                cwd: current.to_owned(),
                change: initialize.then_some(Change::Initialize),
            });
        }
        let restore = paths::unprefixed(initial).map_err(io_failure)?;
        let cwd = existing_directory(&search, &restore)?.ok_or_else(|| {
            FsFailure::new("WORKING_DIRECTORY_UNAVAILABLE", format!(
                "working-directory: directory does not exist: {}; the current working directory {} is also unavailable",
                json!(initial), json!(current)
            ))
        })?;
        Ok(Plan {
            cwd,
            change: Some(Change::Recovered(current.to_owned())),
        })
    }
}

fn invalid_args(message: &str) -> ToolReply {
    ToolReply::failure(
        format!("Error: invalid arguments: {message}"),
        "ToolArgsError",
        "INVALID_ARGS",
    )
}

enum Change {
    Initialize,
    Requested(PathBuf),
    Recovered(PathBuf),
}

struct Plan {
    cwd: PathBuf,
    change: Option<Change>,
}

fn existing_directory(scope: &SearchDirectory, path: &Path) -> Result<Option<PathBuf>, FsFailure> {
    let (_display, resolved) = scope.file_target(path).map_err(io_failure)?;
    resolved
        .filter(|path| path.is_dir())
        .map(|path| paths::unprefixed(&path).map_err(io_failure))
        .transpose()
}

fn io_failure(error: io::Error) -> FsFailure {
    let code = match error.kind() {
        io::ErrorKind::PermissionDenied if error.raw_os_error().is_none() => "FS_SANDBOX_DENIED",
        io::ErrorKind::PermissionDenied => "FS_PERMISSION_DENIED",
        _ => "FS_IO_ERROR",
    };
    FsFailure::new(code, error.to_string())
}
