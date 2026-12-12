use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::Executor;

const SOURCE: &str = concat!(
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("attachments.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub struct UpstreamAttachments {
    executor: Executor,
}

impl UpstreamAttachments {
    pub async fn open(
        installation: &Path,
        store: &Value,
        provider: &Value,
    ) -> io::Result<(Self, Value)> {
        let executor = Executor::open_source(SOURCE, installation, Duration::from_secs(60)).await?;
        Self::open_store(executor, store, provider).await
    }

    pub async fn open_desktop(
        executable: &Path,
        store: &Value,
        provider: &Value,
    ) -> io::Result<(Self, Value)> {
        let executor =
            Executor::open_desktop_source(SOURCE, executable, Duration::from_secs(60)).await?;
        Self::open_store(executor, store, provider).await
    }

    async fn open_store(
        executor: Executor,
        store: &Value,
        provider: &Value,
    ) -> io::Result<(Self, Value)> {
        let settings = json!({"store": store, "provider": provider});
        let limits = match executor.request("attachments/open", settings).await {
            Ok(limits) => limits,
            Err(error) => {
                executor.stop().await;
                return Err(error);
            }
        };
        Ok((Self { executor }, limits))
    }

    pub async fn save(&self, paths: &[PathBuf]) -> io::Result<Vec<Value>> {
        let result = self
            .executor
            .request_payload("attachments/save", json!(paths), None)
            .await?;
        serde_json::from_value(result).map_err(io::Error::from)
    }

    pub async fn stage(
        &self,
        path: &Path,
        checkpoint: impl FnMut() -> io::Result<()> + Send,
    ) -> io::Result<Value> {
        let mut checkpoint = checkpoint;
        self.executor
            .request_payload(
                "attachments/stage",
                json!({"path": path}),
                Some(&mut |operation, _| {
                    if operation != "attachments/checkpoint" {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid attachment worker callback",
                        ));
                    }
                    checkpoint().map(|()| Value::Null)
                }),
            )
            .await
    }

    pub async fn save_image(
        &self,
        name: &str,
        media_type: &str,
        base64: &str,
    ) -> io::Result<Value> {
        self.executor
            .request_payload(
                "attachments/save-image",
                json!({"name": name, "mediaType": media_type, "data": base64}),
                None,
            )
            .await
    }

    pub async fn project(&self, model: &str, block: &Value) -> io::Result<Value> {
        self.executor
            .request_paged(
                "attachments/project",
                json!({"model": model, "block": block}),
                None,
            )
            .await
    }

    pub async fn price_images(&self, model: &str, blocks: &[&Value]) -> io::Result<Vec<u64>> {
        let value = self
            .executor
            .request_payload(
                "attachments/price-images",
                json!({"model": model, "blocks": blocks}),
                None,
            )
            .await?;
        serde_json::from_value(value).map_err(io::Error::from)
    }

    pub async fn close(&self) {
        self.executor.stop().await;
    }
}
