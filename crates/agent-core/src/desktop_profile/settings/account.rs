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
    fn headers(&self) -> io::Result<Value> {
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
            json!({"version":"0.2.2-rc.5","locale":self.locale,"timezoneOffsetSeconds":self.timezone_offset_seconds}),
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
                Ok::<_, io::Error>(Arc::new(DesktopAccount { updates, remote }))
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
            GetProfile { client } => ("getProfile", vec![client.headers()?]),
            GetBalance { client } => ("getBalance", vec![client.headers()?]),
            StartSignIn { client } => ("startSignIn", vec![client.headers()?, json!("desktop")]),
            CancelSignIn { id } => ("cancelSignIn", vec![json!(id)]),
            SignOut { client } => ("signOut", vec![client.headers()?]),
        };
        self.remote.call(SERVICE, method, args).await
    }
}
