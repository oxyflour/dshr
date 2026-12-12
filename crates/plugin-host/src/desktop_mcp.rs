use crate::desktop_profile::{DesktopProfile, Registration};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

pub struct DesktopMcp {
    profile: DesktopProfile,
    root: String,
}

impl DesktopMcp {
    pub async fn open(executable: &Path, home: &Path, root: &str) -> io::Result<Self> {
        let plugin = Registration::pinned;
        let grants = [
            plugin("system-prompt", "@deepseek-ai/dsh-system-prompt", true),
            plugin("tools", "@deepseek-ai/dsh-tools", true),
            plugin(
                "tool-executor-native",
                "@deepseek-ai/dsh-tool-executor-native",
                true,
            ),
            plugin(
                "timeout-policy",
                "@deepseek-ai/dsh-tool-call-timeout-policy",
                false,
            ),
            plugin("credentials", "@deepseek-ai/dsh-credentials-local", false),
            plugin(
                "attachment-local",
                "@deepseek-ai/dsh-attachment-local",
                false,
            )
            .with_config(json!({"dshHome":home})),
            plugin("llm", "@deepseek-ai/dsh-llm", false),
            plugin(
                "llm-deepseek",
                "@deepseek-ai/dsh-llm-deepseek-api-key",
                false,
            ),
            plugin("mcp-resources", "@deepseek-ai/dsh-mcp-resources", false),
            plugin("mcp-manager", "@deepseek-ai/dsh-mcp-manager", true),
        ];
        let profile = DesktopProfile::acquire(
            executable,
            home,
            &grants,
            &["tools", "systemPrompt", "mcpManager"],
        )
        .await?;
        Ok(Self {
            profile,
            root: root.to_owned(),
        })
    }

    pub async fn request(&self, args: Value, timeout: Duration) -> io::Result<Value> {
        self.profile
            .request(
                "tools/request",
                json!({"root": self.root, "request":args}),
                timeout,
            )
            .await
    }

    pub async fn close(self) {
        let _ = self.profile.close().await;
    }
}
