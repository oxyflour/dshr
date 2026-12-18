use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;
use std::path::Path;

use base64::Engine;
use dshr_session_log::SessionLog;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Cancellation, Session};

use super::{
    observation::FileVersion,
    paths::SearchDirectory,
    read::{self, FileKind, FsFailure},
};

pub(crate) struct OfficeInput {
    file: File,
    version: FileVersion,
    path: String,
    size: u64,
    key: String,
}

impl OfficeInput {
    pub(crate) fn open(
        session: &mut Session,
        requested: &str,
        attachment_home: &Path,
        writable_roots: &[std::path::PathBuf],
        root: Option<&SessionLog>,
        cancel: &Cancellation,
    ) -> Result<Self, Value> {
        let mut directory = SearchDirectory::read(session)
            .map_err(|failure| json!({"error":{"code":failure.code,"message":failure.text}}))?;
        let _ = directory.add_file_roots(writable_roots, false);
        let path = read::expand_home(requested);
        let outputs = attachment_home.join("official-desktop/office-kit/outputs");
        let target = if path.starts_with(&outputs) {
            if !issued_output(session, &outputs, &path, root, cancel)
                .map_err(|error| read::io_failure("stat", requested, error).wire())?
            {
                return Err(FsFailure::new(
                    "FS_SANDBOX_DENIED",
                    "the temporary Office file was not issued to this session",
                )
                .wire());
            }
            read::open_target(&directory, Some(path.clone()), &path, requested)
        } else {
            read::open(
                &directory,
                session,
                read::Sources {
                    attachment_home: Some(attachment_home),
                    spill: None,
                },
                requested,
                cancel,
            )
        }
        .map_err(|failure| failure.wire())?;
        let handle = match target.kind {
            FileKind::Regular(handle) => handle,
            FileKind::Missing => {
                return Err(FsFailure::new("FS_NOT_FOUND", "Office source was not found").wire());
            }
            FileKind::Other => {
                return Err(FsFailure::new(
                    "FS_NOT_REGULAR_FILE",
                    "Office source is not a regular file",
                )
                .wire());
            }
        };
        let file = handle.into_inner();
        let version = FileVersion::read(&file)
            .map_err(|error| read::io_failure("stat", requested, error).wire())?;
        let size = version.length;
        let key = serde_json::to_string(&version)
            .map_err(|error| read::io_failure("stat", requested, error.into()).wire())?;
        Ok(Self {
            file,
            version,
            size,
            path: target.canonical,
            key,
        })
    }

    pub(crate) fn stat(&self) -> io::Result<Value> {
        self.unchanged()?;
        Ok(json!({"type":"file","size":self.size,"version":self.key,"path":self.path}))
    }

    pub(crate) fn read(&self, offset: u64, length: u64) -> io::Result<Value> {
        self.unchanged()?;
        if length == 0 || length > 128 * 1024 || offset > self.size {
            return Err(crate::invalid("invalid Office read window"));
        }
        let length = length.min(self.size - offset) as usize;
        let mut bytes = vec![0; length];
        let mut from = 0;
        while from < length {
            let count = self
                .file
                .seek_read(&mut bytes[from..], offset + from as u64)?;
            if count == 0 {
                return Err(io::Error::other("Office source was truncated"));
            }
            from += count;
        }
        self.unchanged()?;
        Ok(Value::String(
            base64::engine::general_purpose::STANDARD.encode(bytes),
        ))
    }

    fn unchanged(&self) -> io::Result<()> {
        if FileVersion::read(&self.file)? != self.version {
            return Err(io::Error::other("Office source changed during read"));
        }
        Ok(())
    }
}

fn issued_output(
    session: &Session,
    outputs: &Path,
    path: &Path,
    root: Option<&SessionLog>,
    cancel: &Cancellation,
) -> io::Result<bool> {
    let under_owner = |id: &str| {
        let digest = super::encode_hex(&Sha256::digest(id));
        path.starts_with(outputs.join(format!("session-{}", &digest[..24])))
    };
    let owner = root
        .and_then(|log| log.header()["id"].as_str())
        .unwrap_or_else(|| session.id());
    let in_tree = under_owner(owner);
    let matches = |events: &[Value], local_start| has_receipt(events, local_start, path);
    let events = session.events();
    if (in_tree || under_owner(session.id()))
        && matches(events, events.len() - session.local_events().len())
    {
        return Ok(true);
    }
    if in_tree {
        crate::subagent_control::any_related_session(session, root, cancel, matches)
    } else {
        Ok(false)
    }
}

fn has_receipt(events: &[Value], local_start: usize, path: &Path) -> bool {
    events[local_start..].iter().rev().any(|event| {
        let data = &event["data"];
        if data["meta"]["file"].as_str().map(Path::new) != Some(path) {
            return false;
        }
        let creates_file = |name: &Value| {
            matches!(
                name.as_str(),
                Some(
                    "office_convert"
                        | "office_recalculate"
                        | "document_convert"
                        | "document_recalculate"
                )
            )
        };
        match event["type"].as_str() {
            Some("tool/ptc-dispatch") => data["isError"] == false && creates_file(&data["name"]),
            Some("tool/result") if data["message"]["isError"] == false => event["sourceEventSeqs"]
                [0]
            .as_u64()
            .and_then(|seq| usize::try_from(seq).ok())
            .filter(|seq| *seq >= local_start)
            .and_then(|seq| events.get(seq))
            .is_some_and(|call| {
                call["type"] == "tool/call"
                    && call["data"]["callId"] == data["message"]["toolCallId"]
                    && creates_file(&call["data"]["name"])
            }),
            _ => false,
        }
    })
}
