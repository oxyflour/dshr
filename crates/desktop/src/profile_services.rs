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
    for bundle in [
        "@deepseek-ai/dsh-base",
        "@deepseek-ai/dsh-web-app",
        "file:unknown",
    ] {
        assert!(initial.set_bundle_enabled(bundle, false).await.is_err());
    }
    assert!(!profile.join("package.json").exists());
    let bundle = "@deepseek-ai/dsh-experimental-auto-review";
    assert!(
        initial
            .bundle_detail("file:unknown", "zh", None)
            .await
            .is_err()
    );
    for illegal in [
        "../package.json",
        "C:/other",
        "https://example.org/pic.svg",
        "%2e%2e/image",
    ] {
        assert!(
            initial
                .bundle_detail(bundle, "zh", Some(illegal))
                .await
                .is_err()
        );
    }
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
    let manifest = profile.join("package.json");
    let mut document = json!({"name":"local", "private":true, "dependencies":{}, "custom":{"key":1},
        "dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]}}});
    fs::write(&manifest, serde_json::to_vec(&document)?)?;
    let bundle = "@deepseek-ai/dsh-experimental-auto-review";
    let snapshot = load().await?;
    assert_eq!(
        snapshot.set_bundle_enabled(bundle, true).await?["value"]["changed"],
        true
    );
    assert!(snapshot.set_bundle_enabled(bundle, false).await.is_err());
    document["dsh"]["profile"]["bundles"]
        .as_array_mut()
        .unwrap()
        .push(json!(bundle));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&manifest)?)?,
        document
    );
    assert_eq!(fs::read_to_string(&patch)?, saved);
    fs::write(&patch, "- id: tool-goal\n  disabled: !!js 1 === 1\n")?;
    assert!(registrations.inventory().await.is_err());
    fs::write(&patch, "- id: plugin-manager\n  disabled: true\n")?;
    assert!(registrations.inventory().await.is_err());
    Ok(())
}

// One snapshot per mounted panel. Keep the execution lease across refreshes,
// and never reconstruct a write grant from a Client-provided package name.
#[derive(Clone, Default)]
pub(super) struct Manager {
    install: Arc<std::sync::Mutex<Option<Install>>>,
    snapshot: Arc<tokio::sync::Mutex<Option<dshr_agent_core::DesktopProfileSnapshot>>>,
    images: Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<gpui::RenderImage>>>>,
}

#[derive(serde::Deserialize)]
#[serde(
    tag = "method",
    content = "input",
    rename_all = "camelCase",
    deny_unknown_fields
)]
enum Command {
    Inventory {},
    Registries {},
    Inspect { spec: String, registry: Option<String> },
    ListVersions { name: String },
    InstallBundle { spec: String, options: InstallOptions },
    UpdateBundle { name: String, version: String, options: UpdateOptions },
    RemoveBundle { name: String },
    WaitForInstall { id: String },
    CancelInstall { id: String },
    ReadBundleDetail { name: String, language: String },
    SetPluginEnabled { id: String, enabled: bool },
    SetBundleEnabled { name: String, enabled: bool },
}

struct Install {
    id: String,
    cancel: dshr_agent_core::Cancellation,
    completion: tokio::sync::watch::Receiver<Option<Value>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InstallOptions {
    request_id: String,
    registry: Option<String>,
    enabled: bool,
    #[serde(default)]
    save_exact: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateOptions {
    request_id: String,
    registry: Option<String>,
}

impl Manager {
    async fn observe_install(&self, id: &str, stop: bool) -> io::Result<Value> {
        // The original request holds the snapshot lock. Control messages must
        // reach its cancellation token without trying to take that lock.
        let mut result = {
            let slot = self.install.lock().unwrap();
            let Some(job) = slot.as_ref().filter(|job| job.id == id) else {
                return Ok(if stop {
                    json!({"ok":true,"value":{"status":"not-running"}})
                } else {
                    json!({"ok":true,"value":null})
                });
            };
            if stop {
                job.cancel.cancel();
            }
            job.completion.clone()
        };
        let answer = result.wait_for(Option::is_some).await
            .map_err(|_| io::ErrorKind::BrokenPipe)?.clone().unwrap();
        if !stop {
            return Ok(answer);
        }
        let status = if answer["value"]["application"] == "cancelled" { "cancelled" } else { "too-late" };
        Ok(json!({"ok":true,"value":{"status":status}}))
    }

    async fn install(
        &self,
        snapshot: &dshr_agent_core::DesktopProfileSnapshot,
        spec: &str,
        options: InstallOptions,
    ) -> io::Result<Value> {
        if options.enabled || options.request_id.is_empty() || options.request_id.len() > 128 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let cancel = dshr_agent_core::Cancellation::default();
        let (finish, completion) = tokio::sync::watch::channel(None);
        *self.install.lock().unwrap() = Some(Install {
            id: options.request_id.clone(), cancel: cancel.clone(), completion,
        });
        let outcome = snapshot.install_package(spec, options.registry.as_deref(), options.save_exact,
            &options.request_id, &cancel).await;
        let answer = match outcome {
            Ok(answer) => answer,
            Err(err) if err.kind() == io::ErrorKind::Interrupted =>
                json!({"ok":true,"value":{"application":"cancelled","stage":"install","changed":false,"target":spec}}),
            Err(err) => json!({"ok":true,"value":{"application":"failed","stage":"install","changed":false,"target":spec,
                "error":{"code":"operation-error","diagnostic":err.to_string()}}}),
        };
        finish.send_replace(Some(answer.clone()));
        self.install.lock().unwrap().take();
        Ok(answer)
    }

    async fn detail(
        &self,
        snapshot: &dshr_agent_core::DesktopProfileSnapshot,
        name: &str,
        language: &str,
    ) -> io::Result<Value> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use pulldown_cmark::{Event, Parser, Tag};
        let mut response = snapshot.bundle_detail(name, language, None).await?;
        if response["ok"] != true || response["value"]["status"] != "found" {
            return Ok(response);
        }
        let mut source = response["value"]["markdown"]
            .as_str()
            .ok_or(io::ErrorKind::InvalidData)?
            .to_owned();
        // Never pass a workspace or a network resolver to package Markdown.
        // Only links parsed as document images can request package bytes.
        let images: Vec<_> = Parser::new(&source)
            .into_offset_iter()
            .filter_map(|(event, range)| {
                let Event::Start(Tag::Image { dest_url, .. }) = event else {
                    return None;
                };
                if dest_url.is_empty() {
                    return None;
                }
                let start = range.start + source[range].rfind(dest_url.as_ref())?;
                Some((start..start + dest_url.len(), dest_url.into_string()))
            })
            .collect();
        for (range, path) in images.into_iter().rev() {
            let Ok(data) = snapshot.bundle_detail(name, language, Some(&path)).await else {
                continue;
            };
            let Some(encoded) = data.as_str() else {
                continue;
            };
            let Ok(bytes) = STANDARD.decode(encoded) else {
                continue;
            };
            let key = format!("dshr-detail:{:x}", Sha256::digest(&bytes));
            if !self.images.lock().unwrap().contains_key(&key) {
                let Ok(image) = super::markdown_images::decode_image(&bytes) else {
                    continue;
                };
                self.images
                    .lock()
                    .unwrap()
                    .insert(key.clone(), Arc::new(image));
            }
            source.replace_range(range, &key);
        }
        response["value"]["markdown"] = Value::String(source);
        Ok(response)
    }

    pub(super) fn renderer(&self) -> super::markdown_view::Markdown {
        super::markdown_view::Markdown::with_images(self.images.lock().unwrap().clone())
    }

    pub(super) async fn request(
        &self,
        home: &Path,
        method: String,
        input: Value,
    ) -> io::Result<Value> {
        let command: Command = serde_json::from_value(json!({"method": method, "input": input}))?;
        match &command {
            Command::CancelInstall { id } => return self.observe_install(id, true).await,
            Command::WaitForInstall { id } => return self.observe_install(id, false).await,
            _ => {}
        }
        let mut current = self.snapshot.lock().await;
        if matches!(command, Command::Inventory {}) {
            let executable = crate::compatibility_host::desktop_installation()?;
            let loaded = dshr_agent_core::DesktopProfileSnapshot::load(home, &executable).await?;
            let mut inventory = loaded.inventory().clone();
            inventory["capabilities"] = json!({"managementAvailable":true});
            *current = Some(loaded);
            return Ok(json!({"ok":true,"value":inventory}));
        }
        let snapshot = current.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
        match command {
            Command::Registries {} => snapshot.registries().await,
            Command::Inspect { spec, registry } => {
                snapshot.inspect_package(&spec, registry.as_deref()).await
            }
            Command::ListVersions { name } => snapshot.package_versions(&name).await,
            Command::ReadBundleDetail { name, language } => {
                self.detail(snapshot, &name, &language).await
            }
            Command::SetPluginEnabled { id, enabled } => snapshot.set_enabled(&id, enabled).await,
            Command::SetBundleEnabled { name, enabled } => {
                snapshot.set_bundle_enabled(&name, enabled).await
            }
            Command::InstallBundle { spec, options } => self.install(snapshot, &spec, options).await,
            Command::UpdateBundle { name, version, options } => {
                snapshot.update_package(&name, &version, options.registry.as_deref(), &options.request_id).await
            }
            Command::RemoveBundle { name } => snapshot.remove_package(&name).await,
            Command::Inventory {} | Command::CancelInstall { .. } | Command::WaitForInstall { .. } => unreachable!(),
        }
    }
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

#[cfg(test)]
#[tokio::test]
#[ignore = "requires the locked Windows Desktop install and loopback access"]
async fn installed_manager_cancels_only_the_requested_install() -> io::Result<()> {
    use std::time::Duration;
    let root = tempfile::tempdir()?;
    let home = root.path();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let manager = Manager::default();
    let call = |method: &str, input| manager.request(home, method.to_owned(), input);
    call("inventory", json!({})).await?;
    let install = call("installBundle", json!({"spec":"dshr-held-install@1.0.0",
        "options":{"enabled":false,"registry":url,"requestId":"active"}}));
    let control = async {
        let (_socket, _) = listener.accept().await?;
        let wrong = call("cancelInstall", json!({"id":"other"})).await?;
        assert_eq!(wrong["value"]["status"], "not-running");
        let (wait, stop) = tokio::join!(
            call("waitForInstall", json!({"id":"active"})),
            call("cancelInstall", json!({"id":"active"})),
        );
        assert_eq!(stop?["value"]["status"], "cancelled");
        wait
    };
    let (installed, waited) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(install, control)
    }).await.expect("manager control waited for the snapshot lock");
    let answer = installed?;
    assert_eq!(answer["value"]["application"], "cancelled");
    assert_eq!(answer, waited?);
    assert_eq!(call("waitForInstall", json!({"id":"active"})).await?["value"], Value::Null);
    assert!(!home.join("official-desktop/profiles/desktop/package.json").exists());
    Ok(())
}
