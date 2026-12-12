//! Settings are a projection of the selected release's Config declarations.
//! A schema grant neither mounts its plugin nor grants RPC access to it.
use super::{DesktopRegistrations, Inputs, publish_settings};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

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

pub struct DesktopSettings {
    inputs: Inputs,
    registrations: DesktopRegistrations,
    namespaces: Vec<Value>,
    revision: u64,
}

impl DesktopSettings {
    pub async fn load(home: &Path, executable: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let inputs = Inputs::capture(home)?;
        let registrations =
            DesktopRegistrations::open(crate::plugin_runtime(), executable, home).await?;
        let mut namespaces: Vec<Value> =
            serde_json::from_value(registrations.settings(SCHEMAS, None).await?)?;
        inputs.check()?;
        let revision = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut seen = std::collections::BTreeSet::new();
        for section in &mut namespaces {
            let ns = section["ns"].as_str().ok_or(io::ErrorKind::InvalidData)?;
            if !SCHEMAS.iter().any(|(id, _)| *id == ns)
                || !seen.insert(ns.to_owned())
                || !section["schema"].is_object()
                || !section["value"].is_object()
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            section["revision"] = json!(revision);
        }
        Ok(Self {
            inputs,
            registrations,
            namespaces,
            revision,
        })
    }

    pub fn namespaces(&self) -> &[Value] {
        &self.namespaces
    }

    /// Only whole, schema-declared live fields may be set. Re-read after
    /// success. Both the requested revision and the disk inputs must match.
    pub async fn set(&self, ns: &str, revision: u64, changes: Value) -> io::Result<Value> {
        if revision != self.revision {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if !self.namespaces.iter().any(|section| section["ns"] == ns)
            || !changes.as_object().is_some_and(|map| !map.is_empty())
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let (_, name) = SCHEMAS
            .iter()
            .find(|(id, _)| *id == ns)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        self.inputs.check()?;
        let source = self.inputs.patch.as_deref().unwrap_or("");
        let result = self
            .registrations
            .settings(SCHEMAS, Some((ns, source, &changes)))
            .await?;
        publish_settings(&self.inputs, ns, name, &changes, result)
    }
}
