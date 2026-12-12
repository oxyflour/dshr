use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use crate::fs_search::ToolBackend;
use crate::pwsh_native::NativePwsh;
use crate::workflow_cli::{RunChild, WorkflowChildren, workflow_context};
use dshr_agent_core::{
    Cancellation, SandboxMode, Session, ToolCall, ToolDefinition, ToolReply, TurnBoundary,
};
use dshr_plugin_host::{JOB_TOOLS, ShellSettings, ToolWorker, UpstreamShell};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Owns the original shell and jobs between desktop turns.
#[derive(Default)]
pub struct DesktopShellSessions {
    runtime: OnceLock<io::Result<tokio::runtime::Runtime>>,
    sessions: Mutex<BTreeMap<(PathBuf, String), DesktopShellSession>>,
    wake: Option<Arc<JobWakeSink>>,
}

type JobWakeSink = dyn Fn(DesktopJobWake) + Send + Sync;

pub struct DesktopJobWake {
    pub workspace: PathBuf,
    pub session_id: String,
    pub notice_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DesktopJobCommand {
    List {
        stream: String,
    },
    Follow {
        stream: String,
        job_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<u64>,
    },
    Next {
        stream: String,
    },
    Close {
        stream: String,
    },
    Kill {
        job_id: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DesktopJobActivity {
    pub id: String,
    pub label: String,
}

struct DesktopShellSession {
    worker: Arc<ToolWorker>,
    shell: Arc<UpstreamShell>,
    declarations: Value,
    config: dshr_plugin_host::DesktopShellConfig,
    executable: PathBuf,
    mode: SandboxMode,
    cwd: PathBuf,
    jobs: Option<DesktopJobOwner>,
}

struct DesktopJobOwner {
    cursor: Arc<Mutex<JobCursor>>,
    location: crate::SessionLocation,
    stop: Cancellation,
    poll: tokio::task::JoinHandle<()>,
}

impl DesktopJobOwner {
    fn start(
        runtime: &tokio::runtime::Runtime,
        shell: Arc<UpstreamShell>,
        location: crate::SessionLocation,
        mode: SandboxMode,
        wakes: Option<JobWakeBudget>,
    ) -> Self {
        let wake = Arc::new(tokio::sync::Notify::new());
        let cursor = Arc::new(Mutex::new(JobCursor {
            wake: Some(Arc::clone(&wake)),
            wakes,
            ..JobCursor::default()
        }));
        let stop = Cancellation::default();
        let poll = runtime.spawn({
            let cursor = Arc::clone(&cursor);
            let stop = stop.clone();
            let location = location.clone();
            async move {
                loop {
                    let active = cursor.try_lock().map_or_else(
                        |error| matches!(error, std::sync::TryLockError::WouldBlock),
                        |cursor| cursor.running > 0,
                    );
                    if !active {
                        tokio::select! {
                            () = stop.cancelled() => return,
                            () = wake.notified() => continue,
                        }
                    }
                    tokio::select! {
                        () = stop.cancelled() => return,
                        () = tokio::time::sleep(Duration::from_millis(250)) => (),
                    }
                    if !cursor.try_lock().is_ok_and(|cursor| cursor.running > 0) {
                        continue;
                    }
                    let location = location.clone();
                    let shell = Arc::clone(&shell);
                    let cursor = Arc::clone(&cursor);
                    let stop = stop.clone();
                    let runtime = tokio::runtime::Handle::current();
                    let result = tokio::task::spawn_blocking(move || {
                        let mut session = match Session::open_existing(location) {
                            Ok(session) => session,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                return Ok(());
                            }
                            Err(error) => return Err(error),
                        };
                        if stop.is_cancelled() {
                            return Ok(());
                        }
                        let finish = session.sandbox_mode()? != mode;
                        let mut cursor = cursor
                            .lock()
                            .map_err(|_| invalid("job checkpoint lock poisoned"))?;
                        if !runtime.block_on(shell.is_alive()) {
                            session.settle_unavailable_desktop_jobs()?;
                            cursor.start = None;
                            cursor.running = 0;
                            return Ok(());
                        }
                        runtime.block_on(drain_desktop_jobs(
                            &shell,
                            &mut session,
                            &mut cursor,
                            if finish {
                                DesktopJobDrain::Close
                            } else {
                                DesktopJobDrain::Idle
                            },
                        ))
                    })
                    .await;
                    match result {
                        Ok(Ok(())) => (),
                        Ok(Err(error)) => {
                            eprintln!("dshr: desktop job checkpoint: {error}");
                            return;
                        }
                        Err(error) => {
                            eprintln!("dshr: desktop job checkpoint task: {error}");
                            return;
                        }
                    }
                }
            }
        });
        Self {
            cursor,
            location,
            stop,
            poll,
        }
    }
}

#[derive(Clone, Copy)]
enum DesktopJobDrain {
    Busy,
    Idle,
    Close,
}

async fn drain_desktop_jobs(
    shell: &UpstreamShell,
    session: &mut Session,
    cursor: &mut JobCursor,
    boundary: DesktopJobDrain,
) -> io::Result<()> {
    if cursor.start.is_none() {
        return Ok(());
    }
    let finish = matches!(boundary, DesktopJobDrain::Close);
    let request = json!({"id":session.id(), "workspace":session.workspace(), "delivered":cursor.delivered(session)});
    let reply = shell
        .updates(request, finish, |_, _| {
            Err(invalid("unexpected Desktop job callback"))
        })
        .await?;
    let wake = matches!(boundary, DesktopJobDrain::Idle)
        && !session.inbox.has_job_wake(None)
        && cursor
            .wakes
            .as_mut()
            .is_some_and(|budget| budget.available(session));
    let notice = cursor.commit(
        session,
        None,
        reply,
        if wake {
            JobNotices::Wake
        } else {
            JobNotices::Inject
        },
        &BTreeMap::new(),
    )?;
    session.flush()?;
    if let Some(notice_id) = notice
        && let Some(budget) = &mut cursor.wakes
    {
        budget.spent += 1;
        (budget.send)(DesktopJobWake {
            workspace: session.workspace().to_owned(),
            session_id: session.id().to_owned(),
            notice_id,
        });
    }
    if finish {
        *cursor = JobCursor::default();
    }
    Ok(())
}

impl DesktopShellSession {
    fn bridge<'a>(&self, runtime: &'a tokio::runtime::Runtime) -> io::Result<ShellBridge<'a>> {
        let mut bridge = ShellBridge::from_upstream(
            runtime,
            Arc::clone(&self.shell),
            self.declarations.clone(),
            &self.config.grants().collect::<Vec<_>>(),
            Some(ToolBackend::Dsh),
        )?;
        if let Some(jobs) = &self.jobs {
            bridge.job_cursor = Arc::clone(&jobs.cursor);
            bridge.retain_jobs = true;
        }
        Ok(bridge)
    }

    fn close(
        self,
        runtime: &tokio::runtime::Handle,
        session: Option<&mut Session>,
    ) -> io::Result<()> {
        let result = if let Some(DesktopJobOwner {
            cursor,
            location,
            stop,
            poll,
        }) = self.jobs
        {
            stop.cancel();
            let _ = runtime.block_on(poll);
            let finish = |session: &mut Session| {
                let mut cursor = cursor
                    .lock()
                    .map_err(|_| invalid("job checkpoint lock poisoned"))?;
                if runtime.block_on(self.shell.is_alive()) {
                    runtime.block_on(drain_desktop_jobs(
                        &self.shell,
                        session,
                        &mut cursor,
                        DesktopJobDrain::Close,
                    ))
                } else {
                    session.settle_unavailable_desktop_jobs()
                }
            };
            match session {
                Some(session) => finish(session),
                None => Session::open_desktop(location, false, None)
                    .and_then(|mut session| finish(&mut session)),
            }
        } else {
            Ok(())
        };
        runtime.block_on(self.worker.shutdown());
        result
    }
}

impl DesktopShellSessions {
    /// The callback enqueues a wake after the notice is durable. It runs under the session lease.
    pub fn with_job_wakes(send: impl Fn(DesktopJobWake) + Send + Sync + 'static) -> Self {
        let mut sessions = Self::default();
        sessions.wake = Some(Arc::new(send));
        sessions
    }

    /// Query or control a live owner on the shell runtime without acquiring
    /// the session writer or consuming the model's job output.
    pub fn submit_job_command(
        &self,
        workspace: &Path,
        session_id: &str,
        command: DesktopJobCommand,
        complete: impl FnOnce(io::Result<Option<Value>>) + Send + 'static,
    ) -> io::Result<()> {
        if let Some((shell, runtime)) = self.job_owner(workspace, session_id)? {
            let request = json!({"id": session_id, "workspace": workspace, "command": command});
            runtime.spawn(async move {
                complete(shell.desktop_job(request).await);
            });
        } else {
            complete(Ok(None));
        }
        Ok(())
    }

    fn job_owner(
        &self,
        workspace: &Path,
        session_id: &str,
    ) -> io::Result<Option<(Arc<UpstreamShell>, &tokio::runtime::Runtime)>> {
        let Some(Ok(runtime)) = self.runtime.get() else {
            return Ok(None);
        };
        Ok(self
            .sessions
            .lock()
            .map_err(|_| invalid("desktop shell registry lock poisoned"))?
            .get(&(workspace.to_owned(), session_id.to_owned()))
            .filter(|entry| entry.jobs.is_some())
            .map(|entry| (Arc::clone(&entry.shell), runtime)))
    }

    /// Ask the original job registry what is still active for this archive target.
    pub fn archive_job_activity(
        &self,
        workspace: &Path,
        session_id: &str,
    ) -> io::Result<Option<tokio::task::JoinHandle<io::Result<Vec<DesktopJobActivity>>>>> {
        let Some((shell, runtime)) = self.job_owner(workspace, session_id)? else {
            return Ok(None);
        };
        let request = json!({"id": session_id, "workspace": workspace, "command": {"operation": "archiveActivity"}});
        Ok(Some(runtime.spawn(async move {
            let reply = match shell.desktop_job(request).await {
                Ok(Some(reply)) => reply,
                Ok(None) => return Err(invalid("missing job archive activity")),
                Err(_) if !shell.is_alive().await => return Ok(Vec::new()),
                Err(error) => return Err(error),
            };
            serde_json::from_value(reply["jobs"].clone()).map_err(io::Error::from)
        })))
    }

    /// Request stop from the owning registry and leave its observation streams intact.
    pub fn stop_archived_jobs(
        &self,
        workspace: &Path,
        session_id: &str,
    ) -> io::Result<Option<tokio::task::JoinHandle<io::Result<()>>>> {
        let Some((shell, runtime)) = self.job_owner(workspace, session_id)? else {
            return Ok(None);
        };
        let request = json!({"id": session_id, "workspace": workspace, "command": {"operation": "archiveStop"}});
        Ok(Some(runtime.spawn(async move {
            let reply = match shell.desktop_job(request).await {
                Ok(Some(reply)) => reply,
                Ok(None) => return Err(invalid("missing job archive stop result")),
                Err(_) if !shell.is_alive().await => return Ok(()),
                Err(error) => return Err(error),
            };
            let failures: Vec<String> = serde_json::from_value(reply["failures"].clone())?;
            if failures.is_empty() {
                Ok(())
            } else {
                Err(io::Error::other(failures.join("\n")))
            }
        })))
    }

    pub(crate) fn bind(
        &self,
        settings: &crate::InteractiveShell,
        session: &mut Session,
        cancellation: &Cancellation,
    ) -> io::Result<ShellBridge<'_>> {
        cancellation.check()?;
        let runtime = self.runtime.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
        });
        let runtime = runtime
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        let workspace = session.workspace().to_owned();
        let key = (workspace, session.id().to_owned());
        let cwd = crate::workspace_context::working_directory(session)?;
        let mode = session.sandbox_mode()?;
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| invalid("desktop shell registry lock poisoned"))?;
        if let Some(entry) = sessions.get(&key) {
            if entry.mode == mode
                && entry.cwd == cwd
                && entry.config == settings.config
                && entry.executable == settings.executable
                && runtime.block_on(entry.shell.is_alive())
            {
                return entry.bridge(runtime);
            }
            let entry = sessions.remove(&key).expect("existing desktop shell");
            entry.close(runtime.handle(), Some(session))?;
        }
        cancellation.check()?;
        let worker = Arc::new(ToolWorker::for_desktop_scope(
            crate::plugin_runtime(),
            &settings.executable,
            &settings.home,
            Duration::from_secs(8),
        )?);
        let (shell, declarations) = runtime.block_on(UpstreamShell::open(
            Arc::clone(&worker),
            ShellSettings::desktop(&settings.config, &settings.home)?,
        ))?;
        let mut entry = DesktopShellSession {
            worker,
            shell: Arc::new(shell),
            declarations,
            config: settings.config.clone(),
            executable: settings.executable.clone(),
            mode,
            cwd,
            jobs: None,
        };
        let mut bridge = entry.bridge(runtime)?;
        if bridge.has_jobs() {
            session.settle_unavailable_desktop_jobs()?;
            let owner = DesktopJobOwner::start(
                runtime,
                Arc::clone(&entry.shell),
                session.desktop_background_location()?,
                mode,
                self.wake
                    .as_ref()
                    .zip(settings.config.job_wake_limit())
                    .map(|(send, limit)| JobWakeBudget {
                        send: Arc::clone(send),
                        limit,
                        spent: 0,
                        scanned: session.events().len(),
                    }),
            );
            bridge.job_cursor = Arc::clone(&owner.cursor);
            bridge.retain_jobs = true;
            entry.jobs = Some(owner);
        }
        sessions.insert(key, entry);
        Ok(bridge)
    }

    pub fn close_session(&self, session: &mut Session) -> io::Result<()> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| invalid("desktop shell registry lock poisoned"))?;
        if let Some(entry) =
            sessions.remove(&(session.workspace().to_owned(), session.id().to_owned()))
            && let Some(Ok(runtime)) = self.runtime.get()
        {
            entry.close(runtime.handle(), Some(session))?;
        }
        Ok(())
    }
}

impl Drop for DesktopShellSessions {
    fn drop(&mut self) {
        let entries = self
            .sessions
            .get_mut()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(Ok(runtime)) = self.runtime.get() {
            runtime.block_on(async {
                let mut pending = tokio::task::JoinSet::new();
                for entry in std::mem::take(entries).into_values() {
                    let runtime = runtime.handle().clone();
                    pending.spawn_blocking(move || {
                        if let Err(error) = entry.close(&runtime, None) {
                            eprintln!("dshr: close Desktop shell session: {error}");
                        }
                    });
                }
                while pending.join_next().await.is_some() {}
            });
        }
    }
}

type ActiveWorkflows = Mutex<BTreeMap<String, WorkflowChildren>>;

#[derive(Default)]
struct JobCursor {
    start: Option<usize>,
    delivered: usize,
    running: usize,
    wake: Option<Arc<tokio::sync::Notify>>,
    wakes: Option<JobWakeBudget>,
}

struct JobWakeBudget {
    send: Arc<JobWakeSink>,
    limit: u64,
    spent: u64,
    scanned: usize,
}

impl JobWakeBudget {
    fn available(&mut self, session: &Session) -> bool {
        if session.events()[self.scanned..].iter().any(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        }) {
            self.spent = 0;
        }
        self.scanned = session.events().len();
        self.spent < self.limit
    }
}

enum JobNotices {
    Omit,
    Inject,
    Wake,
}

impl JobCursor {
    fn open<'a>(&mut self, session: &'a Session) -> Vec<&'a str> {
        if self.start.is_none() {
            self.start = Some(session.events().len().saturating_sub(1));
            self.delivered = session.events().len();
        }
        self.delivered(session)
    }

    fn delivered<'a>(&self, session: &'a Session) -> Vec<&'a str> {
        session.events()[self.delivered..]
            .iter()
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "tool-jobs"
            })
            .filter_map(|event| event["data"]["id"].as_str())
            .collect()
    }

    fn commit(
        &mut self,
        session: &mut Session,
        call: Option<(&ToolCall, &str)>,
        mut reply: Value,
        notices: JobNotices,
        workflows: &BTreeMap<String, BTreeSet<String>>,
    ) -> io::Result<Option<String>> {
        let start = self
            .start
            .ok_or_else(|| invalid("job owner has no active checkpoint"))?;
        let events = take_array(&mut reply, "events")?;
        let running = events
            .iter()
            .try_fold(self.running, |running, event| {
                match event["type"].as_str() {
                    Some("job/registered") => running.checked_add(1),
                    Some("job/settled") => running.checked_sub(1),
                    _ => Some(running),
                }
            })
            .ok_or_else(|| invalid("inconsistent active job count"))?;
        let through = session.events().len();
        let notice = session.record_job_checkpoint(
            start,
            call,
            events,
            match notices {
                JobNotices::Omit => Vec::new(),
                _ => take_array(&mut reply, "notices")?,
            },
            matches!(notices, JobNotices::Wake),
            workflows,
        )?;
        self.delivered = through;
        if self.running == 0
            && running > 0
            && let Some(wake) = &self.wake
        {
            wake.notify_one();
        }
        self.running = running;
        Ok(notice)
    }
}

struct WorkflowJobs {
    runs: Arc<ActiveWorkflows>,
    pump: RefCell<Option<JobPump>>,
}

struct JobPump {
    stop: Arc<AtomicBool>,
    task: Option<tokio::task::JoinHandle<io::Result<()>>>,
}

impl Drop for JobPump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(crate) struct ShellBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    shell: Arc<UpstreamShell>,
    native_pwsh: Option<NativePwsh>,
    use_shared_worker: bool,
    definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
    jobs: bool,
    workflows: Option<WorkflowJobs>,
    job_cursor: Arc<Mutex<JobCursor>>,
    retain_jobs: bool,
}

pub(crate) struct ProgramShellTask {
    pub(crate) call: ToolCall,
    pub(crate) cancellation: Cancellation,
    pub(crate) reply: tokio::sync::oneshot::Receiver<io::Result<Value>>,
}

fn shell_request(
    session: &Session,
    call: &ToolCall,
    root: Option<&str>,
    authority: Option<(PathBuf, SandboxMode)>,
    delivered: Vec<&str>,
) -> Value {
    json!({ "id": session.id(), "callId": call.id, "workspace": session.workspace(),
        "name": call.name, "cwd": authority.as_ref().map(|(cwd, _)| cwd),
        "mode": authority.as_ref().map(|(_, mode)| mode.name()),
        "arguments": call.arguments, "delivered": delivered, "rootCallId": root })
}

impl<'a> ShellBridge<'a> {
    pub(crate) fn open(
        runtime: &'a tokio::runtime::Runtime,
        worker: Arc<ToolWorker>,
        settings: ShellSettings,
        tools: &[&'static str],
        tool_backend: Option<ToolBackend>,
    ) -> io::Result<Self> {
        let (shell, opened) = runtime.block_on(UpstreamShell::open(worker, settings))?;
        Self::from_upstream(runtime, Arc::new(shell), opened, tools, tool_backend)
    }

    fn from_upstream(
        runtime: &'a tokio::runtime::Runtime,
        shell: Arc<UpstreamShell>,
        mut opened: Value,
        tools: &[&'static str],
        tool_backend: Option<ToolBackend>,
    ) -> io::Result<Self> {
        let instructions = match opened["instructions"].take() {
            Value::Null => Vec::new(),
            value => serde_json::from_value(value)?,
        };
        let schemas = opened["schemas"]
            .as_array()
            .filter(|schemas| schemas.len() == tools.len())
            .ok_or_else(|| invalid("unexpected original PowerShell and job tool schemas"))?;
        let mut definitions = Vec::new();
        for &name in tools {
            let schema = schemas
                .iter()
                .find(|schema| schema["name"] == name)
                .ok_or_else(|| invalid("missing original PowerShell or job tool schema"))?;
            let description = schema["description"]
                .as_str()
                .ok_or_else(|| invalid("missing original tool description"))?
                .to_owned();
            let input_schema = schema["parameters"].clone();
            if !input_schema.is_object() {
                return Err(invalid("invalid original tool input schema"));
            }
            definitions.push(ToolDefinition {
                name: name.into(),
                description,
                input_schema,
            });
        }
        let native_pwsh = if tool_backend != Some(ToolBackend::Dsh) {
            let workspace_write = shell.allows_native_workspace_write();
            shell
                .native_read_only_environment()
                .map(|env| NativePwsh::new(env, workspace_write))
        } else {
            None
        };
        Ok(Self {
            runtime,
            shell,
            native_pwsh,
            use_shared_worker: tool_backend.is_none(),
            definitions,
            instructions,
            jobs: tools.iter().any(|name| JOB_TOOLS.contains(name)),
            workflows: tools.contains(&"workflow").then(|| WorkflowJobs {
                runs: Arc::new(Mutex::new(BTreeMap::new())),
                pump: RefCell::new(None),
            }),
            job_cursor: Arc::default(),
            retain_jobs: false,
        })
    }

    pub(crate) fn definition(&self, name: &str) -> Option<ToolDefinition> {
        self.definitions
            .iter()
            .find(|tool| tool.name == name)
            .cloned()
    }

    pub(crate) fn has_jobs(&self) -> bool {
        self.jobs
    }

    pub(crate) fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        mode: Option<SandboxMode>,
        cancel: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancel.check()?;
        let authority = mode
            .map(|mode| {
                crate::shell_workspace::check(session.workspace())?;
                Ok::<_, io::Error>((crate::workspace_context::working_directory(session)?, mode))
            })
            .transpose()?;
        if let Some(native) = &self.native_pwsh
            && let Some((cwd, mode)) = &authority
            && (!self.use_shared_worker || !self.shell.has_worker())
            && let Some(result) = native.execute(session, cwd, *mode, call, cancel)?
        {
            return Ok(result);
        }
        let result = self.execute_bound(session, call, authority, cancel)?;
        crate::plugins_cli::decode_tool_reply(result, &call.name)
    }

    pub(crate) fn start_program(
        &self,
        session: &Session,
        call: ToolCall,
        root: &str,
        mode: Option<SandboxMode>,
        cancel: &Cancellation,
    ) -> io::Result<ProgramShellTask> {
        let authority = mode
            .map(|mode| crate::workspace_context::working_directory(session).map(|cwd| (cwd, mode)))
            .transpose()?;
        let mut cursor = self
            .job_cursor
            .lock()
            .map_err(|_| invalid("desktop jobs checkpoint lock poisoned"))?;
        let request = shell_request(session, &call, Some(root), authority, cursor.open(session));
        let shell = Arc::clone(&self.shell);
        let cancellation = cancel.child();
        let signal = cancellation.clone();
        let (send, reply) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = shell
                .execute(request, |operation, packet| {
                    if operation == "shell/cancel" && packet.is_null() {
                        Ok(json!(signal.is_cancelled()))
                    } else {
                        Err(invalid("unexpected program PowerShell callback"))
                    }
                })
                .await;
            let _ = send.send(result);
        });
        Ok(ProgramShellTask {
            call,
            cancellation,
            reply,
        })
    }

    pub(crate) fn finish_program(
        &self,
        session: &mut Session,
        call: &ToolCall,
        root: &str,
        reply: Value,
    ) -> io::Result<Value> {
        let mut cursor = self
            .job_cursor
            .lock()
            .map_err(|_| invalid("desktop jobs checkpoint lock poisoned"))?;
        self.commit_result(
            session,
            &mut cursor,
            (call.name == "pwsh").then_some((call, root)),
            reply,
            &BTreeMap::new(),
        )
    }

    pub(crate) fn execute_workflow(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancel: &Cancellation,
        run_child: Option<RunChild>,
        selection: Value,
        capacity: usize,
    ) -> io::Result<ToolReply> {
        cancel.check()?;
        let jobs = self
            .workflows
            .as_ref()
            .ok_or_else(|| invalid("workflow jobs are inactive"))?;
        let (cwd, mode) = workflow_context(session, call)?;
        let scope = run_child
            .is_some()
            .then(|| session.child_spawn_scope(Some(&cwd), 1))
            .transpose()?;
        let mut run = WorkflowChildren::new(cancel, run_child, cwd.clone(), selection, capacity);
        if let Some(scope) = scope {
            run.set_scope(scope);
        }
        {
            let mut runs = jobs
                .runs
                .lock()
                .map_err(|_| invalid("workflow jobs lock poisoned"))?;
            if runs.contains_key(&call.id) {
                return Err(invalid("duplicate workflow job call"));
            }
            runs.insert(call.id.clone(), run);
        }
        let result = self.execute_bound(session, call, Some((cwd, mode)), cancel)?;
        let reply = crate::plugins_cli::decode_tool_reply(result, &call.name)?;
        if jobs.pump.borrow().is_none()
            && reply.error.is_none()
            && serde_json::from_str::<Value>(&call.arguments)
                .is_ok_and(|args| args["run_in_background"] == true)
        {
            let stop = Arc::new(AtomicBool::new(false));
            let finished = Arc::clone(&stop);
            let owner = session.id().to_owned();
            let shell = Arc::clone(&self.shell);
            let runs = Arc::clone(&jobs.runs);
            let task = self.runtime.spawn(async move {
                while !finished.load(Ordering::Acquire) {
                    shell
                        .pulse(&owner, |operation, packet| {
                            workflow_callback(Some(&runs), &owner, operation, packet)
                        })
                        .await?;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Ok(())
            });
            jobs.pump.replace(Some(JobPump {
                stop,
                task: Some(task),
            }));
        }
        Ok(reply)
    }

    fn execute_bound(
        &self,
        session: &mut Session,
        call: &ToolCall,
        authority: Option<(PathBuf, SandboxMode)>,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        let mut cursor = self
            .jobs
            .then(|| {
                self.job_cursor
                    .lock()
                    .map_err(|_| invalid("desktop jobs checkpoint lock poisoned"))
            })
            .transpose()?;
        let delivered = cursor
            .as_mut()
            .map_or_else(Vec::new, |cursor| cursor.open(session));
        let owner = session.id().to_owned();
        let runs = self.workflows.as_ref().map(|jobs| jobs.runs.as_ref());
        let source = authority.is_some().then_some((call, call.id.as_str()));
        let payload = shell_request(session, call, None, authority, delivered);
        let result = self
            .runtime
            .block_on(self.shell.execute(payload, |operation, packet| {
                if operation == "shell/cancel" && packet.is_null() {
                    return Ok(json!(cancel.is_cancelled()));
                }
                workflow_callback(runs, &owner, operation, packet)
            }));
        let Some(mut cursor) = cursor else {
            cancel.check()?;
            return result;
        };
        let tool_reply = self.commit_result(
            session,
            &mut cursor,
            source,
            result?,
            &workflow_proof(runs)?,
        )?;
        cancel.check()?;
        Ok(tool_reply)
    }

    fn commit_result(
        &self,
        session: &mut Session,
        cursor: &mut JobCursor,
        source: Option<(&ToolCall, &str)>,
        mut reply: Value,
        workflows: &BTreeMap<String, BTreeSet<String>>,
    ) -> io::Result<Value> {
        let result = reply["result"].take();
        cursor.commit(session, source, reply, JobNotices::Omit, workflows)?;
        if self.retain_jobs {
            session.flush()?;
        }
        Ok(result)
    }

    pub(crate) fn checkpoint(
        &self,
        session: &mut Session,
        boundary: TurnBoundary,
    ) -> io::Result<()> {
        let mut cursor = self
            .job_cursor
            .lock()
            .map_err(|_| invalid("job checkpoint lock poisoned"))?;
        if cursor.start.is_none() {
            return Ok(());
        }
        if self.retain_jobs {
            return self.runtime.block_on(drain_desktop_jobs(
                &self.shell,
                session,
                &mut cursor,
                if matches!(boundary, TurnBoundary::AfterTurn) {
                    DesktopJobDrain::Idle
                } else {
                    DesktopJobDrain::Busy
                },
            ));
        }
        let finish = matches!(boundary, TurnBoundary::AfterTurn) && !self.retain_jobs;
        let mut pump_result = Ok(());
        let runs = self.workflows.as_ref().map(|jobs| jobs.runs.as_ref());
        if let Some(jobs) = &self.workflows {
            let mut pump = jobs.pump.borrow_mut();
            if (finish
                || pump
                    .as_ref()
                    .is_some_and(|pump| pump.task.as_ref().is_some_and(|task| task.is_finished())))
                && let Some(mut pump) = pump.take()
            {
                pump.stop.store(true, Ordering::Release);
                let task = pump.task.take().expect("unfinished workflow poll task");
                pump_result = self
                    .runtime
                    .block_on(task)
                    .map_err(|error| io::Error::other(error.to_string()))
                    .and_then(|result| result);
            }
        }
        let request = json!({
            "id": session.id(), "workspace": session.workspace(), "delivered": cursor.delivered(session),
        });
        let owner = session.id().to_owned();
        let reply =
            self.runtime
                .block_on(self.shell.updates(request, finish, |operation, packet| {
                    workflow_callback(runs, &owner, operation, packet)
                }))?;
        cursor.commit(
            session,
            None,
            reply,
            JobNotices::Inject,
            &workflow_proof(runs)?,
        )?;
        if finish {
            *cursor = JobCursor::default();
        }
        if finish && let Some(runs) = runs {
            runs.lock()
                .map_err(|_| invalid("workflow jobs lock poisoned"))?
                .clear();
        }
        pump_result
    }
}

fn workflow_callback(
    runs: Option<&ActiveWorkflows>,
    owner: &str,
    operation: &str,
    packet: Value,
) -> io::Result<Value> {
    if packet["id"] != owner {
        return Err(invalid("unexpected callback from a different job owner"));
    }
    let runs = runs.ok_or_else(|| invalid("unexpected callback from PowerShell tool"))?;
    let call = packet["callId"]
        .as_str()
        .ok_or_else(|| invalid("missing workflow job call"))?;
    let mut runs = runs
        .lock()
        .map_err(|_| invalid("workflow jobs lock poisoned"))?;
    let active = runs.values().map(WorkflowChildren::active).sum();
    let run = runs
        .get_mut(call)
        .ok_or_else(|| invalid("unknown workflow job call"))?;
    if operation == "workflow/startChild" && !run.has_capacity(active) {
        return Ok(json!({"error": "workflow child limit reached"}));
    }
    run.callback(operation, &packet)
}

fn workflow_proof(
    runs: Option<&ActiveWorkflows>,
) -> io::Result<BTreeMap<String, BTreeSet<String>>> {
    let Some(runs) = runs else {
        return Ok(BTreeMap::new());
    };
    Ok(runs
        .lock()
        .map_err(|_| invalid("workflow jobs lock poisoned"))?
        .iter()
        .map(|(call, run)| (call.clone(), run.known().clone()))
        .collect())
}

fn take_array(reply: &mut Value, key: &str) -> io::Result<Vec<Value>> {
    match reply[key].take() {
        Value::Array(items) => Ok(items),
        _ => Err(invalid("missing or invalid original job checkpoint batch")),
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
