use crate::desktop_shared::DesktopShared;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

pub struct DesktopFileSearch {
    host: tokio::sync::RwLock<Option<Arc<DesktopShared>>>,
    id: String,
    directory: PathBuf,
    config: Value,
}

impl DesktopFileSearch {
    pub async fn open(
        owner: crate::PluginRuntime,
        executable: &Path,
        profile: &Path,
        directory: &Path,
        config: Value,
    ) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if crate::tools::contains_expression(&config) {
            return Err(io::Error::other("文件引用配置含有不支持的表达式。"));
        }
        Ok(Self {
            host: tokio::sync::RwLock::new(Some(
                owner.acquire(executable, profile).await?,
            )),
            id: NEXT.fetch_add(1, Ordering::Relaxed).to_string(),
            directory: directory.to_owned(),
            config,
        })
    }

    pub async fn list(&self, query: &str) -> io::Result<Value> {
        let active = self.host.read().await;
        let host = active.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        host.request(
            "files/list",
            json!({"id":self.id,"directory":self.directory,"config":self.config,"query":query}),
        )
        .await
    }

    pub async fn close(&self) {
        if let Some(host) = self.host.write().await.take() {
            host.dispose("files/close", json!({"id":self.id}));
        }
    }
}

impl Drop for DesktopFileSearch {
    fn drop(&mut self) {
        if let Some(host) = self.host.get_mut().take() {
            host.dispose("files/close", json!({"id":self.id}));
        }
    }
}
