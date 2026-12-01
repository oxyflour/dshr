use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf, absolute};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::generation::Generation;
use crate::layout::check_identity;
use crate::query::{read_header, same_path};
use crate::resume;
use crate::windows_publish::publish_file;
use crate::{
    Encoding, SessionLog, SessionWriteLease, Tail, VERSION, artifact_path, invalid, number,
};

use super::{
    ChildCatalogEvidence, decode_legacy, migrate_source, through_v3, unsupported, v1,
    validate_header,
};

/// Publish a V4 generation beside a complete V0 artifact in a DSH storage root.
pub fn upgrade_v0(source: &Path) -> io::Result<(PathBuf, SessionLog)> {
    upgrade(source, 0)
}

/// Publish a V4 generation beside a complete V1 artifact in a DSH storage root.
pub fn upgrade_v1(source: &Path) -> io::Result<(PathBuf, SessionLog)> {
    upgrade(source, 1)
}

/// Publish a V4 generation beside a complete V2 artifact in a DSH storage root.
pub fn upgrade_v2(source: &Path) -> io::Result<(PathBuf, SessionLog)> {
    upgrade(source, 2)
}

/// Publish a V4 generation beside a complete V3 artifact in a DSH storage root.
pub fn upgrade_v3(source: &Path) -> io::Result<(PathBuf, SessionLog)> {
    upgrade(source, 3)
}

fn upgrade(source: &Path, source_version: u64) -> io::Result<(PathBuf, SessionLog)> {
    let source = absolute(source)?;
    let filename = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let (_, encoding) = Generation::filename(filename)
        .filter(|(version, _)| *version == source_version)
        .ok_or_else(|| {
            let stem = if source_version == 0 {
                "session".to_owned()
            } else {
                format!("session.v{source_version}")
            };
            invalid(format!("expected {stem}.jsonl or {stem}.jsonl.zstd"))
        })?;
    let directory = source.parent().expect("absolute artifact directory");
    let root = source
        .ancestors()
        .nth(3)
        .ok_or_else(|| invalid("missing DSH storage root"))?;
    let _parent_lease = SessionWriteLease::acquire(directory)?;
    let selected = Generation::latest(directory, None)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no session artifact"))?;
    if selected.version != source_version || selected.encoding != encoding {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a competing session generation exists",
        ));
    }
    let (destination, _, log) = prepare(root, &selected, None, TailPolicy::Strict)?.publish()?;
    Ok((destination, log))
}

pub(crate) struct PreparedMigration<'a> {
    root: &'a Path,
    source: &'a Generation,
    destination: PathBuf,
    log: SessionLog,
    source_bytes: Vec<u8>,
    children: Vec<Child>,
    child_hashes: Vec<[u8; 32]>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum TailPolicy {
    Strict,
    PhysicalRecovery,
}

pub(crate) fn prepare<'a>(
    root: &'a Path,
    source: &'a Generation,
    expected: Option<&Value>,
    tail_policy: TailPolicy,
) -> io::Result<PreparedMigration<'a>> {
    let encoding = source.encoding;
    let bytes = read_source(&source.path)?;
    let log = decode_source(&bytes, source, tail_policy)?;
    if let Some(expected) = expected {
        check_identity(log.header(), expected)?;
    }
    let directory = source.path.parent().expect("absolute artifact directory");
    let destination = current_path(root, log.header(), encoding)?;
    if !same_path(destination.parent().expect("session directory"), directory)? {
        return Err(invalid(
            "legacy artifact path does not match its session id and workspace",
        ));
    }
    let id = log.header()["id"].as_str().expect("validated id");
    let children = find_children(root, id, encoding)?;
    let mut facts = Vec::with_capacity(children.len());
    let mut hashes = Vec::with_capacity(children.len());
    let mut seen = HashSet::new();
    for child in &children {
        let child_id = child.header["id"].as_str().expect("validated child id");
        let directory = child
            .source
            .path
            .parent()
            .expect("child artifact directory");
        if child_id == id
            || !seen.insert(child_id)
            || !same_path(
                current_path(root, &child.header, encoding)?
                    .parent()
                    .expect("child session directory"),
                directory,
            )?
        {
            return Err(invalid("ambiguous direct child identity or path"));
        }
        let (evidence, digest) = child.evidence(tail_policy)?;
        facts.push(evidence);
        hashes.push(digest);
    }
    let log = migrate_source(through_v3(log)?, &facts)?;
    Ok(PreparedMigration {
        root,
        source,
        destination,
        log,
        source_bytes: bytes,
        children,
        child_hashes: hashes,
    })
}

fn decode_source(bytes: &[u8], source: &Generation, policy: TailPolicy) -> io::Result<SessionLog> {
    match (source.version, policy) {
        (VERSION, TailPolicy::Strict) => SessionLog::decode(bytes, source.encoding),
        (VERSION, TailPolicy::PhysicalRecovery) => Ok(resume::scan(bytes, source.encoding)?.log),
        (0..VERSION, TailPolicy::Strict) => decode_legacy(bytes, source.encoding, source.version),
        (0..VERSION, TailPolicy::PhysicalRecovery) => {
            let plain = resume::legacy_prefix(bytes, source.encoding)?;
            decode_legacy(&plain, Encoding::Jsonl, source.version)
        }
        (version, _) => Err(unsupported(format!(
            "unsupported source generation {version}"
        ))),
    }
}

impl PreparedMigration<'_> {
    pub(crate) fn header(&self) -> &Value {
        self.log.header()
    }

    pub(crate) fn restore(self) -> io::Result<SessionLog> {
        self.check_sources()?;
        Ok(self.log)
    }

    pub(crate) fn publish(self) -> io::Result<(PathBuf, File, SessionLog)> {
        let mut encoded = Vec::new();
        self.log.write(&mut encoded, self.source.encoding)?;
        self.check_sources()?;
        let directory = self
            .destination
            .parent()
            .expect("absolute artifact directory");
        let file = publish_file(&self.destination, directory, &encoded)?;
        Ok((self.destination, file, self.log))
    }

    fn check_sources(&self) -> io::Result<()> {
        let id = self.log.header()["id"].as_str().expect("validated id");
        let directory = self
            .source
            .path
            .parent()
            .expect("absolute artifact directory");
        if Generation::latest(directory, None)?.as_ref() != Some(self.source)
            || read_source(&self.source.path)? != self.source_bytes
            || find_children(self.root, id, self.source.encoding)? != self.children
        {
            return Err(source_changed());
        }
        for (child, digest) in self.children.iter().zip(&self.child_hashes) {
            if hash(&read_source(&child.source.path)?) != *digest {
                return Err(source_changed());
            }
        }
        Ok(())
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn read_source(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path).map_err(map_changed)
}

fn source_changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "migration sources changed during preparation",
    )
}

fn current_path(root: &Path, header: &Value, encoding: Encoding) -> io::Result<PathBuf> {
    let mut current = header.clone();
    current["version"] = json!(VERSION);
    artifact_path(root, &current, encoding)
}

#[derive(PartialEq)]
struct Child {
    source: Generation,
    header: Value,
    legacy_cut: Option<u64>,
}

impl Child {
    fn evidence(&self, tail_policy: TailPolicy) -> io::Result<(ChildCatalogEvidence, [u8; 32])> {
        let bytes = read_source(&self.source.path)?;
        let log = decode_source(&bytes, &self.source, tail_policy)?;
        if log.header() != &self.header
            || (tail_policy == TailPolicy::Strict && log.tail() != Tail::Complete)
        {
            return Err(invalid(format!(
                "direct child {:?} has an incomplete or changed source",
                self.header["id"]
            )));
        }
        for event in log.events() {
            super::validate_envelope(event)?;
        }
        let log = through_v3(log)?;
        Ok((ChildCatalogEvidence::from_log(&log)?, hash(&bytes)))
    }
}

fn find_children(root: &Path, parent: &str, encoding: Encoding) -> io::Result<Vec<Child>> {
    let mut children = Vec::new();
    for project in fs::read_dir(root).map_err(map_changed)? {
        let project = project?;
        if !project.file_type()?.is_dir() {
            continue;
        }
        for directory in fs::read_dir(project.path()).map_err(map_changed)? {
            let directory = directory?;
            if !directory.file_type()?.is_dir() {
                continue;
            }
            let Some(source) = Generation::latest(&directory.path(), Some(encoding))? else {
                continue;
            };
            let file = File::open(&source.path).map_err(map_changed)?;
            let header = match read_header(&file, encoding) {
                Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
                answer => answer?,
            };
            let Some(header) = header.filter(|header| number(header, "createdAt").is_some()) else {
                continue;
            };
            if header["parentSession"] == parent && header["origin"] == "subagent" {
                let version = source.version;
                let (header, legacy_cut) = if version <= 1 {
                    let (header, cut) = v1::normalize_header(header, version)?;
                    (header, Some(cut))
                } else {
                    validate_header(&header, version)?;
                    (header, None)
                };
                children.push(Child {
                    source,
                    header,
                    legacy_cut,
                });
            }
        }
    }
    children.sort_by(|left, right| left.source.path.cmp(&right.source.path));
    Ok(children)
}

fn map_changed(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        source_changed()
    } else {
        error
    }
}
