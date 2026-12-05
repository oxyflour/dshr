use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Take};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dshr_agent_core::{Cancellation, Session, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(super) use dshr_agent_core::win_file::final_path;

use super::{
    invalid,
    observation::{FileObservations, FileVersion, Observation},
    paths, spill,
};
use crate::{
    file_attachments::{FILES_DIRECTORY, Reference},
    win_file::relative::Parent,
};

#[derive(Clone, Copy, Default)]
pub(super) struct Sources<'a> {
    pub(super) spill: Option<&'a spill::SpillStore>,
    pub(super) attachment_home: Option<&'a Path>,
}

const CHUNK_BYTES: usize = 256 * 1024;

pub(super) struct Settings {
    pub(super) limit: usize,
    pub(super) max_line_length: usize,
    pub(super) max_bytes: usize,
    stream_min_size: usize,
}

impl Settings {
    pub(super) fn from_profile(profile: Option<&ProfilePlan>) -> io::Result<Self> {
        let config = profile
            .map(|plan| plan.enabled_config("tool-fs", "@deepseek-ai/dsh-tool-fs"))
            .transpose()?
            .unwrap_or(&Value::Null);
        if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
            return Err(invalid("tool-fs expects a literal config object"));
        }
        match config.get("read") {
            None | Some(Value::Bool(true)) => (),
            Some(Value::Bool(false)) => return Err(invalid("tool-fs config.read is disabled")),
            _ => return Err(invalid("tool-fs config.read must be boolean")),
        }
        let cap = |key, default| match config.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_f64()
                .filter(|number| {
                    (1.0..=9_007_199_254_740_991.0).contains(number) && number.fract() == 0.0
                })
                .and_then(|number| usize::try_from(number as u64).ok())
                .ok_or_else(|| invalid(format!("tool-fs config.{key} must be a positive integer"))),
        };
        Ok(Self {
            limit: cap("readLimit", 2000)?,
            max_line_length: cap("readMaxLineLength", 2000)?,
            max_bytes: cap("readMaxBytes", 50 * 1024)?,
            stream_min_size: cap("readStreamMinSize", 10 * 1024 * 1024)?,
        })
    }

    pub(super) fn original_config(&self) -> Value {
        json!({
            "read": true, "readImage": false, "write": false, "edit": false, "applyPatch": false,
            "readLimit": self.limit, "readMaxLineLength": self.max_line_length,
            "readMaxBytes": self.max_bytes, "readStreamMinSize": self.stream_min_size,
        })
    }
}

pub(super) struct Access<'a> {
    directory: &'a paths::SearchDirectory,
    sources: Sources<'a>,
    cancellation: &'a Cancellation,
    expected: Option<String>,
    opened: bool,
    input: Option<ReadFile>,
    observations: Option<&'a FileObservations>,
    observed: Option<(String, Observation)>,
}

struct ReadFile {
    handle: Take<File>,
    display: String,
    buffer: Vec<u8>,
}

pub(super) struct Target {
    pub(super) display: String,
    pub(super) canonical: String,
    pub(super) kind: FileKind,
}

pub(super) enum FileKind {
    Missing,
    Other,
    Regular(Take<File>),
}

pub(super) struct FsFailure {
    pub(super) code: &'static str,
    pub(super) message: String,
}

impl FsFailure {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(super) fn reply(self) -> ToolReply {
        let name = if self.code == "SANDBOX_INVALID_ROOT" {
            "SandboxInvalidRootError"
        } else {
            "FsError"
        };
        ToolReply::failure(format!("Error: {}", self.message), name, self.code)
    }

    pub(super) fn wire(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message}})
    }
}

impl<'a> Access<'a> {
    pub(super) fn new(
        directory: &'a paths::SearchDirectory,
        sources: Sources<'a>,
        cancellation: &'a Cancellation,
        arguments: &str,
        observations: Option<&'a FileObservations>,
    ) -> Self {
        let expected = serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|input| input["file_path"].as_str().map(str::to_owned));
        Self {
            directory,
            sources,
            cancellation,
            expected,
            opened: false,
            input: None,
            observations,
            observed: None,
        }
    }

    pub(super) fn record_observation(&self, succeeded: bool) {
        if let Some(observations) = self.observations
            && let Some((path, observation)) = &self.observed
            && (succeeded || matches!(observation, Observation::Absent))
        {
            observations.record(path, *observation);
        }
    }

    pub(super) fn respond(
        &mut self,
        session: &Session,
        operation: &str,
        args: Value,
    ) -> io::Result<Value> {
        self.cancellation.check()?;
        match operation {
            "fs/open" if !self.opened => {
                let path = args["path"]
                    .as_str()
                    .filter(|path| Some(*path) == self.expected.as_deref())
                    .ok_or_else(|| invalid("original read requested a different file"))?;
                self.opened = true;
                Ok(
                    match open(
                        self.directory,
                        session,
                        self.sources,
                        path,
                        self.cancellation,
                    ) {
                        Ok(target) => {
                            let Target {
                                display,
                                canonical,
                                kind,
                            } = target;
                            let info = match kind {
                                FileKind::Missing => {
                                    if self.observations.is_some() {
                                        self.observed =
                                            Some((canonical.clone(), Observation::Absent));
                                    }
                                    Value::Null
                                }
                                FileKind::Other => json!({"type": "other"}),
                                FileKind::Regular(handle) => {
                                    let size = handle.limit();
                                    if self.observations.is_some() {
                                        match FileVersion::read(handle.get_ref()) {
                                            Ok(version) => {
                                                self.observed = Some((
                                                    canonical.clone(),
                                                    Observation::Present(version),
                                                ))
                                            }
                                            Err(error) => {
                                                return Ok(
                                                    io_failure("stat", &display, error).wire()
                                                );
                                            }
                                        }
                                    }
                                    self.input = Some(ReadFile {
                                        handle,
                                        display: display.clone(),
                                        buffer: vec![
                                            0;
                                            CHUNK_BYTES.min(
                                                usize::try_from(size).unwrap_or(usize::MAX)
                                            )
                                        ],
                                    });
                                    json!({"type": "file", "size": size})
                                }
                            };
                            json!({"path": canonical, "displayPath": display, "info": info})
                        }
                        Err(error) => error.wire(),
                    },
                )
            }
            "fs/chunk" if self.input.is_some() => {
                let input = self.input.as_mut().expect("opened read file");
                match input.handle.read(&mut input.buffer) {
                    Ok(0) => {
                        self.input = None;
                        Ok(Value::Null)
                    }
                    Ok(count) => {
                        self.cancellation.check()?;
                        Ok(Value::String(encode_hex(&input.buffer[..count])))
                    }
                    Err(error) => Ok(io_failure("read", &input.display, error).wire()),
                }
            }
            _ => Err(invalid("unexpected callback for original read")),
        }
    }
}

pub(super) fn open(
    directory: &paths::SearchDirectory,
    session: &Session,
    sources: Sources<'_>,
    requested: &str,
    cancellation: &Cancellation,
) -> Result<Target, FsFailure> {
    let path = expand_home(requested);
    if let Some(home) = sources.attachment_home
        && path.starts_with(home.join(FILES_DIRECTORY))
    {
        let reference = session
            .events()
            .iter()
            .filter_map(|event| match event["type"].as_str() {
                Some("user/message") => event["data"]["content"].as_array(),
                Some("tool/result") => event["data"]["message"]["content"].as_array(),
                _ => None,
            })
            .flatten()
            .filter(|block| block["type"] == "file")
            .filter_map(|block| Reference::from_wire(&block["attachment"]))
            .find(|file| file.path(home) == path)
            .ok_or_else(|| {
                FsFailure::new(
                    "FS_SANDBOX_DENIED",
                    "the file is not an attachment in this session",
                )
            })?;
        return attachment_target(home, &reference, requested, cancellation)
            .map_err(|error| io_failure("read attachment", requested, error));
    }
    let artifact = sources.spill.and_then(|store| store.target(session, &path));
    open_target(
        directory,
        artifact.as_ref().map(|target| target.path.clone()),
        &path,
        requested,
    )
}

fn attachment_target(
    home: &Path,
    reference: &Reference<'_>,
    display: &str,
    cancellation: &Cancellation,
) -> io::Result<Target> {
    let parent = Parent::open(&home.canonicalize()?, &reference.directory(), false)?;
    let mut file = parent
        .existing(OsStr::new(reference.name()), true)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let info = file.metadata()?;
    if !info.is_file() || info.len() != reference.bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stored attachment length does not match",
        ));
    }
    let mut digest = Sha256::new();
    let mut remaining = reference.bytes;
    let mut chunk = vec![0; CHUNK_BYTES.min(usize::try_from(remaining).unwrap_or(usize::MAX))];
    while remaining > 0 {
        cancellation.check()?;
        let count = remaining.min(chunk.len() as u64) as usize;
        file.read_exact(&mut chunk[..count])?;
        digest.update(&chunk[..count]);
        remaining -= count as u64;
    }
    if format!("{:x}", digest.finalize()) != reference.digest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stored attachment digest does not match",
        ));
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(Target {
        display: display.to_owned(),
        canonical: display.to_owned(),
        kind: FileKind::Regular(file.take(reference.bytes)),
    })
}

pub(super) fn open_target(
    directory: &paths::SearchDirectory,
    artifact: Option<PathBuf>,
    path: &Path,
    requested: &str,
) -> Result<Target, FsFailure> {
    let (display, target) = match artifact {
        Some(path) => (path.clone(), Some(path)),
        None => directory
            .file_target(path)
            .map_err(|error| io_failure("resolve", requested, error))?,
    };
    let display = display
        .to_str()
        .ok_or_else(|| FsFailure::new("FS_IO_ERROR", "read path must be Unicode"))?;
    let missing = || Target {
        display: display.to_owned(),
        canonical: display.to_owned(),
        kind: FileKind::Missing,
    };
    let Some(target) = target else {
        return Ok(missing());
    };
    let opened = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&target);
    let file = match opened {
        Ok(file) => file,
        Err(error) if paths::missing(&error) => return Ok(missing()),
        Err(error) => return Err(io_failure("read", display, error)),
    };
    let canonical = final_path(&file)
        .and_then(|path| paths::unprefixed(&path))
        .map_err(|error| io_failure("read", display, error))?;
    match paths::unprefixed(&target) {
        Ok(expected) if canonical == expected => (),
        _ => {
            return Err(FsFailure::new(
                "FS_SANDBOX_DENIED",
                format!("cannot read \"{display}\": file resolved outside the authorized target"),
            ));
        }
    }
    let canonical = canonical
        .into_os_string()
        .into_string()
        .map_err(|_| FsFailure::new("FS_IO_ERROR", "read path must be Unicode"))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_failure("stat", display, error))?;
    let kind = if metadata.is_file() {
        FileKind::Regular(file.take(metadata.len()))
    } else {
        FileKind::Other
    };
    Ok(Target {
        canonical,
        display: display.to_owned(),
        kind,
    })
}

pub(super) use dshr_agent_core::win_file::expand_home;

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0xf)]));
    }
    encoded
}

pub(super) fn io_failure(operation: &str, path: &str, error: io::Error) -> FsFailure {
    let (code, detail) = match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            ("FS_NOT_FOUND", "not found".to_owned())
        }
        io::ErrorKind::PermissionDenied if error.raw_os_error().is_none() => {
            ("FS_SANDBOX_DENIED", error.to_string())
        }
        io::ErrorKind::PermissionDenied => ("FS_PERMISSION_DENIED", "permission denied".to_owned()),
        _ => ("FS_IO_ERROR", error.to_string()),
    };
    FsFailure::new(code, format!("cannot {operation} \"{path}\": {detail}"))
}
