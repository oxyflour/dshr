use std::io;
use std::path::Path;
use std::time::Duration;

use dshr_agent_core::{Cancellation, DesktopMcp, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::compatibility_host::{Host, McpChannel, PluginsPage};

#[derive(Deserialize)]
struct Catalog {
    definitions: Vec<Definition>,
    instructions: Vec<String>,
}

#[derive(Deserialize)]
struct Definition {
    name: String,
    description: String,
    parameters: Value,
    output: Value,
    generation: u64,
}

const SCHEDULE_TOOLS: [&str; 4] = [
    "schedule_create",
    "schedule_list",
    "schedule_view",
    "schedule_edit",
];

pub(super) fn desktop_mcp(
    home: &Path,
    host: Option<McpChannel>,
    preset: Option<&str>,
    workspace: &Path,
    id: &str,
    cancellation: &Cancellation,
) -> io::Result<Option<DesktopMcp>> {
    let mut owned_host = None;
    let channel = match host.filter(|channel| !channel.is_closed()) {
        Some(host) => host,
        None if crate::delegation_preferences::mcp_available(home)? => {
            let (host, events) = Host::start(
                home.to_owned(),
                None,
                PluginsPage::Settings,
                Default::default(),
            )?;
            let channel = host.mcp_channel();
            owned_host = Some((host, events));
            channel
        }
        None => return Ok(None),
    };
    let catalog: Catalog = serde_json::from_value(channel.request(
        json!({"operation": "catalog", "preset": preset, "session": id, "workspace": workspace,
            "includeSchedule": channel.includes_schedule()}),
        Some(Duration::from_secs(30)),
        cancellation,
    )?)?;
    if catalog.definitions.is_empty() {
        return Ok(None);
    }
    let mut generations = std::collections::HashMap::new();
    let definitions = catalog
        .definitions
        .into_iter()
        .map(|tool| {
            let supported = dshr_plugin_host::is_mcp_tool(&tool.name)
                || (channel.includes_schedule() && SCHEDULE_TOOLS.contains(&tool.name.as_str()));
            if !supported
                || !tool.parameters.is_object()
                || generations
                    .insert(tool.name.clone(), tool.generation)
                    .is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "无效的官方桌面工具目录",
                ));
            }
            Ok((
                ToolDefinition {
                    name: tool.name.into(),
                    description: tool.description,
                    input_schema: tool.parameters,
                },
                tool.output,
            ))
        })
        .collect::<io::Result<_>>()?;
    let preset = preset.map(str::to_owned);
    let workspace = workspace.to_owned();
    let id = id.to_owned();
    Ok(Some(DesktopMcp::new(
        definitions,
        catalog.instructions,
        preset.clone(),
        move |session, call, root_call_id, model, signal| {
            let _keep_host_alive = &owned_host;
            if session.root != id || session.workspace != workspace {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "官方工具请求超出当前会话",
                ));
            }
            let generation = generations.get(&call.name).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "官方工具不在已发布的目录中",
                )
            })?;
            channel.request(
                json!({
                    "operation": "execute", "preset": preset, "rootSession": id,
                    "session": session.id, "workspace": workspace,
                    "parentSession": session.parent, "delegationDepth": session.delegation_depth,
                    "name": call.name, "callId": call.id, "rootCallId": root_call_id,
                    "includeSchedule": channel.includes_schedule(),
                    "arguments": call.arguments, "generation": generation, "modelSelection": model,
                }),
                None,
                signal,
            )
        },
    )))
}
