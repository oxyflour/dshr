use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use dshr_plugin_host::{
    DesktopRemote,
    profile::{ProfilePlan, parse_yaml_document},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

#[derive(Default, Clone)]
pub(super) struct Services(Arc<tokio::sync::OnceCell<Arc<Lease>>>);

pub(super) struct Lease {
    pub(super) remote: DesktopRemote,
    patch: PathBuf,
    writes: tokio::sync::Mutex<()>,
}

fn extensions(home: &Path) -> io::Result<Vec<Value>> {
    let plan = ProfilePlan::desktop_builtins(&home.join("official-desktop"), Vec::new())?;
    let mut grants = Vec::new();
    for entry in plan.entries {
        if entry["disabled"] == true {
            continue;
        }
        let Some(name) = entry["name"]
            .as_str()
            .filter(|name| name.starts_with("file:"))
        else {
            continue;
        };
        let url = Url::parse(name).map_err(io::Error::other)?;
        if url.host().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let path = url
            .to_file_path()
            .map_err(|_| io::ErrorKind::InvalidInput)?
            .canonicalize()?;
        if !path.starts_with(home.canonicalize()?) || !path.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let digest = format!("{:x}", Sha256::digest(fs::read(path)?));
        grants.push(json!({"name":name,"id":entry["id"],"digest":digest}));
    }
    Ok(grants)
}

impl Services {
    pub(super) fn unopened(&self) -> bool {
        self.0.get().is_none()
    }

    pub(super) async fn acquire(&self, home: &Path) -> io::Result<Arc<Lease>> {
        self.0
            .get_or_try_init(|| async {
                let executable = crate::compatibility_host::desktop_installation()?;
                let remote = DesktopRemote::open(
                    dshr_agent_core::plugin_runtime(),
                    &executable,
                    home,
                    &["dynamicCordisRunner"],
                    extensions(home)?,
                )
                .await?;
                Ok(Arc::new(Lease {
                    remote,
                    patch: home.join("official-desktop/profiles/desktop/cordis.patch.yml"),
                    writes: Default::default(),
                }))
            })
            .await
            .cloned()
    }
}

fn source(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

impl Lease {
    pub(super) async fn configure(
        &self,
        id: &'static str,
        name: &'static str,
        changes: Value,
    ) -> io::Result<Value> {
        let _guard = self.writes.lock().await;
        let path = &self.patch;
        let original = source(path)?;
        let mut result = self
            .remote
            .prepare_config(id, name, &original, &changes)
            .await?;
        if result["ok"] != true || changes == json!({}) {
            return Ok(result);
        }
        let patch = result
            .as_object_mut()
            .and_then(|row| row.remove("patch"))
            .ok_or(io::ErrorKind::InvalidData)?;
        let patch = patch.as_str().ok_or(io::ErrorKind::InvalidData)?;
        // The JS schema can propose formatting, never additional mutations.
        let mut expected = if original.trim().is_empty() {
            json!([])
        } else {
            parse_yaml_document(path, &original)?
        };
        let rows = expected.as_array_mut().ok_or(io::ErrorKind::InvalidData)?;
        let index = rows
            .iter()
            .rposition(|row| {
                row["id"] == id && row.get("insert").is_none() && row.get("config").is_some()
            })
            .unwrap_or_else(|| {
                rows.push(json!({"id":id,"name":name,"config":{}}));
                rows.len() - 1
            });
        let config = rows[index]["config"]
            .as_object_mut()
            .ok_or(io::ErrorKind::InvalidData)?;
        config.extend(
            changes
                .as_object()
                .ok_or(io::ErrorKind::InvalidData)?
                .clone(),
        );
        if parse_yaml_document(path, patch)? != expected {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(patch.as_bytes())?;
        temp.as_file().sync_all()?;
        if source(path)? != original {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        temp.persist(path).map_err(|error| error.error)?;
        Ok(result)
    }
}
