use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use dshr_agent_core::{Cancellation, DesktopMcp, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::compatibility_host::{McpChannel, desktop_installation};

struct Request {
    args: Value,
    deadline: Instant,
    signal: Cancellation,
    result: std::sync::mpsc::Sender<io::Result<Value>>,
}

enum Backend {
    Shared(McpChannel),
    Schedule {
        source: crate::stock_turn::ToolSource,
        manager: Option<Manager>,
    },
    Plugin(tokio::sync::mpsc::UnboundedSender<Request>),
}

struct Manager {
    home: std::path::PathBuf,
    revision: String,
    backend: Box<Backend>,
}

impl Manager {
    fn request(
        &self,
        mut args: Value,
        timeout: Option<Duration>,
        signal: &Cancellation,
    ) -> io::Result<Value> {
        signal.check()?;
        if crate::stock_turn::profile(&self.home, args["preset"].as_str())
            .and_then(|profile| profile.mcp_patch)
            .as_ref()
            != Some(&self.revision)
        {
            return Err(io::Error::other("MCP 配置已变化，请重新发起回合。"));
        }
        args["includeSchedule"] = json!(false);
        self.backend.request(args, timeout, signal)
    }
}

impl Backend {
    fn open(home: &Path, root: &str) -> io::Result<Self> {
        let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel::<Request>();
        let executable = desktop_installation()?;
        let home = home.to_owned();
        let root = root.to_owned();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("dshr-mcp".into())
            .spawn(move || runtime.block_on(async move {
                let Some(first) = requests.recv().await else { return };
                let open = dshr_plugin_host::DesktopMcp::open(dshr_agent_core::plugin_runtime(), &executable, &home, &root);
                let worker = tokio::select! {
                    () = first.signal.cancelled() => return,
                    result = tokio::time::timeout_at(first.deadline.into(), open) => {
                        match result.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())) {
                            Ok(worker) => worker,
                            Err(error) => {
                                let _ = first.result.send(Err(error));
                                return;
                            }
                        }
                    }
                };
                let mut next = Some(first);
                while let Some(Request { args, deadline, signal, result }) = next {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let response = tokio::select! {
                        biased;
                        () = signal.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                        () = tokio::time::sleep_until(deadline.into()) => Err(io::ErrorKind::TimedOut.into()),
                        response = worker.request(args, remaining), if !remaining.is_zero() => {
                            response.and_then(|value| {
                                if value.is_null() {
                                    Err(io::Error::other("MCP 工具不可用"))
                                } else {
                                    Ok(value)
                                }
                            })
                        }
                    };
                    let _ = result.send(response);
                    next = requests.recv().await;
                }
                worker.close().await;
            }))?;
        Ok(Self::Plugin(sender))
    }

    fn includes_schedule(&self) -> bool {
        matches!(self, Self::Schedule { .. })
            || matches!(self,Self::Shared(channel) if channel.includes_schedule())
    }

    fn request(
        &self,
        args: Value,
        timeout: Option<Duration>,
        signal: &Cancellation,
    ) -> io::Result<Value> {
        if let Self::Schedule { source, manager } = self {
            let Some(manager) = manager else {
                return source.schedule(args, signal);
            };
            if args["operation"] == "catalog" {
                let mut catalog = source.schedule(args.clone(), signal)?;
                let mut live = manager.request(args, timeout, signal)?;
                for field in ["definitions", "instructions"] {
                    let rows = live[field]
                        .as_array_mut()
                        .ok_or(io::ErrorKind::InvalidData)?;
                    catalog[field]
                        .as_array_mut()
                        .ok_or(io::ErrorKind::InvalidData)?
                        .append(rows);
                }
                return Ok(catalog);
            }
            if args["name"]
                .as_str()
                .is_some_and(dshr_plugin_host::is_mcp_tool)
            {
                return manager.request(args, timeout, signal);
            }
            return source.schedule(args, signal);
        }
        if let Self::Shared(channel) = self {
            return channel.request(args, timeout, signal);
        }
        signal.check()?;
        let Self::Plugin(sender) = self else {
            unreachable!()
        };
        let (result, response) = std::sync::mpsc::channel();
        let closed = || io::Error::new(io::ErrorKind::BrokenPipe, "MCP 插件已关闭");
        let deadline = Instant::now() + timeout.unwrap_or(Duration::from_secs(3600));
        sender
            .send(Request {
                args,
                deadline,
                signal: signal.clone(),
                result,
            })
            .map_err(|_| closed())?;
        loop {
            signal.check()?;
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match response.recv_timeout(Duration::from_millis(35)) {
                Ok(result) => return result,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(closed()),
            }
        }
    }
}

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
    let channel = match host.filter(|channel| !channel.is_closed()) {
        Some(host) => Backend::Shared(host),
        None if crate::delegation_preferences::mcp_available(home)? => Backend::open(home, id)?,
        None => return Ok(None),
    };
    bind(channel, preset, workspace, id, cancellation)
}

pub(super) fn stock(
    home: &Path,
    profile: crate::stock_turn::Profile,
    source: crate::stock_turn::ToolSource,
    preset: Option<&str>,
    workspace: &Path,
    id: &str,
    cancellation: &Cancellation,
) -> io::Result<Option<DesktopMcp>> {
    let manager = profile
        .mcp_patch
        .map(|revision| -> io::Result<_> {
            Ok(Manager {
                home: home.to_owned(),
                revision,
                backend: Box::new(Backend::open(home, id)?),
            })
        })
        .transpose()?;
    bind(
        Backend::Schedule { source, manager },
        preset,
        workspace,
        id,
        cancellation,
    )
}

fn bind(
    channel: Backend,
    preset: Option<&str>,
    workspace: &Path,
    id: &str,
    cancellation: &Cancellation,
) -> io::Result<Option<DesktopMcp>> {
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
