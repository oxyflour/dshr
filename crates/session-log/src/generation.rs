use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{Encoding, MAX_SAFE_INTEGER, invalid};

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Generation {
    pub path: PathBuf,
    pub version: u64,
    pub encoding: Encoding,
    regular: bool,
}

impl Generation {
    pub(crate) fn filename(name: &str) -> Option<(u64, Encoding)> {
        let (stem, encoding) = if let Some(stem) = name.strip_suffix(".jsonl.zstd") {
            (stem, Encoding::Zstandard)
        } else {
            (name.strip_suffix(".jsonl")?, Encoding::Jsonl)
        };
        let version = if stem == "session" {
            0
        } else {
            let digits = stem.strip_prefix("session.v")?;
            if digits.starts_with('0') || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            digits
                .parse::<u64>()
                .ok()
                .filter(|version| *version <= MAX_SAFE_INTEGER)?
        };
        Some((version, encoding))
    }

    pub(crate) fn latest(directory: &Path, mode: Option<Encoding>) -> io::Result<Option<Self>> {
        let mut selected = Self::entries(directory)?;
        selected.retain(|entry| entry.regular && mode.is_none_or(|mode| mode == entry.encoding));
        Self::select(selected)
    }

    pub(crate) fn entries(directory: &Path) -> io::Result<Vec<Self>> {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut generations = Vec::new();
        for entry in entries {
            let entry = entry?;
            let Some((version, encoding)) = Self::filename(&entry.file_name().to_string_lossy())
            else {
                continue;
            };
            generations.push(Self {
                path: entry.path(),
                version,
                encoding,
                regular: entry.file_type()?.is_file(),
            });
        }
        Ok(generations)
    }

    pub(crate) fn select(mut entries: Vec<Self>) -> io::Result<Option<Self>> {
        entries.sort_unstable_by_key(|entry| entry.version);
        let latest = entries.pop();
        if let (Some(latest), Some(previous)) = (&latest, entries.last())
            && latest.version == previous.version
        {
            return Err(invalid("multiple files for the highest session generation"));
        }
        Ok(latest)
    }

    pub(crate) fn require_regular(&self) -> io::Result<()> {
        if !self.regular {
            return Err(invalid(format!(
                "session artifact is not a regular file: {}",
                self.path.display()
            )));
        }
        Ok(())
    }
}
