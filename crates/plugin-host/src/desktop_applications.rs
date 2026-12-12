use crate::executor::Executor;
use serde_json::{Value, json};
use std::{io, path::Path};

const SOURCE: &str = concat!(
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("desktop-applications.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub enum DesktopFileAction {
    Applications,
    Reveal,
    Open(Option<String>),
}

impl DesktopFileAction {
    pub async fn run(self, executable: &Path, home: &Path, path: &Path) -> io::Result<Value> {
        if !path.is_absolute() || !path.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (operation, args) = match self {
            Self::Applications => ("applications", Value::Null),
            Self::Reveal => ("reveal", Value::Null),
            Self::Open(app) => {
                if app.as_ref().is_some_and(|s| {
                    s.is_empty() || s.len() > 512 || s.chars().any(char::is_control)
                }) {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                ("open", json!(app))
            }
        };
        let worker =
            Executor::open_desktop_plugin(SOURCE, executable, home, json!({"path":path})).await?;
        let response = worker.request(operation, args).await;
        worker.stop().await;
        response
    }
}
