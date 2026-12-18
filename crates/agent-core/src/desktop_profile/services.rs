//! Core owns the live desktop extension set. Views keep revocable handles,
//! never a package list, an executor, or the right to mount arbitrary URLs.
use super::configure_desktop_plugin;
use dshr_plugin_host::{DesktopRemote, profile::ProfilePlan};
use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, RwLock};

type Slot = Mutex<Option<Arc<DesktopLease>>>;

// The application root coordinates all views but never keeps an idle
// executor alive after the final view and outstanding calls are gone.
#[derive(Default)]
pub(crate) struct DesktopRegistry(std::sync::Mutex<std::sync::Weak<Slot>>);

impl cordis_core::Service for DesktopRegistry {
    const NAME: &'static str = "desktopRegistry";
}

#[derive(Clone)]
pub struct DesktopServices(Arc<Slot>);

impl Default for DesktopServices {
    fn default() -> Self {
        let registry = crate::runtime::root()
            .try_service::<DesktopRegistry>()
            .expect("Core root owns the desktop registry");
        let mut current = registry.0.lock().expect("desktop registry lock");
        let slot = current.upgrade().unwrap_or_else(|| {
            let slot = Arc::new(Mutex::new(None));
            *current = Arc::downgrade(&slot);
            slot
        });
        Self(slot)
    }
}

pub struct DesktopLease {
    home: PathBuf,
    entries: Vec<Value>,
    grants: Vec<Value>,
    remote: RwLock<Option<DesktopRemote>>,
    writes: Mutex<()>,
}

fn entries(home: &Path) -> io::Result<Vec<Value>> {
    let plan = ProfilePlan::desktop_builtins(&home.join("official-desktop"), Vec::new())?;
    Ok(plan
        .entries
        .into_iter()
        .filter(|entry| {
            entry["disabled"] != true
                && entry["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("file:"))
        })
        .collect())
}

fn grants(home: &Path, entries: &[Value]) -> io::Result<Vec<Value>> {
    let mut grants = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for entry in entries {
        let name = entry["name"].as_str().ok_or(io::ErrorKind::InvalidData)?;
        let id = entry["id"].as_str().ok_or(io::ErrorKind::InvalidData)?;
        let url = Url::parse(name).map_err(io::Error::other)?;
        if id.is_empty()
            || !ids.insert(id)
            || url.scheme() != "file"
            || url.host().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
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
        grants.push(json!({"name":name,"id":id,"digest":digest}));
    }
    Ok(grants)
}

impl DesktopServices {
    pub fn empty(&self, home: &Path) -> bool {
        self.0.try_lock().is_ok_and(|slot| slot.is_none())
            && entries(home).is_ok_and(|rows| rows.is_empty())
    }

    pub async fn acquire(&self, home: &Path, executable: &Path) -> io::Result<Arc<DesktopLease>> {
        let mut slot = self.0.lock().await;
        let selected = entries(home);
        let mut pinned = Vec::new();
        if let Some(old) = slot.as_ref() {
            if old.home != home {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            // Never refresh a digest merely because the file changed. The
            // executor checks the pinned bytes on every call. A changed
            // registration requires a new profile selection.
            if selected.as_ref().is_ok_and(|rows| rows == &old.entries)
                && old
                    .remote
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(DesktopRemote::is_alive)
            {
                return Ok(old.clone());
            }
            // Drain outstanding calls before unregistering. A stale view
            // cannot send its next call to the replacement instance.
            if let Some(remote) = old.remote.write().await.take()
                && remote.is_alive()
            {
                remote.close().await?;
            }
            pinned.clone_from(&old.grants);
        }
        let entries = selected?;
        let grants = grants(home, &entries)?;
        for grant in &grants {
            if pinned
                .iter()
                .any(|prior| prior["name"] == grant["name"] && prior["digest"] != grant["digest"])
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let remote = DesktopRemote::open(
            crate::plugin_runtime(),
            executable,
            home,
            &["dynamicCordisRunner"],
            grants.clone(),
        )
        .await?;
        let lease = Arc::new(DesktopLease {
            home: home.to_owned(),
            entries,
            grants,
            remote: RwLock::new(Some(remote)),
            writes: Mutex::new(()),
        });
        *slot = Some(lease.clone());
        Ok(lease)
    }
}

impl DesktopLease {
    pub async fn call(&self, action: &'static str, params: Vec<Value>) -> io::Result<Value> {
        let guard = self.remote.read().await;
        let remote = guard.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        remote.call("dynamicCordisRunner", action, params).await
    }

    pub async fn configure(
        &self,
        id: &'static str,
        name: &'static str,
        changes: Value,
    ) -> io::Result<Value> {
        let _writer = self.writes.lock().await;
        let guard = self.remote.read().await;
        let remote = guard.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        configure_desktop_plugin(&self.home, remote, id, name, changes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_views_share_the_root_slot_without_starting_js() {
        let one = DesktopServices::default();
        let two = DesktopServices::default();
        assert!(Arc::ptr_eq(&one.0, &two.0));
        assert!(one.0.try_lock().unwrap().is_none());
        let slot = Arc::downgrade(&one.0);
        drop((one, two));
        assert!(slot.upgrade().is_none());
    }

    #[test]
    fn grants_reject_external_files_aliases_and_duplicate_ids() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        fs::create_dir(&home)?;
        let local = home.join("local.mjs");
        let other = root.path().join("outside.mjs");
        fs::write(&local, "")?;
        fs::write(&other, "")?;
        let file = |path: &Path| Url::from_file_path(path).unwrap().to_string();
        let row = |name: &str| json!({"id":"extension", "name":name});
        let name = file(&local);
        let valid = row(&name);
        assert_eq!(grants(&home, std::slice::from_ref(&valid))?.len(), 1);
        assert!(grants(&home, &[valid.clone(), valid]).is_err());
        for denied in [
            file(&other),
            format!("{name}?version=1"),
            format!("{name}#x"),
        ] {
            assert!(grants(&home, &[row(&denied)]).is_err());
        }
        Ok(())
    }
}
