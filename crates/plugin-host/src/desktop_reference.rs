use crate::executor::Executor;
use serde_json::{Value, json};
use std::{io, path::Path};

const SOURCE: &str = concat!(
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("desktop-reference.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub struct DesktopFileSearch(Executor);

impl DesktopFileSearch {
    pub async fn open(
        executable: &Path,
        profile: &Path,
        directory: &Path,
        config: Value,
    ) -> io::Result<Self> {
        if crate::tools::contains_expression(&config) {
            return Err(io::Error::other("文件引用配置含有不支持的表达式。"));
        }
        Executor::open_desktop_plugin(
            SOURCE,
            executable,
            profile,
            json!({"directory":directory,"config":config}),
        )
        .await
        .map(Self)
    }

    pub async fn list(&self, query: &str) -> io::Result<Value> {
        self.0.request("files/list", json!(query)).await
    }
    pub async fn close(&self) {
        self.0.stop().await
    }
}
