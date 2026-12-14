//! Inert declarations for implementations supported by the Core turn runner.
//! These do not give JS a reference to a session or a live service.
use crate::DesktopRegistrations;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    scoped: bool,
    inject: Vec<String>,
    config: Value,
    #[serde(default)]
    raw: Value,
}

#[derive(PartialEq)]
pub struct TurnBindings {
    pub selected: Option<String>,
    active: BTreeMap<String, Entry>,
    pub native_tools: BTreeSet<String>,
}

impl TurnBindings {
    fn resolve(selected: Option<String>, rows: Vec<Entry>, contracts: &Value) -> io::Result<Self> {
        let mut active = BTreeMap::new();
        let mut services = BTreeSet::new();
        let mut pending = rows;
        let mut ids = BTreeSet::new();
        for entry in &pending {
            if !ids.insert(&entry.id)
                || contracts.get(&entry.id).is_none()
                || !entry.config.is_object()
                || (entry.scoped && selected.is_none())
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        // Resolve from this composition alone. Missing or cyclic providers
        // cannot be satisfied by a parallel caller's registrations.
        loop {
            let (ready, rest): (Vec<_>, Vec<_>) = pending
                .into_iter()
                .partition(|row| row.inject.iter().all(|key| services.contains(key.as_str())));
            if ready.is_empty() {
                break;
            }
            for row in ready {
                if let Some(service) = contracts[&row.id]["provides"].as_str() {
                    if !services.insert(service) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                active.insert(row.id.clone(), row);
            }
            pending = rest;
        }
        // Only compiled contracts may name Core tools. Evaluate optional
        // injections after resolving all providers, independent of row order.
        let mut native_tools = BTreeSet::new();
        for (id, row) in &active {
            let Some(tools) = contracts[id]["nativeTools"].as_object() else {
                continue;
            };
            for (name, rule) in tools {
                if rule["flag"].as_str().is_some_and(|key| row.config[key] != true)
                    || rule["requires"].as_str().is_some_and(|key| !services.contains(key))
                {
                    continue;
                }
                native_tools.insert(name.clone());
            }
        }
        Ok(Self { selected, active, native_tools })
    }

    pub fn has(&self, id: &str) -> bool {
        self.active.contains_key(id)
    }

    pub fn scoped(&self, id: &str) -> bool {
        self.active.get(id).is_some_and(|row| row.scoped)
    }

    pub fn raw(&self, id: &str) -> Option<&Value> {
        self.active.get(id).map(|row| &row.raw)
    }

    pub fn config(&self, id: &str) -> Option<&Value> {
        self.active.get(id).map(|row| &row.config)
    }
}

impl DesktopRegistrations {
    pub fn registry_release(&self) -> bool {
        self.0.uses_registry()
    }

    pub async fn turn(&self, preset: Option<&str>) -> io::Result<TurnBindings> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Composition {
            selected: Option<String>,
            rows: Vec<Entry>,
        }
        let mut contracts: Value = serde_json::from_str(include_str!("turn-bindings.json"))?;
        if self.0.uses_registry() {
            contracts["session"]["name"] = json!("@deepseek-ai/dsh-session-store");
            let rows = contracts.as_object_mut().ok_or(io::ErrorKind::InvalidData)?;
            for kind in ["native", "ptc"] {
                let mut row = rows.remove(&format!("tool-executor-{kind}"))
                    .ok_or(io::ErrorKind::InvalidData)?;
                row["name"] = json!(format!("@deepseek-ai/dsh-tool-registry-{kind}"));
                rows.insert(format!("tool-registry-{kind}"), row);
            }
            rows.remove("tool-working-directory");
            rows.remove("tool-office");
            rows.insert("tool-document".into(), json!({
                "name":"@deepseek-ai/dsh-tool-document", "fields":["raw"]
            }));
            rows.insert("deepseek-auth".into(), json!({
                "name":"@deepseek-ai/dsh-deepseek-auth", "provides":"deepseekAuth"
            }));
        }
        let result = self
            .0
            .request(
                "profile/turn",
                json!({"preset":preset,"contracts":contracts}),
            )
            .await?;
        let Composition { selected, rows } = serde_json::from_value(result)?;
        if preset.is_some() && preset != selected.as_deref() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        TurnBindings::resolve(selected, rows, &contracts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolve_only_locally_satisfied_dependencies() {
        let rules = json!({"a":{"provides":"a"},"b":{"provides":"b"},"c":{}});
        let row = |id: &str, deps: &[&str]| Entry {
            id: id.into(),
            inject: deps.iter().map(|s| s.to_string()).collect(),
            scoped: false,
            raw: Value::Null,
            config: json!({}),
        };
        for deps in [&["b"][..], &["external"][..], &[][..]] {
            let result = TurnBindings::resolve(
                None,
                vec![row("c", &["b"]), row("b", &["a"]), row("a", deps)],
                &rules,
            )
            .unwrap();
            assert_eq!(result.has("c"), deps.is_empty());
        }
        assert!(TurnBindings::resolve(None, vec![row("a", &[]), row("a", &[])], &rules).is_err());
        assert!(TurnBindings::resolve(None, vec![row("other", &[])], &rules).is_err());
    }
}
