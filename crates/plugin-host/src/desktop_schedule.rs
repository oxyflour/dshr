use crate::desktop_profile::DesktopProfile;
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};
use tokio::sync::watch;

pub struct DesktopSchedule {
    profile: DesktopProfile,
    ready: watch::Sender<bool>,
}

impl DesktopSchedule {
    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
    ) -> io::Result<Self> {
        Ok(Self {
            profile: DesktopProfile::reserve(owner, executable, home, &["schedule", "tools"])
                .await?,
            ready: watch::channel(false).0,
        })
    }

    pub async fn listen(
        &self,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
    ) -> io::Result<Value> {
        self.profile
            .subscribe(&mut |op, args| {
                if op == "profile/ready" {
                    self.ready.send_replace(true);
                    return Ok(Value::Null);
                }
                callback(op, args)
            })
            .await
    }

    pub async fn request(&self, mut args: Value) -> io::Result<Value> {
        if args["operation"] == "panel"
            && (!args["input"].is_object()
                || !matches!(
                    args["method"].as_str(),
                    Some(
                        "create" | "edit" | "history" | "run" | "deliveryLimits" | "deleteInactive"
                    )
                ))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let catalog = args["operation"] == "catalog";
        if catalog || args["operation"] == "execute" {
            let preset: Option<String> = serde_json::from_value(args["preset"].clone())?;
            match self.profile.binding("tool-schedule", preset.as_deref()) {
                Some(id) => args["preset"] = json!(id),
                None if catalog => return Ok(json!({"definitions":[],"instructions":[]})),
                None => return Err(io::ErrorKind::PermissionDenied.into()),
            }
        }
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

    /// Only a previously established subscription may recover after process
    /// loss. Profile errors and failed activation must remain visible.
    pub fn lost_subscription(&self) -> bool {
        *self.ready.borrow() && !self.profile.is_alive()
    }

    pub async fn close(self) -> io::Result<()> {
        self.profile.close().await
    }
}
