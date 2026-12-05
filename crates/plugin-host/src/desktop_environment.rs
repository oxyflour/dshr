use std::{io, path::Path, time::Duration};

use serde::Deserialize;
use serde_json::json;

use crate::Executor;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopProviderEnvironment {
    pub key: Option<String>,
    pub base_url: Option<String>,
}

pub async fn desktop_provider_environment(
    executable: &Path,
    home: &Path,
    key_ref: Option<&str>,
) -> io::Result<DesktopProviderEnvironment> {
    let source = concat!(
        include_str!("desktop_environment.mjs"),
        "\n",
        include_str!("executor-protocol.mjs")
    );
    let executor =
        Executor::open_desktop_source(source, executable, Duration::from_secs(8)).await?;
    let result = executor
        .request(
            "desktop/provider-environment",
            json!({"home": home, "keyRef": key_ref}),
        )
        .await;
    executor.stop().await;
    Ok(serde_json::from_value(result?)?)
}
