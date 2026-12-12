use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use dshr_plugin_host::{DesktopRemote, profile::ProfilePlan};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

#[cfg(test)]
#[tokio::test]
#[ignore = "uses the locked Desktop profile and plugin manager"]
async fn installed_profile_inventory_without_host() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let registrations = dshr_plugin_host::DesktopRegistrations::open(
        dshr_agent_core::plugin_runtime(),
        &crate::compatibility_host::desktop_installation()?,
        root.path(),
    )
    .await?;
    let profile = root.path().join("official-desktop/profiles/desktop");
    let inventory = registrations.inventory().await?;
    assert!(!profile.join("package.json").exists());
    let report: Value = serde_json::from_str(include_str!(
        "../../../docs/progress/evidence/m1.1/windows-desktop-effective-plugins.json"
    ))?;
    let expected = &report["pluginGraph"];
    let plugins = inventory["plugins"].as_array().unwrap();
    assert_eq!(
        plugins.len() + 3,
        expected["host"].as_array().unwrap().len()
    );
    for row in expected["host"].as_array().unwrap() {
        let name = row["moduleName"].as_str().unwrap();
        if matches!(
            name,
            "cordis:include"
                | "@deepseek-ai/dsh-client-ui-directory-picker-native"
                | "@deepseek-ai/dsh-host-directory-picker-native"
        ) {
            assert!(!plugins.iter().any(|p| p["moduleName"] == name));
            continue;
        }
        let matches: Vec<_> = plugins
            .iter()
            .filter(|p| p["moduleName"] == name && p["patchId"] == row["patchId"])
            .collect();
        assert_eq!(matches.len(), 1, "{name}");
        let actual = matches[0];
        assert_eq!(actual["readOnlyReason"], row["readOnlyReason"], "{name}");
        // The Core profile always composes with telemetry disabled.
        assert_eq!(
            actual["enabled"],
            row["enabled"] == true && row["patchId"] != "session-telemetry-otel",
            "{name}"
        );
        assert!(actual["fiberPhase"].is_null());
    }
    let bundles = inventory["bundles"].as_array().unwrap();
    assert_eq!(bundles.len(), expected["bundles"].as_array().unwrap().len());
    for row in expected["bundles"].as_array().unwrap() {
        let actual = bundles.iter().find(|b| b["name"] == row["name"]).unwrap();
        for key in [
            "version",
            "official",
            "availability",
            "optional",
            "enabled",
            "listedByDefault",
        ] {
            assert_eq!(actual[key], row[key], "{} {key}", row["name"]);
        }
        assert_eq!(actual["installTarget"]["version"], row["installTarget"]);
        assert_eq!(actual["error"]["code"], row["error"]);
        let entries: Vec<_> = actual["rows"].as_array().unwrap().iter().map(|r| json!({
            "rowId":r["rowId"], "moduleName":r["moduleName"], "inProfile":r.get("entryId").is_some()
        })).collect();
        assert_eq!(row["rows"], json!(entries));
    }
    let patch = profile.join("cordis.patch.yml");
    let exe = crate::compatibility_host::desktop_installation()?;
    let load = || dshr_agent_core::DesktopProfileSnapshot::load(root.path(), &exe);
    let initial = load().await?;
    let target = "include:command-feedback";
    let enabled = |snapshot: &dshr_agent_core::DesktopProfileSnapshot| {
        snapshot.inventory()["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entryId"] == target)
            .unwrap()["enabled"]
            == true
    };
    assert!(enabled(&initial));
    for id in ["include:plugin-manager", "include:missing"] {
        assert!(initial.set_enabled(id, false).await.is_err());
    }
    assert_eq!(
        initial.set_enabled(target, true).await?["value"]["changed"],
        false
    );
    assert!(!patch.exists());
    let result = initial.set_enabled(target, false).await?;
    assert_eq!(result["value"]["application"], "restart-required");
    assert_eq!(result["value"]["changed"], true);
    assert!(initial.set_enabled(target, true).await.is_err());
    let disabled = load().await?;
    assert!(!enabled(&disabled));
    assert_eq!(
        disabled.set_enabled(target, true).await?["value"]["changed"],
        true
    );
    assert!(enabled(&load().await?));
    assert_eq!(fs::read_to_string(&patch)?.trim(), "[]");
    let external = "# preserve this\n- id: command-feedback\n  config: {}\n";
    fs::write(&patch, external)?;
    assert!(disabled.set_enabled(target, false).await.is_err());
    assert_eq!(fs::read_to_string(&patch)?, external);
    load().await?.set_enabled(target, false).await?;
    let saved = fs::read_to_string(&patch)?;
    assert!(saved.contains("# preserve this") && saved.contains("config: {}"));
    assert!(!enabled(&load().await?));
    fs::write(&patch, "- id: tool-goal\n  disabled: !!js 1 === 1\n")?;
    assert!(registrations.inventory().await.is_err());
    fs::write(&patch, "- id: plugin-manager\n  disabled: true\n")?;
    assert!(registrations.inventory().await.is_err());
    Ok(())
}

#[derive(Default, Clone)]
pub(super) struct Services(Arc<tokio::sync::OnceCell<Arc<Lease>>>);

pub(super) struct Lease {
    pub(super) remote: DesktopRemote,
    home: PathBuf,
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
                    home: home.to_owned(),
                    writes: Default::default(),
                }))
            })
            .await
            .cloned()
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
        dshr_agent_core::configure_desktop_plugin(&self.home, &self.remote, id, name, changes).await
    }
}
