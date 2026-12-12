use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};
use std::time::{Duration, Instant};

use dshr_agent_core::{Cancellation, DesktopMcp, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::compatibility_host::{McpChannel, desktop_installation};
use crate::delegation_preferences::{Revision, ScheduleSchema, TurnServices};

/// The residual settings surface still starts a server fleet. Keep it exclusive
/// with Core leases until the subprocess has actually exited, including on reopen.
#[derive(Clone, Default)]
pub(super) struct Owners {
    fleet: Arc<RwLock<()>>,
    current: Arc<Mutex<Option<McpChannel>>>,
}

enum Owner {
    Core(OwnedRwLockReadGuard<()>),
    Attached(McpChannel),
}

impl Owners {
    pub(super) fn publish(&self, channel: Option<McpChannel>) {
        *self.current.lock().expect("MCP owner") = channel;
    }

    pub(super) fn enter_sidebar(&self, stop: &Cancellation) -> io::Result<tokio::sync::OwnedRwLockWriteGuard<()>> {
        loop {
            stop.check()?;
            if let Ok(exclusive) = self.fleet.clone().try_write_owned() {
                return Ok(exclusive);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn acquire(&self, signal: &Cancellation) -> io::Result<Owner> {
        loop {
            signal.check()?;
            {
                let current = self.current.lock().expect("MCP owner");
                if let Some(channel) = current.as_ref() {
                    if channel.is_closed() {
                        return Err(io::ErrorKind::BrokenPipe.into());
                    }
                    return Ok(Owner::Attached(channel.clone()));
                }
                if let Ok(lease) = self.fleet.clone().try_read_owned() {
                    return Ok(Owner::Core(lease));
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn fleet_handover_waits_for_last_user_and_supports_cancellation() -> io::Result<()> {
    let owners = Owners::default();
    let live = Cancellation::default();
    let first = owners.acquire(&live)?;
    let second = owners.acquire(&live)?;
    assert!(matches!((&first, &second), (Owner::Core(_), Owner::Core(_))));
    drop(first);
    let timeout = || Cancellation::with_timeout(Duration::from_millis(10));
    assert!(owners.enter_sidebar(&timeout()?).is_err());
    drop(second);
    let sidebar = owners.enter_sidebar(&live)?;
    assert!(owners.acquire(&timeout()?).is_err());
    assert!(owners.enter_sidebar(&timeout()?).is_err());
    drop(sidebar);
    assert!(matches!(owners.acquire(&live)?, Owner::Core(_)));
    Ok(())
}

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
        schema: ScheduleSchema,
        manager: Option<Manager>,
    },
    Plugin(tokio::sync::mpsc::UnboundedSender<Request>),
}

struct Manager(Box<Backend>);

impl Manager {
    fn request(
        &self,
        mut args: Value,
        timeout: Option<Duration>,
        signal: &Cancellation,
    ) -> io::Result<Value> {
        args["includeSchedule"] = json!(false);
        self.0.request(args, timeout, signal)
    }
}

impl Backend {
    fn open(home: &Path, root: &str, lease: OwnedRwLockReadGuard<()>) -> io::Result<Self> {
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
                let _lease = lease;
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
        if let Self::Schedule {
            source,
            manager,
            schema,
        } = self
        {
            let Some(manager) = manager else {
                return source.schedule(*schema, args, signal);
            };
            if args["operation"] == "catalog" {
                let mut catalog = source.schedule(*schema, args.clone(), signal)?;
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
            return source.schedule(*schema, args, signal);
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

#[cfg(test)]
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
        None if crate::delegation_preferences::mcp_available(home)? => {
            let Owner::Core(lease) = Owners::default().acquire(cancellation)? else {
                unreachable!()
            };
            Backend::open(home, id, lease)?
        }
        None => return Ok(None),
    };
    bind(channel, None, preset, workspace, id, cancellation)
}

pub(super) fn turn(
    home: &Path,
    services: TurnServices,
    owners: &Owners,
    source: Option<crate::stock_turn::ToolSource>,
    preset: Option<&str>,
    workspace: &Path,
    id: &str,
    cancellation: &Cancellation,
) -> io::Result<Option<DesktopMcp>> {
    services.revision.check()?;
    let backend = if services.manager {
        Some(match owners.acquire(cancellation)? {
            Owner::Core(lease) => Backend::open(home, id, lease)?,
            Owner::Attached(channel) => Backend::Shared(channel),
        })
    } else {
        None
    };
    let Some((source, schema)) = source.zip(services.schedule) else {
        return match backend {
            Some(channel) => bind(
                channel,
                Some(services.revision),
                preset,
                workspace,
                id,
                cancellation,
            ),
            None => Ok(None),
        };
    };
    let manager = backend.map(|backend| Manager(Box::new(backend)));
    bind(
        Backend::Schedule {
            source,
            manager,
            schema,
        },
        Some(services.revision),
        preset,
        workspace,
        id,
        cancellation,
    )
}

fn bind(
    channel: Backend,
    revision: Option<Revision>,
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
    if let Some(revision) = &revision {
        revision.check()?;
    }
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
            if let Some(revision) = &revision {
                revision.check()?;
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

#[cfg(test)]
#[test]
#[ignore = "requires locked Windows Desktop and node"]
fn installed_mcp_image_projection_without_host() -> io::Result<()> {
    use std::fs;
    let root = tempfile::tempdir()?;
    let home = root.path();
    let profile = home.join("official-desktop/profiles/desktop");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat/test-mcp-server.mjs");
    fs::create_dir_all(&profile)?;
    fs::write(
        profile.join("cordis.patch.yml"),
        serde_json::to_vec(&json!([{"id":"mcp-manager","config":{"servers":{
            "fixture":{"transport":"stdio","command":"node","args":[script],"enabled":true}
        }}}]))?,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let worker = runtime.block_on(dshr_plugin_host::DesktopMcp::open(
        dshr_agent_core::plugin_runtime(),
        &desktop_installation()?,
        home,
        "root",
    ))?;
    let request = |args| runtime.block_on(worker.request(args, Duration::from_secs(15)));
    let catalog = request(json!({"operation":"catalog","session":"root","preset":"standard"}))?;
    let name = "mcp__fixture__image";
    let generation = catalog["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .expect("MCP image registration")["generation"]
        .clone();
    let image = |model| {
        request(json!({
            "operation":"execute","session":"root","rootSession":"root","workspace":home,
            "preset":"standard","callId":model,"name":name,"generation":generation,"arguments":"{}",
            "modelSelection":{"provider":"deepseek-official","model":model}
        }))
    };
    let denied = image("deepseek-v4-pro")?;
    assert!(
        denied["content"]
            .to_string()
            .contains("does not declare image input"),
        "{}",
        denied["content"][1]["text"]
    );
    let admitted = image("deepseek-flash")?;
    assert_eq!(
        admitted["content"][1]["type"], "image",
        "{}",
        admitted["content"][1]["text"]
    );
    assert!(
        admitted["content"][1]["attachment"]["attachmentId"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    runtime.block_on(worker.close());
    assert!(!home.join("sessions").exists());
    assert!(!home.join("compat-runtime").exists());
    Ok(())
}
