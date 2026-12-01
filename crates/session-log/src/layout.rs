use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{Encoding, invalid, validate_header};

pub(crate) const JSONL_NAME: &str = "session.v4.jsonl";
pub(crate) const ZSTANDARD_NAME: &str = "session.v4.jsonl.zstd";

/// Locate a v4 artifact from its physical header using the released DSH layout.
pub fn artifact_path(root: &Path, header: &Value, encoding: Encoding) -> io::Result<PathBuf> {
    validate_header(header)?;
    let id = header["id"].as_str().expect("validated session id");
    let id = id_segment(id)?;
    let project = match header.get("cwd") {
        None => "_no-cwd".to_owned(),
        Some(cwd) => {
            let cwd = cwd.as_str().filter(|cwd| Path::new(cwd).is_absolute());
            project_key(cwd.ok_or_else(|| invalid("session cwd must be an absolute path"))?)
        }
    };
    let filename = match encoding {
        Encoding::Jsonl => JSONL_NAME,
        Encoding::Zstandard => ZSTANDARD_NAME,
    };
    Ok(root.join(project).join(id).join(filename))
}

pub(crate) fn id_segment(id: &str) -> io::Result<String> {
    Ok(match id {
        "" => return Err(invalid("session id is empty")),
        "." => "~002E".to_owned(),
        ".." => "~002E~002E".to_owned(),
        id => {
            let mut segment = String::new();
            for unit in id.encode_utf16() {
                push_unit(&mut segment, unit);
            }
            segment
        }
    })
}

#[cfg(windows)]
pub(crate) fn check_identity(stored: &Value, expected: &Value) -> io::Result<()> {
    if stored["id"] != expected["id"] || stored["cwd"] != expected["cwd"] {
        return Err(invalid(
            "session id or workspace does not match the stored header",
        ));
    }
    Ok(())
}

fn project_key(cwd: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for unit in cwd.encode_utf16() {
        if matches!(unit, 0x2f | 0x5c | 0x3a) {
            if !separator {
                slug.push('-');
            }
            separator = true;
        } else {
            push_unit(&mut slug, unit);
            separator = false;
        }
    }
    let slug = slug.trim_start_matches('-');
    let slug = if slug.is_empty() { "root" } else { slug };
    format!("--{}--", &slug[..slug.len().min(251)])
}

fn push_unit(out: &mut String, unit: u16) {
    if let Ok(ascii) = u8::try_from(unit)
        && (ascii.is_ascii_alphanumeric() || matches!(ascii, b'.' | b'_' | b'-'))
    {
        out.push(char::from(ascii));
    } else {
        write!(out, "~{unit:04X}").expect("string formatting cannot fail");
    }
}
