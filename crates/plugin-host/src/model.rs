use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::executor::{Callback, Executor};

const SOURCE: &str = concat!(
    include_str!("model.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub struct CompatModelWorker(Executor);

impl CompatModelWorker {
    pub async fn open(
        installation: &Path,
        home: Option<&Path>,
        credential: Option<&OsStr>,
        config: Value,
    ) -> io::Result<Self> {
        Executor::open_model_source(SOURCE, installation, home, credential, config)
            .await
            .map(Self)
    }

    pub async fn metadata(&self) -> io::Result<Value> {
        self.0.request("model/info", Value::Null).await
    }

    pub async fn stream(&self, request: Value, callback: &mut Callback<'_>) -> io::Result<Value> {
        self.0
            .request_payload_with_timeout(
                "model/stream",
                request,
                Some(callback),
                Duration::from_secs(300),
            )
            .await
    }

    pub async fn close(&self) {
        self.0.stop().await;
    }
}
