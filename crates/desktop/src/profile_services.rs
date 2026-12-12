use std::{
    io,
    path::Path,
    sync::Arc,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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

// A panel admits writes against its own last successful description only.
// No paths, package names or caller-selected RPC endpoints cross from React.
#[derive(Clone, Default)]
pub(super) struct Settings(Arc<tokio::sync::Mutex<Option<dshr_agent_core::DesktopSettings>>>);

#[derive(serde::Deserialize)]
#[serde(tag = "method", content = "input", rename_all = "camelCase", deny_unknown_fields)]
enum SettingsCommand {
    Describe {},
    Mutate {
        ns: String,
        ops: Vec<SettingsEdit>,
        #[serde(rename = "expectedRevision")]
        revision: u64,
    },
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum SettingsEdit {
    Set { path: [String; 1], value: Value },
}

impl Settings {
    pub(super) async fn request(&self, home: &Path, method: String, input: Value) -> io::Result<Value> {
        let command: SettingsCommand = serde_json::from_value(json!({"method":method,"input":input}))?;
        let mut slot = self.0.lock().await;
        let exe = crate::compatibility_host::desktop_installation()?;
        let changed = match command {
            SettingsCommand::Describe {} => None,
            SettingsCommand::Mutate { ns, ops, revision } => {
                let current = slot.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
                let mut changes = serde_json::Map::new();
                for SettingsEdit::Set { path: [field], value } in ops {
                    if changes.insert(field, value).is_some() {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                }
                let result = current.set(&ns, revision, Value::Object(changes)).await?;
                if result["ok"] != true {
                    return Ok(result);
                }
                Some(ns)
            }
        };
        let next = dshr_agent_core::DesktopSettings::load(home, &exe).await?;
        let value = if let Some(ns) = changed {
            next.namespaces().iter().find(|entry| entry["ns"] == ns)
                .ok_or(io::ErrorKind::InvalidData)?.clone()
        } else {
            json!({"writable":true, "namespaces":next.namespaces()})
        };
        *slot = Some(next);
        Ok(json!({"ok":true,"value":value}))
    }
}

pub(super) use dshr_agent_core::{DesktopLease as Lease, DesktopServices as Services};

#[cfg(test)]
include!("profile_services_tests.rs");
