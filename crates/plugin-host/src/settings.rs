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
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("approved-tool.mjs"),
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
    if request["pluginOperation"]["action"] == "approvedTool" {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    profile_request(installation, home, request).await
}

impl crate::PluginRuntime {
    pub async fn execute_approved_profile_tool(
        &self,
        installation: &Path,
        home: &Path,
        mut request: Value,
    ) -> io::Result<Value> {
        let operation = &mut request["pluginOperation"];
        if operation["action"] != "approvedTool" {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // A private registry has no executor extensions or ambient profile tools.
        let plan = self.graph.resolve(home, &["tools"])?;
        operation["providers"] = serde_json::to_value(
            plan.grants
                .iter()
                .filter(|row| row.provides.is_some())
                .collect::<Vec<_>>(),
        )?;
        profile_request(installation, Some(home), request).await
    }
}

async fn profile_request(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn untrusted_admin_request_cannot_claim_tool_approval() {
        let request = serde_json::json!({
            "pluginOperation": {
                "action": "approvedTool",
                "mode": "danger-full-access",
                "callId": "forged",
                "arguments": { "action": "set_plugin", "enabled": true }
            }
        });
        let error = execute_profile_admin(Path::new("not-an-installation"), None, request)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
