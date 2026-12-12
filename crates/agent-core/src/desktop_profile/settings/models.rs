use super::DesktopSettings;
use crate::compat_model::DesktopCompatModels;
use dshr_plugin_host::DesktopRemote;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, path::Path};

pub(super) const CLIENT: &str = "@deepseek-ai/dsh-client-ui-settings-models";
const CONTROLLER: &str = "credentialsController";

#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub enum ModelSettings {
    ListProviders,
    ListConfigurableProviders,
    DiscoverModels { ns: String, request: Value },
    ModelCatalog,
    Describe { refs: Vec<String> },
    Set { r#ref: String, value: String },
    Unset { r#ref: String },
}

impl DesktopSettings {
    pub async fn models(&self, exe: &Path, command: ModelSettings) -> io::Result<Value> {
        self.inputs.check()?;
        if !self.enabled.contains(&CLIENT) || self.namespaces.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let home = &self.inputs.home;
        if matches!(command, ModelSettings::ModelCatalog) {
            let profile = home.join("official-desktop");
            let groups = DesktopCompatModels::load(&profile)?
                .catalog(exe, &profile)
                .await?;
            self.inputs.check()?;
            return Ok(json!({"ok":true,"value":{"groups":groups}}));
        }
        let credential = matches!(
            command,
            ModelSettings::Describe { .. }
                | ModelSettings::Set { .. }
                | ModelSettings::Unset { .. }
        );
        let services: &[&'static str] = if credential {
            &["llm", CONTROLLER]
        } else {
            &["llm"]
        };
        let remote =
            DesktopRemote::open(crate::plugin_runtime(), exe, home, services, vec![]).await?;
        let result = self.model_call(&remote, command).await;
        remote.close().await?;
        self.inputs.check()?;
        result
    }

    async fn model_call(
        &self,
        remote: &DesktopRemote,
        command: ModelSettings,
    ) -> io::Result<Value> {
        use ModelSettings::*;
        let denied = io::ErrorKind::PermissionDenied;
        self.inputs.check()?;
        match command {
            ListProviders => return remote.call("llm", "listProviders", vec![]).await,
            ListConfigurableProviders => {
                return remote
                    .call("llm", "listConfigurableProviders", vec![])
                    .await;
            }
            DiscoverModels { ns, request } => {
                if !matches!(ns.as_str(), "llm-pi-ai" | "llm-deepseek")
                    || !request.is_object()
                    || !self.namespaces.iter().any(|row| row["ns"] == ns)
                {
                    return Err(denied.into());
                }
                return remote
                    .call_with_signal("llm", "discoverModels", vec![json!(ns), request])
                    .await;
            }
            _ => {}
        }

        // Derive grants from the same current provider directory and schema paths
        // as the locked Client. Native fallback names are for status checks only.
        let directory = remote
            .call("llm", "listConfigurableProviders", vec![])
            .await?;
        let mut writable = BTreeSet::new();
        let mut fallback = BTreeSet::new();
        for row in directory["value"].as_array().ok_or(denied)? {
            let id = row["provider"].as_str().ok_or(denied)?;
            if id == "deepseek-account" {
                continue;
            }
            let Some(section) = self
                .namespaces
                .iter()
                .find(|ns| ns["ns"] == row["settingsNs"])
            else {
                continue;
            };
            let mut config = &section["value"];
            for key in row["settingsPath"].as_array().ok_or(denied)? {
                config = &config[key.as_str().ok_or(denied)?];
            }
            if let Some(key) = config["apiKeyEnv"].as_str().filter(|s| !s.is_empty()) {
                writable.insert(key.to_owned());
            } else {
                writable.insert(derived_ref(id));
                fallback.extend(
                    row["nativeAuth"]["env"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                );
            }
        }
        self.inputs.check()?;
        let result = match command {
            Describe { refs }
                if refs
                    .iter()
                    .all(|key| writable.contains(key) || fallback.contains(key.as_str())) =>
            {
                remote
                    .call(CONTROLLER, "describe", vec![json!(refs)])
                    .await?
            }
            Set { r#ref: key, value } if writable.contains(&key) => {
                remote
                    .call(CONTROLLER, "set", vec![json!(key), json!(value)])
                    .await?
            }
            Unset { r#ref: key } if writable.contains(&key) => {
                remote.call(CONTROLLER, "unset", vec![json!(key)]).await?
            }
            _ => return Err(denied.into()),
        };
        if result["ok"] != true {
            return Err(io::Error::other("credential operation rejected"));
        }
        Ok(result)
    }
}

fn derived_ref(provider: &str) -> String {
    let mut key = String::new();
    for ch in provider.to_uppercase().chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch);
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    key.push_str("_API_KEY");
    key
}
