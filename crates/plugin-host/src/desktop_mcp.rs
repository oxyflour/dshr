use crate::desktop_profile::DesktopProfile;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

pub struct DesktopMcp {
    profile: DesktopProfile,
    root: String,
}

impl DesktopMcp {
    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        root: &str,
    ) -> io::Result<Self> {
        let profile =
            DesktopProfile::acquire(owner, executable, home, &["mcpManager", "tools"]).await?;
        Ok(Self {
            profile,
            root: root.to_owned(),
        })
    }

    pub async fn request(&self, args: Value, timeout: Duration) -> io::Result<Value> {
        self.profile
            .request(
                "tools/request",
                json!({"root": self.root, "request":args}),
                timeout,
            )
            .await
    }

    pub async fn close(self) {
        let _ = self.profile.close().await;
    }
}
