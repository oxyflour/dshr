use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Executor;

const SOURCE: &str = concat!(
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("session-query.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

/// One original query instance. Keep it open to reuse its index and cursors.
pub struct UpstreamSessionQuery {
    executor: Executor,
}

impl UpstreamSessionQuery {
    pub async fn open(
        installation: &Path,
        config: Value,
        original_root: Option<(&Path, &str)>,
    ) -> io::Result<Self> {
        let executor = Executor::open_source(SOURCE, installation, Duration::from_secs(60)).await?;
        Self::activate(executor, config, original_root).await
    }

    pub async fn open_desktop(executable: &Path, config: Value) -> io::Result<Self> {
        let executor =
            Executor::open_desktop_source(SOURCE, executable, Duration::from_secs(60)).await?;
        Self::activate(executor, config, None).await
    }

    async fn activate(
        executor: Executor,
        config: Value,
        original_root: Option<(&Path, &str)>,
    ) -> io::Result<Self> {
        let original = original_root
            .map(|(root, compression)| json!({"root": root, "compression": compression}));
        let settings = json!({"config": config, "original": original});
        if let Err(error) = executor.request("query/activate", settings).await {
            executor.stop().await;
            return Err(error);
        }
        Ok(Self { executor })
    }

    pub async fn query(
        &mut self,
        request: Value,
        mut callback: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        self.executor
            .request_paged("query/execute", request, Some(&mut callback))
            .await
    }

    pub async fn close(self) {
        self.executor.stop().await;
    }
}
