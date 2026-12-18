//! Versioned changes to the desktop profile. Only Core can publish the
//! reviewed document. Plugin execution receives no destination to commit to.
use crate::win_file::relative::Parent;
use dshr_plugin_host::{DesktopRegistrations, DesktopRemote, profile::parse_yaml_document};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const DIR: &str = "official-desktop/profiles/desktop";
const PATCH: &str = "cordis.patch.yml";

mod packages;
mod services;
mod settings;
pub(crate) use services::DesktopRegistry;
pub use services::{DesktopLease, DesktopServices};
pub use settings::{AccountRequest, DesktopAccount, DesktopSettings, ModelSettings, SettingsEdit};

#[derive(Clone, PartialEq)]
struct Inputs {
    home: PathBuf,
    patch: Option<String>,
    manifest: Option<String>,
    root: Option<String>,
    overlay: Option<String>,
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Inputs {
    fn capture(home: &Path) -> io::Result<Self> {
        let dir = home.join(DIR);
        Ok(Self {
            home: home.to_owned(),
            manifest: read(&dir.join("package.json"))?,
            root: read(&dir.join("cordis.yml"))?,
            overlay: read(&home.join("official-desktop").join(PATCH))?,
            patch: read(&dir.join(PATCH))?,
        })
    }

    fn check(&self) -> io::Result<()> {
        if *self != Self::capture(&self.home)? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }

    fn publish(&self, patch: &str) -> io::Result<()> {
        self.publish_file(PATCH, patch, self.patch.is_some())
    }

    fn publish_file(&self, name: &str, contents: &str, replace: bool) -> io::Result<()> {
        let root = self.home.canonicalize()?;
        let parent = Parent::open(&root, Path::new(DIR), true)?;
        let _writer = parent.lease()?;
        let mut stage = parent.stage()?;
        stage.file.write_all(contents.as_bytes())?;
        stage.file.sync_all()?;
        self.check()?;
        stage.publish(OsStr::new(name), replace)
    }
}

/// Observe each distinct profile once, even while a malformed document
/// prevents a fresh inventory. Observation never grants write authority.
pub struct DesktopProfileWatch(Inputs);

impl DesktopProfileWatch {
    pub fn capture(home: &Path) -> io::Result<Self> {
        Inputs::capture(home).map(Self)
    }

    pub fn poll_change(&mut self) -> io::Result<bool> {
        let next = Inputs::capture(&self.0.home)?;
        if self.0 == next {
            return Ok(false);
        }
        self.0 = next;
        Ok(true)
    }
}

pub struct DesktopProfileSnapshot {
    inputs: Inputs,
    registrations: DesktopRegistrations,
    inventory: Value,
}

impl DesktopProfileSnapshot {
    pub async fn load(home: &Path, executable: &Path) -> io::Result<Self> {
        let inputs = Inputs::capture(home)?;
        let registrations =
            DesktopRegistrations::open(crate::plugin_runtime(), executable, home).await?;
        let inventory = registrations.inventory().await?;
        inputs.check()?;
        Ok(Self {
            inputs,
            registrations,
            inventory,
        })
    }

    pub fn watch(&self) -> DesktopProfileWatch {
        DesktopProfileWatch(self.inputs.clone())
    }

    pub fn inventory(&self) -> &Value {
        &self.inventory
    }

    async fn package_query(
        &self,
        query: impl Future<Output = io::Result<Value>>,
    ) -> io::Result<Value> {
        self.inputs.check()?;
        let answer = query.await?;
        self.inputs.check()?;
        Ok(answer)
    }

    pub async fn registries(&self) -> io::Result<Value> {
        self.package_query(self.registrations.registries()).await
    }

    pub async fn inspect_package(&self, spec: &str, registry: Option<&str>) -> io::Result<Value> {
        self.inspect_with_cancel(spec, registry, std::future::pending())
            .await
    }

    async fn inspect_with_cancel(
        &self,
        spec: &str,
        registry: Option<&str>,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Value> {
        if spec.len() > 8192 || spec.contains('\0') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some(registry) = registry {
            let url = reqwest::Url::parse(registry).map_err(|_| io::ErrorKind::InvalidInput)?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        self.package_query(self.registrations.inspect_package(spec, registry, cancel))
            .await
    }

    pub async fn package_versions(&self, name: &str) -> io::Result<Value> {
        if !self.inventory["bundles"]
            .as_array()
            .is_some_and(|rows| rows.iter().filter(|row| row["name"] == name).count() == 1)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.package_query(self.registrations.package_versions(name))
            .await
    }

    pub async fn bundle_detail(
        &self,
        name: &str,
        language: &str,
        image: Option<&str>,
    ) -> io::Result<Value> {
        self.inputs.check()?;
        let listed = self.inventory["bundles"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["name"] == name && row["availability"] == "installation")
        });
        if !listed
            || language.is_empty()
            || language.len() > 32
            || !language
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || image.is_some_and(|path| {
                path.len() > 1024
                    || path.contains([':', '\\', '?', '#', '%'])
                    || path.split('/').any(|part| matches!(part, "" | ".."))
            })
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let result = self
            .registrations
            .bundle_detail(name, language, image)
            .await?;
        self.inputs.check()?;
        Ok(result)
    }

    pub async fn set_bundle_enabled(&self, name: &str, enabled: bool) -> io::Result<Value> {
        self.inputs.check()?;
        if self.inventory["bundles"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["name"] == name && row["availability"] == "profile")
        }) {
            return self.select_package(name, enabled).await;
        }
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let rows = self.inventory["bundles"].as_array().ok_or_else(denied)?;
        let mut matching = rows.iter().filter(|row| row["name"] == name);
        let row = matching.next().ok_or_else(denied)?;
        if matching.next().is_some()
            || row.get("readOnlyReason").is_some()
            || row["availability"] != "installation"
            || row["optional"] != true
        {
            return Err(denied());
        }
        let mut proposal = self.registrations.prepare_bundle(name, enabled).await?;
        self.inputs.check()?;
        let result = proposal["result"].take();
        if result["ok"] != true || result["value"]["application"] == "failed" {
            return Ok(result);
        }
        let value = &result["value"];
        let mut selection = self.inventory["selection"]
            .as_array()
            .ok_or_else(denied)?
            .clone();
        let previous = selection.iter().any(|item| item == name);
        if value["target"] != name
            || value["enabled"] != enabled
            || value["application"] != "restart-required"
            || value["changed"] != (previous != enabled)
        {
            return Err(denied());
        }
        if previous == enabled {
            return Ok(result);
        }
        if enabled {
            selection.push(json!(name));
        } else {
            selection.retain(|item| item != name);
        }
        if proposal["selection"] != Value::Array(selection) {
            return Err(denied());
        }
        // Never accept a manifest generated by a plugin. Preserve the user's
        // dependencies and all fields outside the selected bundle list.
        let mut manifest: Value = match &self.inputs.manifest {
            Some(text) => serde_json::from_str(text)?,
            None => json!({"name":"dsh-profile-desktop","private":true,"dependencies":{},
                "dsh":{"profile":{"bundles":self.inventory["selection"]}}}),
        };
        let target = manifest
            .pointer_mut("/dsh/profile/bundles")
            .ok_or_else(denied)?;
        if *target != self.inventory["selection"] {
            return Err(denied());
        }
        *target = proposal["selection"].take();
        let text = serde_json::to_string_pretty(&manifest)? + "\n";
        self.inputs
            .publish_file("package.json", &text, self.inputs.manifest.is_some())?;
        Ok(result)
    }

    pub async fn set_enabled(&self, entry_id: &str, enabled: bool) -> io::Result<Value> {
        self.inputs.check()?;
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let mut rows = self.inventory["plugins"]
            .as_array()
            .ok_or_else(denied)?
            .iter()
            .filter(|row| row["entryId"] == entry_id);
        let row = rows.next().ok_or_else(denied)?;
        if rows.next().is_some() || row.get("readOnlyReason").is_some() {
            return Err(denied());
        }
        let id = row["patchId"].as_str().ok_or_else(denied)?;
        let name = row["moduleName"].as_str().ok_or_else(denied)?;
        let source = self.inputs.patch.as_deref().unwrap_or("");
        let mut proposal = self
            .registrations
            .prepare_activation(entry_id, name, enabled, source)
            .await?;
        let result = proposal["result"].take();
        self.inputs.check()?;
        if result["ok"] != true || result["value"]["application"] == "failed" {
            return Ok(result);
        }
        let value = &result["value"];
        if value["target"] != entry_id
            || value["enabled"] != enabled
            || value["application"] != "restart-required"
            || !value["changed"].is_boolean()
        {
            return Err(denied());
        }
        if value["changed"] == true {
            let patch = proposal["patch"].as_str().ok_or_else(denied)?;
            validate_activation(
                &self.inputs.home.join(DIR).join(PATCH),
                source,
                patch,
                id,
                name,
                enabled,
            )?;
            self.inputs.publish(patch)?;
        } else if row["enabled"] != enabled {
            return Err(denied());
        }
        Ok(result)
    }
}

// The pinned manager may edit a matching rule, append a minimal override,
// or remove a redundant override when the bundle already supplies the value.
fn validate_activation(
    path: &Path,
    source: &str,
    patch: &str,
    id: &str,
    name: &str,
    enabled: bool,
) -> io::Result<()> {
    let mut expected = parse_yaml_document(
        path,
        if source.trim().is_empty() {
            "[]"
        } else {
            source
        },
    )?;
    let candidate = parse_yaml_document(path, patch)?;
    let rows = expected.as_array_mut().ok_or(io::ErrorKind::InvalidData)?;
    let index = rows.iter().rposition(|row| {
        row["id"] == id
            && row.get("insert").is_none()
            && (row.get("name").is_none() || row["name"] == name)
    });
    if let Some(index) = index {
        if candidate
            .as_array()
            .is_some_and(|next| next.len() + 1 == rows.len())
            && rows[index]
                .as_object()
                .is_some_and(|row| row.keys().all(|k| matches!(k.as_str(), "id" | "disabled")))
        {
            rows.remove(index);
        } else {
            rows[index]["disabled"] = json!(!enabled);
        }
    } else {
        rows.push(json!({"id":id,"disabled":!enabled}));
    }
    if expected != candidate {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

async fn configure_desktop_plugin(
    home: &Path,
    remote: &DesktopRemote,
    id: &'static str,
    name: &'static str,
    changes: Value,
) -> io::Result<Value> {
    let inputs = Inputs::capture(home)?;
    let original = inputs.patch.as_deref().unwrap_or("");
    let result = remote.prepare_config(id, name, original, &changes).await?;
    publish_settings(&inputs, id, name, &changes, &[], result)
}

fn publish_settings(
    inputs: &Inputs,
    id: &str,
    name: &str,
    changes: &Value,
    unset: &[String],
    mut result: Value,
) -> io::Result<Value> {
    inputs.check()?;
    let path = &inputs.home.join(DIR).join(PATCH);
    let original = inputs.patch.as_deref().unwrap_or("");
    if result["ok"] != true || (changes == &json!({}) && unset.is_empty()) {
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
        parse_yaml_document(path, original)?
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
    for key in unset {
        config.remove(key);
    }
    config.extend(
        changes
            .as_object()
            .ok_or(io::ErrorKind::InvalidData)?
            .clone(),
    );
    if parse_yaml_document(path, patch)? != expected {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    inputs.publish(patch)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_may_not_change_config_or_another_registration() {
        let check = |before, after| {
            validate_activation(
                Path::new(PATCH),
                before,
                after,
                "demo",
                "demo-package",
                false,
            )
        };
        let source = "- id: demo\n  config: { value: 1 }\n";
        assert!(check(source, "[]").is_err());
        assert!(
            check(
                source,
                "- id: demo\n  disabled: true\n  config: { value: 2 }\n"
            )
            .is_err()
        );
        assert!(
            check(
                "",
                "- id: demo\n  disabled: true\n- id: other\n  disabled: true\n"
            )
            .is_err()
        );
        assert!(check("", "- id: demo\n  disabled: false\n").is_err());
        assert!(
            check(
                source,
                "- id: demo\n  config: { value: 1 }\n  disabled: true\n"
            )
            .is_ok()
        );
    }
}
