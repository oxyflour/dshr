use crate::{executor::Executor, profile::ProfilePlan};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

const SOURCE: &str = concat!(
    include_str!("desktop-mcp-dispatch.mjs"),
    "\n",
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("desktop-mcp.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub struct DesktopMcpWorker(Executor);

impl DesktopMcpWorker {
    pub async fn open(executable: &Path, home: &Path, root: &str) -> io::Result<Self> {
        // Explicit plugin set. Profile edits may configure or remove a service,
        // but never supply code to load or replace the owner of a tool.
        let mounts = [
            ("system-prompt", "dsh-system-prompt", true),
            ("tools", "dsh-tools", true),
            ("tool-executor-native", "dsh-tool-executor-native", true),
            ("timeout-policy", "dsh-tool-call-timeout-policy", false),
            ("credentials", "dsh-credentials-local", false),
            ("attachment-local", "dsh-attachment-local", false),
            ("llm", "dsh-llm", false),
            ("llm-deepseek", "dsh-llm-deepseek-api-key", false),
            ("mcp-resources", "dsh-mcp-resources", false),
            ("mcp-manager", "dsh-mcp-manager", true),
        ];
        let entries = mounts
            .iter()
            .map(|(id, name, _)| json!({"id":id,"name":format!("@deepseek-ai/{name}")}))
            .collect();
        let plan = ProfilePlan::desktop_builtins(&home.join("official-desktop"), entries)?;
        let mut plugins = Vec::new();
        for (id, name, required) in mounts {
            let mut config = match plan.enabled_config(id, &format!("@deepseek-ai/{name}")) {
                Ok(value) => value.clone(),
                Err(_) if !required => continue,
                Err(error) => return Err(error),
            };
            if id == "attachment-local" {
                config["dshHome"] = json!(home);
            }
            if crate::tools::contains_expression(&config) {
                return Err(io::Error::other(format!(
                    "MCP 插件 {id} 配置含有不支持的表达式。"
                )));
            }
            plugins.push(json!({"name":name,"config":config}));
        }
        Executor::open_desktop_plugin(
            SOURCE,
            executable,
            &home.join("official-desktop"),
            json!({"root":root,"plugins":plugins}),
        )
        .await
        .map(Self)
    }

    pub async fn request(&self, args: Value, timeout: Duration) -> io::Result<Value> {
        self.0
            .request_adapter("mcp/request", "mcp/next", args, None, timeout)
            .await
    }
    pub async fn close(&self) {
        self.0.stop().await
    }
}
