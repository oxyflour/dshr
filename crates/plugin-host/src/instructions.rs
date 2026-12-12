use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::Executor;

const SOURCE: &str = concat!(
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("instructions.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub struct UpstreamInstructions(Executor);

impl UpstreamInstructions {
    pub async fn open(
        install: &Path,
        dsh_home: &Path,
        agents_home: &Path,
        config: Value,
    ) -> io::Result<Self> {
        let executor = Executor::open_source_with_env(
            SOURCE,
            install,
            Duration::from_secs(8),
            &[("DSH_HOME", dsh_home), ("DSH_AGENTS_HOME", agents_home)],
        )
        .await?;
        if let Err(error) = executor.request("instructions/open", config).await {
            executor.stop().await;
            return Err(error);
        }
        Ok(Self(executor))
    }

    pub async fn compose(
        &self,
        request: Value,
        mut access: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        self.0
            .request_payload("instructions/compose", request, Some(&mut access))
            .await
    }

    pub async fn close(&self) {
        self.0.stop().await;
    }
}
