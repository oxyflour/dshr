use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::Executor;

const SOURCE: &str = concat!(
    include_str!("profile-runtime.mjs"),
    "\n",
    include_str!("profile-boot.mjs"),
    "\n",
    include_str!("settings.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub const PROFILE_MANAGEMENT_SCHEMA: &str = include_str!("plugin-manager-tool-schema.json");

pub async fn execute_profile_admin(
    installation: &Path,
    home: Option<&Path>,
    request: Value,
) -> io::Result<Value> {
    let environment: Vec<_> = home.into_iter().map(|path| ("DSH_HOME", path)).collect();
    let timeout = if request["pluginOperation"]["target"].is_string()
        || request["pluginOperation"]["action"] == "approvedTool"
    {
        150
    } else {
        45
    };
    let executor = Executor::open_profile_source(
        SOURCE,
        installation,
        Duration::from_secs(timeout),
        &environment,
    )
    .await?;
    let operation_timeout = match request["pluginOperation"]["action"].as_str() {
        // A registry fallback or restoring the old bundle may run pnpm again. Give the
        // pinned manager time to settle those operations before closing its process.
        Some("installBundle" | "updateBundle" | "removeBundle") => 3_600,
        _ => timeout,
    };
    let result = executor
        .request_payload_with_timeout(
            "profile/admin",
            request,
            None,
            Duration::from_secs(operation_timeout),
        )
        .await;
    executor.stop().await;
    result
}
