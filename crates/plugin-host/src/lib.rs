//! Rust-owned lifecycle for native plugins and their DSH compatibility executors.

mod attachments;
mod code_highlight;
mod desktop_environment;
mod executor;
pub use code_highlight::{
    CodeDiffKind, CodeDiffRow, CodeSpan, DesktopCodeHighlighter, code_diff_lines, decode_diff,
    decode_syntax,
};
pub use desktop_environment::{DesktopProviderEnvironment, desktop_provider_environment};
mod workspace_changes;
pub use workspace_changes::OriginalWorkspaceRecorder;
mod workspace_dependency_tool;
pub use workspace_dependency_tool::execute_workspace_dependency_tool;
mod office;
pub use office::OriginalOffice;
mod desktop_graph;
mod desktop_leases;
mod desktop_shared;
mod files;
mod human_commands;
mod instructions;
mod mcp;
pub use desktop_shared::PluginRuntime;
mod desktop_applications;
pub use desktop_applications::DesktopFileAction;
mod desktop_reference;
pub use desktop_reference::DesktopFileSearch;
mod desktop_export;
pub use desktop_export::export_desktop_session;
mod desktop_profile;
pub use desktop_profile::session_remote;
pub use desktop_profile::{DesktopPackageChange, DesktopRegistrations, DesktopRemote};
pub use desktop_shared::DesktopStream;
mod turn_bindings;
pub use turn_bindings::TurnBindings;
mod desktop_mcp;
pub use desktop_mcp::DesktopMcp;
mod desktop_schedule;
pub use desktop_schedule::DesktopSchedule;
mod model;
mod persistence;
pub mod profile;
mod session_query;
mod settings;
mod shared_profile;
mod shared_transport;
mod shell;
mod skills;
mod team;
mod title;
mod tools;
mod web;
pub use attachments::UpstreamAttachments;
pub use executor::{
    ToolWorker, register_embedded_node_worker, tool_worker_environment, with_process_spawn,
};
pub const ASAR_VFS_SOURCE: &str = include_str!("asar-vfs.mjs");
pub use files::UpstreamFileTools;
pub use human_commands::{HumanCommandExecutor, execute_human_command, feedback_telemetry_config};
pub use instructions::UpstreamInstructions;
pub use mcp::{MCP_RESOURCE_TOOLS, McpSettings, UpstreamMcp, is_mcp_tool};
pub use model::CompatModelWorker;
pub use persistence::UpstreamPersistence;
pub use session_query::UpstreamSessionQuery;
pub use settings::{PROFILE_MANAGEMENT_SCHEMA, execute_profile_admin};
pub use shared_profile::SharedProfile;
pub use shell::{DesktopShellConfig, JOB_TOOLS, ShellAclBackend, ShellSettings, UpstreamShell};
pub use skills::UpstreamSkills;
pub use team::UpstreamTeam;
pub use title::TitleProviderSettings;
pub use tools::{ToolChainSettings, literal_config as literal_tool_config, validate_todo_event};
pub use web::{DesktopWebAuth, DesktopWebConfig, UpstreamWeb, WEB_TOOLS, WebSettings};

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cordis_core::service::ServicePublication;
use cordis_core::{Context, FiberHandle, FiberState, InjectSpec, Plugin, PreparedPlugin, Service};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use executor::Executor;
use tools::{ToolChain, ToolService};

#[derive(Clone, Copy)]
pub enum TitleChange<'a> {
    Rename(&'a str),
    Refresh,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TitleSettings {
    fallback_max_words: usize,
    fallback_max_bytes: usize,
    max_title_bytes: usize,
}

impl TitleSettings {
    pub fn desktop_profile(home: &Path) -> io::Result<Option<Self>> {
        const TITLE: (&str, &str) = ("session-title", "@deepseek-ai/dsh-session-title");
        let patch = home.join("profiles/desktop/cordis.patch.yml");
        let entries = profile::local_builtin_overrides(&patch, &[TITLE])?;
        let Some(entry) = entries.iter().rev().find(|entry| entry["id"] == TITLE.0) else {
            return Ok(None);
        };
        if entry["name"] != TITLE.1 || entry["disabled"] == true {
            return Ok(None);
        }
        let settings = match entry.get("config") {
            None => Self::default(),
            Some(config) => Self::from_config(config)?,
        };
        Ok(Some(settings))
    }

    pub fn from_config(value: &Value) -> io::Result<Self> {
        let settings = Self::deserialize(value).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("session-title config: {error}"),
            )
        })?;
        UpstreamTitle.prepare(settings)
    }

    pub fn max_title_bytes(self) -> usize {
        self.max_title_bytes
    }

    pub fn fallback_limits(self) -> (usize, usize) {
        (self.fallback_max_words, self.fallback_max_bytes)
    }
}

impl Default for TitleSettings {
    fn default() -> Self {
        Self {
            fallback_max_words: 5,
            fallback_max_bytes: 40,
            max_title_bytes: 80,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Dependency {
    Sessions,
    Projections,
    Agents,
}

impl Dependency {
    pub const ALL: [Self; 3] = [Self::Sessions, Self::Projections, Self::Agents];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sessions => Sessions::NAME,
            Self::Projections => Projections::NAME,
            Self::Agents => Agents::NAME,
        }
    }
}

struct Sessions;
impl Service for Sessions {
    const NAME: &'static str = "sessions";
}
struct Projections;
impl Service for Projections {
    const NAME: &'static str = "sessionProjections";
}
struct Agents;
impl Service for Agents {
    const NAME: &'static str = "agents";
}

struct Node(Arc<Executor>);
impl Service for Node {
    const NAME: &'static str = "dshExecutor";
}

struct TitleService {
    executor: Arc<Executor>,
    generation: u64,
}
impl Service for TitleService {
    const NAME: &'static str = "sessionTitle";
}

struct UpstreamTitle;

impl Plugin for UpstreamTitle {
    type Config = TitleSettings;
    type Input = TitleSettings;
    type PrepareError = io::Error;
    type ApplyError = io::Error;

    fn prepare(&self, settings: TitleSettings) -> io::Result<TitleSettings> {
        if settings.fallback_max_words == 0
            || settings.fallback_max_bytes == 0
            || settings.fallback_max_bytes > settings.max_title_bytes
            || [
                settings.fallback_max_words,
                settings.fallback_max_bytes,
                settings.max_title_bytes,
            ]
            .iter()
            .any(|value| *value as u64 >= 1 << 53)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid session-title size limits",
            ));
        }
        Ok(settings)
    }

    fn inject(&self) -> InjectSpec {
        Dependency::ALL.iter().fold(
            InjectSpec::none().require(Node::NAME),
            |spec, dependency| spec.require(dependency.name()),
        )
    }

    async fn apply(&self, ctx: Context, settings: &TitleSettings) -> io::Result<()> {
        let executor = ctx
            .try_service::<Node>()
            .map_err(io::Error::other)?
            .0
            .clone();
        let receipt = executor
            .request("activate", json!({"config": settings}))
            .await?;
        let generation = receipt["generation"]
            .as_u64()
            .ok_or_else(|| io::Error::other("missing executor generation"))?;
        let cleanup = executor.clone();
        let _cleanup = ctx
            .effect(move || async move {
                if cleanup.is_alive().await
                    && cleanup
                        .request("deactivate", json!({"generation": generation}))
                        .await
                        .is_err()
                {
                    cleanup.stop().await;
                }
            })
            .map_err(io::Error::other)?;
        let _publication = ctx
            .provide(Arc::new(TitleService {
                executor,
                generation,
            }))
            .map_err(io::Error::other)?;
        Ok(())
    }
}

/// Uses a Core-owned Cordis scope and the desired provider set. A reconnected executor starts a fresh generation.
pub struct PluginHost {
    root: Context,
    worker: Arc<ToolWorker>,
    private_worker: bool,
    wanted: BTreeSet<Dependency>,
    executor: Option<Arc<Executor>>,
    publication: Option<ServicePublication<Node>>,
    sessions: Option<ServicePublication<Sessions>>,
    projections: Option<ServicePublication<Projections>>,
    agents: Option<ServicePublication<Agents>>,
    title: Option<FiberHandle>,
    tool_chain: Option<FiberHandle>,
    tool_session: Option<ToolSessionCursor>,
}

struct ToolSessionCursor {
    service: Arc<ToolService>,
    header: Arc<Value>,
    next: usize,
}

pub struct PreparedTodo {
    cursor: ToolSessionCursor,
    request: Value,
    prepare_ms: Option<[f64; 2]>,
}

impl PluginHost {
    pub fn new(root: Context, installation: &Path, timeout: Duration) -> Self {
        Self::build(root, Arc::new(ToolWorker::new(installation, timeout)), true)
    }

    pub fn for_title_provider(
        root: Context,
        installation: &Path,
        settings: &TitleProviderSettings,
    ) -> Self {
        Self::build(
            root,
            Arc::new(ToolWorker::for_title_provider(
                installation,
                settings.timeout(),
                settings.api_key_env(),
            )),
            true,
        )
    }

    pub fn for_desktop_title_provider(
        root: Context,
        executable: &Path,
        settings: &TitleProviderSettings,
        key: Option<String>,
    ) -> io::Result<Self> {
        let worker = ToolWorker::for_desktop_title_provider(
            executable,
            settings.timeout(),
            settings.api_key_env(),
            key,
        )?;
        Ok(Self::build(root, Arc::new(worker), true))
    }

    pub fn with_tool_worker(root: Context, worker: Arc<ToolWorker>) -> Self {
        Self::build(root, worker, false)
    }

    fn build(root: Context, worker: Arc<ToolWorker>, private_worker: bool) -> Self {
        // Each activation has independent publications, even when two turns
        // mount the same providers concurrently on the application root.
        let root = [
            Sessions::NAME,
            Projections::NAME,
            Agents::NAME,
            Node::NAME,
            TitleService::NAME,
            ToolService::NAME,
        ]
        .into_iter()
        .fold(root, |scope, name| scope.with_isolated_service(name));
        Self {
            root,
            worker,
            private_worker,
            wanted: BTreeSet::new(),
            executor: None,
            publication: None,
            sessions: None,
            projections: None,
            agents: None,
            title: None,
            tool_chain: None,
            tool_session: None,
        }
    }

    pub async fn connect(&mut self) -> io::Result<()> {
        self.refresh().await?;
        if self.executor.is_some() {
            return Ok(());
        }
        let names: Vec<_> = self
            .wanted
            .iter()
            .map(|dependency| dependency.name())
            .collect();
        let executor = self.worker.connect_with_dependencies(&names).await?;
        for dependency in self.wanted.clone() {
            self.publish(dependency)?;
        }
        self.publication = Some(
            self.root
                .provide(Arc::new(Node(executor.clone())))
                .map_err(io::Error::other)?,
        );
        self.executor = Some(executor);
        self.settle().await?;
        Ok(())
    }

    pub async fn set_dependency(
        &mut self,
        dependency: Dependency,
        enabled: bool,
    ) -> io::Result<()> {
        self.refresh().await?;
        if self.wanted.contains(&dependency) == enabled {
            return Ok(());
        }
        if enabled {
            if let Some(executor) = &self.executor {
                executor
                    .request("load", json!({"service": dependency.name()}))
                    .await?;
                self.publish(dependency)?;
            }
            self.wanted.insert(dependency);
        } else {
            self.wanted.remove(&dependency);
            self.withdraw(dependency)?;
            // Revoke dependent Fibers before detaching the underlying JS service.
            self.settle().await?;
            if let Some(executor) = &self.executor {
                executor
                    .request("unload", json!({"service": dependency.name()}))
                    .await?;
            }
        }
        self.settle().await?;
        Ok(())
    }

    pub async fn mount_title(&mut self) -> io::Result<()> {
        self.mount_title_configured(TitleSettings::default()).await
    }

    pub async fn mount_title_configured(&mut self, settings: TitleSettings) -> io::Result<()> {
        self.refresh().await?;
        if self.title.is_none() {
            let input = UpstreamTitle.prepare(settings)?;
            self.title = Some(
                self.root
                    .spawn(PreparedPlugin::from_input(UpstreamTitle, input))
                    .await
                    .map_err(io::Error::other)?,
            );
        }
        self.settle().await?;
        Ok(())
    }

    pub async fn unmount_title(&mut self) -> io::Result<()> {
        if let Some(title) = self.title.take() {
            title.dispose().await.map_err(io::Error::other)?;
        }
        self.refresh().await
    }

    pub async fn mount_tool_chain(&mut self, settings: ToolChainSettings) -> io::Result<()> {
        self.refresh().await?;
        if self.tool_chain.is_none() {
            self.tool_chain = Some(
                self.root
                    .spawn(PreparedPlugin::from_input(ToolChain, settings))
                    .await
                    .map_err(io::Error::other)?,
            );
        }
        self.settle().await?;
        Ok(())
    }

    pub async fn unmount_tool_chain(&mut self) -> io::Result<()> {
        self.tool_session = None;
        if let Some(chain) = self.tool_chain.take() {
            chain.dispose().await.map_err(io::Error::other)?;
        }
        self.refresh().await
    }

    pub async fn tool_schema(&mut self) -> io::Result<Value> {
        self.refresh().await?;
        self.settle().await?;
        let service = self
            .root
            .try_service::<ToolService>()
            .map_err(io::Error::other)?;
        Ok(service.schema.clone())
    }

    pub async fn status(&mut self) -> io::Result<Value> {
        self.refresh().await?;
        let node = if let Some(executor) = &self.executor {
            match executor.request("status", Value::Null).await {
                Ok(state) => state,
                Err(error) => {
                    self.refresh().await?;
                    if self.executor.is_some() {
                        return Err(error);
                    }
                    Value::Null
                }
            }
        } else {
            Value::Null
        };
        let state = match self.settle().await? {
            Some(FiberState::Active) => "active",
            Some(FiberState::Pending) => "pending",
            Some(FiberState::Failed) => "failed",
            Some(_) => "transitioning",
            None => "unmounted",
        };
        Ok(
            json!({"titleState": state, "sessionTitlePublished": self.root.try_service::<TitleService>().is_ok(),
            "workerPid": self.executor.as_ref().map(|executor| executor.pid()), "worker": node,
            "toolsPublished": self.root.try_service::<ToolService>().is_ok(),
            "dependencies": self.wanted.iter().map(|dependency| dependency.name()).collect::<Vec<_>>() }),
        )
    }

    pub async fn title(&mut self, header: &Value, events: &[Value]) -> io::Result<Value> {
        self.call_title("title", json!({"header": header, "events": events}))
            .await
    }

    /// Run an original title mutation and acknowledge its live checkpoints only
    /// after the caller's active persistence handle has accepted them.
    pub async fn change_title(
        &mut self,
        mut snapshot: Value,
        change: TitleChange<'_>,
        persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        snapshot["change"] = match change {
            TitleChange::Rename(title) => json!({"rename": title}),
            TitleChange::Refresh => json!({"refresh": true}),
        };
        let service = self.active_title().await?;
        let result = checkpoint(
            &service.executor,
            service.generation,
            "title",
            snapshot,
            1,
            persist,
        )
        .await;
        if result.is_err() {
            self.refresh().await?;
        }
        result.map(|(result, _)| result)
    }

    /// Run the locked title provider on a live view of the current session.
    pub async fn refresh_title_with_provider(
        &mut self,
        mut snapshot: Value,
        settings: &TitleProviderSettings,
        persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        snapshot["change"] = json!({"refresh": true});
        snapshot["provider"] = settings.plugin_args();
        let service = self.active_title().await?;
        let result = checkpoint(
            &service.executor,
            service.generation,
            "title",
            snapshot,
            3,
            persist,
        )
        .await;
        if result.is_err() {
            self.refresh().await?;
        }
        result.map(|(result, _)| result)
    }

    /// Project the authoritative history before opening the mutable persistence callback.
    pub async fn prepare_todo(
        &mut self,
        header: Arc<Value>,
        events: &[Value],
        call_id: &str,
        arguments: &str,
    ) -> io::Result<PreparedTodo> {
        let profile = std::env::var_os("DSHR_BENCH_TOOL_PHASES").as_deref() == Some("1".as_ref());
        let started = profile.then(Instant::now);
        self.connect().await?;
        self.settle().await?;
        let connected = profile.then(Instant::now);
        let service = self
            .root
            .try_service::<ToolService>()
            .map_err(io::Error::other)?;
        // Hold no reusable cursor across an unconfirmed request, cancellation or rejection.
        let previous = self.tool_session.take();
        let from = previous
            .as_ref()
            .filter(|cursor| {
                Arc::ptr_eq(&cursor.service, &service) && Arc::ptr_eq(&cursor.header, &header)
            })
            .map_or(0, |cursor| cursor.next);
        let suffix = events.get(from..).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "authoritative session cursor moved backwards",
            )
        })?;
        let mut request = json!({"session": header["id"], "header": (from == 0).then_some(header.as_ref()),
            "fromSeq": from, "events": suffix, "callId": call_id, "arguments": arguments});
        let prepare_ms = started.zip(connected).map(|(started, connected)| {
            [
                connected.duration_since(started).as_secs_f64() * 1000.0,
                connected.elapsed().as_secs_f64() * 1000.0,
            ]
        });
        if profile {
            request["benchmark"] = json!(true);
        }
        Ok(PreparedTodo {
            cursor: ToolSessionCursor {
                service,
                header,
                next: events.len(),
            },
            request,
            prepare_ms,
        })
    }

    pub async fn execute_todo(
        &mut self,
        prepared: PreparedTodo,
        mut persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
    ) -> io::Result<Value> {
        let PreparedTodo {
            mut cursor,
            request,
            prepare_ms,
        } = prepared;
        let call_id = request["callId"].clone();
        let service = self
            .root
            .try_service::<ToolService>()
            .map_err(io::Error::other)?;
        if !Arc::ptr_eq(&cursor.service, &service) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared todo belongs to another tool service",
            ));
        }
        let started = prepare_ms.map(|_| Instant::now());
        let mut commit_ms = 0.0;
        let (mut result, wrote_event) = checkpoint(
            &service.executor,
            service.generation,
            "tools/execute",
            request,
            1,
            |start, events| {
                let entered = started.map(|_| Instant::now());
                let receipt = persist(start, events);
                if let Some(entered) = entered {
                    commit_ms += entered.elapsed().as_secs_f64() * 1000.0;
                }
                receipt
            },
        )
        .await?;
        cursor.next += usize::from(wrote_event);
        if result["callId"] != call_id
            || result["result"]["isError"].as_bool() != Some(!wrote_event)
            || result["nextSeq"].as_u64() != Some(cursor.next as u64)
        {
            service.executor.stop().await;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "todo result disagrees with its committed events",
            ));
        }
        if let Some(([connect, snapshot], started)) = prepare_ms.zip(started) {
            let js = result["benchmark"].take();
            eprintln!(
                "DSHR_TOOL_PHASES {}",
                json!({
                    "connectMs": connect, "hostSnapshotMs": snapshot,
                    "exchangeMs": started.elapsed().as_secs_f64() * 1000.0,
                    "hostCommitMs": commit_ms, "worker": js,
                })
            );
        }
        self.tool_session = Some(cursor);
        Ok(result)
    }

    pub async fn probe_title(&mut self, prompt: &str) -> io::Result<Value> {
        self.call_title("probe-title", json!({"prompt": prompt}))
            .await
    }

    pub async fn shutdown(mut self) -> io::Result<()> {
        let tools = self.unmount_tool_chain().await;
        let title = self.unmount_title().await;
        let disconnected = self.disconnect().await;
        tools.and(title).and(disconnected)
    }

    /// Interrupt a title-only worker before unloading its Rust fibers.
    pub async fn cancel_title_worker(self) -> io::Result<()> {
        if self.private_worker {
            self.worker.shutdown().await;
        }
        self.shutdown().await
    }

    async fn active_title(&mut self) -> io::Result<Arc<TitleService>> {
        self.refresh().await?;
        self.settle().await?;
        self.root
            .try_service::<TitleService>()
            .map_err(io::Error::other)
    }

    async fn call_title(&mut self, operation: &str, mut args: Value) -> io::Result<Value> {
        let service = self.active_title().await?;
        args["generation"] = json!(service.generation);
        let result = service
            .executor
            .request_payload(operation, args, None)
            .await;
        if result.is_err() {
            self.refresh().await?;
        }
        result
    }

    async fn refresh(&mut self) -> io::Result<()> {
        if let Some(executor) = &self.executor
            && !executor.is_alive().await
        {
            self.disconnect().await?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) -> io::Result<()> {
        self.tool_session = None;
        if let Some(publication) = self.publication.take() {
            publication.remove().map_err(io::Error::other)?;
        }
        for dependency in Dependency::ALL.into_iter().rev() {
            self.withdraw(dependency)?;
        }
        self.settle().await?;
        if let Some(executor) = self.executor.take() {
            if self.private_worker {
                self.worker.shutdown().await;
            } else if executor.is_alive().await {
                for dependency in Dependency::ALL.into_iter().rev() {
                    if self.wanted.contains(&dependency)
                        && let Err(error) = executor
                            .request("unload", json!({"service": dependency.name()}))
                            .await
                    {
                        executor.stop().await;
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    async fn settle(&self) -> io::Result<Option<FiberState>> {
        if let Some(chain) = &self.tool_chain {
            chain.ready().await.map_err(io::Error::other)?;
        }
        match &self.title {
            Some(title) => title.ready().await.map(Some).map_err(io::Error::other),
            None => Ok(None),
        }
    }

    fn publish(&mut self, dependency: Dependency) -> io::Result<()> {
        match dependency {
            Dependency::Sessions => {
                self.sessions = Some(
                    self.root
                        .provide(Arc::new(Sessions))
                        .map_err(io::Error::other)?,
                )
            }
            Dependency::Projections => {
                self.projections = Some(
                    self.root
                        .provide(Arc::new(Projections))
                        .map_err(io::Error::other)?,
                )
            }
            Dependency::Agents => {
                self.agents = Some(
                    self.root
                        .provide(Arc::new(Agents))
                        .map_err(io::Error::other)?,
                )
            }
        }
        Ok(())
    }

    fn withdraw(&mut self, dependency: Dependency) -> io::Result<()> {
        let result = match dependency {
            Dependency::Sessions => self.sessions.take().map(ServicePublication::remove),
            Dependency::Projections => self.projections.take().map(ServicePublication::remove),
            Dependency::Agents => self.agents.take().map(ServicePublication::remove),
        };
        result.transpose().map(|_| ()).map_err(io::Error::other)
    }
}

async fn checkpoint(
    executor: &Executor,
    generation: u64,
    operation: &str,
    mut args: Value,
    max_events: usize,
    mut persist: impl FnMut(u64, Vec<Value>) -> io::Result<u64> + Send,
) -> io::Result<(Value, bool)> {
    let session = args.get("session").unwrap_or(&args["header"]["id"]).clone();
    args["generation"] = json!(generation);
    let mut written = 0;
    let mut callback = |method: &str, mut packet: Value| {
        if method != "session/flush"
            || packet["session"] != session
            || packet["generation"] != generation
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown session flush route",
            ));
        }
        let start = packet["startSeq"]
            .as_u64()
            .ok_or_else(|| io::Error::other("missing session flush cursor"))?;
        let Value::Array(events) = packet["events"].take() else {
            return Err(io::Error::other("missing live event batch"));
        };
        let count = events.len();
        if count > max_events - written {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "plugin operation already emitted its event",
            ));
        }
        let next = persist(start, events)?;
        written += count;
        Ok(json!({"nextSeq": next}))
    };
    let result = executor
        .request_payload(operation, args, Some(&mut callback))
        .await?;
    Ok((result, written != 0))
}
