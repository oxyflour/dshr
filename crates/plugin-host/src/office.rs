use std::{io, path::Path, sync::Arc, time::Duration};

use serde_json::{Value, json};

use crate::{Executor, ToolWorker};

pub struct OriginalOffice(Arc<Executor>);

impl OriginalOffice {
    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        settings: Value,
    ) -> io::Result<Self> {
        let worker =
            ToolWorker::for_desktop_scope(owner, executable, home, Duration::from_secs(180))?;
        let executor = worker.connect().await?;
        let opened = executor
            .request(
                "office/open",
                json!({
                    "settings":settings, "adapter":include_str!("office.mjs")
                }),
            )
            .await;
        if let Err(error) = opened {
            worker.shutdown().await;
            return Err(error);
        }
        Ok(Self(executor))
    }

    pub async fn execute(
        &self,
        args: Value,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
    ) -> io::Result<Value> {
        let call_id = args["callId"].clone();
        let mut result = self
            .0
            .request_on_caller(
                "office/execute",
                args,
                callback,
                Some(Duration::from_secs(180)),
            )
            .await?;
        if result["callId"] != call_id {
            return Err(io::Error::other(
                "Office tool result has a different call ID",
            ));
        }
        result
            .as_object_mut()
            .and_then(|result| result.remove("result"))
            .ok_or_else(|| io::Error::other("missing Office tool result"))
    }

    pub async fn close(self) {
        self.0.stop().await;
    }
}
