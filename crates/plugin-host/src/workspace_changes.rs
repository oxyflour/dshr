use std::{io, path::Path, sync::Arc, time::Duration};

use serde_json::{Value, json};

use crate::{Executor, ToolWorker};

pub struct OriginalWorkspaceRecorder(Arc<Executor>);

impl OriginalWorkspaceRecorder {
    pub async fn start(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        settings: Value,
    ) -> io::Result<Self> {
        let worker =
            ToolWorker::for_desktop_scope(owner, executable, home, Duration::from_secs(120))?;
        let executor = worker.connect().await?;
        executor
            .request(
                "workspace-changes/start",
                json!({"settings":settings,
            "adapter":include_str!("workspace-changes.mjs")}),
            )
            .await?;
        Ok(Self(executor))
    }

    pub async fn capture(&self, path: &Path) -> io::Result<()> {
        self.0
            .request("workspace-changes/capture", json!({"path":path}))
            .await?;
        Ok(())
    }

    pub async fn finish(self, root: &Path, archive: &str, last_result: u64) -> io::Result<bool> {
        let recorded = self
            .0
            .request(
                "workspace-changes/finish",
                json!({
                    "root":root,"archive":archive,"lastResult":last_result,
                }),
            )
            .await?;
        recorded
            .as_bool()
            .ok_or_else(|| io::Error::other("Invalid workspace recorder response"))
    }

    pub async fn close(self) -> io::Result<()> {
        self.0
            .request("workspace-changes/close", Value::Null)
            .await?;
        Ok(())
    }
}
