use super::DesktopSettings;
use dshr_plugin_host::{DesktopRemote, DesktopStream};
use serde_json::{Value, json};
use std::{io, path::Path, sync::Arc};
use tokio::sync::Mutex;

pub(super) const CLIENT: &str = "@deepseek-ai/dsh-client-ui-settings-account";
const SERVICE: &str = "deepseekAccount";

/// The panel owns one subscription. Reading a pending change must never hold
/// the settings writer or prevent cancellation of a sign-in attempt.
pub struct DesktopAccount {
    version: &'static str,
    updates: Mutex<DesktopStream>,
    remote: Arc<DesktopRemote>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountClient {
    locale: String,
    timezone_offset_seconds: i32,
}

impl AccountClient {
    fn headers(&self, version: &str) -> io::Result<Value> {
        if self.locale.len() > 32
            || !self
                .locale
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || self.timezone_offset_seconds.unsigned_abs() > 86400
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(
            json!({"version":version,"locale":self.locale,"timezoneOffsetSeconds":self.timezone_offset_seconds}),
        )
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub enum AccountRequest {
    Watch,
    GetProfile { client: AccountClient },
    GetBalance { client: AccountClient },
    StartSignIn { client: AccountClient },
    CancelSignIn { id: String },
    SignOut { client: AccountClient },
}

impl DesktopSettings {
    /// A completed sign-in can supply a default for new sessions only when
    /// no configured provider already has a key. Never return a key to React.
    pub async fn account_default(&self, exe: &Path) -> io::Result<Option<crate::SessionModel>> {
        let account = self.account(exe).await?;
        let state = account.remote.call(SERVICE, "getState", vec![]).await?;
        if state["value"]["status"] != "credential-stored"
            || state["value"]["attempt"]["phase"] != "succeeded"
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let remote = DesktopRemote::open(
            crate::plugin_runtime(),
            exe,
            &self.inputs.home,
            &["llm", "credentialsController"],
            vec![],
        )
        .await?;
        let directory = remote
            .call("llm", "listConfigurableProviders", vec![])
            .await?;
        let mut refs = std::collections::BTreeSet::new();
        for row in directory["value"]
            .as_array()
            .ok_or(io::ErrorKind::InvalidData)?
        {
            if row["provider"] == "deepseek-account" {
                continue;
            }
            let Some(section) = self
                .namespaces()
                .iter()
                .find(|s| s["ns"] == row["settingsNs"])
            else {
                continue;
            };
            let mut value = &section["value"];
            for key in row["settingsPath"]
                .as_array()
                .ok_or(io::ErrorKind::InvalidData)?
            {
                value = &value[key.as_str().ok_or(io::ErrorKind::InvalidData)?];
            }
            if let Some(key) = value["apiKeyEnv"].as_str().filter(|key| !key.is_empty()) {
                refs.insert(key);
            }
        }
        for batch in refs.into_iter().collect::<Vec<_>>().chunks(64) {
            let info = remote
                .call("credentialsController", "describe", vec![json!(batch)])
                .await?;
            for key in batch {
                if info["value"][*key]["configured"]
                    .as_bool()
                    .ok_or(io::ErrorKind::InvalidData)?
                {
                    remote.close().await?;
                    return Ok(None);
                }
            }
        }
        remote.close().await?;
        let profile = self.inputs.home.join("official-desktop");
        let groups = crate::compat_model::DesktopCompatModels::load(&profile)?
            .catalog(exe, &profile)
            .await?;
        self.inputs.check()?;
        let model = groups
            .into_iter()
            .find(|group| group.id == "deepseek-account")
            .and_then(|group| group.models.into_iter().next())
            .ok_or(io::ErrorKind::NotFound)?;
        crate::SessionModel {
            provider: "deepseek-account".into(),
            model: model.id,
            reasoning_effort: model.reasoning.and_then(|r| r.default_effort),
        }
        .checked()
        .map(Some)
    }

    pub async fn account(&self, exe: &Path) -> io::Result<Arc<DesktopAccount>> {
        self.inputs.check()?;
        if !self.enabled.contains(&CLIENT) || self.namespaces.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let account = self
            .account
            .get_or_try_init(|| async {
                let remote = Arc::new(
                    DesktopRemote::open(
                        crate::plugin_runtime(),
                        exe,
                        &self.inputs.home,
                        &[SERVICE],
                        vec![],
                    )
                    .await?,
                );
                let updates = Mutex::new(remote.stream(SERVICE, "watch", vec![])?);
                let version = "0.3.0-rc.1";
                Ok::<_, io::Error>(Arc::new(DesktopAccount {
                    updates,
                    remote,
                    version,
                }))
            })
            .await?;
        self.inputs.check()?;
        Ok(account.clone())
    }
}

impl DesktopAccount {
    pub async fn request(&self, request: AccountRequest) -> io::Result<Value> {
        use AccountRequest::*;
        let (method, args) = match request {
            Watch => {
                let mut stream = self
                    .updates
                    .try_lock()
                    .map_err(|_| io::ErrorKind::WouldBlock)?;
                let item = stream.next().await?.ok_or(io::ErrorKind::UnexpectedEof)?;
                return Ok(json!({"ok":true,"value":item}));
            }
            GetProfile { client } => ("getProfile", vec![client.headers(self.version)?]),
            GetBalance { client } => ("getBalance", vec![client.headers(self.version)?]),
            StartSignIn { client } => (
                "startSignIn",
                vec![client.headers(self.version)?, json!("desktop")],
            ),
            CancelSignIn { id } => ("cancelSignIn", vec![json!(id)]),
            SignOut { client } => ("signOut", vec![client.headers(self.version)?]),
        };
        self.remote.call(SERVICE, method, args).await
    }
}
