//! Closed set of implementations shipped with this release. A profile may
//! enable and configure them, but cannot change the owner of a service.
use crate::desktop_profile::Registration;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider<'a> {
    id: &'a str,
    name: &'a str,
    symbol: Option<&'a str>,
    provides: Option<&'a str>,
    extends: Option<&'a str>,
    #[serde(default, borrow)]
    requires: Vec<&'a str>,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    direct: bool,
    home: Option<&'a str>,
    #[serde(default, rename = "desktopPlatform")]
    desktop_platform: bool,
    callback: Option<Callback<'a>>,
    #[serde(default)]
    scoped: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback<'a> {
    method: &'a str,
    path: &'a str,
    index: usize,
}

pub(crate) struct Graph {
    native: BTreeSet<&'static str>,
    providers: BTreeMap<&'static str, Provider<'static>>,
    extensions: BTreeMap<&'static str, Vec<Provider<'static>>>,
}

pub(crate) struct Plan {
    pub grants: Vec<Registration>,
    pub imports: BTreeSet<&'static str>,
}

impl Graph {
    pub(crate) fn bundled(native: &[&'static str]) -> io::Result<Self> {
        Self::parse(include_str!("desktop-services.json"), native)
    }

    pub(crate) fn registry_release(&self) -> io::Result<Self> {
        let mut graph = Self::bundled(&self.native.iter().copied().collect::<Vec<_>>())?;
        let additions: Vec<Provider<'static>> = serde_json::from_str(r#"[
            {"id":"deepseek-auth","name":"@deepseek-ai/dsh-deepseek-auth","provides":"deepseekAuth","requires":["credentials"]},
            {"id":"session-data-persisted","name":"@deepseek-ai/dsh-session-data-persisted","provides":"sessionData"},
            {"id":"session-projection","name":"@deepseek-ai/dsh-session-projection","provides":"sessionProjections","requires":["sessionData"]}
        ]"#)?;
        for provider in additions {
            let key = provider.provides.ok_or(io::ErrorKind::InvalidData)?;
            if graph.native.contains(key) || graph.providers.insert(key, provider).is_some() {
                return Err(io::Error::other(format!("duplicate {key} owner")));
            }
        }
        graph.providers.get_mut("systemPrompt").ok_or(io::ErrorKind::InvalidData)?
            .requires.push("sessionProjections");
        for provider in graph.extensions.values_mut().flatten() {
            match provider.id {
                "tool-executor-native" => {
                    provider.id = "tool-registry-native";
                    provider.name = "@deepseek-ai/dsh-tool-registry-native";
                }
                "llm-deepseek" | "llm-deepseek-account" => provider.requires.push("deepseekAuth"),
                _ => {}
            }
        }
        Ok(graph)
    }

    fn parse(source: &'static str, native: &[&'static str]) -> io::Result<Self> {
        let mut graph = Self {
            native: native.iter().copied().collect(),
            providers: BTreeMap::new(),
            extensions: BTreeMap::new(),
        };
        let mut ids = BTreeSet::new();
        for row in serde_json::from_str::<Vec<Provider>>(source)? {
            if !ids.insert(row.id) || !row.name.starts_with("@deepseek-ai/dsh-") {
                return Err(io::Error::other("invalid bundled registration"));
            }
            match (row.provides, row.extends) {
                (Some(key), None) => {
                    if graph.native.contains(key) || graph.providers.insert(key, row).is_some() {
                        return Err(io::Error::other(format!("multiple owners for {key}")));
                    }
                }
                (None, Some(key)) => graph.extensions.entry(key).or_default().push(row),
                _ => return Err(io::Error::other("missing or ambiguous service binding")),
            }
        }
        for key in graph.extensions.keys() {
            if !graph.providers.contains_key(key) {
                return Err(io::Error::other(format!("no extension target for {key}")));
            }
        }
        Ok(graph)
    }

    pub(crate) fn resolve(&self, home: &Path, services: &[&'static str]) -> io::Result<Plan> {
        self.resolve_with(home, services, &[])
    }

    pub(crate) fn session(&self, home: &Path, services: &[&'static str]) -> io::Result<Plan> {
        self.resolve_with(home, services, &["workingDirectory", "sandboxPolicy"])
    }

    // Only private profile transactions have a loader projection. In particular,
    // a normal remote lease must never grant unrestricted package mutations.
    pub(crate) fn inventory(&self, home: &Path) -> io::Result<Plan> {
        self.resolve_with(
            home,
            &["pluginManager"],
            &["loader", "profileContext", "pluginPackages"],
        )
    }

    pub(crate) fn read_inventory(&self, home: &Path) -> io::Result<Plan> {
        self.resolve_with(home, &["pluginInventory"], &["loader", "pluginPackages"])
    }

    fn resolve_with(
        &self,
        home: &Path,
        services: &[&'static str],
        projected: &[&'static str],
    ) -> io::Result<Plan> {
        let mut walk = Walk {
            graph: self,
            projected,
            requested: services,
            home,
            visiting: BTreeSet::new(),
            ready: BTreeSet::new(),
            plan: Plan {
                grants: vec![],
                imports: BTreeSet::new(),
            },
        };
        for &key in services {
            if self.native.contains(key) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            walk.visit(key)?;
        }
        Ok(walk.plan)
    }
}

struct Walk<'a> {
    graph: &'a Graph,
    projected: &'a [&'static str],
    home: &'a Path,
    requested: &'a [&'static str],
    visiting: BTreeSet<&'static str>,
    ready: BTreeSet<&'static str>,
    plan: Plan,
}

impl Walk<'_> {
    fn visit(&mut self, key: &'static str) -> io::Result<()> {
        if self.graph.native.contains(key) || self.projected.contains(&key) {
            self.plan.imports.insert(key);
            return Ok(());
        }
        if self.ready.contains(key) {
            return Ok(());
        }
        if !self.visiting.insert(key) {
            return Err(io::Error::other(format!("cyclic service dependency {key}")));
        }
        let provider = self
            .graph
            .providers
            .get(key)
            .ok_or_else(|| io::Error::other(format!("unregistered service {key}")))?;
        self.add(provider)?;
        self.visiting.remove(key);
        self.ready.insert(key);
        for extension in self.graph.extensions.get(key).into_iter().flatten() {
            if !extension.direct || self.requested.contains(&key) {
                self.add(extension)?;
            }
        }
        Ok(())
    }

    fn add(&mut self, row: &Provider<'static>) -> io::Result<()> {
        for dependency in &row.requires {
            self.visit(dependency)?;
        }
        let mut grant = Registration::pinned(row.id, row.name, !row.optional);
        grant.symbol = row.symbol;
        if let Some(callback) = &row.callback {
            grant.callback = Some(json!({
                "method": callback.method, "path": callback.path, "index": callback.index
            }));
        }
        grant.requires = row.requires.clone();
        grant.provides = row.provides;
        grant.extends = row.extends;
        grant.scoped = row.scoped;
        grant.overrides = match row.home {
            Some("root") => json!({"root":self.home.join("official-desktop/storages")}),
            Some("dshHome") => json!({"dshHome":self.home}),
            None => serde_json::Value::Null,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        if row.desktop_platform {
            // Resolve the shipped platform expression without evaluating profile JS.
            grant.overrides["desktopPlatform"] = json!(match std::env::consts::OS {
                "windows" => Some("win32"),
                "macos" => Some("darwin"),
                _ => None,
            });
        }
        self.plan.grants.push(grant);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_management_requires_the_private_loader_projection() {
        let graph = Graph::bundled(&[]).unwrap();
        let home = Path::new(".");
        assert!(graph.resolve(home, &["pluginManager"]).is_err());
        assert!(graph.resolve(home, &["pluginInventory"]).is_err());
        let read = graph.read_inventory(home).unwrap();
        assert_eq!(read.grants.len(), 1);
        assert_eq!(read.imports, BTreeSet::from(["loader", "pluginPackages"]));
        let plan = graph.inventory(home).unwrap();
        assert_eq!(plan.grants.len(), 1);
        assert_eq!(
            plan.imports,
            BTreeSet::from(["loader", "profileContext", "pluginPackages"])
        );
    }

    #[test]
    fn reject_duplicate_native_missing_and_cyclic_services() {
        let a = r#"[{"id":"x","name":"@deepseek-ai/dsh-x","provides":"a","requires":["b"]}]"#;
        assert!(Graph::parse(a, &["a"]).is_err());
        assert!(
            Graph::parse(a, &[])
                .unwrap()
                .resolve(Path::new("."), &["a"])
                .is_err()
        );
        let graph = Graph::parse(a, &["b"]).unwrap();
        assert!(graph.resolve(Path::new("."), &["b"]).is_err());
        let plan = graph.resolve(Path::new("."), &["a", "a"]).unwrap();
        assert_eq!(plan.grants.len(), 1);
        assert_eq!(plan.imports, BTreeSet::from(["b"]));
        let cycle = r#"[{"id":"x","name":"@deepseek-ai/dsh-x","provides":"a","requires":["a"]}]"#;
        assert!(
            Graph::parse(cycle, &[])
                .unwrap()
                .resolve(Path::new("."), &["a"])
                .is_err()
        );
        let duplicate = r#"[{"id":"x","name":"@deepseek-ai/dsh-x","provides":"a"},{"id":"y","name":"@deepseek-ai/dsh-y","provides":"a"}]"#;
        assert!(Graph::parse(duplicate, &[]).is_err());
    }
}
