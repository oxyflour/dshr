use crate::desktop_profile::{DesktopProfile, Registration};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};
use tokio::sync::watch;

pub struct DesktopSchedule {
    profile: DesktopProfile,
    grants: Vec<Registration>,
    ready: watch::Sender<bool>,
}

impl DesktopSchedule {
    pub async fn open(owner: crate::PluginRuntime, executable: &Path, home: &Path) -> io::Result<Self> {
        let plugin = Registration::pinned;
        let mut grants = Registration::tool_services();
        grants.extend([
            plugin("storage", "@deepseek-ai/dsh-storage", true),
            plugin("storage-json", "@deepseek-ai/dsh-storage-json", true)
                .with_config(json!({"root":home.join("official-desktop/storages")})),
            plugin("storage-domain", "@deepseek-ai/dsh-storage-domain", true),
            plugin("schedule", "@deepseek-ai/dsh-schedule", true),
            plugin("tool-schedule", "@deepseek-ai/dsh-tool-schedule", true)
                .in_preset("preset-standard"),
        ]);
        Ok(Self {
            profile: DesktopProfile::reserve(owner, executable, home).await?,
            grants,
            ready: watch::channel(false).0,
        })
    }

    pub async fn listen(
        &self,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
    ) -> io::Result<Value> {
        self.profile
            .subscribe(&self.grants, &["schedule", "tools"], &mut |op, args| {
                if op == "profile/ready" {
                    self.ready.send_replace(true);
                    return Ok(Value::Null);
                }
                callback(op, args)
            })
            .await
    }

    pub async fn request(&self, args: Value) -> io::Result<Value> {
        self.ready
            .subscribe()
            .wait_for(|ready| *ready)
            .await
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.profile
            .request(
                "schedule/request",
                json!({"request":args}),
                Duration::from_secs(60),
            )
            .await
    }

    pub async fn close(self) -> io::Result<()> {
        self.profile.close().await
    }
}
