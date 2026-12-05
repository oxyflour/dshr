use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub(crate) fn home(config: &Value) -> Option<PathBuf> {
    let expand = |value: &str| {
        if value == "~" {
            std::env::home_dir()
        } else if let Some(relative) = value
            .strip_prefix("~/")
            .or_else(|| value.strip_prefix("~\\"))
        {
            Some(std::env::home_dir()?.join(relative.trim_start_matches(['/', '\\'])))
        } else {
            Some(PathBuf::from(value))
        }
    };
    let home = match config.get("dshHome") {
        Some(value) => expand(value.as_str()?)?,
        None => match std::env::var("DSH_HOME") {
            Ok(value) if !value.trim().is_empty() => expand(&value)?,
            _ => std::env::home_dir()?.join(".dsh"),
        },
    };
    std::path::absolute(home).ok()
}

pub(crate) const FILES_DIRECTORY: &str = "attachments\\v1\\files";

pub(crate) struct Reference<'a> {
    pub(crate) digest: &'a str,
    pub(crate) bytes: u64,
    name: &'a str,
}

impl<'a> Reference<'a> {
    pub(crate) fn from_wire(attachment: &'a Value) -> Option<Self> {
        let digest = attachment["attachmentId"]
            .as_str()?
            .strip_prefix("sha256:")?;
        let name = attachment["name"].as_str()?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || name.is_empty()
            || name.len() > 255
            || name.ends_with(['.', ' '])
            || name
                .chars()
                .any(|c| c <= '\u{1f}' || c == '\u{7f}' || "/\\<>:\"|?*".contains(c))
        {
            return None;
        }
        let stem = name
            .split('.')
            .next()?
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|digit| {
                matches!(
                    digit,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        {
            return None;
        }
        Some(Self {
            digest,
            name,
            bytes: attachment["bytes"].as_u64()?,
        })
    }

    pub(crate) fn directory(&self) -> PathBuf {
        Path::new(FILES_DIRECTORY)
            .join(&self.digest[..2])
            .join(self.digest)
    }

    pub(crate) fn name(&self) -> &str {
        self.name
    }

    pub(crate) fn path(&self, home: &Path) -> PathBuf {
        home.join(self.directory()).join(self.name)
    }
}

pub(crate) fn request_text(attachment: &Value, home: Option<&Path>) -> String {
    // Locked dsh-llm projects a file reference to this handle before provider dispatch.
    let id = attachment["attachmentId"]
        .as_str()
        .and_then(|id| id.strip_prefix("sha256:"));
    let digest = id.and_then(|digest| digest.get(..8)).unwrap_or_default();
    let name = attachment["name"].as_str().unwrap_or("file");
    let bytes = attachment["bytes"].as_u64().unwrap_or_default();
    let identity = format!("File {} ({bytes} bytes, sha256:{digest})", json!(name));
    let path = home.and_then(|home| Reference::from_wire(attachment).map(|file| file.path(home)));
    let Some(path) = path.as_deref().and_then(Path::to_str) else {
        return format!(
            "[{identity} was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]"
        );
    };
    format!(
        "[{identity}: verbatim read-only copy saved at {}. Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]",
        json!(path)
    )
}
