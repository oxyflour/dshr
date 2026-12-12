use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::OnceLock,
};

use ring::digest::{SHA256, digest};
use serde::Deserialize;

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, bytes).as_ref() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

#[derive(Deserialize)]
struct Index {
    size: u64,
    files: HashMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    offset: u64,
    size: usize,
    sha256: String,
}

// Generated from the locked release. No JS-supplied filesystem paths or
// offsets are used, and even lazily imported code must match the pinned hash.
pub(super) struct Archive<'a> {
    file: File,
    index: &'a Index,
}

impl Archive<'static> {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        static INDEX: OnceLock<Index> = OnceLock::new();
        let index = INDEX.get_or_init(|| {
            serde_json::from_str(include_str!("../compat/react-embedded-index.json"))
                .expect("generated embedded Client index")
        });
        let file = File::open(path)?;
        if file.metadata()?.len() != index.size {
            return Err(io::Error::other("Desktop 与锁定版本不一致"));
        }
        let mut archive = Self { file, index };
        for path in [
            "package.json",
            "dsh/desktop-runtime.json",
            "dsh/node_modules/@deepseek-ai/dsh/package.json",
        ] {
            archive.read(path, "")?;
        }
        Ok(archive)
    }
}

impl Archive<'_> {
    pub(super) fn read(&mut self, path: &str, digest: &str) -> io::Result<Vec<u8>> {
        let entry = self
            .index
            .files
            .get(path)
            .ok_or_else(|| io::Error::other("未声明的 Desktop 资源"))?;
        self.file.seek(SeekFrom::Start(entry.offset))?;
        let mut bytes = vec![0; entry.size];
        self.file.read_exact(&mut bytes)?;
        if (!digest.is_empty() && digest != entry.sha256) || sha256(&bytes) != entry.sha256 {
            return Err(io::Error::other(format!("Desktop 资源校验失败 {path}")));
        }
        Ok(bytes)
    }

    pub(super) fn verified(&mut self, path: &str, digest: &str) -> io::Result<String> {
        String::from_utf8(self.read(path, digest)?).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ui_denies_unknown_and_modified_assets() {
        let file = tempfile::tempfile().unwrap();
        let index = Index {
            size: 1,
            files: HashMap::from([(
                "client".into(),
                Entry {
                    offset: 0,
                    size: 1,
                    sha256: sha256(b"x"),
                },
            )]),
        };
        file.set_len(1).unwrap();
        let mut archive = Archive {
            file,
            index: &index,
        };
        assert!(archive.verified("../client", "").is_err());
        assert!(archive.verified("client", "").is_err());
    }
}
