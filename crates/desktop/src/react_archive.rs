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
    fn baseline() -> &'static Index {
        static INDEX: OnceLock<Index> = OnceLock::new();
        INDEX.get_or_init(|| {
            serde_json::from_str(include_str!("../compat/react-embedded-index.json"))
                .expect("baseline Client index")
        })
    }

    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        static CURRENT: OnceLock<Index> = OnceLock::new();
        let current = CURRENT.get_or_init(|| {
            serde_json::from_str(include_str!("../compat/desktop-index-0.3.json"))
                .expect("verified 0.3 Desktop index")
        });
        let index = if size == current.size {
            current
        } else {
            Self::baseline()
        };
        if size != index.size {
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
    pub(super) fn is_current(&self) -> bool {
        self.index.files.contains_key(
            "dsh/node_modules/@deepseek-ai/dsh-client-ui-react/lib/client.react-virtual.js",
        )
    }

    // Call sites shared with the baseline can still supply its digest. Translate
    // only an exact path + digest pair, then verify the bytes against the new pin.
    pub(super) fn client_read(&mut self, path: &str, digest: &str) -> io::Result<Vec<u8>> {
        if digest.is_empty()
            || !self.is_current()
            || self
                .index
                .files
                .get(path)
                .is_some_and(|entry| entry.sha256 == digest)
        {
            return self.read(path, digest);
        }
        self.read_shared(path, digest, Archive::baseline())
    }

    fn read_shared(&mut self, path: &str, digest: &str, pins: &Index) -> io::Result<Vec<u8>> {
        let baseline = pins.files.get(path);
        let digest = if baseline.is_some_and(|entry| entry.sha256 == digest) {
            ""
        } else {
            digest
        };
        self.read(path, digest)
    }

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
    use std::io::Write;

    #[test]
    fn current_clients_verify_selected_release_even_with_baseline_pins() {
        let old = Index {
            size: 1,
            files: HashMap::from([(
                "client".into(),
                Entry {
                    offset: 0,
                    size: 1,
                    sha256: sha256(b"a"),
                },
            )]),
        };
        let new = Index {
            size: 1,
            files: HashMap::from([(
                "client".into(),
                Entry {
                    offset: 0,
                    size: 1,
                    sha256: sha256(b"b"),
                },
            )]),
        };
        let mut selected = Archive {
            index: &new,
            file: tempfile::tempfile().unwrap(),
        };
        selected.file.write_all(b"b").unwrap();
        assert_eq!(
            selected.read_shared("client", &sha256(b"a"), &old).unwrap(),
            b"b"
        );
        assert!(selected.read_shared("client", &sha256(b"x"), &old).is_err());
        selected.file.rewind().unwrap();
        selected.file.write_all(b"a").unwrap();
        assert!(selected.read_shared("client", &sha256(b"a"), &old).is_err());
    }

    #[test]
    fn current_clients_cover_all_retained_baseline_entries() {
        let old: Index =
            serde_json::from_str(include_str!("../compat/react-embedded-index.json")).unwrap();
        let new: Index =
            serde_json::from_str(include_str!("../compat/desktop-index-0.3.json")).unwrap();
        assert_eq!(
            new.files
                .keys()
                .filter(|p| p.ends_with("/lib/client.js"))
                .count(),
            110
        );
        for path in old.files.keys().filter(|p| p.ends_with("/lib/client.js")) {
            let removed = ["settings-plugin-inventory", "settings-plugins"]
                .iter()
                .any(|name| path.ends_with(&format!("/dsh-client-ui-{name}/lib/client.js")));
            assert_eq!(new.files.contains_key(path), !removed, "{path}");
        }
    }

    #[test]
    #[ignore = "requires the staged 0.3 Windows Desktop"]
    fn installed_renderer_verifies_every_entry_from_one_archive() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/dsh-0.3.0-rc.1/resources/app.asar");
        let mut archive = Archive::open(&path).unwrap();
        assert!(archive.is_current());
        let files = &archive.index.files;
        assert_eq!(
            files
                .keys()
                .filter(|p| p.contains("/dsh-client-ui-primitives/lib/client."))
                .count(),
            60
        );
        assert!(!files.keys().any(|p| p.contains("/dsh-web-frontend/")));
        for (path, entry) in files {
            archive
                .read(path, &entry.sha256)
                .unwrap_or_else(|err| panic!("{path}: {err}"));
        }
    }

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
