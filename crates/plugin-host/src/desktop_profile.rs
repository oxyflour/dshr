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
}

impl Registration {
    pub(crate) fn pinned(id: &'static str, name: &'static str, required: bool) -> Self {
        Self {
            id,
            name,
            required,
            overrides: Value::Null,
        }
    }

    pub(crate) fn with_config(mut self, overrides: Value) -> Self {
        self.overrides = overrides;
        self
    }
}

pub(crate) struct DesktopProfile {
    host: Arc<DesktopShared>,
    token: String,
}

impl DesktopProfile {
    pub(crate) async fn acquire(
        executable: &Path,
        home: &Path,
        grants: &[Registration],
        services: &[&str],
    ) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let profile = Self {
            host: DesktopShared::acquire(executable, &home.join("official-desktop")).await?,
            token: NEXT.fetch_add(1, Ordering::Relaxed).to_string(),
        };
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
