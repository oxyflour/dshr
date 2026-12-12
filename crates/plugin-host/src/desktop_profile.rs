use crate::desktop_shared::DesktopShared;
use serde::Serialize;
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
    overrides: Value,
    preset: Option<&'static str>,
}

impl Registration {
    pub(crate) fn tool_services() -> Vec<Self> {
        let plugin = Self::pinned;
        vec![
            plugin("system-prompt", "@deepseek-ai/dsh-system-prompt", true),
            plugin("tools", "@deepseek-ai/dsh-tools", true),
            plugin(
                "tool-executor-native",
                "@deepseek-ai/dsh-tool-executor-native",
                true,
            ),
            plugin(
                "timeout-policy",
                "@deepseek-ai/dsh-tool-call-timeout-policy",
                false,
            ),
        ]
    }

    pub(crate) fn pinned(id: &'static str, name: &'static str, required: bool) -> Self {
        Self {
            id,
            name,
            required,
            overrides: Value::Null,
            preset: None,
        }
    }

    pub(crate) fn in_preset(mut self, id: &'static str) -> Self {
        self.preset = Some(id);
        self
    }

    pub(crate) fn with_config(mut self, overrides: Value) -> Self {
        self.overrides = overrides;
        self
    }
}

/// A read-only lease on the same runtime used by active plugin scopes.
/// Recompose on each check so disabled or substituted services lose access.
pub struct DesktopRegistrations(Arc<DesktopShared>);

impl DesktopRegistrations {
    pub async fn open(owner: crate::PluginRuntime, executable: &Path, home: &Path) -> io::Result<Self> {
        owner.acquire(executable, &home.join("official-desktop"))
            .await
            .map(Self)
    }

    /// Project inert configuration for a Core-selected set of packages.
    /// Callers must validate literals before passing them to a service.
    pub async fn project(
        &self,
        preset: Option<&str>,
        locked: bool,
        packages: &[&'static str],
    ) -> io::Result<Value> {
        self.project_scoped(preset, locked, packages, &[], &[]).await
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

pub(crate) struct DesktopProfile {
    host: Arc<DesktopShared>,
    token: String,
}

impl DesktopProfile {
    pub(crate) async fn reserve(owner: crate::PluginRuntime, executable: &Path, home: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            host: owner.acquire(executable, &home.join("official-desktop")).await?,
            token: NEXT.fetch_add(1, Ordering::Relaxed).to_string(),
        })
    }

    pub(crate) async fn subscribe(
        &self,
        grants: &[Registration],
        services: &[&str],
        callback: &mut crate::shared_transport::Callback<'_>,
    ) -> io::Result<Value> {
        self.host
            .subscribe(
                json!({"token":self.token, "grants":grants, "services":services}),
                callback,
            )
            .await
    }

    pub(crate) async fn acquire(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        grants: &[Registration],
        services: &[&str],
    ) -> io::Result<Self> {
        let profile = Self::reserve(owner, executable, home).await?;
        profile
            .host
            .request(
                "profile/acquire",
                json!({
                    "token":profile.token, "grants":grants, "services":services
                }),
            )
            .await?;
        Ok(profile)
    }

    pub(crate) async fn request(
        &self,
        operation: &'static str,
        mut args: Value,
        timeout: Duration,
    ) -> io::Result<Value> {
        args["token"] = json!(self.token);
        let mut text = String::new();
        let complete = self
            .host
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

    pub(crate) async fn close(mut self) -> io::Result<()> {
        self.host
            .request("profile/release", json!({"token":self.token}))
            .await?;
        self.token.clear();
        Ok(())
    }
}

impl Drop for DesktopProfile {
    fn drop(&mut self) {
        if !self.token.is_empty() {
            self.host
                .clone()
                .dispose("profile/release", json!({"token":self.token}));
        }
    }
}
