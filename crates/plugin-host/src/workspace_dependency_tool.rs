use std::{io, path::Path, time::Duration};

use serde_json::{Value, json};

use crate::ToolWorker;

#[allow(clippy::too_many_arguments)]
pub async fn execute_workspace_dependency_tool(
    owner: crate::PluginRuntime,
    desktop: &Path,
    home: &Path,
    source: &Path,
    root: &Path,
    schema: &Value,
    call_id: &str,
    arguments: &str,
) -> io::Result<Value> {
    let worker = ToolWorker::for_desktop_scope(owner, desktop, home, Duration::from_secs(180))?;
    let result = async {
        let executor = worker.connect().await?;
        executor
            .request(
                "workspace-dependencies/execute",
                json!({
                    "config": {"source": source, "root": root},
                    "schema": schema,
                    "callId": call_id,
                    "arguments": arguments,
                }),
            )
            .await
    }
    .await;
    worker.shutdown().await;
    let mut result = result?;
    if result["callId"] != call_id {
        return Err(io::Error::other(
            "workspace dependency result has a different call ID",
        ));
    }
    result
        .as_object_mut()
        .and_then(|object| object.remove("result"))
        .ok_or_else(|| io::Error::other("missing workspace dependency result"))
}
