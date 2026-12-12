//! Settings are a projection of the selected release's Config declarations.
//! A schema grant neither mounts its plugin nor grants RPC access to it.
use super::{DesktopRegistrations, Inputs, publish_settings};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

mod account;
pub use account::{AccountRequest, DesktopAccount};
mod models;
pub use models::ModelSettings;

const INVENTORY: &str = "@deepseek-ai/dsh-host-plugin-inventory";
const CONTRIBUTIONS: &[(&str, &str)] = &[
    ("plugin-inventory", INVENTORY),
    ("ui-settings-models", models::CLIENT),
    ("ui-settings-account", account::CLIENT),
    (
        "ui-settings-plugins",
        "@deepseek-ai/dsh-client-ui-settings-plugins",
    ),
    (
        "ui-settings-plugin-inventory",
        "@deepseek-ai/dsh-client-ui-settings-plugin-inventory",
    ),
    (
        "ui-settings-session-log",
        "@deepseek-ai/dsh-client-ui-settings-session-log",
    ),
];

const SCHEMAS: &[(&str, &str)] = &[
    (
        "agent-default-model",
        "@deepseek-ai/dsh-agent-default-model",
    ),
    ("agent-loop", "@deepseek-ai/dsh-agent-loop"),
    (
        "agent-preset-registry",
        "@deepseek-ai/dsh-agent-preset-registry",
    ),
    ("locale", "@deepseek-ai/dsh-client-locale"),
    (
        "product-analytics",
        "@deepseek-ai/dsh-client-product-analytics",
    ),
    ("ui-chat", "@deepseek-ai/dsh-client-ui-chat"),
    ("ui-conversation", "@deepseek-ai/dsh-client-ui-conversation"),
    ("ui-settings", "@deepseek-ai/dsh-client-ui-settings"),
    (
        "ui-settings-account",
        "@deepseek-ai/dsh-client-ui-settings-account",
    ),
    (
        "ui-settings-general",
        "@deepseek-ai/dsh-client-ui-settings-general",
    ),
    ("ui-theme", "@deepseek-ai/dsh-client-ui-theme"),
    (
        "llm-deepseek-account",
        "@deepseek-ai/dsh-llm-deepseek-account",
    ),
    ("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key"),
    ("llm-pi-ai", "@deepseek-ai/dsh-llm-pi-ai"),
    ("mcp-manager", "@deepseek-ai/dsh-mcp-manager"),
    ("permission", "@deepseek-ai/dsh-permission-presets"),
    (
        "session-log-deepseek",
        "@deepseek-ai/dsh-session-log-deepseek",
    ),
    ("subagent", "@deepseek-ai/dsh-subagent"),
    ("web", "@deepseek-ai/dsh-web"),
    ("web-deepseek-api", "@deepseek-ai/dsh-web-deepseek-api"),
    (
        "web-search-deepseek",
        "@deepseek-ai/dsh-web-search-deepseek",
    ),
];

// Each built-in configuration card can reach only its own selected namespaces.
type Grant = (&'static str, &'static str);
const CARDS: &[(Grant, &[Grant])] = &[
    (
        ("ui-settings-agent-loop", "@deepseek-ai/dsh-client-ui-settings-agent-loop"),
        &[("agent-loop", "@deepseek-ai/dsh-agent-loop")],
    ),
    (
        ("ui-settings-shell", "@deepseek-ai/dsh-client-ui-settings-shell"),
        &[
            ("bash-sandbox", "@deepseek-ai/dsh-bash-sandbox"),
            ("pwsh-sandbox", "@deepseek-ai/dsh-pwsh-sandbox"),
        ],
    ),
];

impl super::DesktopProfileSnapshot {
    pub async fn cards(&self) -> io::Result<DesktopSettings> {
        self.inputs.check()?;
        let clients: Vec<_> = CARDS.iter().map(|&(client, _)| client).collect();
        let enabled = self.registrations.enabled(&clients).await?;
        let grants: Vec<_> = CARDS.iter()
            .filter(|((_, name), _)| enabled.contains(name))
            .flat_map(|(_, rows)| rows.iter().copied())
            .collect();
        let namespaces = DesktopSettings::describe(&self.inputs, &self.registrations, &grants).await?;
        Ok(DesktopSettings {
            inputs: self.inputs.clone(),
            registrations: self.registrations.clone(),
            grants,
            namespaces,
            enabled,
            account: Default::default(),
        })
    }

    pub async fn edit_card(
        &mut self,
        cards: &mut DesktopSettings,
        ns: &str,
        revision: u64,
        ops: Vec<SettingsEdit>,
    ) -> io::Result<Value> {
        if cards.inputs != self.inputs || !CARDS.iter().any(|((_, name), rows)| {
            cards.enabled.contains(name) && rows.iter().any(|(id, _)| *id == ns)
        }) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let result = cards.mutate(ns, revision, ops).await?;
        if result["ok"] == true {
            self.inputs.patch.clone_from(&cards.inputs.patch);
        }
        Ok(result)
    }
}

pub struct DesktopSettings {
    account: tokio::sync::OnceCell<std::sync::Arc<DesktopAccount>>,
    grants: Vec<Grant>,
    inputs: Inputs,
    registrations: DesktopRegistrations,
    namespaces: Vec<Value>,
    enabled: Vec<&'static str>,
}

impl DesktopSettings {
    pub async fn load(home: &Path, executable: &Path) -> io::Result<Self> {
        let inputs = Inputs::capture(home)?;
        let registrations =
            DesktopRegistrations::open(crate::plugin_runtime(), executable, home).await?;
        let enabled = registrations.enabled(CONTRIBUTIONS).await?;
        let namespaces = Self::describe(&inputs, &registrations, SCHEMAS).await?;
        Ok(Self {
            inputs,
            registrations,
            grants: SCHEMAS.to_vec(),
            namespaces,
            enabled,
            account: Default::default(),
        })
    }

    async fn describe(
        inputs: &Inputs,
        registrations: &DesktopRegistrations,
        grants: &[(&'static str, &'static str)],
    ) -> io::Result<Vec<Value>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut namespaces: Vec<Value> =
            serde_json::from_value(registrations.settings(grants, None).await?)?;
        inputs.check()?;
        let revision = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut seen = std::collections::BTreeSet::new();
        for section in &mut namespaces {
            let ns = section["ns"].as_str().ok_or(io::ErrorKind::InvalidData)?;
            if !grants.iter().any(|(id, _)| *id == ns)
                || !seen.insert(ns.to_owned())
                || !section["schema"].is_object()
                || !section["value"].is_object()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            section["revision"] = json!(revision);
        }
        Ok(namespaces)
    }

    pub fn enabled(&self) -> &[&'static str] {
        &self.enabled
    }

    pub async fn plugin_inventory(&self) -> io::Result<Value> {
        self.inputs.check()?;
        if !self.enabled.contains(&INVENTORY)
            || !self
                .enabled
                .contains(&"@deepseek-ai/dsh-client-ui-settings-plugin-inventory")
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let inventory = self.registrations.plugin_inventory().await?;
        self.inputs.check()?;
        Ok(inventory)
    }

    pub fn namespaces(&self) -> &[Value] {
        &self.namespaces
    }

    pub async fn set(&self, ns: &str, revision: u64, changes: Value) -> io::Result<Value> {
        let ops = changes
            .as_object()
            .ok_or(io::ErrorKind::InvalidInput)?
            .iter()
            .map(|(key, value)| SettingsEdit::Set {
                path: vec![key.clone()],
                value: value.clone(),
            })
            .collect();
        self.apply(ns, revision, ops)
            .await
            .map(|(result, _)| result)
    }

    /// Reload only from the committed document. Unrelated form revisions survive
    /// our own commit, never an unseen concurrent change (including a secret).
    pub async fn mutate(
        &mut self,
        ns: &str,
        revision: u64,
        ops: Vec<SettingsEdit>,
    ) -> io::Result<Value> {
        let (result, patch) = self.apply(ns, revision, ops).await?;
        if result["ok"] != true {
            return Ok(result);
        }
        self.inputs.patch = patch;
        // Never admit another write against stale values if the refresh fails.
        let mut previous = std::mem::take(&mut self.namespaces);
        // The patch verifier admits exactly one namespace. Rebuilding every
        // form would also allocate fresh schema ids for untouched sections.
        let grant = self.grants
            .iter()
            .find(|(id, _)| *id == ns)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let mut rows = Self::describe(
            &self.inputs,
            &self.registrations,
            std::slice::from_ref(grant),
        )
        .await?;
        let section = rows.pop().ok_or(io::ErrorKind::InvalidData)?;
        let target = previous
            .iter_mut()
            .find(|row| row["ns"] == ns)
            .ok_or(io::ErrorKind::InvalidData)?;
        *target = section.clone();
        self.namespaces = previous;
        Ok(json!({"ok":true,"value":section}))
    }

    pub fn current(&self) -> bool {
        !self.namespaces.is_empty() && self.inputs.check().is_ok()
    }

    fn section(&self, ns: &str) -> io::Result<&Value> {
        self.namespaces
            .iter()
            .find(|row| row["ns"] == ns)
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }

    async fn apply(
        &self,
        ns: &str,
        revision: u64,
        ops: Vec<SettingsEdit>,
    ) -> io::Result<(Value, Option<String>)> {
        let section = self.section(ns)?;
        if section["revision"].as_u64() != Some(revision) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let (_, name) = self.grants
            .iter()
            .find(|(id, _)| *id == ns)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        self.inputs.check()?;
        let source = self.inputs.patch.as_deref().unwrap_or("");
        let path = self.inputs.home.join(super::DIR).join(super::PATCH);
        let doc = if source.trim().is_empty() {
            json!([])
        } else {
            super::parse_yaml_document(&path, source)?
        };
        let mut configs = doc
            .as_array()
            .ok_or(io::ErrorKind::InvalidData)?
            .iter()
            .filter(|row| {
                row["id"] == ns && row.get("insert").is_none() && row.get("config").is_some()
            });
        let raw = configs.next().map(|row| &row["config"]);
        if configs.next().is_some() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let (changes, unset) = plan(section, raw, ops)?;
        let result = self
            .registrations
            .settings(&self.grants, Some((ns, source, &changes, &unset)))
            .await?;
        let patch = result["patch"].as_str().map(str::to_owned);
        let result = publish_settings(&self.inputs, ns, name, &changes, &unset, result)?;
        Ok((result, patch))
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum SettingsEdit {
    Set { path: Vec<String>, value: Value },
    Unset { path: Vec<String> },
}

// Work on the original override, never a redacted form returned by the UI.
// Only touched top-level fields may change in the serializer's proposal.
fn plan(
    section: &Value,
    raw: Option<&Value>,
    ops: Vec<SettingsEdit>,
) -> io::Result<(Value, Vec<String>)> {
    let mut fields = std::collections::BTreeMap::new();
    let invalid = io::ErrorKind::InvalidInput;
    if ops.is_empty() {
        return Err(invalid.into());
    }
    for op in ops {
        let (path, value) = match op {
            SettingsEdit::Set { path, value } => (path, Some(value)),
            SettingsEdit::Unset { path } => (path, None),
        };
        let (key, rest) = path.split_first().ok_or(invalid)?;
        if path.len() > 64
            || path
                .iter()
                .any(|s| matches!(s.as_str(), "" | "__proto__" | "prototype" | "constructor"))
        {
            return Err(invalid.into());
        }
        let item = fields
            .entry(key.clone())
            .or_insert_with(|| raw.and_then(|row| row.get(key)).cloned());
        if rest.is_empty() {
            *item = value;
            continue;
        }
        let inherited = section["base"].get(key);
        let current = item.get_or_insert_with(|| inherited.cloned().unwrap_or_else(|| json!({})));
        edit(current, rest, value, inherited)?;
    }
    let mut changes = serde_json::Map::new();
    let mut unset = Vec::new();
    for (name, value) in fields {
        match value {
            Some(value) => {
                changes.insert(name, value);
            }
            None => unset.push(name),
        }
    }
    Ok((Value::Object(changes), unset))
}

fn edit(
    node: &mut Value,
    path: &[String],
    value: Option<Value>,
    base: Option<&Value>,
) -> io::Result<()> {
    let invalid = io::ErrorKind::InvalidInput;
    let (key, rest) = path.split_first().ok_or(invalid)?;
    match node {
        Value::Array(items) => {
            let index = key.parse::<usize>().map_err(|_| invalid)?;
            if index.to_string() != *key || index > items.len() {
                return Err(invalid.into());
            }
            if !rest.is_empty() {
                return edit(
                    items.get_mut(index).ok_or(invalid)?,
                    rest,
                    value,
                    base.and_then(|b| b.get(index)),
                );
            }
            match value {
                Some(v) if index == items.len() => items.push(v),
                Some(v) => items[index] = v,
                None if index < items.len() => {
                    items.remove(index);
                }
                None => return Err(invalid.into()),
            }
        }
        Value::Object(map) => {
            let inherited = base.and_then(|b| b.get(key));
            if !rest.is_empty() {
                let child = map
                    .entry(key.clone())
                    .or_insert_with(|| inherited.cloned().unwrap_or_else(|| json!({})));
                return edit(child, rest, value, inherited);
            }
            if let Some(v) = value.or_else(|| inherited.cloned()) {
                map.insert(key.clone(), v);
            } else {
                map.remove(key);
            }
        }
        _ => return Err(invalid.into()),
    }
    Ok(())
}

#[test]
fn edit_paths_preserve_unreported_fields_and_reject_ambiguous_indices() -> io::Result<()> {
    let section = json!({"base":{"config":{"visible":1}}});
    let raw = json!({"config":{"secret":"kept","visible":2},"untouched":true});
    let ops = serde_json::from_value(json!([{"op":"unset","path":["config","visible"]}]))?;
    let (changed, removed) = plan(&section, Some(&raw), ops)?;
    assert_eq!(changed, json!({"config":{"secret":"kept","visible":1}}));
    assert!(removed.is_empty());
    for path in [
        json!([]),
        json!(["__proto__"]),
        json!(["a", "01"]),
        json!(["a", "3"]),
    ] {
        let ops = serde_json::from_value(json!([{"op":"set","path":path,"value":3}]))?;
        assert!(plan(&section, Some(&json!({"a":[1]})), ops).is_err());
    }
    Ok(())
}
