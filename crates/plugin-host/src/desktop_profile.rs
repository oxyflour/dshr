use crate::desktop_shared::DesktopShared;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

/// The caller selects implementations. Profile patches may configure or
/// disable a registration, but cannot substitute an implementation.
#[derive(Serialize)]
pub(crate) struct Registration {
    id: &'static str,
    name: &'static str,
    required: bool,
    pub(super) overrides: Value,
    pub(super) requires: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) symbol: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) callback: Option<Value>,
    pub(super) provides: Option<&'static str>,
    pub(super) extends: Option<&'static str>,
    pub(super) scoped: bool,
}

impl Registration {
    pub(crate) fn pinned(id: &'static str, name: &'static str, required: bool) -> Self {
        Self {
            id,
            name,
            required,
            overrides: Value::Null,
            scoped: false,
            requires: vec![],
            symbol: None,
            callback: None,
            provides: None,
            extends: None,
        }
    }
}

/// The package manager may mutate only the Core-created working copy.
pub enum DesktopPackageChange<'a> {
    Install {
        spec: &'a str,
        options: Value,
    },
    Update {
        name: &'a str,
        version: &'a str,
        options: Value,
    },
    Remove {
        name: &'a str,
    },
    Enable {
        name: &'a str,
        enabled: bool,
    },
}

/// A read-only lease on the same runtime used by active plugin scopes.
/// Recompose on each check so disabled or substituted services lose access.
#[derive(Clone)]
pub struct DesktopRegistrations(pub(crate) Arc<DesktopShared>);

impl DesktopRegistrations {
    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
    ) -> io::Result<Self> {
        owner
            .acquire(executable, &home.join("official-desktop"))
            .await
            .map(Self)
    }

    async fn metadata(&self, operation: Value) -> io::Result<Value> {
        self.transaction(operation, None).await
    }

    fn conditions(&self) -> Value {
        json!({
            "!ctx.get('profileContext')": false,
            "ctx.get('profileContext')?.name !== 'desktop'": false,
            "ctx.get('profileContext')?.name !== 'desktop' && (ctx.get('profileContext')?.name !== 'web' || !ctx.get('profileContext')?.runtimeVersion)": false,
            "ctx.get('profileContext')?.name !== 'desktop' || !process.env.DSH_PRIMARY_RUNTIME":
                !self.0.has_primary_runtime(),
            "process.platform === 'win32'": cfg!(windows),
            "process.platform !== 'win32'": !cfg!(windows),
            "process.platform !== 'darwin'": !cfg!(target_os = "macos"),
            "process.platform !== 'darwin' && process.platform !== 'win32'":
                !cfg!(any(target_os = "macos", windows)),
        })
    }

    pub async fn settings(
        &self,
        schemas: &[(&'static str, &'static str)],
        edit: Option<(&str, &str, &Value, &[String])>,
    ) -> io::Result<Value> {
        if schemas.iter().any(|(_, name)| {
            !name
                .strip_prefix("@deepseek-ai/dsh-")
                .is_some_and(|suffix| {
                    !suffix.is_empty()
                        && suffix
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        }) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let grants: Vec<_> = schemas
            .iter()
            .map(|&(id, name)| Registration::pinned(id, name, false))
            .collect();
        let edit = edit
            .map(|(id, source, changes, unset)| {
                let (_, name) = schemas
                    .iter()
                    .find(|(ns, _)| *ns == id)
                    .ok_or(io::ErrorKind::PermissionDenied)?;
                Ok::<_, io::Error>(
                    json!({"id":id,"name":name,"source":source,"changes":changes,"unset":unset}),
                )
            })
            .transpose()?;
        self.0
            .chunks(
                "profile/settings",
                json!({"grants": grants, "edit": edit, "conditions": self.conditions()}),
                Duration::from_secs(30),
            )
            .await
    }

    pub async fn registries(&self) -> io::Result<Value> {
        self.transaction(Value::Null, Some(("registries", json!([]))))
            .await
    }

    pub async fn inspect_package(
        &self,
        spec: &str,
        registry: Option<&str>,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Value> {
        self.run_transaction(
            Value::Null,
            Some(("inspect", json!([spec, {"registry":registry}]))),
            None,
            cancel,
        )
        .await
    }

    pub async fn package_versions(&self, name: &str) -> io::Result<Value> {
        self.transaction(Value::Null, Some(("listVersions", json!([name, {}]))))
            .await
    }

    async fn transaction(
        &self,
        operation: Value,
        query: Option<(&'static str, Value)>,
    ) -> io::Result<Value> {
        self.run_transaction(operation, query, None, std::future::pending())
            .await
    }

    pub async fn prepare_package(
        &self,
        stage: &Path,
        change: DesktopPackageChange<'_>,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Value> {
        let (method, params) = match change {
            DesktopPackageChange::Install { spec, options } => {
                ("installBundle", json!([spec, options]))
            }
            DesktopPackageChange::Update {
                name,
                version,
                options,
            } => ("updateBundle", json!([name, version, options])),
            DesktopPackageChange::Remove { name } => ("removeBundle", json!([name])),
            DesktopPackageChange::Enable { name, enabled } => {
                ("setBundleEnabled", json!([name, enabled]))
            }
        };
        self.run_transaction(Value::Null, Some((method, params)), Some(stage), cancel)
            .await
    }

    async fn run_transaction(
        &self,
        operation: Value,
        query: Option<(&'static str, Value)>,
        stage: Option<&Path>,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Value> {
        // Keep each disposable profile private until its effects have drained.
        let _exclusive = self.0.projection.lock().await;
        let home = self
            .0
            .profile_dir()
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?;
        let read_only = operation.get("readInventory") == Some(&Value::Bool(true));
        let (service, selection) = if read_only {
            ("pluginInventory", self.0.graph.read_inventory(home)?)
        } else {
            ("pluginManager", self.0.graph.inventory(home)?)
        };
        let token = next_token();
        let plan = json!({
            "token":token, "grants":selection.grants, "services":[service],
            "imports":[], "projected":selection.imports,
            "projection":{
                "stage":stage,
                "runtime":query.as_ref().map(|_| self.0.package_runtime()).transpose()?,
                "activation":operation.get("activation").and_then(|data| data.get("source")),
                "bundle":operation.get("bundle").is_some(),
                "conditions": self.conditions()
            }
        });
        let profile = DesktopProfile {
            host: self.0.clone(),
            token,
            plan,
            roster: None,
        };
        profile.host.mount(&profile.plan).await?;
        let result = if read_only {
            profile
                .request(
                    "profile/metadata",
                    json!({
                        "service":service, "queries":{"inventory":"list"}
                    }),
                    Duration::from_secs(30),
                )
                .await
        } else if let Some((method, params)) = query {
            let request = profile.request(
                "profile/call",
                json!({
                    "service":"pluginManager", "method":method, "params":params,
                    "withSignal":matches!(method, "inspect" | "listVersions"),
                }),
                Duration::from_secs(if stage.is_some() { 3600 } else { 90 }),
            );
            tokio::pin!(request);
            tokio::select! {
                biased;
                answer = &mut request => answer,
                _ = cancel => if method != "installBundle" {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    // Use the same manager instance. Wait for the original
                    // result before releasing its lease and working copy.
                    let stop = profile.request("profile/call", json!({
                        "service":"pluginManager", "method":"cancelInstall",
                        "params":[params[1]["requestId"]]
                    }), Duration::from_secs(90)).await;
                    let answer = request.await;
                    stop.and(answer)
                }
            }
        } else {
            profile
                .request(
                    "profile/metadata",
                    json!({
                        "activation": operation.get("activation"),
                        "bundle": operation.get("bundle"),
                        "detail": operation.get("detail"),
                        "service": "pluginManager",
                        "queries": {"plugins":"listPlugins", "bundles":"listBundles"}
                    }),
                    Duration::from_secs(30),
                )
                .await
        };
        profile.close().await?;
        result
    }

    /// Only run the pinned mutation on a disposable copy. Core is the writer.
    pub async fn prepare_activation(
        &self,
        id: &str,
        name: &str,
        enabled: bool,
        source: &str,
    ) -> io::Result<Value> {
        self.metadata(
            json!({"activation":{"id":id, "name":name, "enabled":enabled, "source":source}}),
        )
        .await
    }

    pub async fn prepare_bundle(&self, name: &str, enabled: bool) -> io::Result<Value> {
        self.metadata(json!({"bundle":{"name":name, "enabled":enabled}}))
            .await
    }

    pub async fn bundle_detail(
        &self,
        name: &str,
        language: &str,
        image: Option<&str>,
    ) -> io::Result<Value> {
        self.metadata(json!({"detail":{"name":name,"language":language,"image":image}}))
            .await
    }

    /// Neither the client nor a profile patch can select another RPC method.
    pub async fn inventory(&self) -> io::Result<Value> {
        let result = self.metadata(Value::Null).await?;
        if !result["plugins"].as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row["entryId"].is_string()
                    && row["moduleName"].is_string()
                    && row["enabled"].is_boolean()
            })
        }) || !result["bundles"].as_array().is_some_and(|rows| {
            rows.iter()
                .all(|row| row["name"].is_string() && row["rows"].is_array())
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(result)
    }

    /// Project inert configuration for a Core-selected set of packages.
    /// Callers must validate literals before passing them to a service.
    pub async fn project(
        &self,
        preset: Option<&str>,
        locked: bool,
        packages: &[&'static str],
    ) -> io::Result<Value> {
        self.project_scoped(preset, locked, packages, &[], &[])
            .await
    }

    pub async fn project_scoped(
        &self,
        preset: Option<&str>,
        locked: bool,
        packages: &[&'static str],
        global: &[&'static str],
        isolated: &[&'static str],
    ) -> io::Result<Value> {
        let configs = self
            .0
            .request(
                "profile/project",
                json!({"preset":preset,"locked":locked,"packages":packages,"global":global,"isolated":isolated}),
            )
            .await?;
        if !configs.as_object().is_some_and(|rows| {
            rows.iter()
                .all(|(name, config)| packages.contains(&name.as_str()) && config.is_object())
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(configs)
    }

    pub async fn plugin_inventory(&self) -> io::Result<Value> {
        let mut result = self.metadata(json!({"readInventory":true})).await?;
        let inventory = result["inventory"].take();
        let metadata = |row: &Value| row["moduleName"].is_string() && row.get("config").is_none();
        if !inventory["entries"].as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                metadata(row) && row["entryId"].is_string() && row["enabled"].is_boolean()
            })
        }) || !inventory["agentPresets"].as_array().is_some_and(|presets| {
            presets.iter().all(|preset| {
                preset["id"].is_string()
                    && preset["rows"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().all(metadata))
            })
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(inventory)
    }

    /// Return names only. Neither a disabled entry nor a replacement inherits a grant.
    pub async fn enabled(
        &self,
        entries: &[(&'static str, &'static str)],
    ) -> io::Result<Vec<&'static str>> {
        let grants: Vec<_> = entries
            .iter()
            .map(|&(id, name)| Registration::pinned(id, name, false))
            .collect();
        let rows = self
            .0
            .request("profile/inspect", json!({"grants":grants}))
            .await?;
        rows.as_array()
            .ok_or(io::ErrorKind::InvalidData)?
            .iter()
            .map(|row| {
                entries
                    .iter()
                    .find(|&&(id, name)| row["id"] == id && row["name"] == name)
                    .map(|&(_, name)| name)
                    .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
            })
            .collect()
    }

    pub async fn require(
        &self,
        services: &[(&'static str, &'static str)],
    ) -> io::Result<Vec<Value>> {
        let grants: Vec<_> = services
            .iter()
            .map(|&(id, name)| Registration::pinned(id, name, true))
            .collect();
        let rows = self
            .0
            .request("profile/inspect", json!({"grants": grants}))
            .await?;
        let rows = rows
            .as_array()
            .filter(|r| r.len() == services.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        rows.iter()
            .zip(services)
            .map(|(row, &(id, name))| {
                if row["id"] != id || row["name"] != name || !row["config"].is_object() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(row["config"].clone())
            })
            .collect()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Roster {
    preferred: Option<String>,
    presets: Vec<String>,
    bindings: Vec<Binding>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: String,
    members: Vec<String>,
}

impl Roster {
    fn validate(&self, grants: &[Registration]) -> io::Result<()> {
        let ids: std::collections::BTreeSet<_> = self.presets.iter().collect();
        let scoped = grants.iter().filter(|grant| grant.scoped);
        if ids.len() != self.presets.len()
            || ids.iter().any(|id| id.is_empty())
            || scoped.clone().count() != self.bindings.len()
            || scoped.zip(&self.bindings).any(|(grant, binding)| {
                grant.id != binding.id
                    || (grant.required && binding.members.is_empty())
                    || binding.members.iter().any(|id| !ids.contains(id))
            })
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

pub(crate) struct DesktopProfile {
    host: Arc<DesktopShared>,
    token: String,
    plan: Value,
    roster: Option<Roster>,
}

fn next_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).to_string()
}

impl DesktopProfile {
    pub(crate) fn is_alive(&self) -> bool {
        self.host.transport.is_alive()
    }

    pub(crate) async fn reserve(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        services: &[&'static str],
    ) -> io::Result<Self> {
        owner.graph.resolve(home, services)?;
        let token = next_token();
        let host = owner
            .acquire(executable, &home.join("official-desktop"))
            .await?;
        let plan = host.services().resolve(home, services)?;
        let roster = if plan.grants.iter().any(|grant| grant.scoped) {
            let roster: Roster = serde_json::from_value(
                host.request("profile/bindings", json!({"grants":plan.grants}))
                    .await?,
            )?;
            roster.validate(&plan.grants)?;
            Some(roster)
        } else {
            None
        };
        let plan = json!({"token":token,"grants":plan.grants,"services":services,
                          "imports":plan.imports,"roster":roster});
        Ok(Self {
            host,
            token,
            plan,
            roster,
        })
    }

    /// An unbound preset never acquires a registration from another owner.
    pub(crate) fn binding(&self, registration: &str, preset: Option<&str>) -> Option<&str> {
        let roster = self.roster.as_ref()?;
        let selected = preset.or(roster.preferred.as_deref())?;
        let binding = roster.bindings.iter().find(|row| row.id == registration)?;
        binding
            .members
            .iter()
            .find(|id| *id == selected)
            .map(String::as_str)
    }

    pub(crate) async fn subscribe(
        &self,
        callback: &mut crate::shared_transport::Callback<'_>,
    ) -> io::Result<Value> {
        self.host.subscribe(self.plan.clone(), callback).await
    }

    pub(crate) async fn acquire(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        services: &[&'static str],
    ) -> io::Result<Self> {
        let profile = Self::reserve(owner, executable, home, services).await?;
        if profile.plan["imports"]
            .as_array()
            .is_none_or(|rows| !rows.is_empty())
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        profile.host.mount(&profile.plan).await?;
        Ok(profile)
    }
    pub(crate) async fn request(
        &self,
        operation: &'static str,
        mut args: Value,
        timeout: Duration,
    ) -> io::Result<Value> {
        args["token"] = json!(self.token);
        self.host.chunks(operation, args, timeout).await
    }
}

impl DesktopShared {
    async fn chunks(
        &self,
        operation: &'static str,
        args: Value,
        timeout: Duration,
    ) -> io::Result<Value> {
        let mut text = String::new();
        let complete = self
            .request_with_callback(operation, args, timeout, &mut |op, part| {
                let chunk = part
                    .as_str()
                    .filter(|_| op == "result/chunk")
                    .ok_or(io::ErrorKind::InvalidData)?;
                text.push_str(chunk);
                Ok(Value::Null)
            })
            .await?;
        if complete != true {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(serde_json::from_str(&text)?)
    }
}

impl DesktopProfile {
    pub(crate) async fn close(mut self) -> io::Result<()> {
        self.host
            .clone()
            .unmount(std::mem::take(&mut self.token))?
            .await??;
        Ok(())
    }
}

impl Drop for DesktopProfile {
    fn drop(&mut self) {
        if !self.token.is_empty() {
            drop(self.host.clone().unmount(std::mem::take(&mut self.token)));
        }
    }
}

/// Direct calls on a Core-selected service lease. Never exposes a transport
/// or a method name supplied by the guest.
pub struct DesktopRemote(DesktopProfile);

#[path = "session_remote.rs"]
pub mod session_remote;

impl DesktopRemote {
    pub fn is_alive(&self) -> bool {
        self.0.is_alive()
    }

    pub async fn close(self) -> io::Result<()> {
        self.0.close().await
    }

    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        services: &[&'static str],
        extensions: Vec<Value>,
    ) -> io::Result<Self> {
        let mut profile = DesktopProfile::reserve(owner, executable, home, services).await?;
        if profile.plan["imports"] != json!([]) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        profile.plan["extensions"] = Value::Array(extensions);
        profile.host.mount(&profile.plan).await?;
        Ok(Self(profile))
    }

    pub async fn call(
        &self,
        service: &'static str,
        method: &'static str,
        params: Vec<Value>,
    ) -> io::Result<Value> {
        self.0
            .request(
                "profile/call",
                json!({ "service":service, "method":method,
            "params":params }),
                Duration::from_secs(15),
            )
            .await
    }

    pub fn stream(
        self: &Arc<Self>,
        service: &'static str,
        method: &'static str,
        params: Vec<Value>,
    ) -> io::Result<crate::DesktopStream> {
        self.0.host.stream(
            self.clone(),
            json!({"token":self.0.token, "service":service,
            "method":method, "params":params}),
        )
    }

    pub async fn call_with_signal(
        &self,
        service: &'static str,
        method: &'static str,
        params: Vec<Value>,
    ) -> io::Result<Value> {
        self.0
            .request(
                "profile/call",
                json!({ "service":service, "method":method,
            "params":params, "withSignal":true }),
                Duration::from_secs(60),
            )
            .await
    }

    pub async fn prepare_config(
        &self,
        id: &'static str,
        name: &'static str,
        source: &str,
        changes: &Value,
    ) -> io::Result<Value> {
        if !name.starts_with("@deepseek-ai/dsh-") || !changes.is_object() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.0
            .request(
                "profile/config",
                json!({ "id":id, "name":name,
            "source":source, "changes":changes }),
                Duration::from_secs(15),
            )
            .await
    }
}
