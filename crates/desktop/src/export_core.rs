use super::{ExportRequest, ExportResult};
use base64::{Engine, engine::general_purpose::STANDARD};
use dshr_agent_core::InteractiveSessions;
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::json;
use std::{
    io::{self, Write},
    path::Path,
};

pub(crate) fn export(
    home: &Path,
    workspace: &Path,
    id: &str,
    request: ExportRequest,
) -> io::Result<ExportResult> {
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    if let ExportRequest::Command { input, attachments } = request {
        use crate::conversation::session_command_support::trim;
        let plan = ProfilePlan::desktop_builtins(
            &home.join("official-desktop"),
            vec![json!({"id":"session-log-download","name":"@deepseek-ai/dsh-session-log-export"})],
        )?;
        plan.enabled_config(
            "session-log-download",
            "@deepseek-ai/dsh-session-log-export",
        )?;
        let command = dshr_agent_core::new_id()?;
        let result = if !attachments.is_empty() {
            json!({"kind":"error","text":"/export does not accept attachments"})
        } else if trim(&input).is_empty() {
            json!({"kind":"success","text":"Session log download requested."})
        } else {
            json!({"kind":"error","text":"The Web /export command does not accept a path."})
        };
        let mut done = result.clone();
        done["commandId"] = json!(command);
        let execution = json!({"commandId":command,"result":result,"events":[
            {"type":"command/run","data":{"commandId":command,"name":"export","args":input,"source":{"kind":"user"}}},
            {"type":"command/done","data":done}
        ]});
        store.record_export_command(workspace, id, &execution, &input, !attachments.is_empty())?;
        return Ok(ExportResult::Command(result));
    }
    let root = store.committed_log(workspace, id)?;
    let mut logs = vec![json!({"header":root.header(),"events":root.events()})];
    let mut staged = if let ExportRequest::Save(path) = &request {
        for entry in store.compatibility_children(workspace, id)? {
            let log = store
                .compatibility_child_log(workspace, &entry.header)?
                .ok_or_else(|| io::Error::other("导出期间子会话已变化，请重试。"))?;
            logs.push(json!({"header":log.header(),"events":log.events()}));
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("保存位置无效。"))?;
        Some((tempfile::NamedTempFile::new_in(parent)?, path))
    } else {
        None
    };
    let mut markdown = Vec::new();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(dshr_plugin_host::export_desktop_session(
            dshr_agent_core::plugin_runtime(),
            &crate::compatibility_host::desktop_installation()?,
            home,
            logs,
            staged.is_none(),
            |data| {
                let bytes = STANDARD.decode(data).map_err(io::Error::other)?;
                match &mut staged {
                    Some((file, _)) => file.write_all(&bytes),
                    None => markdown.write_all(&bytes),
                }
            },
        ))?;
    if let Some((file, path)) = staged {
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(ExportResult::Saved)
    } else {
        Ok(ExportResult::Markdown(
            String::from_utf8(markdown).map_err(io::Error::other)?,
        ))
    }
}
