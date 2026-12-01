use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf, absolute};
use std::thread;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx,
};

use crate::generation::Generation;
use crate::layout::id_segment;
use crate::{Encoding, VERSION, artifact_path, frames, invalid, migration, number};

/// Metadata from a session's selected physical generation, without decoding events.
pub struct SessionSnapshot {
    pub header: Value,
    pub revision: String,
    pub artifact: Option<SessionArtifact>,
}

pub struct SessionArtifact {
    pub format_status: &'static str,
    pub size_bytes: u64,
    pub path: PathBuf,
}

impl SessionSnapshot {
    pub fn into_json(self) -> Value {
        match self.artifact {
            Some(artifact) => json!({
                "header": self.header,
                "revision": self.revision,
                "formatStatus": artifact.format_status,
                "sizeBytes": artifact.size_bytes,
                "location": {"kind": "jsonl", "path": artifact.path},
            }),
            None => json!({"header": self.header, "revision": self.revision}),
        }
    }
}

pub fn stat_session(root: &Path, id: &str) -> io::Result<Option<SessionSnapshot>> {
    let root = absolute(root)?;
    let catalog = Catalog::read(&root)?;
    let Some(source) = catalog.find(id)? else {
        return Ok(None);
    };
    let Some(mut snapshot) = snapshot(&root, source, Some(id))? else {
        return Ok(None);
    };
    if source.version < VERSION {
        snapshot.revision.push(':');
        snapshot.revision.push_str(&catalog.historical_revision()?);
    }
    Ok(Some(snapshot))
}

pub fn list_sessions(root: &Path) -> io::Result<Vec<SessionSnapshot>> {
    let root = absolute(root)?;
    let catalog = Catalog::read(&root)?;
    list_snapshots(&root, &catalog)
}

fn list_snapshots(root: &Path, catalog: &Catalog) -> io::Result<Vec<SessionSnapshot>> {
    let mut snapshots = Vec::new();
    let mut ids = HashSet::new();
    let mut historical = None;
    let entries = read_in_order(&catalog.generations, |source| snapshot(root, source, None));
    for (source, result) in catalog.generations.iter().zip(entries) {
        let mut entry = match result {
            Ok(Some(entry)) => entry,
            Ok(None) => continue,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => continue,
            Err(error) => return Err(error),
        };
        let id = entry.header["id"].as_str().expect("validated session id");
        if !ids.insert(id.to_owned()) {
            return Err(duplicate(id));
        }
        if source.version < VERSION {
            if historical.is_none() {
                historical = Some(catalog.historical_revision()?);
            }
            entry.revision.push(':');
            entry.revision.push_str(historical.as_deref().unwrap());
        }
        snapshots.push(entry);
    }
    Ok(snapshots)
}

pub(crate) struct Catalog {
    generations: Vec<Generation>,
    pub encoding: Option<Encoding>,
}

impl Catalog {
    pub(crate) fn read(root: &Path) -> io::Result<Self> {
        let mut catalog = Self {
            generations: Vec::new(),
            encoding: None,
        };
        let mut candidates = Vec::new();
        let mut scan_error = None;
        for project in directories(root, false)? {
            match directories(&project, true) {
                Ok(directories) => candidates.extend(directories),
                Err(error) => {
                    scan_error = Some(error);
                    break;
                }
            }
        }
        for entries in read_in_order(&candidates, |directory| Generation::entries(directory)) {
            let entries = entries?;
            for entry in &entries {
                if catalog
                    .encoding
                    .is_some_and(|encoding| encoding != entry.encoding)
                {
                    return Err(invalid(format!(
                        "session root contains mixed encodings (raw log: {})",
                        entry.path.display()
                    )));
                }
                catalog.encoding = Some(entry.encoding);
            }
            if let Some(selected) = Generation::select(entries)? {
                catalog.generations.push(selected);
            }
        }
        scan_error.map_or(Ok(catalog), Err)
    }

    pub(crate) fn find(&self, id: &str) -> io::Result<Option<&Generation>> {
        let segment = id_segment(id)?;
        let mut result = None;
        for source in &self.generations {
            let directory = source.path.parent().expect("session directory");
            let actual = directory.file_name().and_then(|name| name.to_str());
            let matches = actual == Some(segment.as_str())
                || (actual.is_some_and(|name| name.eq_ignore_ascii_case(&segment))
                    && same_path(directory, &directory.with_file_name(&segment))?);
            if matches && result.replace(source).is_some() {
                return Err(duplicate(id));
            }
        }
        Ok(result)
    }

    fn historical_revision(&self) -> io::Result<String> {
        let mut paths: Vec<_> = self.generations.iter().map(|entry| &entry.path).collect();
        paths.sort_by_cached_key(|path| path.to_string_lossy().encode_utf16().collect::<Vec<_>>());
        let mut digest = Sha256::new();
        for path in paths {
            let revision = match File::open(path) {
                Ok(file) => physical_revision(&file)?.0,
                Err(error) if error.kind() == io::ErrorKind::NotFound => "missing".to_owned(),
                Err(error) => return Err(error),
            };
            digest.update(serde_json::to_vec(&(path, revision))?);
        }
        Ok(format!("{:x}", digest.finalize()))
    }
}

// Reads are independent, but consume their results in discovery order so diagnostics,
// duplicate detection, and the returned list do not depend on which read completes first.
fn read_in_order<T: Sync, U: Send>(items: &[T], read: impl Fn(&T) -> U + Sync) -> Vec<U> {
    let readers = items.len().div_ceil(32).min(4);
    if readers < 2 {
        return items.iter().map(read).collect();
    }
    let read = &read;
    thread::scope(|scope| {
        let mut parts = items.chunks(items.len().div_ceil(readers));
        let first = parts.next().expect("nonempty directory reads");
        let remaining: Vec<_> = parts
            .map(|part| {
                (
                    part,
                    thread::Builder::new()
                        .spawn_scoped(scope, move || part.iter().map(read).collect::<Vec<_>>()),
                )
            })
            .collect();
        let mut results = Vec::with_capacity(items.len());
        results.extend(first.iter().map(read));
        for (part, worker) in remaining {
            match worker {
                Ok(worker) => results.extend(worker.join().expect("catalog reader panicked")),
                Err(_) => results.extend(part.iter().map(read)),
            }
        }
        results
    })
}

fn directories(parent: &Path, reject_flat: bool) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            children.push(entry.path());
        } else if reject_flat && kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd") {
                return Err(invalid(format!(
                    "unsupported flat-file session artifact: {}",
                    entry.path().display()
                )));
            }
        }
    }
    Ok(children)
}

fn duplicate(id: &str) -> io::Error {
    invalid(format!(
        "duplicate JSONL session id {id:?} appears in multiple project directories"
    ))
}

pub(crate) fn future_version(version: u64, path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "session format v{version} requires a newer reader (raw log: {})",
            path.display()
        ),
    )
}

pub(crate) fn same_path(actual: &Path, expected: &Path) -> io::Result<bool> {
    if actual == expected {
        return Ok(true);
    }
    match expected.canonicalize() {
        Ok(expected) => Ok(actual.canonicalize()? == expected),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn check_path(
    root: &Path,
    source: &Generation,
    header: &Value,
    expected_id: Option<&str>,
) -> io::Result<()> {
    if expected_id.is_some_and(|id| header["id"] != id)
        || !same_path(
            source.path.parent().expect("session directory"),
            artifact_path(root, header, source.encoding)?
                .parent()
                .expect("session directory"),
        )?
    {
        return Err(invalid(format!(
            "session id or workspace does not match the stored header (raw log: {})",
            source.path.display()
        )));
    }
    Ok(())
}

pub(crate) fn read_header(file: &File, encoding: Encoding) -> io::Result<Option<Value>> {
    let mut input = BufReader::new(file);
    let line = match encoding {
        Encoding::Jsonl => {
            let mut line = Vec::new();
            input.read_until(b'\n', &mut line)?;
            line.ends_with(b"\n").then_some(line)
        }
        Encoding::Zstandard => frames::read_header_frame(input)?,
    };
    Ok(line.and_then(|line| serde_json::from_slice(&line).ok()))
}

fn snapshot(
    root: &Path,
    source: &Generation,
    expected_id: Option<&str>,
) -> io::Result<Option<SessionSnapshot>> {
    source.require_regular()?;
    let file = match File::open(&source.path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let header = match read_header(&file, source.encoding) {
        Ok(Some(header)) => header,
        Ok(None) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "corrupt Zstandard session header (raw log: {}): {error}",
                    source.path.display()
                ),
            ));
        }
        Err(error) => return Err(error),
    };
    if header.get("sandboxMode").is_some() || header.get("approvalPolicy").is_some() {
        return Err(invalid(
            "session header uses retired policy baseline fields",
        ));
    }
    let Some(version) = number(&header, "version").filter(|_| header["type"] == "session") else {
        return Ok(None);
    };
    if source.version != version {
        return Err(invalid(format!(
            "session generation filename identifies v{}, but its header identifies v{version}",
            source.version
        )));
    }
    if version > VERSION {
        return Err(future_version(version, &source.path));
    }
    let Ok(mut header) = migration::current_header(header, version) else {
        return Ok(None);
    };
    check_path(root, source, &header, expected_id)?;
    header
        .as_object_mut()
        .expect("validated header")
        .remove("type");
    let (revision, size_bytes) = physical_revision(&file)?;
    Ok(Some(SessionSnapshot {
        header,
        revision,
        artifact: Some(SessionArtifact {
            format_status: if version == VERSION {
                "current"
            } else {
                "migration-required"
            },
            size_bytes,
            path: source.path.clone(),
        }),
    }))
}

pub(crate) fn physical_revision(file: &File) -> io::Result<(String, u64)> {
    let handle = file.as_raw_handle();
    let mut identity = BY_HANDLE_FILE_INFORMATION::default();
    let mut times = FILE_BASIC_INFO::default();
    // SAFETY: the file keeps the handle open and both output buffers match their information class.
    unsafe {
        if GetFileInformationByHandle(handle, &mut identity) == 0
            || GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut times).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    let device = identity.dwVolumeSerialNumber;
    let inode = (u64::from(identity.nFileIndexHigh) << 32) | u64::from(identity.nFileIndexLow);
    let size = (u64::from(identity.nFileSizeHigh) << 32) | u64::from(identity.nFileSizeLow);
    let from_epoch = |ticks| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
    let mtime = from_epoch(times.LastWriteTime);
    let ctime = from_epoch(times.ChangeTime);
    Ok((format!("{device}:{inode}:{size}:{mtime}:{ctime}"), size))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    #[ignore = "diagnostic timed against a populated catalog fixture"]
    fn measure_catalog_phases() -> io::Result<()> {
        let Some(root) = std::env::var_os("DSHR_CATALOG_PROFILE_ROOT") else {
            return Ok(());
        };
        let root = absolute(root)?;
        let mut rows = Vec::new();
        for trial in 0..23 {
            let start = Instant::now();
            let catalog = Catalog::read(&root)?;
            let enumeration = start.elapsed().as_secs_f64() * 1000.0;
            let start = Instant::now();
            let list = list_snapshots(&root, &catalog)?;
            let headers = start.elapsed().as_secs_f64() * 1000.0;
            assert!(!list.is_empty(), "the fixture must have durable sessions");
            if trial >= 2 {
                rows.push(json!({"sessions": list.len(), "enumerationMs": enumeration, "headersMs": headers}));
            }
        }
        println!("CATALOG_PHASES {}", json!(rows));
        Ok(())
    }
}
