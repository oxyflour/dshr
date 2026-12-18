use serde_json::{Value, json};
use std::{io, path::Path};

pub enum DesktopFileAction {
    Applications,
    Reveal,
    Open(Option<String>),
}

impl DesktopFileAction {
    pub async fn run(
        self,
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        path: &Path,
    ) -> io::Result<Value> {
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
        let host = owner.acquire(executable, home).await?;
        host.request(
            "files/action",
            json!({"path":path,"operation":operation,"args":args}),
        )
        .await
    }
}
