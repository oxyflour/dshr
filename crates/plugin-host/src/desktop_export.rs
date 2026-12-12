use crate::{executor::Executor, profile::ProfilePlan};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

const SOURCE: &str = concat!(
    include_str!("desktop-plugin.mjs"),
    "\n",
    include_str!("desktop-export.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

/// One locked formatter per explicit export. Only Rust can publish the file.
pub async fn export_desktop_session(
    executable: &Path,
    home: &Path,
    logs: Vec<Value>,
    markdown: bool,
    mut chunk: impl FnMut(&str) -> io::Result<()> + Send,
) -> io::Result<()> {
    let profile = home.join("official-desktop");
    let plan = ProfilePlan::desktop_builtins(
        &profile,
        vec![
            json!({"id":"session-log-download","name":"@deepseek-ai/dsh-session-log-export","config":{"compressionLevel":1}}),
            json!({"id":"attachment-local","name":"@deepseek-ai/dsh-attachment-local"}),
        ],
    )?;
    let options = plan.enabled_config(
        "session-log-download",
        "@deepseek-ai/dsh-session-log-export",
    )?;
    let level = options["compressionLevel"]
        .as_u64()
        .filter(|n| *n <= 9)
        .ok_or_else(|| io::Error::other("会话导出压缩级别无效。"))?;
    let mut attachment = Value::Null;
    if !markdown {
        attachment = plan
            .enabled_config("attachment-local", "@deepseek-ai/dsh-attachment-local")?
            .clone();
        attachment["dshHome"] = json!(home);
        if crate::tools::contains_expression(&attachment) {
            return Err(io::Error::other("附件配置含有不支持的表达式。"));
        }
    }
    let worker = Executor::open_desktop_plugin(
        SOURCE,
        executable,
        &profile,
        json!({"attachment":attachment}),
    )
    .await?;
    let result = worker
        .request_on_caller(
            "session/export",
            json!({"markdown":markdown,"logs":logs,"level":level}),
            &mut |op, data| {
                let part = data
                    .as_str()
                    .filter(|_| op == "export/chunk")
                    .ok_or_else(|| io::Error::other("会话导出数据无效。"))?;
                chunk(part)?;
                Ok(Value::Null)
            },
            Some(Duration::from_secs(180)),
        )
        .await;
    worker.stop().await;
    if result? != true {
        return Err(io::Error::other("会话导出未完成。"));
    }
    Ok(())
}
