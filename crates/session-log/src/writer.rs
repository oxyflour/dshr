use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf, absolute};

use serde_json::Value;
use sha2::{Digest, Sha256};
use zstd::zstd_safe::CCtx;

use crate::generation::Generation;
use crate::layout::{JSONL_NAME, ZSTANDARD_NAME};
use crate::resume;
use crate::windows_publish::{ensure_directory, publish_file, replace_file};
use crate::{
    Encoding, SessionLog, SessionWriteLease, Tail, artifact_path, frames, invalid, measure_read,
    valid_event, write_event_records, write_events, write_header,
};

#[cfg(feature = "phase-timings")]
use crate::write_timings::measure_write;
#[cfg(not(feature = "phase-timings"))]
macro_rules! measure_write {
    ($phase:ident, $action:expr) => {
        $action
    };
}

/// Durable physical writes to a v4 artifact on Windows.
/// The caller supplies events already validated by the session runtime.
pub struct V4SessionWriter {
    target: Target,
    _lease: SessionWriteLease,
    encoding: Encoding,
    next_seq: u64,
    failed: bool,
    encoder: Option<CCtx<'static>>,
}

enum Target {
    Append(File),
    Repair(Repair),
}

struct Repair {
    path: PathBuf,
    immutable_bytes: usize,
    digest: [u8; 32],
    recovered: Vec<u8>,
}

impl Repair {
    fn verify(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() < self.immutable_bytes || Sha256::digest(bytes).as_slice() != self.digest {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "session log changed before tail repair",
            ));
        }
        Ok(())
    }

    fn append(&self, batch: &[u8]) -> io::Result<File> {
        let original = fs::read(&self.path)?;
        self.verify(&original)?;
        replace_file(
            &self.path,
            |file| {
                file.write_all(&original[..self.immutable_bytes])?;
                file.write_all(&self.recovered)?;
                file.write_all(batch)
            },
            || self.verify(&fs::read(&self.path)?),
        )
    }
}

impl V4SessionWriter {
    /// Atomically publish a physical header and optional initial batch in the DSH layout.
    pub fn create(
        root: &Path,
        encoding: Encoding,
        header: &Value,
        events: &[Value],
    ) -> io::Result<Self> {
        let artifact = absolute(artifact_path(root, header, encoding)?)?;
        let directory = artifact
            .parent()
            .expect("artifact path has a session directory");
        let lease = SessionWriteLease::acquire(directory)?;
        let file = Self::publish_initial(&artifact, encoding, header, events)?;
        Ok(Self::from_file(file, lease, encoding, events.len()))
    }

    pub(crate) fn publish_initial(
        artifact: &Path,
        encoding: Encoding,
        header: &Value,
        events: &[Value],
    ) -> io::Result<File> {
        validate_batch(events, 0)?;
        let mut contents = Vec::new();
        write_header(&mut contents, encoding, header)?;
        if !events.is_empty() {
            write_events(&mut contents, encoding, events)?;
        }

        let directory = artifact
            .parent()
            .expect("artifact path has a session directory");
        ensure_directory(directory)?;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if Generation::filename(&entry.file_name().to_string_lossy()).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "a session generation already exists",
                ));
            }
        }
        publish_file(artifact, directory, &contents)
    }

    pub fn open(artifact: &Path) -> io::Result<Self> {
        Self::open_with_log(artifact).map(|(writer, _)| writer)
    }

    /// Return the same validated log snapshot used to initialize the locked writer.
    pub fn open_with_log(artifact: &Path) -> io::Result<(Self, SessionLog)> {
        let artifact = absolute(artifact)?;
        let encoding = match artifact.file_name().and_then(|name| name.to_str()) {
            Some(JSONL_NAME) => Encoding::Jsonl,
            Some(ZSTANDARD_NAME) => Encoding::Zstandard,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a v4 session artifact filename",
                ));
            }
        };
        let directory = artifact.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing session directory")
        })?;
        let lease = SessionWriteLease::acquire(directory)?;
        Self::open_locked(&artifact, encoding, lease)
    }

    pub(crate) fn open_locked(
        artifact: &Path,
        encoding: Encoding,
        lease: SessionWriteLease,
    ) -> io::Result<(Self, SessionLog)> {
        let mut file = OpenOptions::new().read(true).write(true).open(artifact)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let log = SessionLog::decode(&bytes, encoding)?;
        if log.tail() != Tail::Complete {
            return Err(invalid(
                "session log has an incomplete tail; repair required",
            ));
        }
        let writer = Self::from_file(file, lease, encoding, log.events().len());
        Ok((writer, log))
    }

    pub(crate) fn from_file(
        file: File,
        lease: SessionWriteLease,
        encoding: Encoding,
        count: usize,
    ) -> Self {
        Self {
            target: Target::Append(file),
            _lease: lease,
            encoding,
            next_seq: count as u64,
            failed: false,
            encoder: None,
        }
    }

    pub(crate) fn open_resumable(
        artifact: &Path,
        encoding: Encoding,
        lease: SessionWriteLease,
    ) -> io::Result<(Self, SessionLog)> {
        let mut file = measure_read!(
            Open,
            OpenOptions::new().read(true).write(true).open(artifact)
        )?;
        let mut bytes = Vec::new();
        measure_read!(Read, file.read_to_end(&mut bytes))?;
        let scan = resume::scan(&bytes, encoding)?;
        let writer = if let Some(boundary) = scan.repair {
            let mut recovered = Vec::new();
            let events = &scan.log.events()[boundary.committed_events..];
            if !events.is_empty() {
                write_events(&mut recovered, encoding, events)?;
            }
            drop(file);
            Self {
                target: Target::Repair(Repair {
                    path: artifact.to_owned(),
                    immutable_bytes: boundary.bytes,
                    digest: Sha256::digest(&bytes).into(),
                    recovered,
                }),
                _lease: lease,
                encoding,
                next_seq: scan.log.events().len() as u64,
                failed: false,
                encoder: None,
            }
        } else {
            Self::from_file(file, lease, encoding, scan.log.events().len())
        };
        Ok((writer, scan.log))
    }

    /// Return success only after the entire batch has been passed to sync_all.
    pub fn append(&mut self, events: &[Value]) -> io::Result<()> {
        self.flush()?;
        validate_batch(events, self.next_seq)?;
        if events.is_empty() {
            return Ok(());
        }

        let mut batch = Vec::new();
        measure_write!(
            Encode,
            encode_append(&mut batch, self.encoding, events, &mut self.encoder)
        )?;
        match &mut self.target {
            Target::Append(file) => {
                append_durable(file, &mut self.failed, |file| {
                    measure_write!(Write, file.write_all(&batch))?;
                    measure_write!(Sync, file.sync_all())
                })?;
            }
            Target::Repair(repair) => {
                self.target = Target::Append(repair.append(&batch)?);
            }
        }
        self.next_seq += events.len() as u64;
        Ok(())
    }

    /// Appends already sync before returning. This also reports an earlier
    /// ambiguous write failure, which requires closing and reopening the log.
    pub fn flush(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("previous session log write failed"));
        }
        Ok(())
    }
}

fn encode_append(
    batch: &mut Vec<u8>,
    encoding: Encoding,
    events: &[Value],
    encoder: &mut Option<CCtx<'static>>,
) -> io::Result<()> {
    if encoding == Encoding::Jsonl {
        return write_event_records(batch, events);
    }
    if encoder.is_none() {
        *encoder = Some(
            CCtx::try_create()
                .ok_or_else(|| io::Error::other("cannot create Zstandard encoder"))?,
        );
    }
    let context = encoder.as_mut().expect("append encoder initialized");
    frames::write_with_context(batch, context, |frame| write_event_records(frame, events))
}

fn append_durable(
    file: &mut File,
    failed: &mut bool,
    write_and_sync: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let before = measure_write!(Position, file.stream_position())?;
    let Err(write_error) = write_and_sync(file) else {
        return Ok(());
    };
    let rollback = file
        .set_len(before)
        .and_then(|()| file.seek(SeekFrom::Start(before)))
        .and_then(|_| file.sync_all());
    match rollback {
        Ok(()) => Err(write_error),
        Err(rollback_error) => {
            *failed = true;
            Err(io::Error::other(format!(
                "session append failed: {write_error}. Also failed to roll back to byte {before}: {rollback_error}"
            )))
        }
    }
}

pub(crate) fn validate_batch(events: &[Value], next_seq: u64) -> io::Result<()> {
    for (index, event) in events.iter().enumerate() {
        let seq = next_seq + index as u64;
        if !valid_event(event, seq) {
            return Err(invalid(format!("invalid event envelope for seq {seq}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

    use super::*;

    fn scratch() -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "dshr-durable-append-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn failed_append_rolls_back_file_and_offset_before_retry() -> io::Result<()> {
        let path = scratch();
        // Delete on last close, including if an assertion fails.
        let mut file = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)?;
        file.write_all(b"stable prefix\n")?;
        file.sync_all()?;
        let mut failed = false;
        for partial in [b"part".as_slice(), b"whole unacknowledged batch\n"] {
            let error = append_durable(&mut file, &mut failed, |file| {
                file.write_all(partial)?;
                Err(io::Error::other("injected append or sync failure"))
            })
            .unwrap_err();
            assert_eq!(error.to_string(), "injected append or sync failure");
            assert!(!failed);
            assert_eq!(file.stream_position()?, 14);
            assert_eq!(file.metadata()?.len(), 14);
        }
        append_durable(&mut file, &mut failed, |file| {
            file.write_all(b"retry\n")?;
            file.sync_all()
        })?;
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"stable prefix\nretry\n");
        Ok(())
    }

    #[test]
    fn failed_rollback_preserves_both_errors_and_poisons_writer() -> io::Result<()> {
        let path = scratch();
        let _file = File::options()
            .create_new(true)
            .write(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)?;
        let mut input = File::open(&path)?;
        let mut failed = false;
        let error = append_durable(&mut input, &mut failed, |file| {
            file.write_all(b"cannot write through a reader")
        })
        .unwrap_err();
        assert!(failed);
        assert!(error.to_string().contains("session append failed"));
        assert!(error.to_string().contains("failed to roll back to byte 0"));
        Ok(())
    }
}
