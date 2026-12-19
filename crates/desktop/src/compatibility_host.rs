use crate::child_turns::ActiveSession;
use dshr_agent_core::{
    Cancellation, DeepSeekModel, PermissionCommandOutcome, ReasoningEffort, SessionModel,
    SessionReferenceEntry, rank_session_references, session_reference_mention,
};
use serde_json::{Value, json};
use std::{
    env, io,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

#[cfg(test)]
use async_channel::{Receiver, Sender};
#[cfg(test)]
use dshr_agent_core::{
    CompatibilityChildCursor, CompatibilitySnapshot, DesktopFeedbackWrite, DesktopJobCommand,
    GoalAction, GoalActionResult, GoalCommand, InputPlacement, MessageFeedbackResult, PlanCommand,
    PlanReviewDecision, PlanReviewRequest, QuestionAnswer, QuestionClaim, QuestionDecision,
    QuestionRequest, QuestionResponder, SessionFork, SessionPermission, SessionTitle,
    SubmittedPrompt,
};
#[cfg(test)]
use serde::Deserialize;
#[cfg(test)]
use std::{
    collections::HashMap,
    fs,
    fs::{File, OpenOptions, TryLockError},
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
};
#[cfg(test)]
use tempfile::TempDir;
#[cfg(test)]
use url::Url;

#[cfg(test)]
use crate::child_turns::ChildTurns;
#[cfg(test)]
use crate::compatibility_journal::{
    self, AssistantCursor, JournalReceiver, JournalSender, TurnJournal,
};
#[cfg(test)]
use crate::compatibility_turns::{
    ActionReply, ActionResult, ApprovalNotice, PendingActions, RemoteApprovalDecision, TurnAction,
};
#[cfg(test)]
use crate::workspace_state::{SessionFlags, WorkspaceAction, WorkspaceState};
#[cfg(test)]
use crate::{
    model_preferences, sidebar_host::SharedHost, ui_preferences::UiPreferences,
    web_compat::host_url,
};
#[cfg(test)]
use dshr_agent_core::InteractiveSessions;

#[cfg(test)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FRAME_LIMIT: u64 = 1024 * 1024;
#[cfg(test)]
const MCP_RESPONSE_LIMIT: usize = 288 * 1024 * 1024;

#[cfg(test)]
pub(super) struct Host {
    shutdown: Cancellation,
    session_detached: Cancellation,
    finished: Receiver<()>,
    journal: JournalSender,
    activity: mpsc::Sender<TurnActivity>,
    #[cfg(test)]
    mcp: McpChannel,
}

#[cfg(test)]
struct HostEvents {
    updates: Sender<HostEvent>,
    session_detached: Cancellation,
    journal: JournalReceiver,
    activity: mpsc::Receiver<TurnActivity>,
    children: ChildTurns,
    #[cfg(test)]
    mcp: async_channel::Receiver<McpCommand>,
}

#[derive(Clone)]
pub(super) struct McpChannel {
    pub(super) commands: async_channel::Sender<McpCommand>,
    pub(super) shutdown: Cancellation,
    #[cfg(test)]
    pub(super) schedule: bool,
}

pub(super) enum McpCommand {
    Request {
        id: String,
        request: Value,
        reply: mpsc::Sender<io::Result<Option<Value>>>,
    },
    Cancel(String),
}

#[cfg(test)]
struct PendingMcpResponse {
    reply: mpsc::Sender<io::Result<Option<Value>>>,
    text: String,
}

#[cfg(test)]
#[derive(Default)]
struct PendingMcp(HashMap<String, PendingMcpResponse>);

#[cfg(test)]
impl PendingMcp {
    pub(super) fn poll(
        &mut self,
        commands: &Receiver<McpCommand>,
        stdin: &mut dyn Write,
    ) -> io::Result<()> {
        while let Ok(command) = commands.try_recv() {
            match command {
                McpCommand::Request { id, request, reply } => {
                    write_frame(
                        stdin,
                        &json!({"type": "dshr:mcp-request", "id": id, "request": request}),
                    )?;
                    self.0.insert(
                        id,
                        PendingMcpResponse {
                            reply,
                            text: String::new(),
                        },
                    );
                }
                McpCommand::Cancel(id) => {
                    if self.0.remove(&id).is_some() {
                        write_frame(stdin, &json!({"type": "dshr:mcp-cancel", "id": id}))?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn receive(&mut self, id: String, part: String, more: bool) {
        if let Some(response) = self.0.get_mut(&id) {
            let oversized = response.text.len().saturating_add(part.len()) > MCP_RESPONSE_LIMIT;
            if !oversized {
                response.text.push_str(&part);
            }
            if !more || oversized {
                let response = self.0.remove(&id).expect("pending MCP response");
                let result = if oversized {
                    Err(io::Error::other("官方 MCP 响应超出兼容 Host 的大小限制"))
                } else {
                    serde_json::from_str::<Option<Value>>(&response.text).map_err(io::Error::from)
                };
                let _ = response.reply.send(result);
            }
        }
    }
}

impl McpChannel {
    #[cfg(test)]
    pub(super) fn with_schedule(mut self) -> Self {
        self.schedule = true;
        self
    }

    #[cfg(test)]
    pub(super) fn includes_schedule(&self) -> bool {
        self.schedule
    }

    pub(super) fn is_closed(&self) -> bool {
        self.shutdown.is_cancelled() || self.commands.is_closed()
    }

    pub(super) fn request(
        &self,
        request: Value,
        timeout: Option<Duration>,
        cancellation: &Cancellation,
    ) -> io::Result<Value> {
        cancellation.check()?;
        let id = dshr_agent_core::new_id()?;
        let (reply, response) = mpsc::channel();
        if serde_json::to_vec(&request)?.len() > 512 * 1024 {
            return Err(io::Error::other("MCP 请求超出兼容 Host 的大小限制"));
        }
        let unavailable = || io::Error::new(io::ErrorKind::BrokenPipe, "官方 MCP Host 已断开");
        self.commands
            .try_send(McpCommand::Request {
                id: id.clone(),
                request,
                reply,
            })
            .map_err(|_| unavailable())?;
        let started = Instant::now();
        loop {
            if cancellation.is_cancelled()
                || timeout.is_some_and(|limit| started.elapsed() >= limit)
            {
                let _ = self.commands.try_send(McpCommand::Cancel(id));
                cancellation.check()?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "读取官方 MCP 工具超时",
                ));
            }
            if self.is_closed() {
                return Err(unavailable());
            }
            match response.recv_timeout(Duration::from_millis(35)) {
                Ok(result) => {
                    return result?
                        .ok_or_else(|| io::Error::other("官方 MCP 工具已变更或不再可用"));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(unavailable()),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
enum TurnActivity {
    Status { running: bool, failed: bool },
    Approval(ApprovalNotice),
    ApprovalClosed(String),
    Workspace(SessionFlags),
    GoalActivation(Option<Value>),
    PlanReview(PlanReviewRequest),
    PlanReviewClosed(String),
    Question(QuestionRequest, QuestionResponder),
    QuestionClosed(String),
}

#[cfg(test)]
struct WindowQuestion {
    reply: QuestionResponder,
    claims: HashMap<String, QuestionClaim>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PluginsPage {
    Manager,
    Settings,
    Schedules,
    Session,
    #[cfg(test)]
    WorkspaceFiles,
    #[cfg(test)]
    Terminal,
}

impl PluginsPage {
    #[cfg(test)]
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Manager => "manager",
            Self::Settings => "settings",
            Self::Schedules => "schedules",
            Self::Session => "session",
            #[cfg(test)]
            Self::WorkspaceFiles => "workspace-files",
            #[cfg(test)]
            Self::Terminal => "terminal",
        }
    }
    pub(super) fn has_session(self) -> bool {
        match self {
            Self::Session => true,
            #[cfg(test)]
            Self::WorkspaceFiles | Self::Terminal => true,
            _ => false,
        }
    }
}

#[cfg(test)]
pub(super) enum HostEvent {
    Ready {
        #[cfg(test)]
        url: Url,
        #[cfg(test)]
        files: Arc<TempDir>,
    },
    Permission(SessionPermission),
    Model {
        selected: SessionModel,
        preference_error: Option<String>,
    },
    UiPreferences(UiPreferences),
    AgentPreset(String),
    TeamMode(bool),
    FeedbackChanged,
    Title(SessionTitle),
    ForkTitle {
        session: String,
        title: SessionTitle,
    },
    ForkCreated,
    OpenFork(String),
    #[cfg(test)]
    ScheduleActive(bool),
    #[cfg(test)]
    ScheduleChanged,
    TurnAction {
        action: TurnAction,
        reply: ActionReply,
    },
    Closed(io::Result<()>),
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum HostFrame {
    ReferenceCandidates {
        id: String,
        session_id: String,
        query: String,
        limit: usize,
    },
    #[cfg(test)]
    ScheduleActive {
        active: bool,
    },
    #[cfg(test)]
    ScheduleChanged,
    #[cfg(test)]
    Schedule {
        id: String,
        session_id: String,
        request: crate::compatibility_turns::ScheduleRequest,
    },
    MessageFeedback {
        id: String,
        session_id: String,
        target_session_id: String,
        write: Option<DesktopFeedbackWrite>,
    },
    ExportSync {
        id: String,
        session_id: String,
    },
    ExportCommand {
        id: String,
        session_id: String,
        execution: Value,
        raw_input: String,
        has_attachments: bool,
    },
    Job {
        id: String,
        session_id: String,
        command: DesktopJobCommand,
    },
    Goal {
        id: String,
        session_id: String,
        action: GoalAction,
    },
    GoalCommand {
        id: String,
        session_id: String,
        command: GoalCommand,
    },
    PlanCommand {
        id: String,
        session_id: String,
        command: PlanCommand,
    },
    DecidePlan {
        id: String,
        session_id: String,
        call_id: String,
        decision: PlanReviewDecision,
    },
    DecideQuestion {
        id: String,
        session_id: String,
        call_id: String,
        decision: QuestionDecision,
    },
    AnswerQuestion {
        id: String,
        session_id: String,
        call_id: String,
        answers: Vec<QuestionAnswer>,
    },
    QuestionClaim {
        id: String,
        session_id: String,
        call_id: String,
        claim_id: String,
        hold: bool,
    },
    CompactCommand {
        id: String,
        session_id: String,
        raw_input: String,
        has_attachments: bool,
    },
    Ready {
        url: String,
    },
    Permission {
        id: String,
        session_id: String,
        preset: String,
    },
    Model {
        id: String,
        session_id: String,
        provider: String,
        model: String,
        reasoning_effort: Option<String>,
    },
    AgentPreset {
        id: String,
        session_id: String,
        agent_preset: String,
    },
    TeamMode {
        id: String,
        session_id: String,
        enabled: bool,
    },
    PresetCatalogChanged,
    #[cfg(test)]
    McpResult {
        id: String,
        part: String,
        more: bool,
    },
    Title {
        id: String,
        session_id: String,
        title: String,
    },
    Fork {
        id: String,
        session_id: String,
        at_seq: Option<u64>,
        allow_migration: bool,
    },
    OpenFork {
        session_id: String,
        fork_id: String,
    },
    Prompt {
        id: String,
        session_id: String,
        submitted: SubmittedPrompt,
        placement: InputPlacement,
    },
    UpdateQueue {
        id: String,
        session_id: String,
        item: String,
        action: dshr_agent_core::QueueAction,
    },
    DecideApproval {
        id: String,
        session_id: String,
        approval_id: String,
        decision: RemoteApprovalDecision,
    },
    Cancel {
        id: String,
        session_id: String,
    },
    ChildPrompt {
        id: String,
        session_id: String,
        child_session_id: String,
        submitted: SubmittedPrompt,
        placement: InputPlacement,
    },
    ChildInterrupt {
        id: String,
        session_id: String,
        child_session_id: String,
    },
    WorkspaceAction {
        id: String,
        session_id: String,
        action: WorkspaceAction,
        stop_activity: bool,
    },
    UiSettingsChanged,
    Fatal {
        message: String,
    },
}

#[cfg(test)]
impl Host {
    pub(super) fn goal_activation(&self, goal: Option<Value>) {
        let _ = self.activity.send(TurnActivity::GoalActivation(goal));
    }

    pub(super) fn plan_review(&self, review: PlanReviewRequest) {
        let _ = self.activity.send(TurnActivity::PlanReview(review));
    }

    pub(super) fn plan_review_closed(&self, call_id: &str) {
        let _ = self
            .activity
            .send(TurnActivity::PlanReviewClosed(call_id.into()));
    }
    pub(super) fn question(&self, request: QuestionRequest, reply: QuestionResponder) {
        let _ = self.activity.send(TurnActivity::Question(request, reply));
    }

    pub(super) fn question_closed(&self, call_id: &str) {
        let _ = self
            .activity
            .send(TurnActivity::QuestionClosed(call_id.into()));
    }
    #[cfg(test)]
    pub(super) fn start(
        home: PathBuf,
        session: Option<ActiveSession>,
        page: PluginsPage,
        children: ChildTurns,
    ) -> io::Result<(Self, Receiver<HostEvent>)> {
        let comparison = children.comparison_mcp.clone();
        let (host, updates) = Self::spawn(children, move |shutdown, events| {
            run(&home, session.as_ref(), Some(page), shutdown, events)
        })?;
        *comparison.lock().unwrap() = Some(host.mcp_channel());
        Ok((host, updates))
    }

    #[cfg(test)]
    pub(super) fn upstream_runner(home: PathBuf) -> io::Result<(Self, Receiver<HostEvent>)> {
        Self::spawn(ChildTurns::default(), move |shutdown, events| {
            run(&home, None, None, shutdown, events)
        })
    }

    pub(super) fn attach(
        shared: SharedHost,
        home: PathBuf,
        active: ActiveSession,
        children: ChildTurns,
    ) -> io::Result<(Self, Receiver<HostEvent>)> {
        let scope = dshr_agent_core::new_id()?;
        Self::spawn(children, move |shutdown, events| {
            #[cfg(test)]
            let files = Arc::new(
                tempfile::Builder::new()
                    .prefix("session-")
                    .tempdir_in(shared.scratch())?,
            );
            let mut snapshot = selected_snapshot(&active)?;
            shutdown.check()?;
            let config = json!({
                "workspace": active.workspace,
                "sessionId": active.id,
                "subagentCatalogs": &snapshot.subagent_catalogs,
                "workspaceFlags": WorkspaceState::load(&home).map(|state| state.flags(&active.id)).unwrap_or_default(),
                "workspaceChangesRoot": home.join("workspace-changes"),
                "modelCatalog": native_model_catalog(&model_preferences::load(&home).unwrap_or_else(|_| SessionModel::native_default())),
            });
            let history = std::mem::take(&mut snapshot.logs);
            let (frames, mut writer) = shared.attach(scope, config, history, shutdown.clone())?;
            serve(
                frames,
                &mut writer,
                Some(snapshot),
                #[cfg(test)]
                files,
                #[cfg(test)]
                false,
                Some(&active),
                &home,
                shutdown,
                events,
            )
        })
    }

    fn spawn(
        children: ChildTurns,
        start: impl FnOnce(&Cancellation, &HostEvents) -> io::Result<()> + Send + 'static,
    ) -> io::Result<(Self, Receiver<HostEvent>)> {
        let cancellation = Cancellation::default();
        let shutdown = cancellation.clone();
        let (updates, inbox) = async_channel::bounded(16);
        let (finish, finished) = async_channel::bounded(1);
        let (journal, journal_events) = compatibility_journal::channel();
        let (activity, activity_events) = mpsc::channel();
        #[cfg(test)]
        let (mcp, mcp_commands) = async_channel::unbounded();
        #[cfg(test)]
        let mcp = McpChannel {
            commands: mcp,
            shutdown: cancellation.clone(),
            schedule: false,
        };
        let session_detached = Cancellation::default();
        let host_session_detached = session_detached.clone();
        thread::Builder::new()
            .name("dshr-desktop-host".into())
            .spawn(move || {
                let events = HostEvents {
                    updates,
                    session_detached: host_session_detached,
                    journal: journal_events,
                    activity: activity_events,
                    children,
                    #[cfg(test)]
                    mcp: mcp_commands,
                };
                let result = start(&shutdown, &events);
                shutdown.cancel();
                drop(finish);
                let _ = events.updates.send_blocking(HostEvent::Closed(result));
            })?;
        Ok((
            Self {
                #[cfg(test)]
                mcp,
                shutdown: cancellation,
                session_detached,
                finished,
                journal,
                activity,
            },
            inbox,
        ))
    }

    #[cfg(test)]
    pub(super) fn mcp_channel(&self) -> McpChannel {
        self.mcp.clone()
    }

    pub(super) fn detach_session(&self) {
        self.session_detached.cancel();
    }

    pub(super) fn completion(&self) -> Receiver<()> {
        self.finished.clone()
    }

    pub(super) fn journal(&self) -> JournalSender {
        self.journal.clone()
    }

    pub(super) fn turn_activity(&self, running: bool, failed: bool) {
        let _ = self.activity.send(TurnActivity::Status { running, failed });
    }

    pub(super) fn workspace_flags(&self, flags: SessionFlags) {
        let _ = self.activity.send(TurnActivity::Workspace(flags));
    }

    pub(super) fn approval(&self, request: ApprovalNotice) {
        self.journal.refresh();
        let _ = self.activity.send(TurnActivity::Approval(request));
    }

    pub(super) fn approval_closed(&self, id: &str) {
        let _ = self
            .activity
            .send(TurnActivity::ApprovalClosed(id.to_owned()));
    }
}

#[cfg(test)]
impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[cfg(test)]
pub(super) fn desktop_node(executable: PathBuf) -> Command {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .envs(env::vars_os().filter(|(key, _)| {
            matches!(
                key.to_string_lossy().to_ascii_lowercase().as_str(),
                "path"
                    | "systemroot"
                    | "windir"
                    | "comspec"
                    | "temp"
                    | "tmp"
                    | "userprofile"
                    | "localappdata"
                    | "appdata"
                    | "programdata"
                    | "programfiles"
                    | "programfiles(x86)"
                    | "pathext"
                    | "homedrive"
                    | "homepath"
            )
        }))
        .env("ELECTRON_RUN_AS_NODE", "1")
        .creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
fn run(
    home: &Path,
    session: Option<&ActiveSession>,
    page: Option<PluginsPage>,
    shutdown: &Cancellation,
    events: &HostEvents,
) -> io::Result<()> {
    shutdown.check()?;
    let executable = desktop_installation()?;
    let host_home = home.join("official-desktop");
    let _profile_lease = lock_profile(&host_home, shutdown)?;
    let scratch = home.join("compat-runtime");
    fs::create_dir_all(&scratch)?;
    let files = Arc::new(
        tempfile::Builder::new()
            .prefix("desktop-")
            .tempdir_in(scratch)?,
    );
    let (supervisor, snapshot) = if page.is_some() {
        prepare(files.path(), &host_home, session)?
    } else {
        // The upstream runner resumes agents. Give only this isolated comparison
        // its own writable JSONL store, with no desktop bridge or Core projection.
        let supervisor = files.path().join("host.mjs");
        fs::write(&supervisor, include_str!("../compat/host.mjs"))?;
        fs::write(
            host_home.join("cordis.patch.yml"),
            "- id: session-persistence-jsonl\n  config:\n    root: !!js process.env.DSHR_COMPAT_SESSIONS\n",
        )?;
        (supervisor, prepare_snapshot(files.path(), None)?)
    };
    let preferred =
        model_preferences::load(home).unwrap_or_else(|_| SessionModel::native_default());
    shutdown.check()?;
    let mut child = desktop_node(executable)
        .arg(&supervisor)
        .arg(&host_home)
        .current_dir(files.path())
        .env(
            "DSHR_COMPAT_SESSION_ID",
            session.map_or("", |session| &session.id),
        )
        .env("DSHR_COMPAT_SESSIONS", files.path().join("host-sessions"))
        .env(
            "DSHR_COMPAT_SUBAGENT_CATALOGS",
            files.path().join("subagent-catalogs.json"),
        )
        .env("DSHR_COMPAT_ATTACHMENT_HOME", home)
        .env(
            "DSHR_COMPAT_WORKSPACE_CHANGES",
            home.join("workspace-changes"),
        )
        .env(
            "DSHR_COMPAT_DELEGATION",
            home.join(crate::delegation_preferences::FILE),
        )
        .env(
            "DSHR_COMPAT_WORKSPACE_FLAGS",
            serde_json::to_string(
                &session
                    .map(|active| WorkspaceState::load(home).map(|state| state.flags(&active.id)))
                    .transpose()?
                    .unwrap_or_default(),
            )?,
        )
        .env("DSHR_COMPAT_PAGE", page.map_or("", PluginsPage::name))
        .env(
            "DSHR_COMPAT_MODEL_CATALOG",
            native_model_catalog(&preferred).to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped Host stdout");
    let mut stdin = child.stdin.take().expect("piped Host stdin");
    let (send_frame, frames) = mpsc::sync_channel(16);
    let reader = thread::Builder::new()
        .name("dshr-desktop-host-frames".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let frame = match (&mut reader).take(FRAME_LIMIT + 1).read_line(&mut line) {
                    Ok(0) => return,
                    Ok(length) if length as u64 <= FRAME_LIMIT => {
                        serde_json::from_str(&line).map_err(io::Error::from)
                    }
                    Ok(_) => Err(io::Error::other("官方插件 Host 消息超出限制")),
                    Err(error) => Err(error),
                };
                let failed = frame.is_err();
                if send_frame.send(frame).is_err() || failed {
                    return;
                }
            }
        });
    match reader {
        Ok(reader) => {
            let result = serve(
                frames,
                &mut stdin,
                snapshot,
                files.clone(),
                true,
                session,
                home,
                shutdown,
                events,
            );
            drop(stdin);
            stop_child(&mut child);
            let _ = reader.join();
            result
        }
        Err(error) => {
            drop(stdin);
            stop_child(&mut child);
            Err(error)
        }
    }
}

#[cfg(test)]
fn prepare(
    scratch: &Path,
    host_home: &Path,
    session: Option<&ActiveSession>,
) -> io::Result<(PathBuf, Option<CompatibilitySnapshot>)> {
    let snapshot = prepare_snapshot(scratch, session)?;
    let bridge = host_home.join("bridge");
    let module = Url::from_file_path(bridge.join("schedule.mjs"))
        .map_err(|()| io::Error::other("无法定位会话插件桥接模块"))?;
    let module = serde_json::to_string(module.as_str())?;
    // The installation-owned patch loads after the editable Desktop profile patch.
    let overlay = format!(
        concat!(
            "- id: session-persistence-jsonl\n",
            "  disabled: false\n",
            "  config:\n",
            "    root: !!js process.env.DSHR_COMPAT_SESSIONS\n",
            "- id: attachment-local\n",
            "  config:\n",
            "    dshHome: !!js process.env.DSHR_COMPAT_ATTACHMENT_HOME\n",
            "- insert:\n",
            "    - id: dshr-desktop-compat\n",
            "      name: {}\n",
            "      config:\n",
            "        sessionId: !!js process.env.DSHR_COMPAT_SESSION_ID\n",
            "        selectedWindow: true\n",
            "        page: !!js process.env.DSHR_COMPAT_PAGE\n",
            "        workspaceFlags: !!js JSON.parse(process.env.DSHR_COMPAT_WORKSPACE_FLAGS)\n",
            "        subagentCatalogsPath: !!js process.env.DSHR_COMPAT_SUBAGENT_CATALOGS\n",
            "        workspaceChangesRoot: !!js process.env.DSHR_COMPAT_WORKSPACE_CHANGES\n",
            "        delegationPath: !!js process.env.DSHR_COMPAT_DELEGATION\n",
            "        modelCatalog: !!js JSON.parse(process.env.DSHR_COMPAT_MODEL_CATALOG)\n",
        ),
        module
    );
    fs::write(host_home.join("cordis.patch.yml"), overlay)?;
    prepare_bridge(&bridge)?;
    fs::write(
        bridge.join("desktop-mcp-dispatch.mjs"),
        include_str!("../../plugin-host/src/desktop-mcp-dispatch.mjs"),
    )?;
    fs::write(
        bridge.join("mcp.mjs"),
        include_str!("../compat/mcp.mjs").replace(
            "../../plugin-host/src/desktop-mcp-dispatch.mjs",
            "./desktop-mcp-dispatch.mjs",
        ),
    )?;
    fs::write(
        bridge.join("comparison-catalog.mjs"),
        include_str!("../compat/comparison-catalog.mjs"),
    )?;
    fs::write(
        bridge.join("desktop-delivery.mjs"),
        include_str!("../../plugin-host/src/desktop-delivery.mjs"),
    )?;
    fs::write(
        bridge.join("schedule.mjs"),
        include_str!("../compat/schedule.mjs").replace(
            "../../plugin-host/src/desktop-delivery.mjs",
            "./desktop-delivery.mjs",
        ),
    )?;
    fs::write(
        bridge.join("client.js"),
        concat!(
            include_str!("../compat/client.js"),
            include_str!("../compat/sidebar-preview.js")
        ),
    )?;
    fs::write(scratch.join("host.mjs"), include_str!("../compat/host.mjs"))?;
    let supervisor = scratch.join("comparison-host.mjs");
    fs::write(&supervisor, include_str!("../compat/comparison-host.mjs"))?;
    Ok((supervisor, snapshot))
}

#[cfg(test)]
fn selected_snapshot(session: &ActiveSession) -> io::Result<CompatibilitySnapshot> {
    let read = || {
        session
            .store
            .compatibility_snapshot(&session.workspace, &session.id)
    };
    match read() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            session.store.save_draft(&session.workspace, &session.id)?;
            read()
        }
        result => result,
    }
}

#[cfg(test)]
pub(super) fn write_snapshot(log: &dshr_session_log::SessionLog, store: &Path) -> io::Result<()> {
    use dshr_session_log::{Encoding, artifact_path};
    let artifact = artifact_path(store, log.header(), Encoding::Zstandard)?;
    fs::create_dir_all(artifact.parent().ok_or(io::ErrorKind::InvalidData)?)?;
    let mut output = io::BufWriter::new(fs::File::create_new(artifact)?);
    log.write(&mut output, Encoding::Zstandard)?;
    output.flush()
}

#[cfg(test)]
fn prepare_snapshot(
    scratch: &Path,
    session: Option<&ActiveSession>,
) -> io::Result<Option<CompatibilitySnapshot>> {
    let mirror = scratch.join("host-sessions");
    fs::create_dir(&mirror)?;
    let mut snapshot = session.map(selected_snapshot).transpose()?;
    if let Some(view) = &mut snapshot {
        for log in view.logs.drain(..) {
            write_snapshot(&log, &mirror)?;
        }
        fs::write(
            scratch.join("subagent-catalogs.json"),
            serde_json::to_vec(&view.subagent_catalogs)?,
        )?;
    }
    Ok(snapshot)
}

#[cfg(test)]
pub(super) fn prepare_bridge(bridge: &Path) -> io::Result<()> {
    fs::create_dir_all(bridge)?;
    fs::write(
        bridge.join("package.json"),
        serde_json::to_vec(&json!({
            "name": "dshr-desktop-compat", "version": "0.1.0", "private": true,
            "exports": {"./client": "./client.js"},
            "dsh": {"client": {"platform": "web", "inject": ["@deepseek-ai/dsh-client-ui-workspace"]}},
        }))?,
    )?;
    fs::write(
        bridge.join("permissions.mjs"),
        include_str!("../compat/permissions.mjs"),
    )?;
    fs::write(
        bridge.join("journal.mjs"),
        include_str!("../compat/journal.mjs"),
    )?;
    fs::write(
        bridge.join("references.mjs"),
        include_str!("../compat/references.mjs"),
    )?;
    fs::write(
        bridge.join("session-export.mjs"),
        include_str!("../compat/session-export.mjs"),
    )?;
    fs::write(bridge.join("jobs.mjs"), include_str!("../compat/jobs.mjs"))?;
    fs::write(
        bridge.join("workspace-changes.mjs"),
        include_str!("../compat/workspace-changes.mjs"),
    )?;
    fs::write(
        bridge.join("attachments.mjs"),
        include_str!("../compat/attachments.mjs"),
    )?;
    fs::write(
        bridge.join("workspace.mjs"),
        include_str!("../compat/workspace.mjs"),
    )?;
    fs::write(
        bridge.join("terminal.mjs"),
        include_str!("../compat/terminal.mjs"),
    )?;
    Ok(())
}

pub(super) fn native_model_catalog(preferred: &SessionModel) -> Value {
    let efforts = [
        (ReasoningEffort::Off, "Off"),
        (ReasoningEffort::Low, "Low"),
        (ReasoningEffort::High, "High"),
        (ReasoningEffort::Max, "Max"),
    ]
    .map(|(effort, name)| json!({"id": effort.name(), "name": name}));
    let models = DeepSeekModel::BUILTIN_MODELS.map(|(id, name)| {
        json!({
            "id": id,
            "name": name,
            "reasoning": {
                "efforts": efforts,
                "defaultEffort": DeepSeekModel::INTERACTIVE_DEFAULT_EFFORT.name(),
            },
        })
    });
    json!({
        "default": preferred,
        "routableProviders": [DeepSeekModel::PROVIDER],
        "groups": [{"id": DeepSeekModel::PROVIDER, "name": "DeepSeek API", "models": models}],
        "failures": [],
    })
}

#[cfg(test)]
fn lock_profile(home: &Path, shutdown: &Cancellation) -> io::Result<File> {
    fs::create_dir_all(home)?;
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("dshr-host.lock"))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        shutdown.check()?;
        match lease.try_lock() {
            Ok(()) => return Ok(lease),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(35))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "官方插件配置正由另一个窗口使用",
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

// Tests that hold the process-wide plugin runtime for different temporary profiles.
#[cfg(test)]
pub(crate) static PROFILE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn desktop_installation() -> io::Result<PathBuf> {
    let executable = env::var_os("DSHR_DESKTOP_DSH")
        .map(PathBuf::from)
        .or_else(bundled_distribution)
        .or_else(development_distribution)
        .or_else(|| {
            env::var_os("LOCALAPPDATA").map(|root| {
                PathBuf::from(root)
                    .join("Programs")
                    .join("DeepSeek Harness")
                    .join("DeepSeek Harness.exe")
            })
        });
    executable
        .filter(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "未找到 DeepSeek Harness Desktop 资源。请确认 resources/app.asar 存在或设置 DSHR_DESKTOP_DSH。",
            )
        })
}

// Self-contained distribution: dshr.exe alongside resources/app.asar (no DeepSeek Harness.exe).
fn bundled_distribution() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let asar = exe.parent()?.join("resources").join("app.asar");
    asar.is_file().then_some(exe)
}

// Local development builds use the verified distribution staged by tools/uc.
// A partial staging directory must fail closed instead of switching releases.
fn development_distribution() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        let exe = env::current_exe().ok()?;
        let directory = exe.parent()?.join("dsh-0.3.0-rc.1");
        if !directory.is_dir() {
            return None;
        }
        let official = directory.join("DeepSeek Harness.exe");
        if official.is_file() {
            return Some(official);
        }
        let asar = directory.join("resources").join("app.asar");
        asar.is_file().then_some(asar)
    }
    #[cfg(not(debug_assertions))]
    None
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn serve(
    frames: mpsc::Receiver<io::Result<HostFrame>>,
    stdin: &mut dyn Write,
    snapshot: Option<CompatibilitySnapshot>,
    #[cfg(test)] files: Arc<TempDir>,
    #[cfg(test)] comparison: bool,
    session: Option<&ActiveSession>,
    home: &Path,
    shutdown: &Cancellation,
    events: &HostEvents,
) -> io::Result<()> {
    let updates = &events.updates;
    let (mut next, mut subagents) = snapshot
        .map(|snapshot| (snapshot.event_count, snapshot.subagents))
        .unwrap_or_default();
    let mut scan_after = Instant::now();
    let started = Instant::now();
    let mut ui_preferences = UiPreferences::load(home).unwrap_or_default();
    let mut ready = false;
    #[cfg(test)]
    let mut schedule_status_before_ready = None;
    let mut actions = PendingActions::default();
    let mut job_commands = PendingActions::default();
    let mut feedback_writes = PendingActions::default();
    let mut question_waits = HashMap::<String, WindowQuestion>::new();
    let mut forks = HashMap::new();
    let mut assistant = AssistantCursor::default();
    let mut child_feeds: HashMap<String, (TurnJournal, AssistantCursor)> = HashMap::new();
    #[cfg(test)]
    let mut mcp_requests = PendingMcp::default();
    let (reference_catalog_loaded, reference_catalog_results) =
        mpsc::channel::<io::Result<Vec<SessionReferenceEntry>>>();
    let mut reference_catalog: Option<(Instant, Vec<SessionReferenceEntry>)> = None;
    let mut reference_waiters = Vec::<(String, String, usize)>::new();
    while !shutdown.is_cancelled() {
        if let Ok(result) = reference_catalog_results.try_recv() {
            reference_catalog = result.ok().map(|entries| (Instant::now(), entries));
            for (id, query, limit) in reference_waiters.drain(..) {
                let reply = session
                    .filter(|_| !events.session_detached.is_cancelled())
                    .zip(reference_catalog.as_ref())
                    .map(|(active, (_, entries))| {
                        reference_candidates(active, entries, &query, limit)
                    });
                write_reply(stdin, "dshr:reference-candidates-result", &id, reply)?;
            }
        }
        #[cfg(test)]
        if ready {
            mcp_requests.poll(&events.mcp, stdin)?;
        }
        if ready && let Some(active) = session {
            let running_children = events.children.journals(active);
            let settled_child = child_feeds.iter().any(|(id, (old, _))| {
                running_children
                    .get(id)
                    .is_none_or(|journal| !journal.same_feed(old))
            });
            if Instant::now() >= scan_after || settled_child {
                sync_subagents(stdin, active, &mut subagents)?;
                scan_after = Instant::now() + Duration::from_millis(250);
            }
            sync_child_assistant(stdin, running_children, &mut child_feeds, &subagents)?;
            events.journal.drain(active, &mut next, |event| {
                write_parent_event(stdin, active, &mut subagents, event)
            })?;
            if let Some(batch) = events.journal.take_assistant(&mut assistant, next) {
                write_frame(
                    stdin,
                    &json!({"type": "dshr:assistant", "sessionId": active.id, "batch": batch}),
                )?;
            }
            for activity in events.activity.try_iter() {
                let frame = match activity {
                    TurnActivity::Status { running, failed } => {
                        json!({"type": "dshr:turn-activity",
                        "sessionId": active.id, "running": running, "failed": failed})
                    }
                    TurnActivity::Approval(request) => json!({"type": "dshr:approval",
                        "sessionId": active.id, "request": request}),
                    TurnActivity::ApprovalClosed(id) => json!({"type": "dshr:approval-closed",
                        "sessionId": active.id, "approvalId": id}),
                    TurnActivity::Workspace(flags) => json!({"type": "dshr:workspace-flags",
                        "sessionId": active.id, "flags": flags}),
                    TurnActivity::GoalActivation(goal) => json!({"type": "dshr:goal-activation",
                        "sessionId": active.id, "goal": goal}),
                    TurnActivity::PlanReview(request) => {
                        json!({"type":"dshr:plan-review", "sessionId":active.id, "request":request})
                    }
                    TurnActivity::PlanReviewClosed(id) => {
                        json!({"type":"dshr:plan-review-closed", "sessionId":active.id, "callId":id})
                    }
                    TurnActivity::Question(request, reply) => {
                        if request.remaining_ms.is_some() {
                            question_waits
                                .entry(request.call_id.clone())
                                .or_insert_with(|| WindowQuestion {
                                    reply,
                                    claims: HashMap::new(),
                                });
                        }
                        json!({"type":"dshr:question", "sessionId":active.id, "request":request})
                    }
                    TurnActivity::QuestionClosed(id) => {
                        question_waits.remove(&id);
                        json!({"type":"dshr:question-closed", "sessionId":active.id, "callId":id})
                    }
                };
                write_frame(stdin, &frame)?;
            }
            job_commands.poll(|id, result| {
                write_reply(stdin, "dshr:job-result", id, Some(json!(result)))
            })?;
            feedback_writes.poll(|id, result| {
                if matches!(
                    result,
                    ActionResult::Feedback(MessageFeedbackResult::Committed)
                ) {
                    sync_journal(&events.journal, session, &mut next, stdin, &mut subagents)?;
                    sync_subagents(stdin, active, &mut subagents)?;
                    let _ = updates.try_send(HostEvent::FeedbackChanged);
                }
                write_reply(
                    stdin,
                    "dshr:message-feedback-result",
                    id,
                    Some(json!(result)),
                )
            })?;
        }
        actions.poll(|id, result| {
            if ready
                && session.is_some()
                && matches!(
                    result,
                    ActionResult::Goal(GoalActionResult::Applied(_))
                        | ActionResult::GoalCommand(_)
                        | ActionResult::CompactCommand(_)
                        | ActionResult::PlanCommand(_)
                )
            {
                sync_journal(&events.journal, session, &mut next, stdin, &mut subagents)?;
            }
            action_reply(stdin, id, result)
        })?;
        let frame = match frames.recv_timeout(Duration::from_millis(35)) {
            Ok(frame) => frame?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !ready && started.elapsed() > Duration::from_secs(25) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "官方插件 Host 启动超时",
                    ));
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "官方插件 Host 已断开",
                ));
            }
        };
        if shutdown.is_cancelled() {
            break;
        }
        let attached_session = session.filter(|_| !events.session_detached.is_cancelled());
        match frame {
            #[cfg(test)]
            HostFrame::McpResult { id, part, more } if ready => {
                mcp_requests.receive(id, part, more);
            }
            HostFrame::ReferenceCandidates {
                id,
                session_id,
                query,
                limit,
            } if ready => {
                let Some(active) = attached_session.filter(|active| active.id == session_id) else {
                    write_reply(stdin, "dshr:reference-candidates-result", &id, None)?;
                    continue;
                };
                if let Some((loaded, entries)) = &reference_catalog
                    && loaded.elapsed() < Duration::from_secs(10)
                {
                    let reply = reference_candidates(active, entries, &query, limit);
                    write_reply(stdin, "dshr:reference-candidates-result", &id, Some(reply))?;
                } else if reference_waiters.len() < 64 {
                    if reference_waiters.is_empty() {
                        let send = reference_catalog_loaded.clone();
                        let store = active.store.clone();
                        let loader = thread::Builder::new()
                            .name("dshr-reference-catalog".into())
                            .spawn(move || {
                                let _ = send.send(store.reference_catalog(&HashMap::new()));
                            });
                        if loader.is_err() {
                            write_reply(stdin, "dshr:reference-candidates-result", &id, None)?;
                            continue;
                        }
                    }
                    reference_waiters.push((id, query, limit));
                } else {
                    write_reply(stdin, "dshr:reference-candidates-result", &id, None)?;
                }
            }
            HostFrame::ExportSync { id, session_id } if ready => {
                let active = session.filter(|active| active.id == session_id);
                if let Some(active) = active {
                    sync_subagents(stdin, active, &mut subagents)?;
                    sync_journal(
                        &events.journal,
                        Some(active),
                        &mut next,
                        stdin,
                        &mut subagents,
                    )?;
                }
                write_reply(
                    stdin,
                    "dshr:export-sync-result",
                    &id,
                    Some(json!(active.is_some())),
                )?;
            }
            HostFrame::MessageFeedback {
                id,
                session_id,
                target_session_id,
                write,
            } if ready => {
                let Some(active) = attached_session.filter(|active| active.id == session_id) else {
                    write_reply(
                        stdin,
                        "dshr:message-feedback-result",
                        &id,
                        Some(json!(ActionResult::Unavailable)),
                    )?;
                    continue;
                };
                let root = active.id == target_session_id;
                if !root {
                    sync_subagents(stdin, active, &mut subagents)?;
                    if !subagents.contains_key(&target_session_id) {
                        write_reply(
                            stdin,
                            "dshr:message-feedback-result",
                            &id,
                            Some(json!(ActionResult::Unavailable)),
                        )?;
                        continue;
                    }
                }
                let result = if let Some(write) = write {
                    // Open the cold writer first. A live owner consumes the same event at its next checkpoint.
                    match active.store.commit_message_feedback(
                        &active.workspace,
                        &target_session_id,
                        &write,
                    ) {
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            if root {
                                feedback_writes.forward(
                                    updates,
                                    &id,
                                    TurnAction::MessageFeedback(write),
                                )
                            } else {
                                feedback_writes.track(&id, |reply| {
                                    events
                                        .children
                                        .submit_message_feedback(
                                            active,
                                            &target_session_id,
                                            write,
                                            reply,
                                        )
                                        .is_ok()
                                })
                            }
                        }
                        result => Some(ActionResult::feedback(result)),
                    }
                } else {
                    Some(ActionResult::Accepted)
                };
                if let Some(result) = result {
                    if matches!(
                        result,
                        ActionResult::Accepted
                            | ActionResult::Feedback(MessageFeedbackResult::Committed)
                    ) {
                        if root {
                            sync_journal(
                                &events.journal,
                                Some(active),
                                &mut next,
                                stdin,
                                &mut subagents,
                            )?;
                        } else {
                            sync_subagents(stdin, active, &mut subagents)?;
                        }
                        if root
                            && matches!(
                                result,
                                ActionResult::Feedback(MessageFeedbackResult::Committed)
                            )
                        {
                            let _ = updates.try_send(HostEvent::FeedbackChanged);
                        }
                    }
                    write_reply(
                        stdin,
                        "dshr:message-feedback-result",
                        &id,
                        Some(json!(result)),
                    )?;
                }
            }
            HostFrame::ExportCommand {
                id,
                session_id,
                execution,
                raw_input,
                has_attachments,
            } if ready => {
                let result = if let Some(active) =
                    attached_session.filter(|active| active.id == session_id)
                {
                    match active.store.record_export_command(
                        &active.workspace,
                        &active.id,
                        &execution,
                        &raw_input,
                        has_attachments,
                    ) {
                        Ok(()) => {
                            sync_journal(
                                &events.journal,
                                Some(active),
                                &mut next,
                                stdin,
                                &mut subagents,
                            )?;
                            json!(true)
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => json!("busy"),
                        Err(_) => Value::Null,
                    }
                } else {
                    Value::Null
                };
                write_reply(stdin, "dshr:export-command-result", &id, Some(result))?;
            }
            HostFrame::Job {
                id,
                session_id,
                command,
            } if ready => {
                let result = if let Some(active) =
                    attached_session.filter(|active| active.id == session_id)
                {
                    job_commands.track(&id, |reply| {
                        events
                            .children
                            .submit_job_command(
                                &active.workspace,
                                &active.id,
                                command,
                                move |result| {
                                    let _ = reply.send(result);
                                },
                            )
                            .is_ok()
                    })
                } else {
                    Some(ActionResult::Unavailable)
                };
                if let Some(result) = result {
                    write_reply(stdin, "dshr:job-result", &id, Some(json!(result)))?;
                }
            }
            HostFrame::Ready { url } if !ready => {
                let _url = host_url(&url)
                    .ok_or_else(|| io::Error::other("官方插件 Host 返回了无效地址"))?;
                ready = true;
                if updates
                    .send_blocking(HostEvent::Ready {
                        #[cfg(test)]
                        url: _url,
                        #[cfg(test)]
                        files: files.clone(),
                    })
                    .is_err()
                {
                    break;
                }
                #[cfg(test)]
                if let Some(active) = schedule_status_before_ready.take()
                    && updates
                        .send_blocking(HostEvent::ScheduleActive(active))
                        .is_err()
                {
                    break;
                }
            }
            HostFrame::Permission {
                id,
                session_id,
                preset,
            } if ready => {
                let result = attached_session
                    .filter(|active| {
                        active.id == session_id
                            && matches!(preset.as_str(), "read-only" | "workspace-write")
                    })
                    .and_then(|active| {
                        active
                            .store
                            .execute_permission_command_before_mode_change(
                                &active.workspace,
                                &active.id,
                                &preset,
                                |session| events.children.close_session_shell(session),
                            )
                            .ok()
                    });
                let reply = result.as_ref().map(permission_receipt);
                if result.is_some() {
                    sync_journal(&events.journal, session, &mut next, stdin, &mut subagents)?;
                }
                write_reply(stdin, "dshr:permission-result", &id, reply)?;
                if let Some(result) = result
                    && updates
                        .send_blocking(HostEvent::Permission(result.permission))
                        .is_err()
                {
                    break;
                }
            }
            HostFrame::Model {
                id,
                session_id,
                provider,
                model,
                reasoning_effort,
            } if ready => {
                let selection = SessionModel {
                    provider,
                    model,
                    reasoning_effort,
                };
                let result = attached_session
                    .filter(|active| active.id == session_id)
                    .and_then(|active| {
                        if selection.provider != DeepSeekModel::PROVIDER {
                            let profile = dshr_agent_core::compat_model::DesktopCompatModels::load(
                                &home.join("official-desktop"),
                            )
                            .ok()?;
                            profile.route(&selection).ok()??;
                        }
                        active
                            .store
                            .select_existing_model_route(&active.workspace, &active.id, selection)
                            .ok()
                    });
                let Some(saved) = result else {
                    write_reply(stdin, "dshr:model-result", &id, None)?;
                    continue;
                };
                let remembered = model_preferences::remember(home, &saved.selected);
                if saved.selection_seq.is_some() {
                    sync_journal(&events.journal, session, &mut next, stdin, &mut subagents)?;
                }
                let reply = json!({
                    "selected": saved.selected, "lastUsed": saved.last_used, "selectionSeq": saved.selection_seq,
                    "defaultSaved": remembered.is_ok(),
                });
                write_reply(stdin, "dshr:model-result", &id, Some(reply))?;
                if (saved.selection_seq.is_some() || !matches!(remembered, Ok(false)))
                    && updates
                        .send_blocking(HostEvent::Model {
                            selected: saved.selected,
                            preference_error: remembered.err().map(|error| error.to_string()),
                        })
                        .is_err()
                {
                    break;
                }
            }
            HostFrame::PresetCatalogChanged => {}
            HostFrame::AgentPreset {
                id,
                session_id,
                agent_preset,
            } if ready => {
                // The original registry validates the choice before the bridge sends this frame.
                let result = if let Some(active) =
                    attached_session.filter(|active| active.id == session_id)
                    && WorkspaceState::load(home)
                        .is_ok_and(|state| !state.flags(&session_id).archived)
                {
                    active.store.set_agent_preset(
                        &active.workspace,
                        &session_id,
                        &agent_preset,
                        true,
                    )
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "无可用的预设或会话",
                    ))
                };
                let reply = match result {
                    Ok(event) => {
                        if event.is_some() {
                            sync_journal(
                                &events.journal,
                                session,
                                &mut next,
                                stdin,
                                &mut subagents,
                            )?;
                            if updates
                                .send_blocking(HostEvent::AgentPreset(agent_preset.clone()))
                                .is_err()
                            {
                                break;
                            }
                        }
                        json!({"selected":agent_preset})
                    }
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                        json!("locked")
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        let started = session.is_some_and(|active| {
                            active
                                .store
                                .is_agent_preset_locked(&active.workspace, &session_id)
                                .unwrap_or(false)
                        });
                        json!(if started { "locked" } else { "busy" })
                    }
                    Err(_) => Value::Null,
                };
                write_reply(stdin, "dshr:agent-preset-result", &id, Some(reply))?;
            }
            HostFrame::TeamMode {
                id,
                session_id,
                enabled,
            } if ready => {
                let result = attached_session
                    .filter(|active| active.id == session_id)
                    .filter(|_| {
                        WorkspaceState::load(home)
                            .is_ok_and(|state| !state.flags(&session_id).archived)
                    })
                    .map(|active| {
                        active
                            .store
                            .set_team_mode(&active.workspace, &session_id, enabled)
                    });
                let reply = match result {
                    Some(Ok(changed)) => {
                        if changed {
                            sync_journal(
                                &events.journal,
                                session,
                                &mut next,
                                stdin,
                                &mut subagents,
                            )?;
                            if updates.send_blocking(HostEvent::TeamMode(enabled)).is_err() {
                                break;
                            }
                        }
                        "accepted"
                    }
                    Some(Err(error)) if error.kind() == io::ErrorKind::WouldBlock => "busy",
                    _ => "unavailable",
                };
                write_reply(stdin, "dshr:team-mode-result", &id, Some(json!(reply)))?;
            }
            HostFrame::Title {
                id,
                session_id,
                title,
            } if ready => {
                let result = attached_session
                    .filter(|active| active.id == session_id || forks.contains_key(&session_id))
                    .zip(
                        UiPreferences::load(home)
                            .ok()
                            .and_then(|prefs| prefs.max_title_bytes),
                    )
                    .map(|(active, limit)| {
                        active
                            .store
                            .rename(&active.workspace, &session_id, &title, limit)
                    });
                let reply = match &result {
                    Some(Ok(saved)) => Some(json!(saved)),
                    Some(Err(error)) if error.kind() == io::ErrorKind::InvalidInput => {
                        Some(json!({"invalid": true}))
                    }
                    _ => None,
                };
                if let (Some(active), Some(Ok(_))) = (session, &result) {
                    if session_id == active.id {
                        sync_journal(&events.journal, session, &mut next, stdin, &mut subagents)?;
                    } else if let Some(cursor) = forks.get_mut(&session_id) {
                        let log = active.store.committed_log(&active.workspace, &session_id)?;
                        let pending = log
                            .events()
                            .get(*cursor..)
                            .ok_or_else(|| io::Error::other("fork journal moved backwards"))?;
                        for event in pending {
                            write_journal_event(stdin, &session_id, event)?;
                        }
                        *cursor = log.events().len();
                    }
                }
                write_reply(stdin, "dshr:title-result", &id, reply)?;
                if let Some(Ok(title)) = result {
                    let event = if forks.contains_key(&session_id) {
                        HostEvent::ForkTitle {
                            session: session_id,
                            title,
                        }
                    } else {
                        HostEvent::Title(title)
                    };
                    if updates.send_blocking(event).is_err() {
                        break;
                    }
                }
            }
            HostFrame::Fork {
                id,
                session_id,
                at_seq,
                allow_migration,
            } if ready => {
                let mut created = false;
                let reply = if let Some(active) =
                    attached_session.filter(|active| active.id == session_id)
                {
                    match active.store.fork_session(
                        &active.workspace,
                        &active.id,
                        at_seq,
                        allow_migration,
                    ) {
                        Ok(SessionFork::Created(child)) => {
                            created = true;
                            if let Ok(log) = active.store.committed_log(&active.workspace, &child) {
                                #[cfg(test)]
                                if comparison {
                                    write_snapshot(&log, &files.path().join("host-sessions"))?;
                                }
                                forks.insert(child.clone(), log.events().len());
                                send_history(stdin, "dshr:fork-open", &child, &log)?;
                                write_frame(
                                    stdin,
                                    &json!({"type":"dshr:fork-open", "sessionId":child}),
                                )?;
                            }
                            json!({"sessionId":child})
                        }
                        Ok(SessionFork::Unavailable) => json!("forkUnavailable"),
                        Ok(SessionFork::MigrationRequired) => json!("migrationRequired"),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => json!("notFound"),
                        Err(_) => Value::Null,
                    }
                } else {
                    json!("notFound")
                };
                write_reply(stdin, "dshr:fork-result", &id, Some(reply))?;
                if created && updates.send_blocking(HostEvent::ForkCreated).is_err() {
                    break;
                }
            }
            HostFrame::OpenFork {
                session_id,
                fork_id,
            } if ready => {
                if attached_session.is_some_and(|active| active.id == session_id)
                    && forks.contains_key(&fork_id)
                    && updates.send_blocking(HostEvent::OpenFork(fork_id)).is_err()
                {
                    break;
                }
            }
            HostFrame::Prompt {
                id,
                session_id,
                submitted,
                placement,
            } if ready => {
                let action = TurnAction::Prompt {
                    prompt: submitted,
                    placement,
                };
                forward_action(
                    session,
                    &session_id,
                    id,
                    action,
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::Goal {
                id,
                session_id,
                action,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::Goal(action),
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            #[cfg(test)]
            HostFrame::ScheduleActive { active } => {
                if !ready {
                    schedule_status_before_ready = Some(active);
                } else if updates
                    .send_blocking(HostEvent::ScheduleActive(active))
                    .is_err()
                {
                    break;
                }
            }
            #[cfg(test)]
            HostFrame::ScheduleChanged => {
                if ready && updates.send_blocking(HostEvent::ScheduleChanged).is_err() {
                    break;
                }
            }
            #[cfg(test)]
            HostFrame::Schedule {
                id,
                session_id,
                request,
            } => {
                let _ = (session_id, request);
                if let Some(result) = actions.track(&id, |_| false) {
                    action_reply(stdin, &id, result)?;
                }
            }
            HostFrame::GoalCommand {
                id,
                session_id,
                command,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::GoalCommand(command),
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::CompactCommand {
                id,
                session_id,
                raw_input,
                has_attachments,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::CompactCommand {
                        raw_input,
                        has_attachments,
                    },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::PlanCommand {
                id,
                session_id,
                command,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::PlanCommand(command),
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::DecidePlan {
                id,
                session_id,
                call_id,
                decision,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::DecidePlan { call_id, decision },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::DecideQuestion {
                id,
                session_id,
                call_id,
                decision,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::DecideQuestion { call_id, decision },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::AnswerQuestion {
                id,
                session_id,
                call_id,
                answers,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::AnswerQuestion { call_id, answers },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::QuestionClaim {
                id,
                session_id,
                call_id,
                claim_id,
                hold,
            } if ready => {
                let result = if let Some(wait) = session
                    .filter(|active| active.id == session_id)
                    .and_then(|_| question_waits.get_mut(&call_id))
                {
                    if !hold {
                        wait.claims.remove(&claim_id);
                        ActionResult::Accepted
                    } else if let std::collections::hash_map::Entry::Vacant(slot) =
                        wait.claims.entry(claim_id)
                        && let Some((claim, remaining)) = wait.reply.claim()
                    {
                        slot.insert(claim);
                        ActionResult::QuestionClaimed(remaining)
                    } else {
                        ActionResult::Unavailable
                    }
                } else {
                    ActionResult::Unavailable
                };
                action_reply(stdin, &id, result)?;
            }
            HostFrame::UpdateQueue {
                id,
                session_id,
                item,
                action,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::UpdateQueue { item, action },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::DecideApproval {
                id,
                session_id,
                approval_id,
                decision,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::DecideApproval {
                        approval_id,
                        decision,
                    },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::Cancel { id, session_id } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::Cancel,
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::ChildPrompt {
                id,
                session_id,
                child_session_id,
                submitted,
                placement,
            } if ready => {
                if let Some(active) = attached_session.filter(|active| {
                    active.id == session_id && subagents.contains_key(&child_session_id)
                }) {
                    if let Some(result) = actions.track(&id, |reply| {
                        events.children.submit(
                            home,
                            active,
                            child_session_id,
                            submitted,
                            placement,
                            reply,
                        );
                        true
                    }) {
                        action_reply(stdin, &id, result)?;
                    }
                } else {
                    action_reply(stdin, &id, ActionResult::ChildUnauthorized)?;
                }
            }
            HostFrame::ChildInterrupt {
                id,
                session_id,
                child_session_id,
            } if ready => {
                let result = if let Some(active) = attached_session.filter(|active| {
                    active.id == session_id && subagents.contains_key(&child_session_id)
                }) {
                    events.children.cancel(active, &child_session_id);
                    ActionResult::Accepted
                } else {
                    ActionResult::ChildUnauthorized
                };
                action_reply(stdin, &id, result)?;
            }
            HostFrame::WorkspaceAction {
                id,
                session_id,
                action,
                stop_activity,
            } if ready => {
                forward_action(
                    session,
                    &session_id,
                    id,
                    TurnAction::Workspace {
                        action,
                        stop_activity,
                    },
                    &mut actions,
                    updates,
                    stdin,
                )?;
            }
            HostFrame::Fatal { message } => return Err(io::Error::other(message)),
            HostFrame::UiSettingsChanged => {
                if ready
                    && let Ok(updated) = UiPreferences::load(home)
                    && updated != ui_preferences
                {
                    ui_preferences = updated;
                    if updates
                        .send_blocking(HostEvent::UiPreferences(updated))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            _ => return Err(io::Error::other("官方插件 Host 协议顺序出错")),
        }
    }
    Ok(())
}

#[cfg(test)]
fn forward_action(
    session: Option<&ActiveSession>,
    session_id: &str,
    id: String,
    action: TurnAction,
    actions: &mut PendingActions,
    updates: &Sender<HostEvent>,
    stdin: &mut dyn Write,
) -> io::Result<()> {
    if !session.is_some_and(|active| active.id == session_id) {
        return action_reply(stdin, &id, ActionResult::Unavailable);
    }
    if let Some(result) = actions.forward(updates, &id, action) {
        action_reply(stdin, &id, result)?;
    }
    Ok(())
}

#[cfg(test)]
fn action_reply(stdin: &mut dyn Write, id: &str, result: ActionResult) -> io::Result<()> {
    write_reply(stdin, "dshr:turn-result", id, Some(json!(result)))
}

#[cfg(test)]
fn sync_journal(
    journal: &JournalReceiver,
    session: Option<&ActiveSession>,
    next: &mut usize,
    stdin: &mut dyn Write,
    cursors: &mut HashMap<String, CompatibilityChildCursor>,
) -> io::Result<()> {
    if let Some(active) = session {
        journal.sync(active, next, |event| {
            write_parent_event(stdin, active, cursors, event)
        })?;
    }
    Ok(())
}

#[cfg(test)]
fn write_parent_event(
    stdin: &mut dyn Write,
    active: &ActiveSession,
    cursors: &mut HashMap<String, CompatibilityChildCursor>,
    event: &Value,
) -> io::Result<()> {
    let fact = &event["data"];
    if event["type"] == "subagent/catalog"
        && matches!(
            fact["mode"].as_str(),
            Some("continuable" | "one-shot" | "unknown")
        )
        && let Some(id) = fact["childId"].as_str()
        && !cursors.contains_key(id)
    {
        match active.store.committed_log(&active.workspace, id) {
            Ok(log)
                if log.header()["origin"] == "subagent"
                    && log.header()["parentSession"] == active.id
                    && log.header()["createdAt"] == fact["childCreatedAt"] =>
            {
                // A catalog subscriber must be able to open the child's log at once.
                // The directory index may still lag behind this committed relationship.
                sync_subagent_log(stdin, cursors, id, &log, String::new())?;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Err(error),
            _ => (), // Original history reports missing or invalid children itself.
        }
    }
    write_journal_event(stdin, &active.id, event)
}

#[cfg(test)]
fn sync_subagents(
    stdin: &mut dyn Write,
    active: &ActiveSession,
    cursors: &mut HashMap<String, CompatibilityChildCursor>,
) -> io::Result<()> {
    let entries = match active
        .store
        .compatibility_children(&active.workspace, &active.id)
    {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let id = entry.header["id"].as_str().expect("validated session id");
        let parent = entry.header["parentSession"]
            .as_str()
            .expect("indexed parent");
        if (parent != active.id && !cursors.contains_key(parent))
            || cursors
                .get(id)
                .is_some_and(|cursor| cursor.revision == entry.revision)
        {
            continue;
        }
        let Some(log) = active
            .store
            .compatibility_child_log(&active.workspace, &entry.header)?
        else {
            continue;
        };
        sync_subagent_log(stdin, cursors, id, &log, entry.revision)?;
    }
    Ok(())
}

#[cfg(test)]
fn sync_subagent_log(
    stdin: &mut dyn Write,
    cursors: &mut HashMap<String, CompatibilityChildCursor>,
    id: &str,
    log: &dshr_session_log::SessionLog,
    revision: String,
) -> io::Result<()> {
    let from = match cursors.get(id) {
        Some(cursor) => cursor.next,
        None if log.events().is_empty() => return Ok(()),
        None => {
            write_frame(
                stdin,
                &json!({"type":"dshr:subagent-open", "sessionId":id,
                "header":log.header(), "inheritedEventCount":log.inherited_event_count()?}),
            )?;
            0
        }
    };
    let pending = log
        .events()
        .get(from..)
        .ok_or_else(|| io::Error::other("subagent journal moved backwards"))?;
    for event in pending {
        write_journal_event(stdin, id, event)?;
    }
    cursors.insert(
        id.to_owned(),
        CompatibilityChildCursor {
            next: log.events().len(),
            revision,
        },
    );
    Ok(())
}

#[cfg(test)]
fn sync_child_assistant(
    stdin: &mut dyn Write,
    running: HashMap<String, TurnJournal>,
    feeds: &mut HashMap<String, (TurnJournal, AssistantCursor)>,
    subagents: &HashMap<String, CompatibilityChildCursor>,
) -> io::Result<()> {
    for (id, (old, _)) in feeds.iter() {
        if running
            .get(id)
            .is_none_or(|journal| !journal.same_feed(old))
        {
            write_frame(
                stdin,
                &json!({"type":"dshr:turn-activity", "sessionId":id, "running":false}),
            )?;
        }
    }
    feeds.retain(|id, (old, _)| {
        running
            .get(id)
            .is_some_and(|journal| journal.same_feed(old))
    });
    for (id, journal) in running {
        let Some(child) = subagents.get(&id) else {
            continue;
        };
        let (journal, cursor) = match feeds.entry(id.clone()) {
            std::collections::hash_map::Entry::Occupied(feed) => feed.into_mut(),
            std::collections::hash_map::Entry::Vacant(feed) => {
                write_frame(
                    stdin,
                    &json!({"type":"dshr:turn-activity", "sessionId":id, "running":true}),
                )?;
                feed.insert((journal, AssistantCursor::default()))
            }
        };
        if let Some(batch) = journal.take_assistant(cursor, child.next) {
            write_frame(
                stdin,
                &json!({"type":"dshr:assistant", "sessionId":id, "batch":batch}),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
fn write_journal_event(stdin: &mut dyn Write, id: &str, event: &Value) -> io::Result<()> {
    #[derive(serde::Serialize)]
    struct Frame<'a> {
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(rename = "sessionId")]
        session: &'a str,
        event: &'a Value,
    }
    let frame = Frame {
        kind: "dshr:journal",
        session: id,
        event,
    };
    serde_json::to_writer(&mut *stdin, &frame)?;
    stdin.write_all(b"\n")
}

pub(super) fn permission_receipt(result: &PermissionCommandOutcome) -> Value {
    json!({"commandId": result.command_id, "asOfSeq": result.through_seq,
        "currentValue": result.permission.current_value, "permissionSeq": result.permission_seq})
}

pub(crate) fn reference_candidates(
    active: &ActiveSession,
    entries: &[SessionReferenceEntry],
    query: &str,
    limit: usize,
) -> Value {
    let mut bytes = 0;
    let candidates = rank_session_references(entries, &active.workspace, &active.id, query, limit)
        .into_iter()
        .map(|entry| {
            let mut candidate = json!({
                "sessionId": entry.id, "label": entry.title, "displayTitle": entry.display_title,
                "sameWorkspace": entry.cwd.as_deref() == Some(active.workspace.as_path()),
                "createdAt": entry.created_at,
                "mention": session_reference_mention(&entry.id, &entry.display_title),
            });
            if let Some(cwd) = &entry.cwd {
                candidate["cwd"] = json!(cwd);
            }
            candidate
        })
        .take_while(|candidate| {
            bytes += candidate.to_string().len() + 1;
            bytes as u64 <= FRAME_LIMIT / 2
        })
        .collect::<Vec<_>>();
    Value::Array(candidates)
}

#[cfg(test)]
fn write_reply(
    stdin: &mut dyn Write,
    kind: &str,
    id: &str,
    reply: Option<Value>,
) -> io::Result<()> {
    write_frame(stdin, &json!({"type": kind, "id": id, "result": reply}))
}

#[cfg(test)]
pub(super) fn send_history(
    stdin: &mut dyn Write,
    kind: &str,
    id: &str,
    log: &dshr_session_log::SessionLog,
) -> io::Result<()> {
    let session = &log.header()["id"];
    write_frame(
        stdin,
        &json!({"type":kind, "id":id, "sessionId":session,
        "seed":{"header":log.header(), "count":log.events().len(),
            "inheritedEventCount":log.inherited_event_count()?}}),
    )?;
    for event in log.events() {
        write_frame(
            stdin,
            &json!({"type":kind, "id":id, "sessionId":session,
            "seed":{"event":event}}),
        )?;
    }
    Ok(())
}

#[cfg(test)]
fn write_frame(stdin: &mut dyn Write, frame: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *stdin, frame)?;
    stdin.write_all(b"\n")
}

#[cfg(test)]
pub(super) fn stop_child(child: &mut Child) {
    let started = Instant::now();
    while matches!(child.try_wait(), Ok(None)) && started.elapsed() < Duration::from_secs(4) {
        thread::sleep(Duration::from_millis(35));
    }
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[cfg(test)]
pub(crate) use tests::{BundleRegistry, generate_office_fixture, run_attachment_exit_fixture};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_preferences::Appearance;
    use dshr_agent_core::{
        InteractiveInput, InteractiveTurn, Notification, QueueAction, QueueActionResult,
        SubmittedContent, TurnOutcome, run_interactive_turn,
    };
    use dshr_session_log::{Encoding, SessionPersistence, V4SessionWriter};
    use std::net::{TcpListener, TcpStream};

    fn prepare_catalog(
        home: &Path,
        cancellation: &dshr_agent_core::Cancellation,
    ) -> io::Result<()> {
        use crate::delegation_preferences::catalog_ready;
        if catalog_ready(home) || desktop_installation().is_err() {
            return Ok(());
        }
        cancellation.check()?;
        let (probe, updates) = Host::start(
            home.to_owned(),
            None,
            PluginsPage::Settings,
            Default::default(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(12);
        while !catalog_ready(home) && !cancellation.is_cancelled() && Instant::now() < deadline {
            match updates.try_recv() {
                Ok(HostEvent::Closed(_)) | Err(async_channel::TryRecvError::Closed) => break,
                _ => thread::sleep(Duration::from_millis(25)),
            }
        }
        let finished = probe.completion();
        drop(probe);
        drop(updates);
        let _ = finished.recv_blocking();
        cancellation.check()
    }

    struct FixtureHost {
        host: Host,
        updates: Receiver<HostEvent>,
        url: Url,
        files: Arc<TempDir>,
    }

    pub(crate) struct BundleRegistry {
        process: Child,
        pub(crate) url: String,
    }

    struct DesktopFixture(Child);

    impl Drop for DesktopFixture {
        fn drop(&mut self) {
            stop_child(&mut self.0);
        }
    }

    impl BundleRegistry {
        pub(crate) fn start(home: &Path) -> io::Result<Self> {
            let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/m1.1/desktop-bundle-registry.mjs");
            let process = Command::new(desktop_installation()?)
                .args([script.as_os_str(), home.as_os_str()])
                .env_remove("NODE_OPTIONS")
                .env("ELECTRON_RUN_AS_NODE", "1")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut registry = Self {
                process,
                url: String::new(),
            };
            let output = registry
                .process
                .stdout
                .take()
                .expect("piped registry stdout");
            BufReader::new(output).read_line(&mut registry.url)?;
            let url = host_url(registry.url.trim())
                .ok_or_else(|| io::Error::other("invalid fixture registry URL"))?;
            registry.url = url.to_string();
            Ok(registry)
        }

        pub(crate) fn close(mut self) -> io::Result<()> {
            drop(self.process.stdin.take());
            if !self.process.wait()?.success() {
                return Err(io::Error::other(
                    "fixture registry did not shut down cleanly",
                ));
            }
            Ok(())
        }
    }

    impl Drop for BundleRegistry {
        fn drop(&mut self) {
            drop(self.process.stdin.take());
            stop_child(&mut self.process);
        }
    }

    impl FixtureHost {
        fn start(home: &Path, session: Option<ActiveSession>) -> io::Result<Self> {
            let page = if session.is_some() {
                PluginsPage::Session
            } else {
                PluginsPage::Manager
            };
            Self::start_page(home, session, page)
        }

        fn start_page(
            home: &Path,
            session: Option<ActiveSession>,
            page: PluginsPage,
        ) -> io::Result<Self> {
            Self::start_with_children(home, session, page, ChildTurns::default())
        }

        fn start_with_children(
            home: &Path,
            session: Option<ActiveSession>,
            page: PluginsPage,
            children: ChildTurns,
        ) -> io::Result<Self> {
            let (host, updates) = Host::start(home.to_owned(), session, page, children)?;
            match updates.recv_blocking().map_err(io::Error::other)? {
                HostEvent::Ready { url, files } => Ok(Self {
                    host,
                    updates,
                    url,
                    files,
                }),
                HostEvent::Closed(Err(error)) => Err(error),
                _ => Err(io::Error::other("expected the official Host to start")),
            }
        }

        fn exercise(&self, phase: &str, session_id: Option<&str>) -> io::Result<()> {
            self.exercise_with_endpoint(phase, session_id, None)
        }

        fn exercise_with_endpoint(
            &self,
            phase: &str,
            session_id: Option<&str>,
            endpoint: Option<&str>,
        ) -> io::Result<()> {
            self.exercise_output(phase, session_id, endpoint).map(drop)
        }

        fn exercise_output(
            &self,
            phase: &str,
            session_id: Option<&str>,
            endpoint: Option<&str>,
        ) -> io::Result<Vec<u8>> {
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat/test-client.mjs");
            let mut client = Command::new(desktop_installation()?)
                .arg(script)
                .env_remove("NODE_OPTIONS")
                .env("ELECTRON_RUN_AS_NODE", "1")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            serde_json::to_writer(
                client.stdin.take().expect("piped test client stdin"),
                &json!({"url": self.url.as_str(), "phase": phase, "sessionId": session_id, "endpoint": endpoint}),
            )?;
            let result = client.wait_with_output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(result.stdout)
        }

        fn close(self) -> io::Result<()> {
            let Self {
                host,
                updates,
                files,
                ..
            } = self;
            let host_scope = files.path().to_path_buf();
            drop(files);
            let completion = host.completion();
            drop(host);
            assert!(completion.recv_blocking().is_err());
            loop {
                match updates.recv_blocking().map_err(io::Error::other)? {
                    HostEvent::ScheduleActive(_) | HostEvent::ScheduleChanged => (),
                    HostEvent::Closed(result) => break result?,
                    _ => return Err(io::Error::other("expected the official Host to close")),
                }
            }
            assert!(!host_scope.exists());
            Ok(())
        }
    }

    #[test]
    #[ignore = "uses a hidden Windows GPUI window and the locked desktop client"]
    fn installed_input_menu_geometry_uses_the_native_renderer_without_focus() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace)?;
        fs::write(workspace.join("alpha.txt"), "fixture")?;
        fs::write(workspace.join("beta.txt"), "fixture")?;
        let store = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "workspace-write")?;
        drop(store);
        crate::conversation::assert_native_input_menu_geometry(&home, &workspace)?;
        assert!(!home.join("desktop-subagents.json").exists());
        let reopened = InteractiveSessions::open(&home.join("sessions"))?;
        assert_eq!(
            reopened
                .history(&workspace, "selected")?
                .permission
                .current_value,
            "read-only"
        );
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation and an isolated loopback Host"]
    fn installed_reference_candidates_respect_the_selected_session() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let workspace = sandbox.path().join("workspace");
        let source = sandbox.path().join("elsewhere");
        fs::create_dir_all(workspace.join("notes"))?;
        fs::create_dir(&source)?;
        fs::write(workspace.join("notes/fixture.md"), "reference fixture")?;
        let home = sandbox.path().join("dshr");
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.save_draft(&source, "remote-source")?;
        let selected = "reference-target";
        store.save_draft(&workspace, selected)?;
        let open = || {
            FixtureHost::start(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: selected.to_owned(),
                }),
            )
        };
        let host = open()?;
        host.exercise("reference-candidates", Some(selected))?;
        host.exercise("reference-disable", Some(selected))?;
        let disabled = UiPreferences::load(&home)?.references;
        assert!(disabled.ui && !disabled.files && !disabled.sessions);
        let wait_for_preferences = |host: &FixtureHost, expected| {
            loop {
                let HostEvent::UiPreferences(settings) = wait_for_update(&host.updates)? else {
                    break Err(io::Error::other(
                        "expected the original Host reference preferences",
                    ));
                };
                if settings.references == expected {
                    break Ok(());
                }
            }
        };
        wait_for_preferences(&host, disabled)?;
        host.close()?;
        let host = open()?;
        assert_eq!(UiPreferences::load(&home)?.references, disabled);
        host.exercise("reference-enable", Some(selected))?;
        let enabled = UiPreferences::load(&home)?.references;
        assert!(enabled.ui && enabled.files && enabled.sessions);
        wait_for_preferences(&host, enabled)?;
        host.exercise("reference-candidates", Some(selected))?;
        host.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_plugin_graph_covers_the_stock_desktop_profile() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store,
                workspace,
                id: "selected".into(),
            }),
        )?;
        let bytes = fixture.exercise_output("plugin-graph", Some("selected"), None)?;
        let mut graph: Value = serde_json::from_slice(&bytes)?;
        if let Some(path) = std::env::var_os("DSHR_TEST_COMPAT_GRAPH_REPORT") {
            fs::write(path, serde_json::to_vec_pretty(&graph)?)?;
        }
        let report: Value = serde_json::from_str(include_str!(
            "../../../docs/progress/evidence/m1.1/windows-desktop-effective-plugins.json"
        ))?;
        for (section, field) in [("host", "extraHostEntry"), ("client", "extraClientEntry")] {
            let entries = graph[section].as_array_mut().expect("plugin entries");
            let expected_bridge = &report["dshr"][field];
            let count = entries.len();
            entries.retain(|entry| entry != expected_bridge);
            assert_eq!(entries.len() + 1, count, "one DSHR bridge in {section}");
        }
        for section in ["host", "client", "bundles"] {
            assert!(
                graph[section] == report["pluginGraph"][section],
                "locked Desktop {section} graph changed"
            );
        }
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked Cordis Host and needs loopback access"]
    fn installed_cordis_inventory_uses_the_original_read_only_endpoint() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let fixture = FixtureHost::start(root.path(), None)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let value = runtime.block_on(crate::conversation::hosted_cordis_inventory(
            &fixture.url,
            "fixture",
        ))?;
        assert_eq!(value["ok"], true, "original Cordis inventory: {value}");
        assert_eq!(value["value"], json!([]));
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked original Schedule Host"]
    fn installed_schedule_catalog_deletes_only_the_involved_session_task() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let storage = root.path().join("official-desktop/storages");
        fs::create_dir_all(&storage)?;
        let task = |id, session| {
            json!({
                "record":{"id":id, "kind":"after", "title":"Schedule test", "prompt":"Local fixture schedule prompt", "afterSeconds":15,
                    "scheduledAt":"2099-01-01T00:00:00.000Z"},
                "involvedSessionIds":[session], "status":"active", "target":{"kind":"session","sessionId":session},
                "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
            })
        };
        let store = json!({"unit":{"name":"schedule","version":2}, "global":null, "tables":{"tasks":{
            "schedule-owned":task("schedule-owned", "own"), "schedule-foreign":task("schedule-foreign", "foreign"),
        }}});
        fs::write(storage.join("schedule.json"), serde_json::to_vec(&store)?)?;
        if env::var_os("DSHR_TEST_CHROME").is_some() {
            prepare_session_browser(root.path())?;
            let workspace = root.path().join("workspace");
            fs::create_dir(&workspace)?;
            let data = root.path().join("sessions");
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &json!({"type":"session", "version":4, "id":"own", "cwd":workspace, "createdAt":1,
                    "isSeeded":false, "delegationDepth":0}),
                &[
                    json!({"seq":0, "time":1, "type":"turn/start", "data":{"turn":1}}),
                    json!({"seq":1, "time":2, "type":"turn/end", "data":{"turn":1, "reason":{"kind":"completed"}}}),
                ],
            )?);
            let sessions = InteractiveSessions::open(&data)?;
            sessions.set_permission(&workspace, "own", "read-only")?;
            let detail = FixtureHost::start_page(
                root.path(),
                Some(ActiveSession {
                    store: sessions,
                    workspace,
                    id: "own".into(),
                }),
                PluginsPage::Session,
            )?;
            detail.exercise_with_endpoint(
                "schedule-task-detail",
                Some("own"),
                root.path().to_str(),
            )?;
            detail.close()?;
        }
        let host = FixtureHost::start_page(root.path(), None, PluginsPage::Schedules)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let call = |deletion| {
            runtime.block_on(crate::conversation::hosted_schedule_rpc(
                &host.url, deletion,
            ))
        };
        let catalog = call(None)?;
        assert_eq!(catalog["ok"], true, "{catalog}");
        assert_eq!(catalog["value"].as_array().unwrap().len(), 2);
        assert_eq!(call(Some(("own", "schedule-foreign")))?["ok"], false);
        let deleted = call(Some(("own", "schedule-owned")))?;
        assert_eq!(deleted["ok"], true, "{deleted}");
        assert_eq!(deleted["value"]["deleted"], true);
        let remaining = call(None)?;
        assert_eq!(remaining["value"].as_array().unwrap().len(), 1);
        assert_eq!(remaining["value"][0]["id"], "schedule-foreign");
        let mut event = wait_for_update(&host.updates)?;
        if matches!(event, HostEvent::ScheduleActive(true)) {
            event = wait_for_update(&host.updates)?;
        }
        assert!(matches!(event, HostEvent::ScheduleChanged));
        host.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop schedule tools and preset registry"]
    fn installed_schedule_tool_catalog_and_delegated_refusal_follow_the_original() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let fixture = FixtureHost::start(root.path(), None)?;
        let host = fixture.host.mcp_channel().with_schedule();
        let cancel = Cancellation::default();
        let request = |value| host.request(value, Some(Duration::from_secs(15)), &cancel);
        crate::delegation_preferences::wait_for_catalog(root.path(), &host, &cancel)?;
        let normal = tempfile::tempdir()?;
        let stock_menu = crate::delegation_preferences::menu(normal.path())?;
        let original_menu = crate::delegation_preferences::comparison_menu(root.path())?;
        assert_eq!(stock_menu.plans, original_menu.plans);
        assert_eq!(stock_menu.base_plan, original_menu.base_plan);
        assert_eq!(stock_menu.options, original_menu.options);
        assert_eq!(stock_menu.default_preset, original_menu.default_preset);
        assert_eq!(stock_menu.workspace_open, original_menu.workspace_open);
        assert_eq!(stock_menu.session_feedback, original_menu.session_feedback);
        assert_eq!(stock_menu.session_export, original_menu.session_export);
        assert_eq!(stock_menu.feedback_command, original_menu.feedback_command);
        for preset in ["standard", "minimal", "cordis", "ptc"] {
            use crate::delegation_preferences::{
                compact_policy, goal_command_available, plan_section,
            };
            let preset = Some(preset);
            assert_eq!(
                stock_menu.team_default(preset, true),
                original_menu.team_default(preset, true)
            );
            assert_eq!(
                compact_policy(normal.path(), preset, true)?,
                compact_policy(root.path(), preset, true)?
            );
            assert_eq!(
                goal_command_available(normal.path(), preset, true)?,
                goal_command_available(root.path(), preset, true)?
            );
            assert_eq!(
                plan_section(normal.path(), preset, true)?,
                plan_section(root.path(), preset, true)?
            );
        }
        assert!(!normal.path().join("desktop-subagents.json").exists());
        let actual: Value =
            serde_json::from_slice(&fs::read(root.path().join("desktop-subagents.json"))?)?;
        assert_eq!(
            actual,
            serde_json::from_str::<Value>(crate::stock_turn::CATALOG)?
        );
        let global = request(
            json!({"operation":"catalog","includeSchedule":true,"preset":null,"session":"parent-schedule","workspace":workspace}),
        )?;
        crate::stock_turn::verify_schedule(&global, None)?;
        let mut generation = None;
        let expected = [
            "schedule_create",
            "schedule_edit",
            "schedule_list",
            "schedule_view",
        ];
        for preset in ["standard", "cordis", "ptc", "minimal"] {
            let response = request(json!({
                "operation": "catalog", "includeSchedule": true, "preset": preset,
                "session": "parent-schedule", "workspace": workspace,
            }))?;
            crate::stock_turn::verify_schedule(&response, Some(preset))?;
            let definitions = response["definitions"].as_array().expect("tool catalog");
            let mut schedule: Vec<_> = definitions
                .iter()
                .filter_map(|row| {
                    row["name"]
                        .as_str()
                        .filter(|name| name.starts_with("schedule_"))
                })
                .collect();
            schedule.sort_unstable();
            let instructions = response["instructions"].as_array().expect("tool guidance");
            if preset == "minimal" {
                assert!(schedule.is_empty());
                assert!(!instructions.iter().any(|rule| {
                    rule.as_str()
                        .unwrap_or_default()
                        .contains("scheduled tasks")
                }));
            } else {
                assert_eq!(schedule, expected, "{preset}");
                assert!(instructions.iter().any(|rule| {
                    rule.as_str()
                        .unwrap_or_default()
                        .contains("Only create or modify scheduled tasks")
                }));
            }
            if preset == "standard" {
                generation = definitions
                    .iter()
                    .find(|row| row["name"] == "schedule_list")
                    .and_then(|row| row["generation"].as_u64());
            }
        }
        let (send, receive) = async_channel::unbounded();
        let source = crate::stock_turn::ToolSource(send);
        let standard = source.schedule(
            crate::delegation_preferences::ScheduleSchema::Bundled,
            json!({"operation":"catalog","preset":"standard"}),
            &cancel,
        )?;
        assert_eq!(standard["definitions"].as_array().unwrap().len(), 4);
        assert!(
            receive.is_empty(),
            "reading schemas must not request a Host"
        );
        let bridge = thread::spawn(move || {
            receive.recv_blocking().unwrap().resolve(|| Some(host));
        });
        let refusal = source.schedule(crate::delegation_preferences::ScheduleSchema::Bundled, json!({
            "operation": "execute", "includeSchedule": true, "preset": "standard",
            "session": "child-schedule", "rootSession": "parent-schedule", "parentSession": "parent-schedule",
            "delegationDepth": 1, "workspace": workspace, "name": "schedule_list", "arguments": "{}",
            "callId": "schedule-child-list", "generation": generation.expect("standard Schedule tool"),
        }), &cancel)?;
        bridge.join().unwrap();
        let value: Value = serde_json::from_str(
            refusal["content"][0]["text"]
                .as_str()
                .expect("original Schedule result"),
        )?;
        assert_eq!(value["code"], "subagent_session");
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_present_delivers_current_files_to_the_original_closing_card() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data = home.join("sessions");
        let script = home.join("present.json");
        let id = "selected";
        fs::create_dir_all(workspace.join("notes"))?;
        fs::write(
            workspace.join("notes/report.txt"),
            "first report line\nsecond report line\n",
        )?;
        fs::write(home.join("private.txt"), "not in this workspace\n")?;
        fs::write(
            &script,
            r#"[
          {"calls":[{"name":"working_directory","arguments":{"cd":"notes"}}]},
          {"calls":[{"name":"present","arguments":{"files":[{"path":"report.txt","description":"Initial description"}]}}]},
          {"calls":[{"name":"present","arguments":{"files":[{"path":"report.txt"},{"path":"../../private.txt"}]}}]},
          {"calls":[{"name":"present","arguments":{"files":[{"path":"."}]}}]},
          {"calls":[{"name":"present","arguments":{"files":[{"path":"report.txt","description":"Latest description"}]}}]},
          {"text":["The report is ready."]}
        ]"#,
        )?;
        let cancellation = Cancellation::default();
        prepare_catalog(home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
        )?;
        let children = crate::child_turns::ChildTurns::default();
        let journal = compatibility_journal::TurnJournal::linked(fixture.host.journal());
        let outcome = dshr_agent_core::run_interactive_turn_with_preset(
            InteractiveTurn {
                data_dir: data,
                dsh_home: home.into(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Publish the final report.".into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: ["working_directory".to_owned()].into_iter().collect(),
            },
            |recorded, locked| {
                let mut preset = children.resolve_preset(home, &workspace, id, recorded, locked)?;
                assert_eq!(preset.present_max_files, Some(8));
                // Keep the fixture focused on the selected plugin and working directory.
                preset
                    .allowed_tools
                    .as_mut()
                    .unwrap()
                    .insert("working_directory".into());
                Ok(preset)
            },
            &cancellation,
            &mut |notice| {
                if let Notification::Committed { event, .. } = notice {
                    journal.committed(event);
                }
                Ok(())
            },
            None,
        )?;
        journal.finish();
        assert_eq!(outcome, TurnOutcome::Completed);
        let log = store.committed_log(&workspace, id)?;
        let events = log.events();
        let declared: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "deliverables/presented")
            .collect();
        assert_eq!(declared.len(), 2, "{declared:?}");
        let delivery = declared[1];
        assert_eq!(
            delivery["data"]["files"][0]["description"],
            "Latest description"
        );
        let path = delivery["data"]["files"][0]["path"].as_str().unwrap();
        assert!(Path::new(path).ends_with("notes/report.txt"), "{path}");
        for code in ["FS_ACCESS_DENIED", "FS_NOT_REGULAR_FILE"] {
            assert!(
                events.iter().any(|event| event["type"] == "tool/result"
                    && event["data"]["error"]["code"] == code),
                "expected {code}"
            );
        }
        crate::conversation::assert_native_deliverables(
            events,
            &store.history(&workspace, id)?,
            path,
        );
        let coordinates =
            json!({"workspace":workspace,"seq":delivery["seq"],"path":path}).to_string();
        fixture.exercise_with_endpoint("present-deliverables", Some(id), Some(&coordinates))?;
        crate::conversation::assert_presented_actions(
            &fixture.url,
            home,
            (workspace.clone(), id.into()),
            delivery["seq"].as_u64().unwrap(),
        )?;
        crate::conversation::assert_file_menu_transfer(
            &fixture.url,
            id,
            path,
            b"first report line\nsecond report line\n",
            home,
        )?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Desktop installation, Windows sandbox and loopback access"]
    fn installed_ptc_present_delivers_via_the_original_sdk_and_closing_card() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let cwd = workspace.join("notes");
        let data = home.join("sessions");
        let id = "selected";
        fs::create_dir_all(&cwd)?;
        fs::write(
            cwd.join("report.txt"),
            "first report line\nsecond report line\n",
        )?;
        fs::write(root.path().join("private.txt"), "out of scope\n")?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &json!({"type":"session","version":4,"id":id,"cwd":workspace,
                "createdAt":1,"isSeeded":false,"delegationDepth":0}),
            &[json!({"seq":0,"time":1,"type":"working-directory/change","data":{"cwd":cwd}})],
        )?);
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", true)?;
        store.set_permission(&workspace, id, "read-only")?;
        let fixture = FixtureHost::start(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
        )?;
        let children = ChildTurns::default();
        let journal = compatibility_journal::TurnJournal::linked(fixture.host.journal());
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(move || {
                let (socket, body) = managed_model_request(&listener)?;
                let tools = body["tools"].as_array().unwrap().iter()
                    .map(|tool| tool["name"].as_str().unwrap()).collect::<Vec<_>>();
                assert_eq!(tools, ["run_code"]);
                let prompt = body["system"].to_string();
                assert!(prompt.contains("present:") && prompt.contains("turn: number"), "missing the original presentation SDK");
                let code = r#"
                  await tools.present({files: [{path: 'report.txt', description: 'Initial description'}]});
                  let refusals = 0;
                  for (const files of [[{path: 'report.txt'}, {path: '../../private.txt'}], [{path: '.'}]]) {
                    try { await tools.present({files}); } catch { refusals++; }
                  }
                  if (refusals !== 2) throw Error('Expected both presentations to be refused');
                  const result = await tools.present({files: [{path: 'report.txt', description: 'Latest description'}]});
                  if (result.turn !== 1 || !result.files[0]?.path.endsWith('report.txt')) throw Error('Unexpected original result');
                  return { nestedDeliveryAccepted: true };
                "#;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("nested-delivery", "run_code", json!({"code":code,"description":"Deliver the report"})),
                    ("direct-delivery", "present", json!({"files":[{"path":"report.txt"}]})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let results = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result").collect::<Vec<_>>();
                assert_eq!(results.len(), 2);
                assert_eq!(results[0]["is_error"], false, "{}", results[0]);
                assert!(results[0]["content"].to_string().contains("nestedDeliveryAccepted"));
                assert_eq!(results[1]["is_error"], true);
                write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "The report is ready."))
            });
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Publish the finished report through the program.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                |recorded, locked| {
                    let preset =
                        children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                    assert!(preset.ptc.is_some());
                    assert_eq!(preset.present_max_files, Some(8));
                    Ok(preset)
                },
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice {
                        journal.committed(event);
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            server.join().unwrap()
        })?;
        journal.finish();
        let log = store.committed_log(&workspace, id)?;
        let events = log.events();
        let deliveries = events
            .iter()
            .filter(|event| event["type"] == "deliverables/presented")
            .collect::<Vec<_>>();
        assert_eq!(deliveries.len(), 2);
        let results = events
            .iter()
            .filter(|event| {
                event["type"] == "tool/ptc-dispatch" && event["data"]["name"] == "present"
            })
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 4);
        for (delivery, settlement) in deliveries.iter().zip(
            results
                .iter()
                .filter(|event| event["data"]["isError"] == false),
        ) {
            assert_eq!(delivery["data"]["callId"], settlement["data"]["subCallId"]);
            assert_eq!(settlement["data"]["rootCallId"], "nested-delivery");
            assert!(settlement["seq"].as_u64() > delivery["seq"].as_u64());
        }
        assert_eq!(
            results
                .iter()
                .filter(|event| event["data"]["isError"] == true)
                .count(),
            2
        );
        let delivery = deliveries[1];
        let path = delivery["data"]["files"][0]["path"].as_str().unwrap();
        assert!(Path::new(path).ends_with("notes/report.txt"), "{path}");
        crate::conversation::assert_native_deliverables(
            events,
            &store.history(&workspace, id)?,
            path,
        );
        let coordinates =
            json!({"workspace":workspace,"seq":delivery["seq"],"path":path}).to_string();
        fixture.exercise_with_endpoint("present-deliverables", Some(id), Some(&coordinates))?;
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_workspace_review_replays_original_git_and_file_captures() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let script = root.path().join("workspace-changes.json");
        let id = "selected";
        fs::create_dir(&workspace)?;
        let git = |args: &[&str]| -> io::Result<()> {
            let result = Command::new("git.exe")
                .current_dir(&workspace)
                .args(args)
                .output()?;
            assert!(
                result.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(())
        };
        git(&["init", "-q"])?;
        fs::write(workspace.join(".gitignore"), "ignored.txt\n")?;
        fs::write(workspace.join("a-edited.txt"), "original line\n")?;
        git(&["add", "--", ".gitignore", "a-edited.txt"])?;
        fs::write(
            workspace.join("already-dirty.txt"),
            "present before the turn\n",
        )?;
        let index = workspace.join(".git/index");
        let before = fs::read(&index)?;
        fs::write(
            &script,
            r#"[
          {"calls":[{"name":"read","arguments":{"file_path":"a-edited.txt"}}]},
          {"calls":[{"name":"edit","arguments":{"file_path":"a-edited.txt","old_string":"original line","new_string":"revised line"}}]},
          {"calls":[{"name":"write","arguments":{"file_path":"ignored.txt","content":"captured source\n"}}]},
          {"text":["The changes are ready to review."]}
        ]"#,
        )?;
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "workspace-write")?;
        let selected = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: id.into(),
        };
        let fixture = FixtureHost::start(&home, Some(selected()))?;
        let children = ChildTurns::default();
        let journal = compatibility_journal::TurnJournal::linked(fixture.host.journal());
        let mut extra_change = false;
        let outcome = run_interactive_turn_with_preset(
            InteractiveTurn {
                data_dir: data,
                dsh_home: home.clone(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Edit the fixture files.".into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: ["read", "write", "edit"].map(str::to_owned).into(),
            },
            |recorded, locked| {
                let preset = children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                assert!(preset.workspace_changes.is_some());
                Ok(preset)
            },
            &cancellation,
            &mut |notice| {
                if let Notification::Committed { event, .. } = notice {
                    if !extra_change && event["type"] == "tool/result" {
                        fs::write(workspace.join("external.txt"), "external source\n")?;
                        extra_change = true;
                    }
                    journal.committed(event);
                }
                Ok(())
            },
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        journal.finish();
        assert_eq!(fs::read(&index)?, before);
        let log = store.committed_log(&workspace, id)?;
        let review = log
            .events()
            .iter()
            .find(|event| event["type"] == "workspace/changes")
            .expect("the original recorder must announce this turn");
        let archive = review["data"]["dshrArchive"].as_str().unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(
            home.join("workspace-changes")
                .join(archive)
                .join("summary.json"),
        )?)?;
        assert_ne!(
            saved["summary"]["snapshot"]["before"],
            saved["summary"]["snapshot"]["after"]
        );
        let coordinates = |browser| {
            json!({"workspace":workspace,"seq":review["seq"],"turn":review["data"]["turn"],"browser":browser,
                "files":[
                    {"path":"a-edited.txt","before":true,"lines":["-original line","+revised line"]},
                    {"path":"external.txt","before":false,"lines":["+external source"]},
                    {"path":"ignored.txt","before":false,"lines":["+captured source"]},
                ]}).to_string()
        };
        fixture.exercise_with_endpoint("workspace-review", Some(id), Some(&coordinates(false)))?;
        fixture.close()?;
        let reopened = FixtureHost::start(&home, Some(selected()))?;
        reopened.exercise_with_endpoint("workspace-review", Some(id), Some(&coordinates(true)))?;
        crate::conversation::assert_workspace_review_host(
            &reopened.url,
            &home,
            &workspace,
            id,
            review["seq"].as_u64().unwrap(),
        )?;
        reopened.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_ptc_workspace_review_captures_git_ignored_mutations() -> io::Result<()> {
        verify_ptc_workspace_review(true)
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_ptc_workspace_review_captures_mutations_without_git() -> io::Result<()> {
        verify_ptc_workspace_review(false)
    }

    fn verify_ptc_workspace_review(git: bool) -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let script = root.path().join("ptc-workspace-review.json");
        let outside = root.path().join("outside.txt");
        let id = "ptc-workspace-review";
        let notes = workspace.join("notes");
        fs::create_dir_all(&notes)?;
        fs::write(notes.join("ignored.txt"), "original body\n")?;
        fs::write(notes.join("unrelated.txt"), "pre-existing body\n")?;
        fs::write(&outside, "outside body\n")?;
        let run_git = |args: &[&str]| {
            Command::new("git.exe")
                .current_dir(&workspace)
                .args(args)
                .output()
        };
        if git {
            assert!(run_git(&["init", "-q"])?.status.success());
            fs::write(workspace.join(".gitignore"), "/notes/\n")?;
            assert!(
                run_git(&["check-ignore", "notes/ignored.txt", "notes/new.txt"])?
                    .status
                    .success()
            );
        } else {
            assert!(!run_git(&["rev-parse", "--show-toplevel"])?.status.success());
        }
        let code = r#"
            await tools.read({file_path: 'notes/ignored.txt'});
            await tools.edit({file_path: 'notes/ignored.txt', old_string: 'original body', new_string: 'intermediate body'});
            await tools.read({file_path: 'notes/ignored.txt'});
            await tools.edit({file_path: 'notes/ignored.txt', old_string: 'intermediate body', new_string: 'revised body'});
            await tools.write({file_path: 'notes/new.txt', content: 'new body\n'});
            try { await tools.write({file_path: '../outside.txt', content: 'unexpected'}); }
            catch { return 'review-fixture-ok'; }
            throw Error('outside write unexpectedly succeeded');
        "#;
        fs::write(
            &script,
            serde_json::to_vec(&json!([
                {"calls":[{"name":"run_code","arguments":{"code":code,"description":"Produce two workspace changes"}}]},
                {"text":["The program's changes are ready to review."]}
            ]))?,
        )?;
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "workspace-write")?;
        let children = ChildTurns::default();
        let outcome = run_interactive_turn_with_preset(
            InteractiveTurn {
                data_dir: data,
                dsh_home: home.clone(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Edit and add the workspace fixture files.".into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: Some(InteractiveInput::default()),
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: crate::child_turns::allowed_tools(),
            },
            |recorded, locked| {
                let preset = children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                assert!(preset.workspace_changes.is_some());
                assert!(preset.ptc.is_some());
                Ok(preset)
            },
            &cancellation,
            &mut |_| Ok(()),
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(fs::read_to_string(&outside)?, "outside body\n");
        let log = store.committed_log(&workspace, id)?;
        let program = log
            .events()
            .iter()
            .find(|event| event["type"] == "tool/result")
            .expect("the original PTC program returned a result");
        assert_eq!(program["data"]["message"]["isError"], false, "{program}");
        assert!(
            program["data"]["message"]["content"]
                .to_string()
                .contains("review-fixture-ok")
        );
        let review = log
            .events()
            .iter()
            .find(|event| event["type"] == "workspace/changes")
            .expect("the original recorder announced the nested mutations");
        let coordinates = json!({"workspace":workspace,"seq":review["seq"],"turn":review["data"]["turn"],"browser":false,
        "files":[
            {"path":"notes/ignored.txt","before":true,"lines":["-original body","+revised body"]},
            {"path":"notes/new.txt","before":false,"lines":["+new body"]},
        ]});
        let reopened = FixtureHost::start(
            &home,
            Some(ActiveSession {
                store,
                workspace,
                id: id.into(),
            }),
        )?;
        reopened.exercise_with_endpoint(
            "workspace-review",
            Some(id),
            Some(&coordinates.to_string()),
        )?;
        reopened.close()?;
        if env::var_os("DSHR_TEST_KEEP_WORKSPACE_REVIEW").is_some() {
            eprintln!(
                "Retained workspace review fixture at {}",
                root.keep().display()
            );
        }
        Ok(())
    }

    fn packaged_python() -> io::Result<PathBuf> {
        Ok(desktop_installation()?
            .with_file_name("resources")
            .join("runtime/primary-runtime/dependencies/python/python.exe"))
    }

    /// Run only the test binary, with a disposable home and no application services.
    pub(crate) fn run_attachment_exit_fixture(home: &Path) -> io::Result<()> {
        let status = Command::new(std::env::current_exe()?)
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "--ignored",
                "composer_attachments::tests::checkpoint_before_exit",
            ])
            .current_dir(home)
            .status()?;
        assert_eq!(status.code(), Some(86));
        Ok(())
    }

    pub(crate) fn generate_office_fixture(notes: &Path) -> io::Result<()> {
        fs::create_dir_all(notes)?;
        let generated = Command::new(packaged_python()?)
            .creation_flags(CREATE_NO_WINDOW)
            .current_dir(notes)
            .args([
                "-I",
                "-c",
                r#"
from docx import Document
from openpyxl import Workbook
from pptx import Presentation
document = Document()
document.add_heading("Original document heading", 1)
document.save("说明 #1.docx")
slides = Presentation()
slides.slides.add_slide(slides.slide_layouts[0]).shapes.title.text = "Original slide heading"
slides.save("brief.pptx")
book = Workbook()
book.active.title = "Office budget"
book.active["A1"] = 42
totals = book.create_sheet("Office totals")
totals["A1"] = "=1+2"
book.save("budget.xlsx")
"#,
            ])
            .output()?;
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop, bundled Office engine and Chrome"]
    fn installed_office_documents_use_the_original_workspace_preview() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let notes = workspace.join("notes");
        generate_office_fixture(&notes)?;
        let outside = root.path().join("outside");
        fs::create_dir(&outside)?;
        fs::copy(notes.join("说明 #1.docx"), outside.join("outside.docx"))?;
        fs::create_dir(notes.join("directory.docx"))?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        store.set_permission(&outside, "other", "read-only")?;
        let before = store.committed_log(&workspace, "selected")?;
        let fixture = FixtureHost::start_page(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
            PluginsPage::WorkspaceFiles,
        )?;
        fixture.exercise_with_endpoint("office-preview", Some("selected"), root.path().to_str())?;
        fixture.close()?;
        let after = store.committed_log(&workspace, "selected")?;
        assert_eq!(after.header(), before.header());
        assert_eq!(after.events(), before.events());
        Ok(())
    }

    fn configure_native_fixture(home: &Path, endpoint: &str) -> io::Result<()> {
        let provider = home.join("official-desktop");
        let profile = provider.join("profiles/desktop");
        fs::create_dir_all(&profile)?;
        fs::write(
            profile.join("cordis.patch.yml"),
            serde_json::to_vec(&json!([
                {"id":"llm-deepseek", "config":{"apiKeyEnv":"DSHR_DESKTOP_MANAGED_KEY","baseURL":endpoint}}
            ]))?,
        )?;
        fs::write(
            provider.join(".credentials.yaml"),
            serde_json::to_vec(&json!({
                "version":1, "refs":{"DSHR_DESKTOP_MANAGED_KEY":"synthetic-desktop-settings-fixture"}
            }))?,
        )?;
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop and its bundled Office engine"]
    fn installed_standard_office_tools_follow_the_skill_activation_boundary() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "office-standard";
        generate_office_fixture(&workspace)?;
        fs::copy(
            workspace.join("说明 #1.docx"),
            root.path().join("outside.docx"),
        )?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        configure_native_fixture(&home, &endpoint)?;
        let cancellation = Cancellation::default();
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        store.rename(&workspace, id, "Office fixture", 80)?;
        store.set_model(&workspace, id, "deepseek-flash", None, None)?;
        let children = ChildTurns::default();
        let lease = std::cell::RefCell::new(None);
        let [render, convert, recalculate] = [
            "document_render",
            "document_convert",
            "document_recalculate",
        ];
        let mut replies = Vec::new();
        let installed = desktop_installation()?;
        let request = |prompt: &str| InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: prompt.into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(InteractiveInput::default()),
            submitted_prompt: None,
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: Some(installed.clone()),
            scripted_model: None,
            allowed_tools: ["skill", render, convert, recalculate]
                .map(str::to_owned)
                .into(),
        };
        let resolve_preset = |recorded: Option<&str>, _locked| {
            let catalog =
                crate::delegation_preferences::TurnCatalog::read(&home, recorded, &cancellation)?;
            lease.replace(Some(catalog.lease));
            let turn = children.bind_runtime(&workspace, id, catalog.runtime);
            assert!(
                turn.office.is_some(),
                "effective Standard Office tool and Kit"
            );
            Ok(turn)
        };
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                let fixture_path = json!({"input":"说明 #1.docx","format":"pdf"});
                let (socket, body) = managed_model_request(&listener)?;
                assert!(!body["tools"].as_array().unwrap().iter().any(|tool| {
                    tool["name"].as_str().is_some_and(|name| {
                        name.starts_with("office_") || name.starts_with("document_")
                    })
                }));
                write_managed_fixture(
                    socket,
                    &managed_tool_calls(&[
                        ("before-skill", convert, fixture_path.clone()),
                        ("load-skill", "skill", json!({"name":"office"})),
                        ("same-step", convert, fixture_path.clone()),
                    ]),
                )?;
                let (socket, body) = managed_model_request(&listener)?;
                for name in [render, convert, recalculate] {
                    assert!(
                        body["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|tool| tool["name"] == name),
                        "{name}"
                    );
                }
                write_managed_fixture(
                    socket,
                    &managed_tool_calls(&[
                        ("convert", convert, fixture_path),
                        (
                            "recalculate",
                            recalculate,
                            json!({"input":"budget.xlsx","format":"xlsx"}),
                        ),
                        (
                            "outside",
                            convert,
                            json!({"input":"../outside.docx","format":"pdf"}),
                        ),
                        (
                            "render",
                            render,
                            json!({"input":"说明 #1.docx","pages":[1],"dpi":72}),
                        ),
                    ]),
                )?;
                let (socket, body) = managed_model_request(&listener)?;
                let render = body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .find(|block| {
                        block["type"] == "tool_result" && block["tool_use_id"] == "render"
                    })
                    .expect("render pushed to the same model route");
                assert_eq!(render["is_error"], false, "{}", render);
                assert!(render["content"].as_array().unwrap().iter().any(|block| {
                    block["type"] == "image"
                        && block["source"]["type"] == "base64"
                        && block["source"]["data"]
                            .as_str()
                            .is_some_and(|data| data.len() > 64)
                }));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                let (socket, body) = managed_model_request(&listener)?;
                assert!(
                    body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["name"] == convert)
                );
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = run_interactive_turn_with_preset(
                request("Convert the fixture, render one page and recalculate the budget."),
                resolve_preset,
                &cancellation,
                &mut |notification| {
                    if let Notification::Committed { event, .. } = notification
                        && event["type"] == "tool/result"
                    {
                        let result = &event["data"];
                        if let Some(file) = result["meta"]["file"].as_str() {
                            let file = Path::new(file);
                            assert!(
                                file.starts_with(home.join("official-desktop/office-kit/outputs"))
                            );
                            fs::copy(file, root.path().join(file.file_name().unwrap()))?;
                        }
                        replies.push(result.clone());
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            let outcome = run_interactive_turn_with_preset(
                request("Resume the Office session."),
                resolve_preset,
                &cancellation,
                &mut |_| Ok(()),
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            server.join().unwrap()
        })?;
        assert_eq!(replies.len(), 7);
        for index in [0, 2] {
            assert_eq!(
                replies[index]["error"]["code"], "TOOL_NOT_FOUND",
                "{}",
                replies[index]
            );
        }
        for index in [1, 3, 4, 6] {
            assert_eq!(
                replies[index]["message"]["isError"], false,
                "{}",
                replies[index]
            );
        }
        assert_eq!(replies[5]["message"]["isError"], true, "{}", replies[5]);
        assert!(
            replies[6]["message"]["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|block| block["type"] == "image"
                    && block["attachment"]["attachmentId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("sha256:"))),
            "{}",
            replies[6]
        );
        assert!(fs::read(root.path().join("说明 #1.pdf"))?.starts_with(b"%PDF-"));
        let recalc = Command::new(packaged_python()?)
            .creation_flags(CREATE_NO_WINDOW)
            .current_dir(root.path())
            .args(["-I", "-c", "from openpyxl import load_workbook; assert load_workbook('budget.xlsx', data_only=True)['Office totals']['A1'].value == 3"])
            .output()?;
        assert!(
            recalc.status.success(),
            "{}",
            String::from_utf8_lossy(&recalc.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop, its PTC runtime and Office engine"]
    fn installed_ptc_office_tools_use_the_original_step_sdk() -> io::Result<()> {
        use dshr_agent_core::{
            ApprovalDecision, ApprovalRequest, run_interactive_turn_with_preset,
        };
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "office-ptc";
        generate_office_fixture(&workspace)?;
        fs::copy(
            workspace.join("说明 #1.docx"),
            root.path().join("outside.docx"),
        )?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let fixture = FixtureHost::start(&home, None)?;
        fixture.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        fixture.close()?;
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        store.rename(&workspace, id, "PTC Office fixture", 80)?;
        let children = ChildTurns::default();
        let installed = desktop_installation()?;
        let request = |prompt: &str| InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: prompt.into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(InteractiveInput::default()),
            submitted_prompt: None,
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: Some(installed.clone()),
            scripted_model: None,
            allowed_tools: [
                "skill",
                "office_render",
                "office_convert",
                "office_recalculate",
            ]
            .map(str::to_owned)
            .into(),
        };
        let resolve_preset = |recorded: Option<&str>, locked| {
            let turn = children.resolve_preset(&home, &workspace, id, recorded, locked)?;
            assert!(turn.office.is_some() && turn.ptc.is_some());
            Ok(turn)
        };
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                fn check_sdk(body: &Value, active: bool) {
                    let tools: Vec<_> = body["tools"].as_array().unwrap().iter()
                        .map(|tool| tool["name"].as_str().unwrap()).collect();
                    assert_eq!(tools, ["run_code"]);
                    let sdk = body["system"].as_array().into_iter().flatten()
                        .chain(body["messages"].as_array().unwrap().iter()
                            .filter(|message| message["role"] == "system")
                            .flat_map(|message| message["content"].as_array().into_iter().flatten()))
                        .filter_map(|block| block["text"].as_str())
                        .rfind(|text| text.contains("declare const tools"))
                        .expect("original PTC SDK text");
                    for name in ["office_convert", "office_recalculate", "office_render"] {
                        assert_eq!(sdk.contains(name), active, "SDK membership for {name}: {sdk}");
                    }
                }
                let (socket, body) = managed_model_request(&listener)?;
                check_sdk(&body, false);
                let load = r#"
if (typeof tools.office_convert !== 'undefined') throw Error('premature Office binding');
const skill = await tools.skill({ name: 'office-docx' });
if (skill.name !== 'office-docx' || typeof tools.office_convert !== 'undefined') throw Error('step grant changed');
return 'office-skill-loaded';
"#;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("load-office", "run_code", json!({"description":"Load Office instructions","code":load})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                check_sdk(&body, true);
                let convert = r#"
const pdf = await tools.office_convert({ input: '说明 #1.docx', format: 'pdf' });
const book = await tools.office_recalculate({ input: 'budget.xlsx', format: 'xlsx' });
const page = await tools.office_render({ input: '说明 #1.docx', pages: [1], dpi: 72 });
if (pdf.operation !== 'convert' || !pdf.file.endsWith('.pdf') || book.operation !== 'recalculate' ||
    !book.file.endsWith('.xlsx') || page.images.length !== 1 || !page.images[0].attachmentId.startsWith('sha256:'))
  throw Error('unexpected original structured result');
const quote = path => "'" + path.replaceAll("'", "''") + "'";
await tools.pwsh({
  command: "$ErrorActionPreference = 'Stop'; Copy-Item -LiteralPath " + quote(pdf.file) +
    " -Destination 'export.pdf'; Copy-Item -LiteralPath " + quote(book.file) + " -Destination 'recalculated.xlsx'",
  description: 'Copy the Office outputs into the workspace',
  sandbox_permissions: 'workspace-write',
  justification: 'Save the PDF and recalculated worksheet in the fixture workspace'
});
try { await tools.office_convert({ input: '../outside.docx', format: 'pdf' }); }
catch (error) {
  if (error.toolName === 'office_convert') return 'office-ptc-finished';
}
throw Error('outside file should be rejected');
"#;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("office-work", "run_code", json!({"description":"Convert, recalculate and render","code":convert})),
                    ("direct-office", "office_convert", json!({"input":"说明 #1.docx","format":"pdf"})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                check_sdk(&body, true);
                let messages = body["messages"].as_array().unwrap();
                let blocks: Vec<_> = messages.iter().flat_map(|message| message["content"].as_array().into_iter().flatten()).collect();
                let done = blocks.iter().find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "office-work").unwrap();
                assert_eq!(done["is_error"], false, "{done}");
                assert!(done["content"].to_string().contains("office-ptc-finished"), "{done}");
                let direct = blocks.iter().find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "direct-office").unwrap();
                assert_eq!(direct["is_error"], true, "{direct}");
                assert!(blocks.iter().any(|block| block["type"] == "image" && block["source"]["type"] == "base64"
                    && block["source"]["data"].as_str().is_some_and(|data| data.len() > 64)));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                let (socket, body) = managed_model_request(&listener)?;
                check_sdk(&body, false);
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("slash-boundary", "run_code", json!({
                        "description":"Check the reopened program scope",
                        "code":"if (typeof tools.office_convert !== 'undefined') throw Error('premature slash activation'); return 'slash-boundary-ok';"
                    })),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                check_sdk(&body, true);
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            assert_eq!(
                run_interactive_turn_with_preset(
                    request("Use the original Office bindings."),
                    resolve_preset,
                    &cancellation,
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice
                            && event["type"] == "tool/ptc-dispatch"
                            && let Some(file) = event["data"]["meta"]["file"].as_str()
                        {
                            let file = Path::new(file);
                            assert!(
                                file.starts_with(home.join("official-desktop/office-kit/outputs"))
                            );
                            fs::copy(file, root.path().join(file.file_name().unwrap()))?;
                        }
                        Ok(())
                    },
                    Some(&mut |request: ApprovalRequest<'_>, _| {
                        assert_eq!(request.session, id);
                        assert_eq!(request.path, workspace);
                        assert!(request.call.id.starts_with("office-work:ptc:"));
                        assert!(
                            request
                                .command
                                .is_some_and(|command| command.contains("Copy-Item"))
                        );
                        ApprovalDecision::AllowOnce
                    }),
                )?,
                TurnOutcome::Completed
            );
            assert_eq!(
                run_interactive_turn_with_preset(
                    request("/office-docx Resume the Office PTC session."),
                    resolve_preset,
                    &cancellation,
                    &mut |_| Ok(()),
                    None,
                )?,
                TurnOutcome::Completed
            );
            server.join().unwrap()
        })?;
        let log = store.committed_log(&workspace, id)?;
        let render = log
            .events()
            .iter()
            .find(|event| {
                event["type"] == "tool/ptc-dispatch" && event["data"]["name"] == "office_render"
            })
            .expect("committed original Office child result");
        assert_eq!(render["data"]["isError"], false);
        let surfaced = log
            .events()
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "ptc-mode"
            })
            .expect("deferred render context");
        assert_eq!(surfaced["data"]["content"], render["data"]["content"]);
        assert_eq!(
            fs::read(workspace.join("export.pdf"))?,
            fs::read(root.path().join("说明 #1.pdf"))?
        );
        assert!(fs::read(workspace.join("export.pdf"))?.starts_with(b"%PDF-"));
        assert_eq!(
            fs::read(workspace.join("recalculated.xlsx"))?,
            fs::read(root.path().join("budget.xlsx"))?
        );
        let recalc = Command::new(packaged_python()?).creation_flags(CREATE_NO_WINDOW).current_dir(&workspace)
            .args(["-I", "-c", "from openpyxl import load_workbook; assert load_workbook('recalculated.xlsx', data_only=True)['Office totals']['A1'].value == 3"]).output()?;
        assert!(
            recalc.status.success(),
            "{}",
            String::from_utf8_lossy(&recalc.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop and its Office engine across turns"]
    fn installed_office_outputs_survive_desktop_turns_and_stay_with_their_session() -> io::Result<()>
    {
        use dshr_agent_core::{
            PersistenceBackend, Session, SessionLocation, run_interactive_subagent,
            run_interactive_turn_with_preset,
        };
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        generate_office_fixture(&workspace)?;
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        for (id, preset) in [("owner", "standard"), ("other", "ptc")] {
            store.set_agent_preset(&workspace, id, preset, false)?;
            store.set_permission(&workspace, id, "read-only")?;
        }
        let children = ChildTurns::default();
        let run = |id: &str,
                   parent: Option<&str>,
                   first: Value,
                   second: Value|
         -> io::Result<Vec<Value>> {
            let script = root.path().join(format!("{id}-model.json"));
            fs::write(
                &script,
                serde_json::to_vec(&json!([first, second, {"text":["Office fixture complete."]}]))?,
            )?;
            let mut recorded = Vec::new();
            let turn = InteractiveTurn {
                data_dir: data.clone(),
                dsh_home: home.clone(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Process the Office fixture.".into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: Some(InteractiveInput::default()),
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: ["skill", "office_convert"].map(str::to_owned).into(),
            };
            let resolve = |preset: Option<&str>, locked| {
                children.resolve_preset(&home, &workspace, parent.unwrap_or(id), preset, locked)
            };
            let mut notify = |notice: Notification<'_>| {
                if let Notification::Committed { event, .. } = notice
                    && matches!(
                        event["type"].as_str(),
                        Some("tool/result" | "tool/ptc-dispatch")
                    )
                {
                    recorded.push(event["data"].clone());
                }
                Ok(())
            };
            let outcome = if let Some(parent) = parent {
                run_interactive_subagent(turn, parent, resolve, &cancellation, &mut notify)?
            } else {
                run_interactive_turn_with_preset(turn, resolve, &cancellation, &mut notify, None)?
            };
            assert_eq!(outcome, TurnOutcome::Completed);
            Ok(recorded)
        };
        let load = || json!({"calls":[{"name":"skill","arguments":{"name":"office-docx"}}]});
        let convert = |input: &str, format: &str| json!({"calls":[{"name":"office_convert","arguments":{"input":input,"format":format}}]});
        let output = |events: &[Value]| -> PathBuf {
            events
                .iter()
                .find_map(|event| event["meta"]["file"].as_str())
                .map(PathBuf::from)
                .unwrap_or_else(|| panic!("missing Office output: {events:?}"))
        };
        let first = output(&run("owner", None, load(), convert("说明 #1.docx", "odt"))?);
        assert!(first.is_file(), "output is retained after the Rust turn");
        let child = {
            let persistence =
                PersistenceBackend::Rust(SessionPersistence::new(&data, Encoding::Zstandard)?);
            let location = SessionLocation::new(persistence, &workspace, "owner".into(), true)?;
            let mut parent = Session::open_existing(location)?;
            let mut child = parent.open_continuable(
                "Office worker",
                None,
                1,
                true,
                &json!({"agentProvider":"deepseek-official","agentModel":"deepseek-flash",
                    "agentReasoningEffort":"off","toolFilter":{"allow":["skill","office_convert"]}}),
            )?;
            parent.publish_continuable_child(&mut child, "office-worker")?;
            child.id().to_owned()
        };
        let first_path = first.to_str().expect("Unicode Office output path");
        let delegated = output(&run(
            &child,
            Some("owner"),
            load(),
            convert(first_path, "docx"),
        )?);
        assert!(fs::read(&delegated)?.starts_with(b"PK"));
        assert_eq!(
            first.parent().and_then(Path::parent),
            delegated.parent().and_then(Path::parent)
        );
        let absolute = delegated
            .to_str()
            .expect("Unicode delegated Office output path");
        let program = |code: String| json!({"calls":[{"name":"run_code","arguments":{"code":code,"description":"Use the Office fixture"}}]});
        let denied = serde_json::to_string(absolute)?;
        let other_turn = run(
            "other",
            None,
            program("await tools.skill({name:'office-docx'});".into()),
            program(format!(
                r#"
const target = {denied};
let rejected = false;
try {{ await tools.office_convert({{input: target, format:'pdf'}}); }}
catch (error) {{ rejected = String(error).includes('not issued to this session'); }}
if (!rejected) throw Error('another session opened the retained file');
return await tools.office_convert({{input:'说明 #1.docx',format:'odt'}});
"#
            )),
        )?;
        let unauthorized = other_turn
            .iter()
            .find(|event| event["arguments"]["input"] == absolute)
            .expect("the original PTC Office subcall reached the Rust boundary");
        assert_eq!(unauthorized["isError"], true, "{unauthorized}");
        let other = output(&other_turn);
        assert_ne!(
            other.parent().and_then(Path::parent),
            first.parent().and_then(Path::parent)
        );
        assert!(other.is_file() && first.is_file());
        let continued = output(&run("owner", None, load(), convert(absolute, "pdf"))?);
        assert!(fs::read(&continued)?.starts_with(b"%PDF-"));
        drop(children);
        for released in [first, delegated, other, continued] {
            assert!(
                !released.exists(),
                "Office Kit disposed its retained output {released:?}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_workspace_files_follow_the_selected_workspace() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let other = home.join("other-workspace");
        fs::create_dir_all(workspace.join("notes"))?;
        fs::create_dir(&other)?;
        fs::write(
            workspace.join("notes/reference.txt"),
            "selected workspace fixture\n",
        )?;
        fs::write(other.join("other.txt"), "different workspace fixture\n")?;
        let data = home.join("sessions");
        let script = home.join("workspace-preview.json");
        fs::write(
            &script,
            r#"[{"calls":[{"name":"working_directory","arguments":{"cd":"notes"}}]},{"text":["Directory ready."]}]"#,
        )?;
        assert_eq!(
            run_interactive_turn(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: "Choose the notes working directory.".into(),
                    model: None,
                    default_model: None,
                    default_permission: Some(
                        dshr_agent_core::InteractivePermissionPreset::ReadOnly
                    ),
                    input: None,
                    submitted_prompt: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script),
                    allowed_tools: ["working_directory".to_owned()].into_iter().collect(),
                },
                &Cancellation::default(),
                &mut |_| Ok(()),
                None,
            )?,
            TurnOutcome::Completed
        );
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&other, "other", "read-only")?;
        let cut = store.history(&workspace, "selected")?.through_seq;
        let fixture = FixtureHost::start_page(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
            PluginsPage::WorkspaceFiles,
        )?;
        fixture.exercise_with_endpoint("workspace-files", Some("selected"), workspace.to_str())?;
        assert_eq!(store.history(&workspace, "selected")?.through_seq, cut);
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_subagent_panel_reads_the_selected_session_tree() -> io::Result<()> {
        check_selected_tree(false)
    }

    #[test]
    #[ignore = "uses the locked Windows sidebar and loopback test client"]
    fn installed_sidebar_keeps_all_history_out_of_writable_sessions() -> io::Result<()> {
        check_selected_tree(true)
    }

    fn check_selected_tree(sidebar: bool) -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let outside = home.join("outside");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        fs::create_dir(&outside)?;
        let nested = workspace.join("nested");
        fs::create_dir(&nested)?;
        let header = |id: &str, workspace: &Path| {
            json!({"type":"session", "version":4, "id":id, "cwd":workspace,
                "createdAt":1, "isSeeded":false, "delegationDepth":0})
        };
        let child = |id: &str, parent: &str, cwd: &Path, depth: u64, mode: &str, label: &str| {
            let mut head = header(id, cwd);
            head["origin"] = json!("subagent");
            head["parentSession"] = json!(parent);
            head["delegationDepth"] = json!(depth);
            let text = format!("Stored reply from {id}.");
            V4SessionWriter::create(&data, Encoding::Zstandard, &head, &[
                json!({"seq":0,"time":1,"type":"subagent/descriptor","data":{"version":3,"mode":mode,"provider":"spawn","label":label}}),
                json!({"seq":1,"time":1,"type":"turn/start","data":{"turn":1}}),
                json!({"seq":2,"time":1,"type":"step/start","data":{"turn":1,"step":1}}),
                json!({"seq":3,"time":1,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
                    "message":{"role":"assistant","id":format!("reply-{id}"),"source":{"kind":"model","provider":"scripted","model":"fixture"},"content":[{"type":"text","text":text}]}}}),
                json!({"seq":4,"time":1,"type":"step/end","data":{"turn":1,"step":1}}),
                json!({"seq":5,"time":1,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}})
            ]).map(drop)
        };
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header("selected", &workspace),
            &[
                json!({"seq":0,"time":1,"type":"subagent/catalog","data":{"version":3,"childId":"named","childCreatedAt":1,
                "mode":"continuable","label":"Named catalog label","name":"named-worker"}}),
                json!({"seq":1,"time":2,"type":"working-directory/change","data":{"cwd":nested}}),
            ],
        )?);
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header("other-parent", &workspace),
            &[],
        )?);
        child(
            "one-shot",
            "selected",
            &workspace,
            1,
            "one-shot",
            "One-shot helper",
        )?;
        child(
            "nested",
            "one-shot",
            &workspace,
            2,
            "one-shot",
            "Nested helper",
        )?;
        child(
            "named",
            "selected",
            &workspace,
            1,
            "continuable",
            "Named catalog label",
        )?;
        child(
            "sibling",
            "other-parent",
            &workspace,
            1,
            "one-shot",
            "Unrelated helper",
        )?;
        child(
            "outside",
            "selected",
            &outside,
            1,
            "one-shot",
            "Outside workspace",
        )?;

        let store = InteractiveSessions::open(&data)?;
        let before = store.committed_log(&workspace, "one-shot")?;
        let sidebar = sidebar
            .then(|| crate::sidebar_host::SidebarHost::comparison(home))
            .transpose()?;
        for _ in 0..2 {
            let active = ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            };
            let fixture = if let Some((sidebar, events, _)) = &sidebar {
                use crate::sidebar_host::{SidebarHostEvent, SidebarSelection};
                // In the UI the selection can reach the queue before the
                // background snapshot is ready, even for the same session id.
                let request = dshr_agent_core::new_id()?;
                sidebar.select(
                    request.clone(),
                    SidebarSelection {
                        id: "selected".into(),
                        workspace: workspace.clone(),
                        attach_blank_workspace: false,
                    },
                )?;
                let (host, updates) = Host::attach(
                    sidebar.shared.clone(),
                    home.to_owned(),
                    active,
                    ChildTurns::default(),
                )?;
                let deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    match events.try_recv() {
                        Ok(SidebarHostEvent::Activated {
                            id,
                            session_id,
                            error,
                        }) => {
                            assert_eq!(id, request);
                            assert_eq!(session_id, "selected");
                            assert_eq!(error, None);
                            break;
                        }
                        Ok(SidebarHostEvent::Failed(error)) => return Err(io::Error::other(error)),
                        Err(async_channel::TryRecvError::Closed) => {
                            return Err(io::ErrorKind::BrokenPipe.into());
                        }
                        _ if Instant::now() >= deadline => {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                        _ => thread::sleep(Duration::from_millis(20)),
                    }
                }
                match updates.recv_blocking().map_err(io::Error::other)? {
                    HostEvent::Ready { url, files } => FixtureHost {
                        host,
                        updates,
                        url,
                        files,
                    },
                    HostEvent::Closed(Err(error)) => return Err(error),
                    _ => return Err(io::Error::other("sidebar did not become ready")),
                }
            } else {
                FixtureHost::start(home, Some(active))?
            };
            fixture.exercise_with_endpoint(
                "subagent-tree",
                Some("selected"),
                sidebar.as_ref().map(|_| "sidebar"),
            )?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let projections = runtime.block_on(crate::conversation::read_subagent_projections(
                &fixture.url,
                "selected",
            ))?;
            let local = crate::conversation::catalog_projections(
                &store,
                &workspace,
                "selected",
                &Cancellation::default(),
            )?;
            assert_eq!(
                local.as_object().unwrap().len(),
                projections.as_object().unwrap().len()
            );
            for id in ["selected", "one-shot", "nested", "named"] {
                if projections[id]["values"]["subagentCatalog"].is_array() {
                    assert_eq!(
                        local[id]["values"]["subagentCatalog"],
                        projections[id]["values"]["subagentCatalog"],
                        "{id}"
                    );
                }
                assert!(local.get(id).is_some());
            }
            assert_eq!(
                projections["one-shot"]["values"]["subagentCatalog"][0]["id"],
                "nested"
            );
            assert!(projections.get("nested").is_some());
            assert!(projections.get("sibling").is_none());
            assert!(projections.get("outside").is_none());
            if sidebar.is_none() {
                let mirror = SessionPersistence::new(
                    &fixture.files.path().join("host-sessions"),
                    Encoding::Zstandard,
                )?;
                let log = mirror.read("one-shot", None)?;
                assert_eq!(log.header(), before.header());
                assert_eq!(log.events(), before.events());
                assert_eq!(mirror.list()?.len(), 4);
            } else if let Some((sidebar, _, _)) = &sidebar {
                assert!(!fixture.files.path().join("host-sessions").exists());
                assert!(!fixture.files.path().join("subagent-catalogs.json").exists());
                let bridge = sidebar.shared.scratch().join("dsh/bridge");
                assert!(bridge.join("permissions.mjs").is_file());
                assert!(!bridge.join("schedule.mjs").exists());
                assert!(!bridge.join("comparison-catalog.mjs").exists());
                assert!(!home.join(crate::delegation_preferences::FILE).exists());
                assert!(!bridge.join("desktop-delivery.mjs").exists());
                fixture.exercise_with_endpoint(
                    "sidebar-terminal",
                    Some("selected"),
                    nested.to_str(),
                )?;
                assert!(!sidebar.shared.scratch().join("dsh/sessions").exists());
            }
            fixture.close()?;
        }
        if let Some((sidebar, _, _)) = sidebar {
            sidebar.stop();
            let _ = sidebar.finished.recv_blocking();
        }
        assert_eq!(
            store.committed_log(&workspace, "one-shot")?.events(),
            before.events()
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and a Node executable"]
    fn installed_mcp_manager_tools_run_in_the_native_standard_turn() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data = home.join("sessions");
        // Keep the official test overlay in its own installation home. All
        // services participating in a Core turn must use one profile path.
        let upstream = tempfile::tempdir()?;
        let projection = upstream.path().join(crate::delegation_preferences::FILE);
        let profile = home.join("official-desktop/profiles/desktop");
        let sync_profile = || -> io::Result<()> {
            fs::create_dir_all(&profile)?;
            for file in ["cordis.yml", "cordis.patch.yml", "package.json"] {
                fs::copy(
                    upstream
                        .path()
                        .join("official-desktop/profiles/desktop")
                        .join(file),
                    profile.join(file),
                )?;
            }
            fs::copy(&projection, home.join(crate::delegation_preferences::FILE))?;
            Ok(())
        };
        let id = "mcp-fixture";
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        let children = ChildTurns::default();
        let cancel = Cancellation::with_timeout(Duration::from_secs(65))?;
        let script = home.join("mcp-model.json");
        fs::write(
            &script,
            serde_json::to_vec(&json!([
                {"calls": [
                    {"name": "mcp__fixture__add", "arguments": {"a": 19, "b": 23}},
                    {"name": "read_mcp_resource", "arguments": {"server": "fixture", "uri": "fixture://detail"}},
                ]},
                {"text": ["MCP fixture turn completed."]}
            ]))?,
        )?;
        let configure = |settings: &FixtureHost, enabled| {
            settings.exercise_with_endpoint(
                "mcp-configure",
                None,
                Some(
                    &json!({
                        "enabled": enabled, "snapshot": projection,
                    })
                    .to_string(),
                ),
            )
        };
        let run = |host: Option<McpChannel>,
                   expected,
                   local_manager: Option<dshr_agent_core::DesktopMcp>|
         -> io::Result<()> {
            assert_eq!(
                run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Use the configured addition tool.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(script.clone()),
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        if let Some(manager) = local_manager.clone() {
                            let mut preset =
                                children.resolve_preset(home, &workspace, id, recorded, locked)?;
                            preset.mcp = Some(manager);
                            return Ok(preset);
                        }
                        let preset = children.resolve_root_preset(
                            home,
                            &workspace,
                            id,
                            recorded,
                            locked,
                            host.clone(),
                            &cancel,
                        )?;
                        assert_eq!(
                            preset.mcp.is_some(),
                            expected,
                            "open Host: {}, persisted MCP: {:?}, recorded: {recorded:?}",
                            host.is_some(),
                            crate::delegation_preferences::mcp_available(home)
                        );
                        Ok(preset)
                    },
                    &cancel,
                    &mut |_| Ok(()),
                    None,
                )?,
                TurnOutcome::Completed
            );
            Ok(())
        };
        let settings = FixtureHost::start_page(upstream.path(), None, PluginsPage::Settings)?;
        configure(&settings, true)?;
        let channel = settings.host.mcp_channel();
        let catalog = loop {
            let catalog = channel.request(
                json!({"operation": "catalog", "preset": "standard",
                "session": id, "workspace": workspace}),
                Some(Duration::from_secs(8)),
                &cancel,
            )?;
            if catalog["definitions"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
            {
                break catalog;
            }
            cancel.check()?;
            thread::sleep(Duration::from_millis(50));
        };
        let addition = |bundle: &Value| {
            bundle["definitions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == "mcp__fixture__add")
                .cloned()
                .expect("enabled MCP definition")
        };
        assert_eq!(
            addition(&catalog)["parameters"]["required"],
            json!(["a", "b"])
        );
        assert!(
            catalog["definitions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "read_mcp_resource")
        );
        assert!(
            catalog["instructions"]
                .to_string()
                .contains("Use the fixture tool for addition.")
        );
        sync_profile()?;
        run(Some(channel), true, None)?;
        settings.close()?;
        run(None, true, None)?;
        let resolved =
            crate::delegation_preferences::TurnCatalog::read(home, Some("standard"), &cancel)?;
        assert!(resolved.services.manager && resolved.services.schedule.is_some());
        let (send, requests) = async_channel::unbounded();
        let source = crate::stock_turn::ToolSource(send);
        let manager = crate::mcp::turn(
            home,
            resolved.services,
            None,
            Some(source),
            Some("standard"),
            &workspace,
            id,
            &cancel,
        )?;
        drop(resolved.lease);
        assert!(manager.is_some());
        assert!(requests.is_empty());
        run(None, true, manager.clone())?;
        fs::write(
            profile.join("cordis.patch.yml"),
            "- id: mcp-manager\n  disabled: true\n",
        )?;
        run(None, true, manager)?;
        assert!(requests.is_empty());
        let settings = FixtureHost::start_page(upstream.path(), None, PluginsPage::Settings)?;
        let channel = settings.host.mcp_channel();
        let before = channel.request(
            json!({"operation": "catalog", "preset": "standard", "session": id, "workspace": workspace}),
            Some(Duration::from_secs(8)), &cancel,
        )?;
        let generation = addition(&before)["generation"]
            .as_u64()
            .expect("enabled MCP definition");
        configure(&settings, false)?;
        let stale = channel.request(
            json!({
                "operation": "execute", "preset": "standard", "session": id, "workspace": workspace,
                "name": "mcp__fixture__add", "callId": "stale", "arguments": "{\"a\":19,\"b\":23}",
                "generation": generation,
            }),
            Some(Duration::from_secs(8)),
            &cancel,
        );
        assert!(
            stale.is_err(),
            "a disabled registration admitted a stale call"
        );
        sync_profile()?;
        run(Some(channel), false, None)?;
        settings.close()?;
        run(None, false, None)?;
        let log = store.committed_log(&workspace, id)?;
        let outcomes = log
            .events()
            .iter()
            .filter(|event| event["type"] == "tool/result")
            .collect::<Vec<_>>();
        assert_eq!(outcomes.len(), 12, "{outcomes:?}");
        assert!(
            outcomes[..6].as_chunks::<2>().0.iter().all(|turn| {
                turn[0]["data"]["message"]["content"]
                    .to_string()
                    .contains("Fixture sum: 42")
                    && turn[1]["data"]["message"]["content"]
                        .to_string()
                        .contains("Fixture resource details.")
            }),
            "{outcomes:?}"
        );
        assert!(
            outcomes[6..8]
                .iter()
                .all(|event| event.to_string().contains("MCP 配置已变化")),
            "{outcomes:?}"
        );
        assert!(
            outcomes[8..]
                .iter()
                .all(|event| event["data"]["error"]["code"] == "TOOL_NOT_FOUND"),
            "{outcomes:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, Node and loopback access"]
    fn installed_desktop_children_message_the_root_and_wake_a_sibling_in_both_modes()
    -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let folder = private_ptc_fixture()?;
        let home = folder.path().join("desktop");
        let workspace = folder.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        let outsider = "unrelated-tree";
        store.set_permission(&workspace, outsider, "read-only")?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        for preset in ["standard", "ptc"] {
            let id = format!("relay-tree-{preset}");
            store.set_agent_preset(&workspace, &id, preset, false)?;
            store.set_permission(&workspace, &id, "read-only")?;
            let children = ChildTurns::default();
            let panel = FixtureHost::start_with_children(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.clone(),
                }),
                PluginsPage::Session,
                children.clone(),
            )?;
            let signal = Cancellation::with_timeout(Duration::from_secs(50))?;
            let journal = panel.host.journal();
            thread::scope(|scope| -> io::Result<()> {
                let fixture = scope.spawn(|| -> io::Result<()> {
                    fn text(socket: TcpStream, content: &str) -> io::Result<()> {
                        write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", content))
                    }
                    let ptc = preset == "ptc";
                    let start = |socket, id, name: &str, prompt| {
                        let args = json!({"name":name,"description":"Check the live tree","prompt":prompt});
                        let reply = if ptc {
                            managed_tool_calls(&[(id, "run_code", json!({"description":"Launch the tree member",
                                "code":format!("return await tools.subagent({args});")}))])
                        } else {
                            managed_tool_calls(&[(id, "subagent", args)])
                        };
                        write_managed_fixture(socket, &reply)
                    };
                    let (socket, _) = managed_model_request(&model)?;
                    start(socket, "launch-receiver", "receiver", "Tree receiver initial task.")?;
                    let mut launched_sender = false;
                    let mut exercised_sender = false;
                    let mut saw_sibling = false;
                    let mut saw_lead = false;
                    for _ in 0..15 {
                        let (socket, body) = managed_model_request(&model).map_err(|error| io::Error::other(
                            format!("{preset} tree model request after launched={launched_sender}, sent={exercised_sender}, sibling={saw_sibling}, lead={saw_lead}: {error}")))?;
                        let messages = body["messages"].as_array().expect("tree model messages");
                        let all = body["messages"].to_string();
                        let user = |text: &str| messages.iter().any(|msg| msg["role"] == "user" && msg["content"].to_string().contains(text));
                        if user("Tree receiver initial task.") {
                            if user("Sibling relay reaches its own session.") {
                                assert!(user("Agent sender sent a message:"));
                                saw_sibling = true;
                                text(socket, "Sibling relay was processed.")?;
                            } else {
                                text(socket, "The receiver is ready for a relay.")?;
                            }
                        } else if user("Tree sender initial task.") {
                            if !exercised_sender {
                                exercised_sender = true;
                                let response = if ptc {
                                    let program = r#"
                                        const members = await tools.list_agents({});
                                        if (!members.some(item => item.name === 'receiver' && item.status === 'inactive') ||
                                            !members.some(item => item.name === 'sender') || !members.some(item => item.name === 'lead')) {
                                            throw Error('Unexpected subagent tree membership');
                                        }
                                        let rejected = false;
                                        try { await tools.send_message({agent:'unrelated-tree', message:'This must stay in its source tree.'}); }
                                        catch (error) { rejected = String(error).includes('not found in this subagent tree'); }
                                        if (!rejected) throw Error('Cross-tree message was accepted');
                                        const sibling = await tools.send_message({agent:'receiver', message:'Sibling relay reaches its own session.'});
                                        const lead = await tools.send_message({agent:'lead', message:'Lead relay reaches the parent session.'});
                                        if (!sibling.messageId || !lead.messageId) throw Error('Expected durable relay IDs');
                                        return 'Both tree relays were admitted.';
                                    "#;
                                    managed_tool_calls(&[("relay", "run_code", json!({"description":"Relay within the tree","code":program}))])
                                } else {
                                    managed_tool_calls(&[
                                        ("tree-list", "list_agents", json!({})),
                                        ("deny-outside", "send_message", json!({"agent":outsider,"message":"This must stay in its source tree."})),
                                        ("to-sibling", "send_message", json!({"agent":"receiver","message":"Sibling relay reaches its own session."})),
                                        ("to-lead", "send_message", json!({"agent":"lead","message":"Lead relay reaches the parent session."})),
                                    ])
                                };
                                write_managed_fixture(socket, &response)?;
                            } else {
                                if ptc {
                                    assert!(all.contains("Both tree relays were admitted."), "{all}");
                                } else {
                                    assert!(all.contains("receiver [inactive]") && all.contains("sender [running]")
                                        && all.contains("agent was not found in this subagent tree")
                                        && all.contains("message delivered to agent receiver")
                                        && all.contains("message delivered to agent lead"), "{all}");
                                }
                                text(socket, "Private closing text already relayed.")?;
                            }
                        } else if !launched_sender && all.contains("The receiver is ready for a relay.") {
                            launched_sender = true;
                            start(socket, "launch-sender", "sender", "Tree sender initial task.")?;
                        } else {
                            if user("Lead relay reaches the parent session.") {
                                assert!(user("Agent sender sent a message:"));
                                saw_lead = true;
                            }
                            let complete = saw_sibling && saw_lead && all.contains("Sibling relay was processed.")
                                && all.contains("its closing message is omitted");
                            assert!(!all.contains("Private closing text already relayed."));
                            text(socket, "Parent processed the tree activity.")?;
                            if complete { return Ok(()); }
                        }
                    }
                    Err(io::Error::other("tree relay fixture did not observe both paths"))
                });
                let result = run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.clone(),
                        prompt: "Start the tree relay fixture.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        children.resolve_root_preset(
                            &home,
                            &workspace,
                            &id,
                            recorded,
                            locked,
                            Some(panel.host.mcp_channel()),
                            &signal,
                        )
                    },
                    &signal,
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                );
                if let Err(error) = fixture.join().expect("tree model fixture") {
                    let log = store.committed_log(&workspace, &id)?;
                    let mut diagnostic = String::new();
                    for event in log.events().iter().filter(|event| {
                        matches!(
                            event["type"].as_str(),
                            Some("tool/result" | "agent/inbox/spliced" | "subagent/catalog")
                        )
                    }) {
                        diagnostic.push_str(&event.to_string());
                        diagnostic.push('\n');
                        if event["type"] == "subagent/catalog" {
                            let child = store.committed_log(
                                &workspace,
                                event["data"]["childId"].as_str().unwrap(),
                            )?;
                            for event in child.events().iter().filter(|event| {
                                matches!(event["type"].as_str(), Some("tool/result" | "turn/end"))
                            }) {
                                diagnostic.push_str(&event.to_string());
                                diagnostic.push('\n');
                            }
                        }
                    }
                    return Err(io::Error::other(format!(
                        "{error}; turn {result:?}\n{diagnostic}"
                    )));
                }
                assert_eq!(result?, TurnOutcome::Completed);
                Ok(())
            })?;
            let root = store.committed_log(&workspace, &id)?;
            let member = |name| {
                root.events()
                    .iter()
                    .find(|event| {
                        event["type"] == "subagent/catalog" && event["data"]["name"] == name
                    })
                    .and_then(|event| event["data"]["childId"].as_str())
                    .expect("committed relay member")
            };
            let sender = member("sender");
            crate::conversation::assert_native_subagent_cards(
                &store.history(&workspace, &id)?,
                root.events(),
                &[
                    ("subagent", "receiver", member("receiver")),
                    ("subagent", "sender", sender),
                ],
            );
            let receiver = store.committed_log(&workspace, member("receiver"))?;
            let relay_count = |log: &dshr_session_log::SessionLog| {
                log.events()
                    .iter()
                    .filter(|event| event["type"] == "agent/inbox/spliced")
                    .filter_map(|event| event["data"]["inserted"].as_array())
                    .flatten()
                    .filter(|message| {
                        message["source"]["kind"] == "agent-message"
                            && message["source"]["senderSessionId"] == sender
                    })
                    .count()
            };
            assert_eq!(relay_count(&root), 1, "one durable lead message");
            assert_eq!(relay_count(&receiver), 1, "one durable sibling message");
            let outsider = store.committed_log(&workspace, outsider)?;
            assert_eq!(relay_count(&outsider), 0);
            panel.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, Node and loopback access"]
    fn installed_ptc_subagent_activation_uses_native_children_and_mcp_bindings() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "ptc-delegating-root";
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        let policy =
            json!({"enabled":true, "snapshot":home.join(crate::delegation_preferences::FILE)});
        settings.exercise_with_endpoint(
            "delegation-model-policy",
            None,
            Some(&policy.to_string()),
        )?;
        let mcp =
            json!({"enabled":true, "snapshot":home.join(crate::delegation_preferences::FILE)});
        settings.exercise_with_endpoint("mcp-configure", None, Some(&mcp.to_string()))?;
        let snapshot = home.join(crate::delegation_preferences::FILE);
        let interrupt_patch =
            settings.exercise_output("delegation-ptc-interrupt-patch", None, snapshot.to_str())?;
        settings.close()?;
        let profile = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
        fs::OpenOptions::new()
            .append(true)
            .open(profile)?
            .write_all(&interrupt_patch)?;
        let children = ChildTurns::default();
        let panel = FixtureHost::start_with_children(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
            PluginsPage::Session,
            children.clone(),
        )?;
        panel.exercise_with_endpoint(
            "delegation-ptc-interrupt-ready",
            Some(id),
            snapshot.to_str(),
        )?;
        let cancel = Cancellation::with_timeout(Duration::from_secs(80))?;
        let journal = panel.host.journal();
        thread::scope(|scope| -> io::Result<()> {
            let provider = scope.spawn(|| -> io::Result<()> {
                struct CancelOnPanic<'a>(&'a Cancellation);
                impl Drop for CancelOnPanic<'_> {
                    fn drop(&mut self) {
                        if thread::panicking() {
                            self.0.cancel();
                        }
                    }
                }
                let _guard = CancelOnPanic(&cancel);
                let names = |body: &Value| {
                    let tools = body["tools"].as_array().expect("PTC tool catalog");
                    assert_eq!(tools.len(), 1, "{tools:?}");
                    assert_eq!(tools[0]["name"], "run_code");
                };
                let (socket, body) = managed_model_request(&model)?;
                names(&body);
                assert!(body["messages"].to_string().contains("Settled parent context for the fork."));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                let (socket, body) = managed_model_request(&model)?;
                names(&body);
                let sdk = body["system"].to_string();
                assert!(sdk.contains("subagent:") && sdk.contains("subagent_fork:"), "{sdk}");
                for tool in ["list_subagent_models:", "list_agents:", "send_message:", "wait_agent:"] {
                    assert!(sdk.contains(tool), "missing {tool}: {sdk}");
                }
                assert!(sdk.contains("interrupt_agent:"), "configured interrupt binding: {sdk}");
                let source = r#"
                    const providers = await tools.list_subagent_models({});
                    const models = await tools.list_subagent_models({provider:'deepseek-official'});
                    const details = await tools.list_subagent_models({provider:'deepseek-official', model:'deepseek-v4-pro'});
                    if (!providers.includes('deepseek-official') || !models.includes('deepseek-v4-pro') || models.includes('deepseek-flash')
                        || !details.includes('Reasoning efforts:')) throw Error('Unexpected model catalog');
                    let denied = false;
                    try { await tools.list_subagent_models({provider:'deepseek-official', model:'deepseek-flash'}); }
                    catch (error) { denied = String(error).includes('not allowed for this Session'); }
                    if (!denied) throw Error('An unauthorized route was discoverable');
                    const spawn = await tools.subagent({name:'calc', description:'Calculate a sum', prompt:'Child MCP calculation ticket.',
                        provider:'deepseek-official', model:'deepseek-v4-pro'});
                    const fork = await tools.subagent_fork({name:'copy', description:'Follow inherited task', prompt:'Child fork context ticket.'});
                    if (spawn.kind !== 'activation' || fork.kind !== 'activation') throw Error('Expected activation values');
                    return [spawn.name, fork.name];
                "#;
                write_managed_fixture(socket, &managed_tool_calls(&[("activate", "run_code",
                    json!({"description":"Activate subagents", "code":source}))]))?;
                let mut calculated = false;
                let mut forked = false;
                let mut controlled = false;
                let mut held_sentinel = None;
                for _ in 0..10 {
                    let (socket, body) = authenticated_fixture_request_with_timeout(&model, "/desktop-settings/v1/messages",
                        "x-api-key", "synthetic-desktop-settings-fixture", Duration::from_secs(20)).map_err(|error| {
                        io::Error::other(format!("PTC completion request after calculation={calculated}, fork={forked}: {error}"))
                    })?;
                    let messages = body["messages"].as_array().expect("model conversation");
                    let all = body["messages"].to_string();
                    let has_user = |ticket: &str| messages.iter().any(|message| {
                        message["role"] == "user" && (message["content"].as_str().is_some_and(|text| text.contains(ticket))
                            || message["content"].as_array().is_some_and(|parts| {
                                parts.iter().any(|part| part["type"] == "text" && part["text"].as_str().is_some_and(|text| text.contains(ticket)))
                            }))
                    });
                    if has_user("Sentinel PTC cancellation ticket.") {
                        assert!(held_sentinel.replace(socket).is_none());
                    } else if has_user("PTC program follow-up ticket.") {
                        names(&body);
                        assert_eq!(body["model"], "deepseek-v4-pro");
                        write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "Program relay confirmed."))?;
                    } else if has_user("Child MCP calculation ticket.") {
                        names(&body);
                        assert_eq!(body["model"], "deepseek-v4-pro");
                        assert!(!all.contains("Settled parent context for the fork."));
                        let sdk = body["system"].to_string();
                        assert!(sdk.contains("mcp__fixture__add") && !sdk.contains("subagent_fork:"));
                        if all.contains("Program sum is 42.") {
                            calculated = true;
                            write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "Child sum confirmed."))?;
                        } else {
                            write_managed_fixture(socket, &managed_tool_calls(&[("child-calc", "run_code", json!({
                                "description":"Use MCP in the PTC child",
                                "code":"const v = await tools.mcp__fixture__add({a: 19, b: 23}); return 'Program sum is ' + v.structuredContent.total + '.';"
                            }))]))?;
                        }
                    } else if has_user("Child fork context ticket.") {
                        names(&body);
                        assert_eq!(body["model"], "deepseek-flash");
                        assert!(all.contains("Settled parent context for the fork."), "{all}");
                        forked = true;
                        write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "Fork context confirmed."))?;
                    } else {
                        assert!(all.contains("calc") && all.contains("copy"), "{all}");
                        if !controlled && calculated && forked && all.contains("Child sum confirmed.") && all.contains("Fork context confirmed.") {
                            controlled = true;
                            let code = r#"
                                const agents = await tools.list_agents({});
                                if (!agents.some(row => row.name === 'calc' && row.status === 'inactive') || !agents.some(row => row.name === 'lead')) {
                                  throw Error('Unexpected program agent catalog');
                                }
                                const delivery = await tools.send_message({agent:'calc', message:'PTC program follow-up ticket.'});
                                if (typeof delivery.messageId !== 'string' || !delivery.messageId) throw Error('Missing program delivery receipt');
                                const first = await tools.wait_agent({timeout_ms:10000});
                                const repeated = await tools.wait_agent({timeout_ms:10000});
                                if (first.timedOut || !repeated.timedOut) throw Error('Pending input was lost or reported twice');
                                const sentinel = await tools.subagent({name:'sentinel', description:'Check child cancellation',
                                    prompt:'Sentinel PTC cancellation ticket.'});
                                const interrupted = await tools.interrupt_agent({agent:sentinel.name});
                                const stopped = await tools.wait_agent({timeout_ms:10000});
                                if (interrupted.accepted !== true || stopped.timedOut) throw Error('The nested interrupt failed');
                                return 'Program control confirmed: ' + delivery.messageId;
                            "#;
                            write_managed_fixture(socket, &managed_tool_calls(&[("control", "run_code",
                                json!({"description":"Continue a PTC child and wait for its reply", "code":code}))]))?;
                        } else {
                            let done = controlled && all.contains("Program control confirmed:") && all.contains("Program relay confirmed.")
                                && all.contains("Background subagent sentinel was stopped before it finished.");
                            write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                            if done { return Ok(()); }
                        }
                    }
                }
                Err(io::Error::other("PTC parent did not observe both child completions"))
            });
            let run = |prompt: &str| {
                run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: prompt.into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        children.resolve_root_preset(
                            &home,
                            &workspace,
                            id,
                            recorded,
                            locked,
                            Some(panel.host.mcp_channel()),
                            &cancel,
                        )
                    },
                    &cancel,
                    &mut |event| {
                        if let Notification::Committed { event, .. } = event {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                )
            };
            assert_eq!(
                run("Settled parent context for the fork.")?,
                TurnOutcome::Completed
            );
            let result = run("Launch two PTC children.");
            if let Err(error) = provider.join().expect("PTC delegation model fixture") {
                let log = store.committed_log(&workspace, id)?;
                let dispatches = log
                    .events()
                    .iter()
                    .filter(|event| {
                        matches!(
                            event["type"].as_str(),
                            Some("tool/result" | "tool/ptc-dispatch" | "subagent/catalog")
                        )
                    })
                    .collect::<Vec<_>>();
                return Err(io::Error::other(format!(
                    "{error}; turn: {result:?}; events: {dispatches:?}"
                )));
            }
            assert_eq!(result?, TurnOutcome::Completed);
            Ok(())
        })?;
        let log = store.committed_log(&workspace, id)?;
        let control = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "tool/ptc-dispatch" && event["data"]["rootCallId"] == "control"
            })
            .collect::<Vec<_>>();
        let waits = control
            .iter()
            .filter(|event| event["data"]["name"] == "wait_agent")
            .map(|event| event["data"]["content"][0]["text"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            waits,
            [
                "{\"timedOut\":false}",
                "{\"timedOut\":true}",
                "{\"timedOut\":false}"
            ]
        );
        let receipt = log
            .events()
            .iter()
            .find_map(|event| {
                if event["type"] != "tool/result"
                    || event["data"]["message"]["toolCallId"] != "control"
                {
                    return None;
                }
                event["data"]["message"]["content"][0]["text"]
                    .as_str()?
                    .lines()
                    .find_map(|line| {
                        line.trim_matches('"')
                            .strip_prefix("Program control confirmed: ")
                    })
            })
            .expect("program control tool result");
        let mut resumed = None;
        let mut cards = Vec::new();
        for (tool, name) in [("subagent", "calc"), ("subagent_fork", "copy")] {
            let events = log.events();
            let dispatch = events
                .iter()
                .position(|event| {
                    event["type"] == "tool/ptc-dispatch-start"
                        && event["data"]["rootCallId"] == "activate"
                        && event["data"]["name"] == tool
                })
                .expect("PTC launch dispatch");
            let catalog = events
                .iter()
                .position(|event| {
                    event["type"] == "subagent/catalog" && event["data"]["name"] == name
                })
                .expect("native child catalog event");
            let settlement = events
                .iter()
                .position(|event| {
                    event["type"] == "tool/ptc-dispatch"
                        && event["data"]["name"] == tool
                        && event["data"]["isError"] == false
                })
                .expect("settled PTC launch dispatch");
            assert!(dispatch < catalog && catalog < settlement);
            let child = events[catalog]["data"]["childId"]
                .as_str()
                .expect("native child session id");
            cards.push((tool, name, child));
            if name == "calc" {
                resumed = Some(child);
            }
            let child = store.committed_log(&workspace, child)?;
            if name == "calc" {
                assert!(child.events().iter().any(|event| {
                    event["type"] == "agent/inbox/spliced"
                        && event["data"]["inserted"]
                            .as_array()
                            .is_some_and(|messages| {
                                messages.iter().any(|message| {
                                    message["id"] == receipt
                                        && message["source"]["kind"] == "agent-message"
                                })
                            })
                }));
            }
            let descriptor = child
                .events()
                .iter()
                .find(|event| event["type"] == "subagent/descriptor")
                .expect("child scope");
            let allow = descriptor["data"]["toolFilter"]["allow"]
                .as_array()
                .expect("persisted grant");
            assert!(
                allow.iter().any(|name| name == "run_code")
                    && allow.iter().any(|name| name == "mcp__fixture__add")
            );
        }
        let sentinel = log
            .events()
            .iter()
            .find(|event| {
                event["type"] == "subagent/catalog" && event["data"]["name"] == "sentinel"
            })
            .and_then(|event| event["data"]["childId"].as_str())
            .expect("sentinel child catalog entry");
        cards.push(("subagent", "sentinel", sentinel));
        crate::conversation::assert_native_subagent_cards(
            &store.history(&workspace, id)?,
            log.events(),
            &cards,
        );
        let resumed = resumed.expect("PTC child to resume");
        panel.close()?;
        let panel = FixtureHost::start_with_children(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
            PluginsPage::Session,
            children.clone(),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let provider = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request_any(&model)?;
                assert_eq!(body["model"], "deepseek-v4-pro");
                assert!(body["messages"].to_string().contains("Resume the delegated HTTP calculation."));
                let tools = body["tools"].as_array().expect("resumed PTC tool catalog");
                assert_eq!(tools.len(), 1);
                assert_eq!(tools[0]["name"], "run_code");
                write_managed_fixture(socket, &managed_tool_calls(&[("child-resumed-calc", "run_code", json!({
                    "description":"Check the restored MCP grant",
                    "code":"const v = await tools.mcp__fixture__add({a: 11, b: 12}); return 'Resumed PTC sum is ' + v.structuredContent.total + '.';"
                }))]))?;
                let (socket, body) = managed_model_request_any(&model)?;
                assert_eq!(body["model"], "deepseek-v4-pro");
                assert!(body["messages"].to_string().contains("Resumed PTC sum is 23."), "{body}");
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            panel.exercise_with_endpoint("subagent-mcp-resume", Some(id), Some(resumed))?;
            provider.join().expect("PTC resumed model fixture")?;
            Ok(())
        })?;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let child = store.committed_log(&workspace, resumed)?;
            if child
                .events()
                .last()
                .is_some_and(|event| event["type"] == "turn/end")
                && child.events().iter().any(|event| {
                    event["type"] == "tool/result"
                        && event["data"]["message"]["toolCallId"] == "child-resumed-calc"
                        && event["data"]["message"]["isError"] == false
                })
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the resumed PTC result was not persisted"
            );
            thread::sleep(Duration::from_millis(20));
        }
        panel.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, Node and loopback access"]
    fn installed_mcp_manager_exposes_structured_results_only_inside_ptc() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "mcp-ptc";
        let trace = root.path().join("mcp-cancellation.log");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.exercise_with_endpoint(
            "mcp-configure",
            None,
            Some(
                &json!({
                    "enabled": true, "snapshot": home.join(crate::delegation_preferences::FILE), "trace": trace,
                })
                .to_string(),
            ),
        )?;
        let cancel = Cancellation::with_timeout(Duration::from_secs(40))?;
        let children = ChildTurns::default();
        let channel = settings.host.mcp_channel();
        thread::scope(|scope| -> io::Result<()> {
            let model = scope.spawn(move || {
                let (socket, body) = managed_model_request(&listener)?;
                let tools: Vec<_> = body["tools"].as_array().unwrap().iter()
                    .map(|tool| tool["name"].as_str().unwrap()).collect();
                assert_eq!(tools, ["run_code"]);
                let system = body["system"].to_string();
                assert!(system.contains("mcp__fixture__add") && system.contains("structuredContent"), "{system}");
                assert!(system.contains("Use the fixture tool for addition."), "{system}");
                assert!(system.contains("MCP resource servers") && system.contains("read_mcp_resource"), "{system}");
                let code = r#"
                    const sum = await tools.mcp__fixture__add({a: 19, b: 23});
                    if (sum.structuredContent.total !== 42 || sum.content[0].text !== 'Fixture sum: 42')
                      throw Error('MCP result differs from the original contract');
                    try {
                      await tools.mcp__fixture__add({a: -1, b: 1});
                      throw Error('Expected a tool failure');
                    } catch (error) {
                      if (!String(error).includes('Fixture rejects negative inputs')) throw error;
                    }
                    const [first, templates] = await Promise.all([
                      tools.list_mcp_resources({ server: 'fixture' }),
                      tools.list_mcp_resource_templates({ server: 'fixture' }),
                    ]);
                    const second = await tools.list_mcp_resources({ server: 'fixture', cursor: 'fixture-next' });
                    const uri = templates.resourceTemplates[0].uriTemplate.replace('{section}', 'detail');
                    if (first.resources.length !== 2 || first.resources[0].uri !== 'fixture://summary'
                        || first.resources[1].uri !== uri || first.nextCursor !== undefined
                        || second.resources.length !== 1 || second.resources[0].uri !== uri)
                      throw Error('Resource listing or cursor did not match');
                    const resource = await tools.read_mcp_resource({ server: 'fixture', uri });
                    if (resource.contents[0].text !== 'Fixture resource details.') throw Error('Resource content did not match');
                    return { structuredSum: sum.structuredContent.total };
                "#;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("mcp-program", "run_code", json!({ "code": code, "description": "Add values with configured server" })),
                    ("mcp-direct", "mcp__fixture__add", json!({ "a": 40, "b": 2 })),
                    ("mcp-timed", "run_code", json!({
                        "code": "return await tools.mcp__fixture__add({a: 1000, b: 1})",
                        "description": "Wait for the fixture server", "timeoutMs": 2500,
                    })),
                    ("mcp-recovered", "run_code", json!({
                        "code": "return (await tools.mcp__fixture__add({a: 20, b: 22})).structuredContent.total",
                        "description": "Call the fixture after timeout",
                    })),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let results = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result").collect::<Vec<_>>();
                assert_eq!(results.len(), 4, "{results:?}");
                assert_eq!(results[0]["tool_use_id"], "mcp-program");
                assert_eq!(results[0]["is_error"], false, "{}", results[0]);
                assert!(results[0]["content"].to_string().contains("structuredSum"));
                assert_eq!(results[1]["tool_use_id"], "mcp-direct");
                assert_eq!(results[1]["is_error"], true);
                assert_eq!(results[2]["tool_use_id"], "mcp-timed");
                assert_eq!(results[2]["is_error"], true);
                assert_eq!(results[3]["tool_use_id"], "mcp-recovered");
                assert_eq!(results[3]["is_error"], false, "{}", results[3]);
                assert!(results[3]["content"].to_string().contains("42"), "{}", results[3]);
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Use the configured addition tool from a program.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                |recorded, locked| {
                    children.resolve_root_preset(
                        &home,
                        &workspace,
                        id,
                        recorded,
                        locked,
                        Some(channel.clone()),
                        &cancel,
                    )
                },
                &cancel,
                &mut |_| Ok(()),
                None,
            );
            model.join().expect("join model fixture")?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(())
        })?;
        let log = store.committed_log(&workspace, id)?;
        let dispatched = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "tool/ptc-dispatch" && event["data"]["name"] == "mcp__fixture__add"
            })
            .collect::<Vec<_>>();
        assert_eq!(dispatched.len(), 4, "{dispatched:?}");
        assert_eq!(dispatched[0]["data"]["rootCallId"], "mcp-program");
        assert!(
            dispatched[0]["data"]["content"]
                .to_string()
                .contains("Fixture sum: 42")
        );
        assert_eq!(dispatched[1]["data"]["isError"], true);
        assert_eq!(dispatched[2]["data"]["rootCallId"], "mcp-timed");
        assert_eq!(dispatched[2]["data"]["isError"], true);
        assert_eq!(dispatched[3]["data"]["rootCallId"], "mcp-recovered");
        assert_eq!(dispatched[3]["data"]["isError"], false);
        let resources = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "tool/ptc-dispatch"
                    && event["data"]["rootCallId"] == "mcp-program"
                    && event["data"]["name"]
                        .as_str()
                        .is_some_and(|name| dshr_plugin_host::MCP_RESOURCE_TOOLS.contains(&name))
            })
            .collect::<Vec<_>>();
        assert_eq!(resources.len(), 4, "{resources:?}");
        assert!(
            resources
                .iter()
                .all(|event| event["data"]["isError"] == false)
        );
        assert_eq!(fs::read_to_string(trace)?, "started\ncancelled\n");
        settings.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, Node and loopback access"]
    fn installed_mcp_images_reach_native_model_and_reopen_in_both_modes() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.exercise_with_endpoint(
            "mcp-configure",
            None,
            Some(
                &json!({
                    "enabled": true, "snapshot": home.join(crate::delegation_preferences::FILE),
                })
                .to_string(),
            ),
        )?;
        let cancel = Cancellation::with_timeout(Duration::from_secs(120))?;
        struct CancelFixtureOnPanic<'a>(&'a Cancellation);
        impl Drop for CancelFixtureOnPanic<'_> {
            fn drop(&mut self) {
                if thread::panicking() {
                    self.0.cancel();
                }
            }
        }
        let children = ChildTurns::default();
        let run = |id: &str, host: Option<McpChannel>, prompt: &str| {
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: prompt.into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: Some(desktop_installation()?),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                |recorded, locked| {
                    children.resolve_root_preset(
                        &home,
                        &workspace,
                        id,
                        recorded,
                        locked,
                        host.clone(),
                        &cancel,
                    )
                },
                &cancel,
                &mut |_| Ok(()),
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            Ok::<_, io::Error>(())
        };
        fn images_in(value: &Value, found: &mut Vec<String>) {
            if value["type"] == "image" && value["source"]["type"] == "base64" {
                found.push(
                    value["source"]["data"]
                        .as_str()
                        .expect("image data")
                        .to_owned(),
                );
            } else if let Some(items) = value.as_array() {
                for item in items {
                    images_in(item, found);
                }
            } else if let Some(fields) = value.as_object() {
                for item in fields.values() {
                    images_in(item, found);
                }
            }
        }
        let mut inline = HashMap::new();
        for (id, preset, model, invalid_batch) in [
            ("mcp-standard-image", "standard", "deepseek-flash", false),
            ("mcp-ptc-image", "ptc", "deepseek-flash", false),
            ("mcp-invalid-image", "standard", "deepseek-flash", true),
            ("mcp-text-model", "standard", "deepseek-v4-pro", false),
        ] {
            store.set_agent_preset(&workspace, id, preset, false)?;
            store.set_permission(&workspace, id, "read-only")?;
            store.set_model(&workspace, id, model, None, None)?;
            let image_expected = model == "deepseek-flash" && !invalid_batch;
            let image = thread::scope(|scope| -> io::Result<Option<String>> {
                let model_fixture = scope.spawn(|| -> io::Result<Option<String>> {
                    let _guard = CancelFixtureOnPanic(&cancel);
                    let (socket, body) = managed_model_request_any(&listener)?;
                    assert_eq!(body["model"], model);
                    let args = if preset == "ptc" {
                        json!({"description": "Inspect the image fixture response", "code": r#"
                            const result = await tools.mcp__fixture__image({});
                            if (result.content[1].type !== 'image' || result.content[1].data.length < 512 * 1024)
                              throw Error('Original raw image payload is missing');
                            return 'Program received the original image data.';
                        "#})
                    } else { json!({"invalid": invalid_batch}) };
                    let name = if preset == "ptc" { "run_code" } else { "mcp__fixture__image" };
                    write_managed_fixture(socket, &managed_tool_calls(&[("mcp-media", name, args)]))?;
                    let (socket, body) = managed_model_request_any(&listener)?;
                    let mut images = Vec::new();
                    images_in(&body["messages"], &mut images);
                    if image_expected {
                        assert_eq!(images.len(), 1, "one admitted image for {id}");
                        assert!(images[0].len() > 1024);
                    } else {
                        assert!(images.is_empty(), "no admitted image for {id}");
                        let history = body["messages"].to_string();
                        let reason = if invalid_batch { "another image in the same result was invalid" } else { "does not declare image input" };
                        assert!(history.contains(reason), "{history}");
                    }
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                    Ok(images.pop())
                });
                let outcome = run(
                    id,
                    Some(settings.host.mcp_channel()),
                    "Call the configured image fixture.",
                );
                let image = model_fixture.join().expect("join image model fixture")?;
                outcome?;
                Ok(image)
            })?;
            if let Some(image) = image {
                inline.insert(id, image);
                let log = store.committed_log(&workspace, id)?;
                let result = log
                    .events()
                    .iter()
                    .find_map(|event| {
                        if preset == "ptc"
                            && event["type"] == "tool/ptc-dispatch"
                            && event["data"]["name"] == "mcp__fixture__image"
                        {
                            event["data"]["content"].as_array()
                        } else if preset == "standard"
                            && event["type"] == "tool/result"
                            && event["data"]["message"]["toolCallId"] == "mcp-media"
                        {
                            event["data"]["message"]["content"].as_array()
                        } else {
                            None
                        }
                    })
                    .expect("committed MCP image result");
                assert_eq!(result[0]["text"], "Before the MCP image.");
                assert_eq!(result[1]["type"], "image");
                assert_eq!(result[2]["text"], "After the MCP image.");
                let attachment = &result[1]["attachment"];
                let digest = attachment["attachmentId"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("sha256:")
                    .unwrap();
                let bytes = fs::read(
                    home.join("attachments/v1/objects")
                        .join(&digest[..2])
                        .join(digest),
                )?;
                use sha2::{Digest, Sha256};
                assert_eq!(bytes.len() as u64, attachment["bytes"].as_u64().unwrap());
                assert_eq!(format!("{:x}", Sha256::digest(bytes)), digest);
                if preset == "ptc" {
                    let deferred = log
                        .events()
                        .iter()
                        .find(|event| {
                            event["type"] == "user/message"
                                && event["data"]["source"]["kind"] == "ptc-mode"
                        })
                        .expect("committed MCP image context");
                    assert_eq!(deferred["data"]["content"].as_array(), Some(result));
                }
            }
        }
        settings.close()?;
        for (id, expected) in inline {
            thread::scope(|scope| -> io::Result<()> {
                let model_fixture = scope.spawn(|| {
                    let _guard = CancelFixtureOnPanic(&cancel);
                    let (socket, body) = managed_model_request(&listener)?;
                    let mut images = Vec::new();
                    images_in(&body["messages"], &mut images);
                    assert!(
                        images == [expected],
                        "reopened {id} should deliver its stored image"
                    );
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = run(id, None, "Resume with the stored tool image.");
                model_fixture
                    .join()
                    .expect("join reopened image model fixture")?;
                outcome
            })?;
            let preview = FixtureHost::start(
                &home,
                Some(ActiveSession {
                    store: InteractiveSessions::open(&data)?,
                    workspace: workspace.clone(),
                    id: id.to_owned(),
                }),
            )?;
            preview.exercise("session-mcp-image-reopen", Some(id))?;
            preview.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_mcp_http_stream_uses_rotating_desktop_credentials() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let data = home.join("sessions");
        let workspace = root.path().join("workspace");
        let trace = root.path().join("mcp-stream.jsonl");
        let script = root.path().join("mcp-model.json");
        let id = "mcp-http-stream";
        let tool = "mcp__fixture__add";
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            serde_json::to_vec(&json!([
                {"calls":[{"name":tool,"arguments":{"a":19,"b":23}}]},
                {"text":["MCP streamed result received."]}
            ]))?,
        )?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat/test-mcp-http.mjs");
        let mut peer = DesktopFixture(
            Command::new(desktop_installation()?)
                .arg(fixture)
                .arg(&trace)
                .arg("--stream-results")
                .env_remove("NODE_OPTIONS")
                .env("ELECTRON_RUN_AS_NODE", "1")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut address = String::new();
        BufReader::new(peer.0.stdout.take().expect("HTTP fixture stdout"))
            .read_line(&mut address)?;
        let address = host_url(address.trim()).expect("loopback MCP fixture");
        let cancel = Cancellation::with_timeout(Duration::from_secs(100))?;
        let action = |host: &FixtureHost, state| {
            let endpoint = json!({"state": state, "http": address.as_str()});
            host.exercise_with_endpoint("mcp-http-credential", None, Some(&endpoint.to_string()))
        };
        let generation = |host: &FixtureHost| -> io::Result<Option<u64>> {
            let catalog = host.host.mcp_channel().request(
                json!({"operation":"catalog", "preset":"standard", "session":id, "workspace":workspace}),
                Some(Duration::from_secs(10)), &cancel,
            )?;
            Ok(catalog["definitions"]
                .as_array()
                .expect("MCP tool definitions")
                .iter()
                .find(|definition| definition["name"] == tool)
                .and_then(|definition| definition["generation"].as_u64()))
        };
        let stale = |host: &FixtureHost, generation| {
            host.host.mcp_channel().request(
                json!({"operation":"execute", "preset":"standard", "session":id, "workspace":workspace,
                    "name":tool, "callId":"stale-stream", "arguments":"{\"a\":1,\"b\":1}", "generation":generation}),
                Some(Duration::from_secs(10)), &cancel,
            )
        };
        let children = ChildTurns::default();
        let run = |host: &FixtureHost| -> io::Result<()> {
            let channel = host.host.mcp_channel();
            assert_eq!(
                run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Read the MCP event-stream result.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(script.clone()),
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        children.resolve_root_preset(
                            &home,
                            &workspace,
                            id,
                            recorded,
                            locked,
                            Some(channel.clone()),
                            &cancel,
                        )
                    },
                    &cancel,
                    &mut |_| Ok(()),
                    None,
                )?,
                TurnOutcome::Completed
            );
            Ok(())
        };

        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        action(&settings, "missing")?;
        assert_eq!(generation(&settings)?, None);
        assert!(
            !trace.exists(),
            "a missing credential reached the transport"
        );
        action(&settings, "first")?;
        let first = generation(&settings)?.expect("unblocked MCP generation");
        run(&settings)?;
        action(&settings, "next")?;
        let next = generation(&settings)?.expect("rotated MCP generation");
        assert_ne!(first, next);
        assert!(stale(&settings, first).is_err());
        run(&settings)?;
        settings.close()?;

        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        action(&settings, "reopen")?;
        let reopened = generation(&settings)?.expect("restored MCP generation");
        run(&settings)?;
        action(&settings, "remove")?;
        assert_eq!(generation(&settings)?, None);
        assert!(stale(&settings, reopened).is_err());
        settings.close()?;

        let log = store.committed_log(&workspace, id)?;
        let outcomes = log
            .events()
            .iter()
            .filter(|event| event["type"] == "tool/result");
        assert_eq!(
            outcomes
                .filter(|event| {
                    event["data"]["message"]["content"]
                        .to_string()
                        .contains("HTTP event stream sum: 42")
                })
                .count(),
            3
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let events = loop {
            let events: Vec<Value> = fs::read_to_string(&trace)?
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            if events
                .iter()
                .filter(|event| event["event"] == "stream-close")
                .count()
                >= 3
            {
                break events;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "MCP streams did not close: {events:?}"
            );
            thread::sleep(Duration::from_millis(25));
        };
        assert!(events.iter().all(|event| event["event"] != "unauthorized"));
        let calls = events
            .iter()
            .filter(|event| event["event"] == "call")
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls
                .iter()
                .map(|call| call["credential"].as_str())
                .collect::<Vec<_>>(),
            [Some("first"), Some("next"), Some("next")]
        );
        assert!(calls.iter().all(|call| call["a"] == 19 && call["b"] == 23));
        assert!(
            calls
                .windows(2)
                .all(|pair| pair[0]["session"] != pair[1]["session"])
        );
        for call in calls {
            for kind in ["initialize", "stream-open", "stream-close"] {
                assert!(events.iter().any(|event| event["event"] == kind
                    && event["session"] == call["session"]
                    && event["credential"] == call["credential"]));
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_delegated_mcp_reuses_authenticated_http_and_restores_only_admitted_tools()
    -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let data = home.join("sessions");
        let workspace = root.path().join("workspace");
        let trace = root.path().join("mcp-http.jsonl");
        fs::create_dir(&workspace)?;
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat/test-mcp-http.mjs");
        let mut peer = DesktopFixture(
            Command::new(desktop_installation()?)
                .args([script.as_os_str(), trace.as_os_str()])
                .env_remove("NODE_OPTIONS")
                .env("ELECTRON_RUN_AS_NODE", "1")
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut http = String::new();
        BufReader::new(peer.0.stdout.take().expect("HTTP fixture stdout")).read_line(&mut http)?;
        let http = host_url(http.trim()).expect("loopback MCP fixture");
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let projection = home.join(crate::delegation_preferences::FILE);
        let configure = |settings: &FixtureHost, extra| {
            let configuration = json!({"enabled": true, "http": http.as_str(), "snapshot": projection, "extra": extra});
            settings.exercise_with_endpoint("mcp-configure", None, Some(&configuration.to_string()))
        };
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.exercise_with_endpoint("delegation-plugin-enable", None, projection.to_str())?;
        configure(&settings, false)?;
        settings.exercise("mcp-http-probe-restart", None)?;
        settings.close()?;

        let id = "mcp-delegating-root";
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: id.into(),
        };
        let children = ChildTurns::default();
        let panel = FixtureHost::start_with_children(
            &home,
            Some(active()),
            PluginsPage::Session,
            children.clone(),
        )?;
        let cancel = Cancellation::with_timeout(Duration::from_secs(75))?;
        let contains_tool = |body: &Value, name: &str| {
            body["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name))
        };
        let journal = panel.host.journal();
        thread::scope(|scope| -> io::Result<()> {
            let service = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request(&model)?;
                assert!(contains_tool(&body, "mcp__fixture__add") && contains_tool(&body, "subagent"));
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("parent-add", "mcp__fixture__add", json!({"a":1, "b":2})),
                    ("spawn-http", "subagent", json!({"name":"calculator", "description":"Use HTTP MCP", "prompt":"Perform delegated addition."})),
                ]))?;
                let mut child_started = false;
                let mut child_finished = false;
                for _ in 0..8 {
                    let (socket, body) = managed_model_request(&model)?;
                    let messages = body["messages"].as_array().expect("model conversation");
                    let child = messages.iter().find(|message| message["role"] == "user")
                        .is_some_and(|message| message["content"].to_string().contains("Perform delegated addition."));
                    if child {
                        assert!(contains_tool(&body, "mcp__fixture__add"));
                        assert!(!contains_tool(&body, "subagent"));
                        if !child_started {
                            child_started = true;
                            write_managed_fixture(socket, &managed_tool_calls(&[
                                ("child-add", "mcp__fixture__add", json!({"a":19,"b":23})),
                            ]))?;
                        } else {
                            assert!(body["messages"].to_string().contains("HTTP fixture sum: 42"));
                            child_finished = true;
                            write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace(
                                "Managed connection confirmed.", "Authenticated child finished.",
                            ))?;
                        }
                    } else {
                        let heard_child = body["messages"].to_string().contains("Authenticated child finished.");
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                        if child_finished && heard_child { return Ok(()); }
                    }
                }
                Err(io::Error::other("parent did not receive the delegated HTTP result"))
            });
            let result = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Delegate an authenticated HTTP calculation.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                |recorded, locked| {
                    children.resolve_root_preset(
                        &home,
                        &workspace,
                        id,
                        recorded,
                        locked,
                        Some(panel.host.mcp_channel()),
                        &cancel,
                    )
                },
                &cancel,
                &mut |event| {
                    if let Notification::Committed { event, .. } = event {
                        journal.committed(event);
                    }
                    Ok(())
                },
                None,
            );
            service.join().expect("join HTTP child model fixture")?;
            assert_eq!(result?, TurnOutcome::Completed);
            Ok(())
        })?;
        panel.close()?;
        let parent = store.committed_log(&workspace, id)?;
        let child = parent
            .events()
            .iter()
            .find(|event| {
                event["type"] == "subagent/catalog" && event["data"]["name"] == "calculator"
            })
            .and_then(|event| event["data"]["childId"].as_str())
            .expect("persisted HTTP child");
        let history = store.committed_log(&workspace, child)?;
        let allow = history
            .events()
            .iter()
            .find(|event| event["type"] == "subagent/descriptor")
            .unwrap()["data"]["toolFilter"]["allow"]
            .as_array()
            .expect("committed child grant");
        assert!(allow.iter().any(|name| name == "mcp__fixture__add"));
        assert!(!allow.iter().any(|name| name == "mcp__late__add"));

        let settings = FixtureHost::start(&home, None)?;
        configure(&settings, true)?;
        settings.close()?;
        let panel = FixtureHost::start_with_children(
            &home,
            Some(active()),
            PluginsPage::Session,
            children,
        )?;
        let latest = panel.host.mcp_channel().request(
            json!({"operation":"catalog", "preset":"standard", "session":id, "workspace":workspace}),
            Some(Duration::from_secs(10)), &cancel,
        )?;
        assert!(
            latest["definitions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "mcp__late__add")
        );
        thread::scope(|scope| -> io::Result<()> {
            let service = scope.spawn(|| {
                let (socket, body) = managed_model_request(&model)?;
                assert!(
                    body["messages"]
                        .to_string()
                        .contains("Resume the delegated HTTP calculation.")
                );
                assert!(contains_tool(&body, "mcp__fixture__add"));
                assert!(!contains_tool(&body, "mcp__late__add"));
                write_managed_fixture(
                    socket,
                    &managed_tool_calls(&[
                        ("resume-add", "mcp__fixture__add", json!({"a":20,"b":22})),
                        ("resume-denied", "mcp__late__add", json!({"a":777,"b":1})),
                    ]),
                )?;
                let (socket, body) = managed_model_request(&model)?;
                let history = body["messages"].to_string();
                assert!(
                    history.contains("HTTP fixture sum: 42")
                        && history.contains("Unknown tool mcp__late__add"),
                    "{history}"
                );
                write_managed_fixture(
                    socket,
                    &MANAGED_MODEL_REPLY.replace(
                        "Managed connection confirmed.",
                        "Authenticated resumed child finished.",
                    ),
                )
            });
            panel.exercise_with_endpoint("subagent-mcp-resume", Some(id), Some(child))?;
            service
                .join()
                .expect("join resumed HTTP child model fixture")
        })?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let history = store.committed_log(&workspace, child)?;
            if history.events().iter().any(|event| {
                event["type"] == "assistant/message"
                    && event["data"]["message"]["content"]
                        .to_string()
                        .contains("Authenticated resumed child finished.")
            }) {
                assert!(
                    history
                        .events()
                        .iter()
                        .any(|event| event["type"] == "tool/result"
                            && event["data"]["message"]["toolCallId"] == "resume-denied"
                            && event["data"]["error"]["code"] == "TOOL_NOT_FOUND")
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "resumed child did not persist its reply"
            );
            thread::sleep(Duration::from_millis(40));
        }
        panel.close()?;
        let later = fs::read_to_string(trace)?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(later.len(), 3, "{later:?}");
        let calls = later
            .iter()
            .map(|row| row["a"].as_u64().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(calls, [1, 19, 20].into());
        assert_eq!(
            later[0]["session"], later[1]["session"],
            "root and child share the original HTTP connection"
        );
        assert_ne!(
            later[1]["session"], later[2]["session"],
            "the reopened Host negotiated a new HTTP session"
        );
        drop(peer.0.stdin.take());
        assert!(peer.0.wait()?.success());
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_skill_catalog_and_invocation_use_the_selected_preset() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let directory = workspace.join(".agents/skills");
        for (name, policy, body) in [
            (
                "desk-guide",
                "disable-model-invocation: true",
                "Use the fixture guide to check the page.",
            ),
            (
                "model-facts",
                "user-invocable: false",
                "The fixture indicator is cerulean.",
            ),
        ] {
            let skill = directory.join(name);
            fs::create_dir_all(&skill)?;
            fs::write(
                skill.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: Skill fixture {name}.\n{policy}\n---\n\n{body}\n"
                ),
            )?;
        }
        let profile_skill = home.join("official-desktop/agents/skills/profile-facts");
        fs::create_dir_all(&profile_skill)?;
        fs::write(
            profile_skill.join("SKILL.md"),
            "---\nname: profile-facts\ndescription: DSHR profile skill fixture.\n---\n\nProfile-local instructions.\n",
        )?;
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&workspace, "standard", "read-only")?;
        store.set_permission(&workspace, "ptc", "read-only")?;
        let children = ChildTurns::default();
        let call_batches = [
            json!({"calls":[{"name":"skill","arguments":{"name":"model-facts"}},
                {"name":"skill","arguments":{"name":"desk-guide"}}, {"name":"skill","arguments":{"name":"dsh-doc"}}]}),
            json!({"calls":[{"name":"run_code","arguments":{
                "description":"Load the fixture skill by its model binding",
                "code":"const loaded = await tools.skill({ name: 'model-facts' });\nif (loaded.name !== 'model-facts' || !loaded.content.includes('cerulean') || !loaded.resourceBase.path.endsWith('model-facts')) throw Error('Invalid skill result');\ntry { await tools.skill({ name: 'desk-guide' }); } catch { return 'ptc-skill-fixture-ok'; }\nthrow Error('User-only skill was exposed');"
            }}]}),
        ];
        for (id, commands) in ["standard", "ptc"].into_iter().zip(call_batches) {
            store.set_agent_preset(&workspace, id, id, false)?;
            let script = root.path().join(format!("{id}-skills.json"));
            fs::write(
                &script,
                serde_json::to_vec(&json!([commands, {"text":["Fixture skill turn completed."]}]))?,
            )?;
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "/desk-guide Review this fixture.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script),
                    allowed_tools: ["skill".to_owned()].into(),
                },
                |recorded, locked| {
                    let preset =
                        children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                    assert!(preset.skills.is_some(), "effective {id} skill settings");
                    assert_eq!(preset.ptc.is_some(), id == "ptc");
                    Ok(preset)
                },
                &cancellation,
                &mut |_| Ok(()),
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            let log = store.committed_log(&workspace, id)?;
            let events = log.events();
            let provided = events
                .iter()
                .find(|e| e["data"]["source"]["kind"] == "skill-catalog")
                .expect("published model-facing skills");
            let names: Vec<_> = provided["data"]["source"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|entry| entry["name"].as_str())
                .collect();
            assert!(
                names.contains(&"office")
                    && names.contains(&"model-facts")
                    && names.contains(&"profile-facts")
                    && !names.contains(&"desk-guide"),
                "{names:?}"
            );
            assert_eq!(names.contains(&"dsh-doc"), id == "standard", "{names:?}");
            let invoked = events
                .iter()
                .find(|e| e["data"]["source"]["kind"] == "skill-invocation")
                .expect("explicit user skill was loaded");
            assert_eq!(invoked["data"]["source"]["name"], "desk-guide");
            assert!(
                invoked["data"]["content"]
                    .to_string()
                    .contains("Use the fixture guide")
            );
            let submitted = events
                .iter()
                .find(|event| {
                    event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
                })
                .expect("submitted prompt");
            let history = store.history(&workspace, id)?;
            assert_eq!(history.skill_names_by_message.len(), 1);
            assert_eq!(
                history.skill_names_by_message[&submitted["seq"].as_u64().unwrap()],
                ["desk-guide"]
            );
            let result: Vec<_> = events
                .iter()
                .filter(|event| event["type"] == "tool/result")
                .map(|event| &event["data"]["message"])
                .collect();
            if id == "standard" {
                assert_eq!(result.len(), 3);
                assert_eq!(result[0]["isError"], false, "{}", result[0]);
                assert!(result[0]["content"].to_string().contains("cerulean"));
                assert_eq!(result[1]["isError"], true, "{}", result[1]);
                assert!(
                    result[1]["content"]
                        .to_string()
                        .contains("not available for model invocation")
                );
                assert_eq!(result[2]["isError"], false, "{}", result[2]);
                assert!(
                    result[2]["content"]
                        .to_string()
                        .contains("DeepSeek Harness documentation")
                );
            } else {
                assert_eq!(result.len(), 1);
                assert_eq!(result[0]["isError"], false, "{}", result[0]);
                assert!(
                    result[0]["content"]
                        .to_string()
                        .contains("ptc-skill-fixture-ok")
                );
                let settled: Vec<_> = events
                    .iter()
                    .filter(|event| {
                        event["type"] == "tool/ptc-dispatch" && event["data"]["name"] == "skill"
                    })
                    .collect();
                assert_eq!(settled.len(), 2);
                assert_eq!(settled[0]["data"]["isError"], false);
                assert_eq!(settled[1]["data"]["isError"], true);
            }
            let fixture = FixtureHost::start(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
            )?;
            let response = fixture.exercise_output(
                "session-skills",
                Some(id),
                Some(&json!({"fixtureRoot":root.path(),"workspace":workspace}).to_string()),
            )?;
            let original: Value = serde_json::from_slice(&response)?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let commands = runtime.block_on(crate::input_catalog::Commands::project(
                &home,
                Some(id),
                true,
            ))?;
            assert_eq!(original["commands"], commands.list, "{id}");
            assert_eq!(
                commands.compact,
                crate::delegation_preferences::compact_policy(&home, Some(id), true)?,
                "{id}"
            );
            assert_eq!(
                original["skills"],
                runtime.block_on(crate::input_catalog::skills(
                    &home,
                    Some(id),
                    true,
                    &workspace,
                    None,
                    id
                ))?
            );
            fixture.close()?;
        }
        for id in ["minimal", "cordis"] {
            store.set_agent_preset(&workspace, id, id, false)?;
            let fixture = FixtureHost::start(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
            )?;
            let original: Value = serde_json::from_slice(&fixture.exercise_output(
                "input-catalog",
                Some(id),
                None,
            )?)?;
            fixture.close()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let commands = runtime.block_on(crate::input_catalog::Commands::project(
                &home,
                Some(id),
                true,
            ))?;
            assert_eq!(original["commands"], commands.list, "{id}");
            assert_eq!(
                commands.compact,
                crate::delegation_preferences::compact_policy(&home, Some(id), true)?,
                "{id}"
            );
            assert_eq!(
                original["skills"],
                runtime.block_on(crate::input_catalog::skills(
                    &home,
                    Some(id),
                    true,
                    &workspace,
                    None,
                    id
                ))?,
                "{id}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop and its bundled Python"]
    fn installed_workspace_dependencies_prepare_office_runtime_for_standard_and_ptc()
    -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        const TOOL: &str = "load_workspace_dependencies";
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let installed = desktop_installation()?
            .with_file_name("resources")
            .join("runtime/primary-runtime/runtime.json");
        let source_manifest = fs::read(&installed)?;
        let copy = home.join("official-desktop/dsh-runtimes/dsh-primary-runtime");
        assert!(!copy.exists());
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let store = InteractiveSessions::open(&data)?;
        let children = ChildTurns::default();
        let mut prepared_manifest = None;
        for (id, calls) in [
            ("standard", json!([{ "name": TOOL, "arguments": {} }])),
            (
                "ptc",
                json!([{ "name": "run_code", "arguments": {
                    "description": "Get the bundled Office environment",
                    "code": "const deps = await tools.load_workspace_dependencies({}); return { ...deps, ptcOfficeFixture: true };",
                }}]),
            ),
        ] {
            store.set_agent_preset(&workspace, id, id, false)?;
            store.set_permission(&workspace, id, "read-only")?;
            let script = root.path().join(format!("{id}-office-model.json"));
            fs::write(
                &script,
                serde_json::to_vec(&json!([
                    {"calls": calls}, {"text": ["Office runtime fixture completed."]}
                ]))?,
            )?;
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Get the bundled dependency paths for the Office skill.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script),
                    allowed_tools: [TOOL.to_owned()].into(),
                },
                |recorded, locked| {
                    let preset =
                        children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                    assert!(
                        preset.workspace_dependencies.is_some(),
                        "{id} must expose the official dependency tool"
                    );
                    assert_eq!(preset.ptc.is_some(), id == "ptc");
                    Ok(preset)
                },
                &cancellation,
                &mut |_| Ok(()),
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            let log = store.committed_log(&workspace, id)?;
            let result = log
                .events()
                .iter()
                .find(|event| event["type"] == "tool/result")
                .map(|event| &event["data"]["message"])
                .expect("committed Office dependency tool result");
            assert_eq!(result["isError"], false, "{id}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("python-docx")
                    && text.contains("openpyxl")
                    && text.contains("python-pptx"),
                "{text}"
            );
            let manifest = copy.join("runtime.json");
            assert_eq!(fs::read(&manifest)?, source_manifest);
            if id == "ptc" {
                assert!(text.contains("ptcOfficeFixture"), "{text}");
                assert!(
                    log.events()
                        .iter()
                        .any(|event| event["type"] == "tool/ptc-dispatch"
                            && event["data"]["name"] == TOOL
                            && event["data"]["isError"] == false)
                );
                assert_eq!(
                    Some(fs::metadata(&manifest)?.modified()?),
                    prepared_manifest
                );
            } else {
                prepared_manifest = Some(fs::metadata(&manifest)?.modified()?);
                let deps: Value = serde_json::from_str(text)?;
                let path = |name: &str| {
                    PathBuf::from(
                        deps[name]
                            .as_str()
                            .expect("absolute bundled dependency path"),
                    )
                };
                for name in ["python", "pythonPackages", "node", "nodePackages", "pnpm"] {
                    let candidate = path(name);
                    assert!(
                        candidate.starts_with(&copy) && candidate.exists(),
                        "{candidate:?}"
                    );
                }
                let python = Command::new(path("python"))
                    .current_dir(&workspace)
                    .args([
                        "-I",
                        "-c",
                        r#"
from docx import Document
from openpyxl import Workbook, load_workbook
from pptx import Presentation
document = Document()
document.add_paragraph("Office fixture")
document.save("fixture.docx")
assert Document("fixture.docx").paragraphs[0].text == "Office fixture"
workbook = Workbook()
workbook.active["A1"] = 42
workbook.save("fixture.xlsx")
assert load_workbook("fixture.xlsx").active["A1"].value == 42
slides = Presentation()
slides.slides.add_slide(slides.slide_layouts[0]).shapes.title.text = "Office fixture"
slides.save("fixture.pptx")
assert Presentation("fixture.pptx").slides[0].shapes.title.text == "Office fixture"
"#,
                    ])
                    .output()?;
                assert!(
                    python.status.success(),
                    "{}",
                    String::from_utf8_lossy(&python.stderr)
                );
            }
        }
        assert_eq!(fs::read(installed)?, source_manifest);
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation and loopback access"]
    fn installed_workspace_open_uses_the_official_app_catalog_and_launcher() -> io::Result<()> {
        use crate::conversation::workspace_open::{
            applications, native_applications, open_directory,
        };

        let fixture = private_ptc_fixture()?;
        let home = fixture.path().join("desktop");
        let workspace = fixture.path().join("中文工作区 & 预览");
        fs::create_dir(&workspace)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let host = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        let apps = runtime.block_on(applications(&host.url))?;
        assert_eq!(native_applications(&home)?, apps);
        assert!(apps.iter().any(|id| id == "explorer"), "{apps:?}");
        assert_eq!(
            crate::delegation_preferences::menu(&home)?.workspace_open,
            Some(true)
        );
        let unauthenticated = runtime
            .block_on(async {
                reqwest::Client::new()
                    .get(host.url.join("/open-in-app/apps").unwrap())
                    .send()
                    .await
            })
            .map_err(io::Error::other)?;
        assert_eq!(unauthenticated.status(), reqwest::StatusCode::UNAUTHORIZED);
        assert_eq!(
            runtime
                .block_on(open_directory(
                    &host.url,
                    "explorer",
                    &workspace.join("目录不存在")
                ))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(
            runtime
                .block_on(open_directory(&host.url, "unknown-application", &workspace))
                .is_err()
        );
        host.close()?;

        let profile = home.join("official-desktop/profiles/desktop");
        let overlay = profile.join("cordis.patch.yml");
        fs::write(&overlay, "- id: open-in-app\n  disabled: true\n")?;
        let disabled = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        assert!(runtime.block_on(applications(&disabled.url))?.is_empty());
        assert!(native_applications(&home)?.is_empty());
        assert_eq!(
            crate::delegation_preferences::menu(&home)?.workspace_open,
            Some(false)
        );
        disabled.close()?;

        let local = fixture.path().join("installed");
        let exe = local.join("Programs/Microsoft VS Code/Code.exe");
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::write(&exe, b"fixture launcher, never executed")?;
        let launches = fixture.path().join("launches.json");
        let module = profile.join("open-in-app-fixture.mjs");
        let settings = json!({"local":local,"log":launches});
        let source = r#"
            import { appendFileSync } from 'node:fs';
            import { dirname, join } from 'node:path';
            import { pathToFileURL } from 'node:url';
            const originalDir = join(dirname(process.execPath), 'resources', 'app.asar', 'dsh',
              'node_modules', '@deepseek-ai', 'dsh-host-open-in-app', 'lib', 'types');
            const load = (name) => import(pathToFileURL(join(originalDir, name)).href);
            const original = await load('index.js');
            const { internals } = await load('internals.js');
            export const name = 'dshr-open-in-app-fixture';
            export const inject = original.inject;
            export const Config = original.Config;
            export function apply(ctx, config) {
              internals.catalog = {
                platform: 'win32',
                env: { LOCALAPPDATA: FIXTURE.local },
                resolveExecutable: async () => null,
                run: async () => ({ stdout: '', stderr: '' }),
                launch: async (command, args) => { appendFileSync(FIXTURE.log, JSON.stringify({ command, args }) + '\n'); },
              };
              original.apply(ctx, config);
            }
        "#;
        fs::write(&module, format!("const FIXTURE = {settings};\n{source}"))?;
        // Preserve the original validation and path encoding. Inject fixture discovery and
        // process start at the test seams supplied by the locked source package.
        let patch = json!([{"id":"open-in-app","disabled":true},{"insert":[{
            "id":"dshr-open-in-app-fixture","name":"./open-in-app-fixture.mjs",
            "config":{"probeTimeoutMs":1000,"iconTimeoutMs":1000,"launchWatchMs":20}
        }]}]);
        fs::write(&overlay, serde_json::to_vec(&patch)?)?;
        let host = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        let apps = runtime.block_on(applications(&host.url))?;
        assert_eq!(apps, ["explorer", "vscode"]);
        runtime.block_on(open_directory(&host.url, "vscode", &workspace))?;
        let lines = fs::read_to_string(&launches)?;
        assert_eq!(lines.lines().count(), 1);
        let observed: Value = serde_json::from_str(lines.trim_end())?;
        let command = observed["command"].as_str().expect("recorded executable");
        assert_eq!(fs::canonicalize(command)?, fs::canonicalize(exe)?);
        assert_eq!(observed["args"], json!([workspace]));
        host.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_session_export_reads_fresh_logs_without_reopening() -> io::Result<()> {
        use crate::conversation::session_export::{ExportRequest, ExportResult, export};
        use sha2::{Digest, Sha256};

        const FILE: &str = "This attachment was committed after the Host started.\n";
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let other = home.join("other-workspace");
        let data = home.join("sessions");
        let script = home.join("export-model.json");
        fs::create_dir(&workspace)?;
        fs::create_dir(&other)?;
        fs::write(
            &script,
            r#"[{"reasoning":["Private reasoning stays out of Markdown."],"text":["Fresh export reply."]}]"#,
        )?;
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        store.rename(&workspace, "selected", "Startup export title", 80)?;
        store.set_permission(&other, "unrelated", "read-only")?;
        let selected = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(selected()))?;
        let digest = format!("{:x}", Sha256::digest(FILE));
        let attachment_dir = home
            .join("attachments/v1/files")
            .join(&digest[..2])
            .join(&digest);
        fs::create_dir_all(&attachment_dir)?;
        fs::write(attachment_dir.join("export-notes.txt"), FILE)?;
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: data.clone(),
                dsh_home: home.to_owned(),
                workspace: workspace.clone(),
                session_id: "selected".into(),
                prompt: String::new(),
                submitted_prompt: Some(SubmittedPrompt {
                    request_id: "export-fixture".into(),
                    client_time_zone: None,
                    content: vec![
                        SubmittedContent::Text {
                            text: "Fresh export prompt.".into(),
                        },
                        SubmittedContent::File {
                            attachment: json!({
                                "attachmentId":format!("sha256:{digest}"),"name":"export-notes.txt",
                                "mediaType":"text/plain","bytes":FILE.len()
                            }),
                        },
                    ],
                }),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: Default::default(),
            },
            &Cancellation::default(),
            &mut |_| Ok(()),
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        store.rename(&workspace, "selected", "Latest export title", 80)?;
        for (id, parent, depth, cwd) in [
            ("new-helper", "selected", 1, &workspace),
            ("new-descendant", "new-helper", 2, &workspace),
            ("foreign-helper", "selected", 1, &other),
        ] {
            let header = json!({"type":"session","version":4,"id":id,"cwd":cwd,"createdAt":1,
                "isSeeded":false,"origin":"subagent","parentSession":parent,"delegationDepth":depth});
            let descriptor = json!({"seq":0,"time":1,"type":"subagent/descriptor",
                "data":{"version":3,"mode":"one-shot","provider":"spawn","label":id}});
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &header,
                &[descriptor],
            )?);
        }
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        assert_eq!(
            mirror.title(&workspace, "selected")?.unwrap().title,
            "Startup export title"
        );
        assert!(mirror.committed_log(&workspace, "new-helper").is_err());
        let endpoint = |browser| {
            json!({"fixtureRoot":home,"browser":browser,"digest":digest,"file":FILE}).to_string()
        };
        fixture.exercise_with_endpoint(
            "session-export",
            Some("selected"),
            Some(&endpoint(true)),
        )?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let native = |request| {
            crate::conversation::session_export::export_core::export(
                home, &workspace, "selected", request,
            )
        };
        let persistence = SessionPersistence::new(&data, Encoding::Zstandard)?;
        let (locked, _) = persistence.open_write("selected", None)?;
        let ExportResult::Markdown(markdown) = native(ExportRequest::Copy)? else {
            panic!("expected the native Markdown result");
        };
        let ExportResult::Markdown(original) =
            runtime.block_on(export(&fixture.url, "selected", ExportRequest::Copy))?
        else {
            unreachable!()
        };
        assert_eq!(markdown, original);
        assert!(markdown.starts_with("# Latest export title"));
        assert!(
            markdown.contains("Fresh export reply.") && !markdown.contains("Private reasoning")
        );
        let command = |input: &str, attachments| ExportRequest::Command {
            input: input.into(),
            attachments,
        };
        assert!(
            matches!(native(command("", vec![])), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
        drop(locked);
        for (request, expected_kind, expected_text) in [
            (
                command(" path.zip", vec![]),
                "error",
                "The Web /export command does not accept a path.",
            ),
            (
                command(
                    "",
                    vec![SubmittedContent::File {
                        attachment: json!({"attachmentId":format!("sha256:{digest}"), "name":"export-notes.txt"}),
                    }],
                ),
                "error",
                "/export does not accept attachments",
            ),
            (
                command("", vec![]),
                "success",
                "Session log download requested.",
            ),
        ] {
            let ExportResult::Command(result) = native(request)? else {
                panic!("expected the native command result");
            };
            assert_eq!(result, json!({"kind":expected_kind,"text":expected_text}));
        }
        let download = home.join("native-export.zip");
        assert!(matches!(
            native(ExportRequest::Save(download.clone()))?,
            ExportResult::Saved
        ));
        let archive = fs::read(&download)?;
        assert!(archive.starts_with(b"PK\x03\x04"));
        let has = |name: &str| {
            archive
                .windows(name.len())
                .any(|bytes| bytes == name.as_bytes())
        };
        assert!(has("subagents/new-descendant/session.v4.jsonl") && has("export-notes.txt"));
        assert!(!has("foreign-helper"));
        assert!(
            runtime
                .block_on(export(
                    &fixture.url,
                    "unrelated",
                    ExportRequest::Save(download.clone())
                ))
                .is_err()
        );
        assert_eq!(fs::read(&download)?, archive);
        let log = store.committed_log(&workspace, "selected")?;
        assert_eq!(
            log.events()
                .iter()
                .filter(|event| event["type"] == "command/run" && event["data"]["name"] == "export")
                .count(),
            6
        );
        fixture.close()?;
        let reopened = FixtureHost::start(home, Some(selected()))?;
        reopened.exercise_with_endpoint(
            "session-export",
            Some("selected"),
            Some(&endpoint(false)),
        )?;
        reopened.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation and headless Chrome"]
    fn installed_subagent_sidebar_opens_the_original_child_conversation() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        for (id, parent, mode, message) in [
            ("selected", None, None, "Selected parent transcript."),
            (
                "named",
                Some("selected"),
                Some("continuable"),
                "Continuable child transcript.",
            ),
            (
                "one-shot",
                Some("selected"),
                Some("one-shot"),
                "One-shot child transcript.",
            ),
            (
                "nested",
                Some("named"),
                Some("one-shot"),
                "Nested child transcript.",
            ),
            ("other", None, None, "Other parent transcript."),
            (
                "foreign",
                Some("other"),
                Some("continuable"),
                "Foreign child transcript.",
            ),
        ] {
            let mut header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
                "createdAt":1,"isSeeded":false,"delegationDepth":0});
            let mut events = Vec::new();
            let mut add = |kind, data| {
                let seq = events.len();
                let mut event = json!({"seq":seq,"time":seq+1,"type":kind,"data":data});
                if kind == "assistant/message" {
                    event["surfaceOp"] = json!("append");
                }
                events.push(event);
            };
            if let Some(parent) = parent {
                header["origin"] = json!("subagent");
                header["parentSession"] = json!(parent);
                header["delegationDepth"] = json!(if id == "nested" { 2 } else { 1 });
                add(
                    "subagent/descriptor",
                    json!({"version":3,"mode":mode,"provider":"spawn","label":id}),
                );
                if id == "named" {
                    add(
                        "subagent/catalog",
                        json!({"version":1,"childId":"nested","childCreatedAt":1,
                        "mode":"one-shot","label":"Nested inspection"}),
                    );
                }
            } else {
                let named = if id == "selected" { "named" } else { "foreign" };
                add(
                    "subagent/catalog",
                    json!({"version":3,"childId":named,"childCreatedAt":1,
                    "mode":"continuable","name":named,"label":"Continuation task"}),
                );
                if id == "selected" {
                    add(
                        "subagent/catalog",
                        json!({"version":1,"childId":"one-shot","childCreatedAt":1,
                        "mode":"one-shot","label":"One-shot task"}),
                    );
                    add(
                        "subagent/catalog",
                        json!({"version":3,"childId":"external","childCreatedAt":1,
                        "mode":"external","name":"external","label":"Outside execution"}),
                    );
                }
            }
            add("turn/start", json!({"turn":1}));
            add("step/start", json!({"turn":1,"step":1}));
            add(
                "assistant/message",
                json!({"turn":1,"step":1,"stream":[],"message":{
                "role":"assistant","id":"reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
                "content":[{"type":"text","text":message}]}}),
            );
            add("step/end", json!({"turn":1,"step":1}));
            add("turn/end", json!({"turn":1,"reason":{"kind":"completed"}}));
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &header,
                &events,
            )?);
        }
        let children = ChildTurns::default();
        let fixture = FixtureHost::start_with_children(
            home,
            Some(ActiveSession {
                store: InteractiveSessions::open(&data)?,
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
            PluginsPage::Session,
            children.clone(),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| {
                fixture.exercise_with_endpoint("subagent-sidebar", Some("selected"), home.to_str())
            });
            let wait_for = |name| {
                let marker = home.join(name);
                let deadline = Instant::now() + Duration::from_secs(30);
                while !marker.exists() && !client.is_finished() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(25));
                }
                marker.exists()
            };
            if wait_for("catalog-start-child") {
                let activity = children.observe_native_child(
                    &workspace,
                    "selected",
                    "named",
                    Cancellation::default(),
                    InteractiveInput::default(),
                )?;
                assert!(
                    wait_for("catalog-stop-child"),
                    "browser did not observe child activity"
                );
                drop(activity);
            }
            client.join().expect("original subagent catalog browser")
        })?;
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_subagent_history_follows_committed_children_without_reopening() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let outside = home.join("outside");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        fs::create_dir(&outside)?;
        let header = |id: &str, workspace: &Path| {
            json!({"type":"session", "version":4, "id":id, "cwd":workspace,
                "createdAt":1, "isSeeded":false, "delegationDepth":0})
        };
        let child_header = |id: &str, workspace: &Path| {
            let mut head = header(id, workspace);
            head["origin"] = json!("subagent");
            head["parentSession"] = json!("selected");
            head["delegationDepth"] = json!(1);
            head
        };
        let descriptor = [json!({"seq":0,"time":1,"type":"subagent/descriptor",
            "data":{"version":3,"mode":"one-shot","provider":"spawn","label":"Live helper"}})];
        let catalog = |seq: u64, id: &str| {
            json!({"seq":seq,"time":1,"type":"subagent/catalog",
            "data":{"version":1,"childId":id,"childCreatedAt":1,"mode":"one-shot","label":"Live helper"}})
        };
        let parent_header = header("selected", &workspace);
        let running_header = child_header("running-child", &workspace);
        let mut parent_writer = V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &parent_header,
            &[catalog(0, "running-child")],
        )?;
        let mut running_writer =
            V4SessionWriter::create(&data, Encoding::Zstandard, &running_header, &descriptor)?;
        let store = InteractiveSessions::open(&data)?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        let started = home.join("subscribed.txt");
        let journal = fixture.host.journal();
        thread::scope(|scope| {
            let producer = scope.spawn(|| -> io::Result<()> {
                let deadline = Instant::now() + Duration::from_secs(14);
                while !started.exists() {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "client did not subscribe"));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                running_writer.append(&[
                    json!({"seq":1,"time":2,"type":"turn/start","data":{"turn":1}}),
                    json!({"seq":2,"time":3,"type":"step/start","data":{"turn":1,"step":1}}),
                    json!({"seq":3,"time":4,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
                        "message":{"role":"assistant","id":"live-reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
                            "content":[{"type":"text","text":"Durable live reply."}]}}}),
                    json!({"seq":4,"time":5,"type":"step/end","data":{"turn":1,"step":1}}),
                    json!({"seq":5,"time":6,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
                ])?;
                for (id, cwd) in [("new-child", &workspace), ("outside-live", &outside)] {
                    drop(V4SessionWriter::create(&data, Encoding::Zstandard, &child_header(id, cwd), &descriptor)?);
                }
                parent_writer.append(&[catalog(1, "new-child")])?;
                journal.refresh();
                Ok(())
            });
            let result =
                fixture.exercise_with_endpoint("subagent-live", Some("selected"), started.to_str());
            producer.join().expect("child journal producer")?;
            result
        })?;
        let mirror = SessionPersistence::new(
            &fixture.files.path().join("host-sessions"),
            Encoding::Zstandard,
        )?;
        assert_eq!(mirror.read("running-child", None)?.events().len(), 1);
        assert!(mirror.read("new-child", None).is_err());
        assert_eq!(
            store
                .committed_log(&workspace, "running-child")?
                .events()
                .len(),
            6
        );
        fixture.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation and loopback access"]
    fn installed_subagent_control_sends_queues_streams_and_interrupts_the_rust_child()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let script = home.join("child-turns.json");
        fs::write(
            &script,
            r#"[{"text":["Child live first."," Child live end."],"delay_ms":1250},{"text":["Child queued partial."," Child aborted tail."],"delay_ms":1600}]"#,
        )?;
        let header = |id: &str| {
            json!({"type":"session", "version":4, "id":id, "cwd":workspace,
            "createdAt":1, "isSeeded":false, "delegationDepth":0})
        };
        let catalog = |seq, id, mode, name: Option<&str>| {
            let mut item = json!({"seq":seq,"time":1,"type":"subagent/catalog","data":{
                "version": if name.is_some() { 3 } else { 1 }, "childId":id,"childCreatedAt":1,"mode":mode,"label":"Control fixture"}});
            if let Some(name) = name {
                item["data"]["name"] = json!(name);
            }
            item
        };
        let parent_events = [
            catalog(0, "continuable", "continuable", Some("worker")),
            catalog(1, "one-shot", "one-shot", None),
            catalog(2, "policy-mismatch", "continuable", Some("policy-mismatch")),
        ];
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header("selected"),
            &parent_events,
        )?);
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header("other"),
            &[catalog(0, "unrelated", "continuable", Some("outside"))],
        )?);
        for (id, parent, mode) in [
            ("continuable", "selected", "continuable"),
            ("one-shot", "selected", "one-shot"),
            ("unrelated", "other", "continuable"),
            ("uncatalogued", "selected", "continuable"),
            ("policy-mismatch", "selected", "continuable"),
        ] {
            let mut child = header(id);
            child["origin"] = json!("subagent");
            child["delegationDepth"] = json!(1);
            child["parentSession"] = json!(parent);
            let mut descriptor =
                json!({"version":3,"mode":mode,"provider":"spawn","label":"Control fixture"});
            if mode == "continuable" {
                descriptor["agentProvider"] = json!("deepseek-official");
                descriptor["agentModel"] = json!("deepseek-flash");
                descriptor["agentReasoningEffort"] = json!("high");
                descriptor["toolFilter"] = json!({"allow":["read"]});
            }
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &child,
                &[
                    json!({"seq":0,"time":1,"type":"subagent/descriptor","data":descriptor}),
                    json!({"seq":1,"time":1,"type":"sandbox/mode","data":{"mode":"read-only","source":"delegation"}}),
                    json!({"seq":2,"time":1,"type":"approval/policy","data":{
                        "policy": if id == "policy-mismatch" { "ask" } else { "never" }, "source":"delegation"}}),
                ],
            )?);
        }
        let store = InteractiveSessions::open(&data)?;
        let selected = || {
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            })
        };
        let children = ChildTurns::new(Some(script));
        let fixture = FixtureHost::start_with_children(
            home,
            selected(),
            PluginsPage::Session,
            children.clone(),
        )?;
        let reply = fixture.exercise_output("subagent-control", Some("selected"), None)?;
        let message_id = std::str::from_utf8(&reply)
            .map_err(io::Error::other)?
            .trim();
        assert!(!message_id.is_empty());
        fixture.close()?;

        let child = store.committed_log(&workspace, "continuable")?;
        let reopened =
            FixtureHost::start_with_children(home, selected(), PluginsPage::Session, children)?;
        reopened.exercise_with_endpoint(
            "subagent-control-reopen",
            Some("selected"),
            Some(message_id),
        )?;
        assert_eq!(
            store.committed_log(&workspace, "continuable")?.events(),
            child.events()
        );
        assert_eq!(
            store.committed_log(&workspace, "selected")?.events(),
            parent_events
        );
        assert_eq!(
            store.committed_log(&workspace, "unrelated")?.events().len(),
            3
        );
        assert_eq!(
            store.committed_log(&workspace, "one-shot")?.events().len(),
            3
        );
        for id in ["uncatalogued", "policy-mismatch"] {
            assert_eq!(store.committed_log(&workspace, id)?.events().len(), 3);
        }
        reopened.close()?;

        let script = home.join("detached-child.json");
        fs::write(
            &script,
            r#"[{"text":["Detached prefix."," Unreached tail."],"delay_ms":12000}]"#,
        )?;
        let children = ChildTurns::new(Some(script));
        let fixture = FixtureHost::start_with_children(
            home,
            selected(),
            PluginsPage::Session,
            children.clone(),
        )?;
        fixture.exercise("subagent-control-detach", Some("selected"))?;
        fixture.close()?;
        assert!(
            children
                .journals(&selected().unwrap())
                .contains_key("continuable")
        );
        let reopened = FixtureHost::start_with_children(
            home,
            selected(),
            PluginsPage::Session,
            children.clone(),
        )?;
        reopened.exercise("subagent-control-reattach", Some("selected"))?;
        for completion in children.shutdown() {
            assert!(completion.recv_blocking().is_err());
        }
        let child = store.committed_log(&workspace, "continuable")?;
        assert_eq!(
            child.events().last().unwrap()["data"]["reason"]["kind"],
            "aborted"
        );
        assert_eq!(
            store.committed_log(&workspace, "selected")?.events(),
            parent_events
        );
        reopened.close()
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation and Windows ConPTY"]
    fn installed_session_terminal_uses_native_working_directory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let current = workspace.join("nested");
        let data = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir_all(&current)?;
        fs::write(
            &script,
            r#"[{"calls":[{"name":"working_directory","arguments":{"cd":"nested"}}]},{"text":["Directory ready."]}]"#,
        )?;
        assert_eq!(
            run_interactive_turn(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: "Choose the nested working directory.".into(),
                    model: None,
                    default_model: None,
                    default_permission: Some(
                        dshr_agent_core::InteractivePermissionPreset::ReadOnly
                    ),
                    input: None,
                    submitted_prompt: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script),
                    allowed_tools: ["working_directory".to_owned()].into_iter().collect(),
                },
                &Cancellation::default(),
                &mut |_| Ok(()),
                None,
            )?,
            TurnOutcome::Completed
        );
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&workspace, "other", "read-only")?;
        let cut = store.history(&workspace, "selected")?.through_seq;
        let fixture = FixtureHost::start_page(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
            PluginsPage::Terminal,
        )?;
        fixture.exercise_with_endpoint("session-terminal", Some("selected"), current.to_str())?;
        fs::remove_dir(&current)?;
        fixture.exercise_with_endpoint(
            "session-terminal-directory-fallback",
            Some("selected"),
            workspace.to_str(),
        )?;
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        assert_eq!(mirror.history(&workspace, "selected")?.through_seq, cut);
        let saved = store.history(&workspace, "selected")?;
        assert_eq!(saved.through_seq, cut);
        assert_eq!(saved.permission.current_value, "read-only");
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_credential_mask_switch_updates_native_preferences_and_reopen() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        assert!(UiPreferences::load(home)?.mask_credentials);

        let open = FixtureHost::start(home, None)?;
        open.exercise("credential-mask-disable", None)?;
        let HostEvent::UiPreferences(disabled) = wait_for_update(&open.updates)? else {
            return Err(io::Error::other(
                "expected the native credential display to update",
            ));
        };
        assert!(!disabled.mask_credentials);
        open.close()?;
        assert_eq!(UiPreferences::load(home)?, disabled);

        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("credential-mask-enable", None)?;
        let HostEvent::UiPreferences(enabled) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other(
                "expected the native credential display to resume masking",
            ));
        };
        assert_eq!(enabled, UiPreferences::default());
        reopened.close()?;
        assert_eq!(UiPreferences::load(home)?, enabled);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_appearance_settings_update_native_preferences_and_reopen() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        assert_eq!(UiPreferences::load(home)?, UiPreferences::default());
        let expected = UiPreferences {
            appearance: Appearance::Dark,
            conversation_font_size: 22,
            ..UiPreferences::default()
        };
        let fixture = FixtureHost::start(home, None)?;
        fixture.exercise("appearance-write", None)?;
        let changed = wait_for_update(&fixture.updates)?;
        let HostEvent::UiPreferences(applied) = changed else {
            return Err(io::Error::other("expected a native appearance update"));
        };
        assert_eq!(applied, expected);
        fixture.close()?;
        assert_eq!(UiPreferences::load(home)?, expected);

        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("appearance-reset", None)?;
        let HostEvent::UiPreferences(reset) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other("expected a native appearance reset"));
        };
        assert_eq!(reset, UiPreferences::default());
        reopened.close()?;
        assert_eq!(UiPreferences::load(home)?, UiPreferences::default());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_permission_default_updates_native_preferences_and_reopens() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let fixture = FixtureHost::start(home, None)?;
        fixture.exercise("permission-default-write", None)?;
        let HostEvent::UiPreferences(applied) = wait_for_update(&fixture.updates)? else {
            return Err(io::Error::other(
                "expected a native permission default update",
            ));
        };
        assert_eq!(
            applied.default_permission,
            Some(dshr_agent_core::InteractivePermissionPreset::ReadOnly)
        );
        assert!(!applied.default_permission_unsupported);
        fixture.close()?;
        assert_eq!(UiPreferences::load(home)?, applied);

        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("permission-default-unsupported", None)?;
        let HostEvent::UiPreferences(fallback) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other("expected a native permission fallback"));
        };
        assert!(fallback.default_permission_unsupported);
        assert_eq!(fallback.default_permission, applied.default_permission);
        reopened.exercise("permission-default-reset", None)?;
        let HostEvent::UiPreferences(reset) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other(
                "expected a native permission default reset",
            ));
        };
        assert_eq!(reset, UiPreferences::default());
        reopened.close()?;
        assert_eq!(UiPreferences::load(home)?, UiPreferences::default());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_busy_enter_settings_update_and_restore_native_delivery_mode() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let fixture = FixtureHost::start(home, None)?;
        fixture.exercise("busy-enter-write", None)?;
        let HostEvent::UiPreferences(applied) = wait_for_update(&fixture.updates)? else {
            return Err(io::Error::other("expected a native busy Enter update"));
        };
        assert_eq!(applied.busy_enter, dshr_agent_core::InputPlacement::Steer);
        fixture.close()?;
        assert_eq!(UiPreferences::load(home)?, applied);

        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("busy-enter-reset", None)?;
        let HostEvent::UiPreferences(reset) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other("expected a native busy Enter reset"));
        };
        assert_eq!(reset, UiPreferences::default());
        reopened.close()?;
        assert_eq!(UiPreferences::load(home)?, reset);
        Ok(())
    }

    #[test]
    #[ignore = "uses the locked official Desktop installation"]
    fn installed_session_statistics_match_the_original_projections() -> io::Result<()> {
        use crate::conversation::session_statistics::tests::record_statistics_session;
        use dshr_agent_core::{SessionStats, SessionStatsEvent};

        let usage =
            json!({"inputTokens":80,"outputTokens":30,"cacheReadTokens":15,"cacheWriteTokens":5});
        let rows = [
            ("turn/start", 100, json!({"turn":0})),
            ("step/start", 110, json!({"turn":0,"step":0})),
            (
                "assistant/attempt",
                150,
                json!({"turn":0,"step":0,"stream":[
                    {"type":"reasoning-chunks","time0":114,"dt":[8],"texts":["","思考"]},
                    {"type":"chunk","time":148,"chunk":{"type":"usage","usage":usage}}
                ]}),
            ),
            ("llm/retry-started", 160, json!({"turn":0,"step":0})),
            (
                "assistant/message",
                230,
                json!({"turn":0,"step":0,"usage":usage,"stream":[
                    {"type":"chunk","time":211,"chunk":{"type":"text-delta","text":"回复"}}
                ]}),
            ),
            ("tool/call", 235, json!({"callId":"read"})),
            (
                "tool/result",
                245,
                json!({"message":{"source":{"callId":"read"}}}),
            ),
            (
                "tool/result",
                247,
                json!({"message":{"source":{"callId":"constructor"}}}),
            ),
            ("step/end", 250, json!({"turn":0,"step":0})),
            ("step/start", 260, json!({"turn":0,"step":1})),
            (
                "assistant/attempt",
                272,
                json!({"turn":0,"step":1,"stream":[
                    {"type":"tool-call-chunks","time0":265,"dt":[],"name":"read","args":[""]}
                ]}),
            ),
            ("tool/call", 273, json!({"callId":"orphan"})),
            (
                "step/end",
                274,
                json!({"turn":0,"step":1,"reason":{"kind":"interrupted"}}),
            ),
            ("turn/end", 275, json!({"turn":0})),
            ("compaction/summary", 280, json!({})),
            ("turn/start", 300, json!({"turn":1})),
            ("step/start", 310, json!({"turn":1,"step":0})),
            (
                "tool/result",
                315,
                json!({"message":{"source":{"callId":"orphan"}}}),
            ),
            (
                "assistant/message",
                350,
                json!({"turn":1,"step":0,"stream":[
                    {"type":"text-chunks","time0":316,"dt":[4],"texts":["","完成"]},
                    {"type":"chunk","time":348,"chunk":{"type":"usage","usage":usage}}
                ]}),
            ),
            ("step/end", 352, json!({"turn":1,"step":0})),
            ("turn/end", 355, json!({"turn":1})),
        ];
        let events = rows
            .into_iter()
            .enumerate()
            .map(|(seq, (kind, time, data))| json!({"type":kind,"seq":seq,"time":time,"data":data}))
            .collect::<Vec<_>>();
        let mut native = SessionStats::default();
        for event in events.iter().filter_map(SessionStatsEvent::capture) {
            native.apply(event);
        }
        for event in events.iter().filter_map(SessionStatsEvent::capture) {
            native.apply(event);
        }
        let source = r#"
            const { readFileSync } = require('node:fs');
            const { dirname, join } = require('node:path');
            const { pathToFileURL } = require('node:url');
            const installed = join(dirname(process.execPath), 'resources', 'app.asar', 'dsh', 'node_modules', '@deepseek-ai');
            const load = (pkg, name) => import(pathToFileURL(join(installed, pkg, 'lib', 'types', name)).href);
            const events = JSON.parse(readFileSync(0, 'utf8'));
            Promise.all([
              load('dsh-session-stats', 'projection.js'),
              load('dsh-token-meter', 'usage-projection.js'),
            ]).then(([stats, usage]) => {
              const fold = (projection) => projection.wire.view(events.reduce(projection.apply, projection.init()));
              process.stdout.write(JSON.stringify([fold(stats.sessionStatsProjectionDefinition), fold(usage.tokenUsageProjectionDefinition)]));
            }).catch(error => { console.error(error); process.exitCode = 1; });
        "#;
        let mut child = Command::new(desktop_installation()?)
            .args(["-e", source])
            .env_remove("NODE_OPTIONS")
            .env("ELECTRON_RUN_AS_NODE", "1")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        serde_json::to_writer(child.stdin.take().expect("fixture stdin"), &events)?;
        let output = child.wait_with_output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let original: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(original, json!([native.totals, native.tokens]));
        assert_eq!(native.totals.turns, 2);
        assert_eq!(native.totals.steps, 3);
        assert_eq!(native.totals.tool_ms, 10);
        assert_eq!(native.totals.decode_ms, 108);
        assert_eq!(native.tokens.output_tokens, 90);

        let root = tempfile::tempdir()?;
        let home = root.path();
        let (workspace, native) = record_statistics_session(home)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let session = FixtureHost::start(
            home,
            Some(ActiveSession {
                store,
                workspace,
                id: "stats".into(),
            }),
        )?;
        let expected = json!({"totals":native.totals,"tokens":native.tokens}).to_string();
        session.exercise_with_endpoint(
            "session-statistics-projections",
            Some("stats"),
            Some(&expected),
        )?;
        session.close()?;

        assert!(!UiPreferences::load(home)?.compact_performance_usage);
        let host = FixtureHost::start(home, None)?;
        host.exercise("performance-usage-compact", None)?;
        let HostEvent::UiPreferences(compact) = wait_for_update(&host.updates)? else {
            return Err(io::Error::other(
                "expected native Compact statistics setting",
            ));
        };
        assert!(compact.compact_performance_usage);
        host.close()?;
        assert!(UiPreferences::load(home)?.compact_performance_usage);
        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("performance-usage-reset", None)?;
        let HostEvent::UiPreferences(detailed) = wait_for_update(&reopened.updates)? else {
            return Err(io::Error::other(
                "expected native Detailed statistics setting",
            ));
        };
        assert!(!detailed.compact_performance_usage);
        reopened.close()?;
        assert!(!UiPreferences::load(home)?.compact_performance_usage);
        Ok(())
    }

    fn wait_for_update(updates: &Receiver<HostEvent>) -> io::Result<HostEvent> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match updates.try_recv() {
                Ok(event) => return Ok(event),
                Err(async_channel::TryRecvError::Empty) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(error) => return Err(io::Error::other(error)),
            }
        }
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_model_settings_supply_and_remove_the_native_api_key() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        let turn = |text: &mut String| {
            run_interactive_turn(
                InteractiveTurn {
                    data_dir: home.join("sessions"),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: "managed-connection".into(),
                    prompt: "Use the managed connection.".into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |event| {
                    if let Notification::Text { text: delta, .. } = event {
                        text.push_str(delta);
                    }
                    Ok(())
                },
                None,
            )
        };
        let response = thread::spawn(move || respond_to_managed_model(model, |_| {}));
        let mut text = String::new();
        let outcome = turn(&mut text);
        response
            .join()
            .map_err(|_| io::Error::other("fixture server failed"))??;
        assert_eq!(outcome?, TurnOutcome::Completed);
        assert_eq!(text, "Managed connection confirmed.");

        let settings = FixtureHost::start(&home, None)?;
        settings.exercise("provider-remove", None)?;
        settings.close()?;
        let error = turn(&mut String::new()).expect_err("the removed managed key must not be used");
        assert!(error.to_string().contains("DSHR_DESKTOP_MANAGED_KEY"));
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_model_environment_matches_official_desktop_profile() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let provider_home = home.join("official-desktop");
        let profile_env = provider_home.join("profiles/desktop/.env");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        fs::write(
            provider_home.join(".env"),
            format!("DSHR_DESKTOP_MANAGED_KEY=dotenv-user-key\nDEEPSEEK_BASE_URL={endpoint}\n"),
        )?;
        fs::write(
            &profile_env,
            "export dshr_desktop_managed_key = 'dotenv-profile-key' # profile\n",
        )?;
        fs::write(
            workspace.join(".env"),
            "DSHR_DESKTOP_MANAGED_KEY=workspace-value\nDEEPSEEK_BASE_URL=http://127.0.0.1:1\n",
        )?;
        let executable = desktop_installation()?;
        let turn = || {
            run_interactive_turn(
                InteractiveTurn {
                    data_dir: home.join("sessions"),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: "environment-connection".into(),
                    prompt: "Use the active desktop connection.".into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(provider_home.clone()),
                    desktop_image_runtime: Some(executable.clone()),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |_| Ok(()),
                None,
            )
        };
        let expect_request = |key| {
            thread::scope(|scope| -> io::Result<()> {
                let model = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) =
                        managed_fixture_request(&listener, "/desktop-settings/v1/messages", key)?;
                    assert_eq!(body["model"], "deepseek-flash");
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = turn();
                model.join().expect("fixture server failed")?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })
        };
        expect_request("synthetic-desktop-settings-fixture")?;
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise("provider-remove-to-profile-env", None)?;
        settings.close()?;
        expect_request("dotenv-profile-key")?;
        fs::remove_file(&profile_env)?;
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise("provider-describe-user-env", None)?;
        settings.close()?;
        expect_request("dotenv-user-key")?;

        // An empty profile value shadows the lower home value.
        fs::write(&profile_env, "DSHR_DESKTOP_MANAGED_KEY=''\n")?;
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise("provider-describe-no-env", None)?;
        settings.close()?;
        assert!(
            turn()
                .expect_err("empty profile key should stop the turn")
                .to_string()
                .contains("DSHR_DESKTOP_MANAGED_KEY")
        );
        fs::write(&profile_env, "DEEPSEEK_BASE_URL=http://127.0.0.1:1\n")?;
        assert!(
            turn()
                .expect_err("profile must not specify a service endpoint")
                .to_string()
                .contains("only the launching environment may set")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_configured_pi_provider_runs_in_the_same_rust_session() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let desktop = desktop_installation()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/pi/v1", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure-pi", None, Some(&endpoint))?;
        settings.close()?;
        let data = home.join("sessions");
        let store = InteractiveSessions::open(&data)?;
        let id = "pi-provider";
        store.save_draft(&workspace, id)?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
        )?;
        fixture.exercise("provider-select-pi", Some(id))?;
        assert!(matches!(
            fixture.updates.recv_blocking().map_err(io::Error::other)?,
            HostEvent::Model { selected, preference_error: None }
                if selected.provider == "desktop-fixture" && selected.model == "fixture-model"
        ));
        fixture.close()?;

        let selected = model_preferences::load(home)?;
        assert_eq!(selected.provider, "desktop-fixture");
        assert_eq!(selected.model, "fixture-model");
        assert_eq!(store.history(&workspace, id)?.model, Some(selected.clone()));
        let mut output = String::new();
        let mut used_provider = false;
        let outcome = thread::scope(|scope| -> io::Result<_> {
            let model = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = authenticated_fixture_request(
                    &listener,
                    "/pi/v1/chat/completions",
                    "authorization",
                    "Bearer synthetic-desktop-settings-fixture",
                )?;
                assert_eq!(body["model"], "fixture-model");
                assert!(
                    body.to_string()
                        .contains("Send through the configured provider.")
                );
                write_managed_fixture(socket, PI_MODEL_REPLY)
            });
            let result = run_interactive_turn(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.into(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Send through the configured provider.".into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: Some(desktop),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |event| {
                    match event {
                        Notification::Text { text, .. } => output.push_str(text),
                        Notification::Committed { event, .. }
                            if event["type"] == "request/header" =>
                        {
                            used_provider =
                                event["data"]["header"]["config"]["provider"] == "desktop-fixture";
                        }
                        _ => {}
                    }
                    Ok(())
                },
                None,
            );
            let outcome = result?;
            model.join().expect("fixture model server failed")?;
            Ok(outcome)
        })?;
        assert_eq!(outcome, TurnOutcome::Completed);
        assert_eq!(output, "Pi fixture reply.");
        let reopened = store.history(&workspace, id)?;
        assert_eq!(reopened.model, Some(selected));
        assert!(used_provider);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_account_route_uses_the_official_grant_in_the_same_rust_session() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let provider_home = home.join("official-desktop");
        let profile = provider_home.join("profiles/desktop");
        let credentials = provider_home.join(".credentials.yaml");
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let origin = format!("http://{}", listener.local_addr()?);
        let token = "synthetic-desktop-account-grant";
        let desktop = desktop_installation()?;
        fs::create_dir_all(&profile)?;
        fs::write(
            profile.join("cordis.patch.yml"),
            serde_json::to_vec(&json!([
                {"id": "deepseek-account", "config": {
                    "platformOrigin": origin,
                    "harnessOrigin": origin,
                    "inferenceOrigin": origin,
                    "allowLoopbackHttp": true
                }},
                {"id": "llm-deepseek-account", "config": {
                    "baseURL": format!("{origin}/account"), "thinking": "disabled"
                }}
            ]))?,
        )?;
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let data = home.join("sessions");
        let store = InteractiveSessions::open(&data)?;
        let id = "account-provider";
        store.save_draft(&workspace, id)?;
        let open = || {
            FixtureHost::start(
                home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
            )
        };
        let signed_out = open()?;
        signed_out.exercise("provider-signed-out", Some(id))?;
        signed_out.close()?;
        fs::write(
            &credentials,
            serde_json::to_vec(&json!({
                "version": 1,
                "records": {
                    "deepseek-account-platform/default": {
                        "kind": "grant",
                        "payload": {"version": 1, "issuer": origin, "token": token}
                    }
                }
            }))?,
        )?;
        let (stop, done) = mpsc::channel();
        let model = thread::spawn(move || respond_to_account_fixture(listener, done, token));
        let fixture = open()?;
        fixture.exercise("provider-select-account", Some(id))?;
        assert!(matches!(
            fixture.updates.recv_blocking().map_err(io::Error::other)?,
            HostEvent::Model { selected, preference_error: None }
                if selected.provider == "deepseek-account" && selected.model == "deepseek-flash"
        ));
        fixture.close()?;

        let selected = model_preferences::load(home)?;
        assert_eq!(selected.provider, "deepseek-account");
        assert_eq!(selected.model, "deepseek-flash");
        assert_eq!(store.history(&workspace, id)?.model, Some(selected.clone()));
        let mut output = String::new();
        let mut used_account = false;
        let mut turn = || {
            run_interactive_turn(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.into(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Send through the account provider.".into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(provider_home.clone()),
                    desktop_image_runtime: Some(desktop.clone()),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |event| {
                    match event {
                        Notification::Text { text, .. } => output.push_str(text),
                        Notification::Committed { event, .. }
                            if event["type"] == "request/header" =>
                        {
                            used_account =
                                event["data"]["header"]["config"]["provider"] == "deepseek-account";
                        }
                        _ => {}
                    }
                    Ok(())
                },
                None,
            )
        };
        let outcome = turn();
        fs::remove_file(&credentials)?;
        let removed = open()?;
        removed.exercise("provider-signed-out", Some(id))?;
        removed.close()?;
        assert!(
            turn()
                .expect_err("removed grant should stop the turn")
                .to_string()
                .contains("不可用")
        );
        drop(stop);
        let (listings, turns) = model.join().expect("account model fixture failed")?;
        assert_eq!(outcome?, TurnOutcome::Completed);
        assert!(listings >= 2);
        assert_eq!(turns, 1);
        assert!(used_account);
        assert_eq!(output, "Managed connection confirmed.");
        assert_eq!(store.history(&workspace, id)?.model, Some(selected));
        Ok(())
    }

    fn respond_to_account_fixture(
        listener: TcpListener,
        done: mpsc::Receiver<()>,
        token: &str,
    ) -> io::Result<(usize, usize)> {
        listener.set_nonblocking(true)?;
        let (mut listings, mut turns) = (0, 0);
        while matches!(done.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let mut socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                Err(error) => return Err(error),
            };
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut request = BufReader::new(&mut socket);
            let mut first = String::new();
            request.read_line(&mut first)?;
            let mut authenticated = false;
            let mut length = 0;
            loop {
                let mut line = String::new();
                if request.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("x-dsh-auth-token") {
                        authenticated = value.trim() == token;
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value
                            .trim()
                            .parse::<usize>()
                            .expect("fixture content length");
                    }
                }
            }
            assert!(
                authenticated,
                "account fixture grant must be scoped to the local route"
            );
            if first.starts_with("GET /models ") {
                listings += 1;
                let catalog = r#"{"data":[{"id":"deepseek-flash","input_modalities":["text"],"api_capabilities":{"anthropic_messages":{}}}]}"#;
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}",
                    catalog.len()
                )?;
            } else {
                assert!(first.starts_with("POST /account/v1/messages "), "{first}");
                assert!((1..=4 * 1024 * 1024).contains(&length));
                let mut body = vec![0; length];
                request.read_exact(&mut body)?;
                let input: Value = serde_json::from_slice(&body)?;
                assert_eq!(input["model"], "deepseek-flash");
                assert!(
                    input
                        .to_string()
                        .contains("Send through the account provider.")
                );
                turns += 1;
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
            }
        }
        Ok((listings, turns))
    }

    #[test]
    #[ignore = "requires staged Desktop and an isolated loopback model"]
    fn installed_native_turn_approval_and_reopen() -> io::Result<()> {
        use dshr_agent_core::{ApprovalDecision, run_interactive_turn_with_preset};
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("desktop");
        let workspace = tmp.path().join("workspace");
        let provider = home.join("official-desktop");
        let data = home.join("sessions");
        let id = "native-round-trip";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        configure_native_fixture(&home, &endpoint)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        store.set_model(&workspace, id, "deepseek-flash", None, None)?;
        drop(store);
        let cancel = Cancellation::with_timeout(Duration::from_secs(45))?;
        let children = ChildTurns::default();
        let mut decisions = 0;
        for (index, prompt) in ["Write the first file.", "Now write the second file."]
            .iter()
            .enumerate()
        {
            let name = format!("result-{index}.txt");
            let mut lease = None;
            let mut reply = String::new();
            let outcome = thread::scope(|scope| -> io::Result<_> {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, request) = managed_model_request(&listener)?;
                    assert!(request["messages"].to_string().contains(prompt));
                    assert!(request["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "write"));
                    if index == 1 {
                        assert!(request["messages"].to_string().contains("Write the first file."));
                    }
                    let call = format!("write-{index}");
                    let stream = managed_tool_calls(&[(&call, "write", json!({
                        "file_path": name, "content":"approved", "sandbox_permissions":"workspace-write",
                        "justification":"Write a file in the temporary test directory"
                    }))]);
                    write_managed_fixture(socket, &stream)?;
                    let (socket, result) = managed_model_request(&listener)?;
                    let last = result["messages"].as_array().unwrap().last().unwrap();
                    assert!(last.to_string().contains(&call));
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let result = run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: (*prompt).into(),
                        submitted_prompt: None,
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        managed_provider_home: Some(provider.clone()),
                        desktop_image_runtime: Some(desktop_installation()?),
                        scripted_model: None,
                        allowed_tools: crate::child_turns::registered_tools(),
                    },
                    |recorded, _| {
                        let catalog = crate::delegation_preferences::TurnCatalog::read(
                            &home, recorded, &cancel,
                        )?;
                        lease = Some(catalog.lease);
                        let mut preset = children.bind_runtime(&workspace, id, catalog.runtime);
                        preset.mcp = crate::mcp::turn(
                            &home,
                            catalog.services,
                            None,
                            None,
                            recorded,
                            &workspace,
                            id,
                            &cancel,
                        )?;
                        Ok(preset)
                    },
                    &cancel,
                    &mut |event| {
                        if let Notification::Text { text, .. } = event {
                            reply.push_str(text);
                        }
                        Ok(())
                    },
                    Some(&mut |request, _| {
                        assert_eq!(request.path, workspace.join(&name));
                        decisions += 1;
                        if index == 0 {
                            ApprovalDecision::Reject
                        } else {
                            ApprovalDecision::AllowOnce
                        }
                    }),
                );
                let served = server.join().expect("model endpoint");
                let outcome = result?;
                served?;
                Ok(outcome)
            })?;
            assert_eq!(outcome, TurnOutcome::Completed);
            assert!(!reply.is_empty());
            assert_eq!(decisions, index + 1);
            assert_eq!(workspace.join(&name).exists(), index == 1);
            let reopened = InteractiveSessions::open(&data)?.committed_log(&workspace, id)?;
            assert!(
                reopened
                    .events()
                    .iter()
                    .any(|event| event.to_string().contains(&reply))
            );
        }
        assert_eq!(
            fs::read_to_string(workspace.join("result-1.txt"))?,
            "approved"
        );
        Ok(())
    }

    fn respond_to_managed_model(
        listener: TcpListener,
        inspect: impl FnOnce(&Value),
    ) -> io::Result<()> {
        let (socket, body) = managed_model_request(&listener)?;
        inspect(&body);
        write_managed_fixture(socket, MANAGED_MODEL_REPLY)
    }

    fn managed_model_request(listener: &TcpListener) -> io::Result<(TcpStream, Value)> {
        let (socket, body) = managed_model_request_any(listener)?;
        assert_eq!(body["model"], "deepseek-flash");
        Ok((socket, body))
    }

    fn managed_model_request_any(listener: &TcpListener) -> io::Result<(TcpStream, Value)> {
        managed_fixture_request(
            listener,
            "/desktop-settings/v1/messages",
            "synthetic-desktop-settings-fixture",
        )
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_desktop_model_retries_and_retains_turn_failures() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data = home.join("sessions");
        let session = "model-retry-fixture";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        let send_error = |mut socket: TcpStream, status: &str| -> io::Result<()> {
            let body = r#"{"error":{"message":"local model fixture failure"}}"#;
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nRetry-After: 2\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        let mut committed = Vec::new();
        for (prompt, retry_count, cancel_wait, terminal_status) in [
            ("Recover after two failures.", 2, false, None),
            ("Cancel during the retry delay.", 1, true, None),
            (
                "Retain the terminal error after retry.",
                1,
                false,
                Some("400 Bad Request"),
            ),
            (
                "Retain the provider quota error.",
                0,
                false,
                Some("402 Payment Required"),
            ),
        ] {
            let cancel = Cancellation::with_timeout(Duration::from_secs(18))?;
            let outcome = thread::scope(|scope| -> io::Result<_> {
                let peer = scope.spawn(|| -> io::Result<()> {
                    let mut original = None;
                    for _ in 0..retry_count {
                        let (socket, body) = managed_model_request(&listener)?;
                        if let Some(first) = &original {
                            assert_eq!(&body, first);
                        } else {
                            original = Some(body);
                        }
                        send_error(socket, "503 Service Unavailable")?;
                    }
                    if cancel_wait {
                        return Ok(());
                    }
                    let (socket, body) = managed_model_request(&listener)?;
                    if let Some(original) = original {
                        assert_eq!(body, original);
                    }
                    if let Some(status) = terminal_status {
                        send_error(socket, status)
                    } else {
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                    }
                });
                let outcome = run_interactive_turn(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: session.into(),
                        prompt: prompt.into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        submitted_prompt: None,
                        input: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    &cancel,
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice {
                            committed.push(event.clone());
                            if cancel_wait && event["type"] == "llm/retry" {
                                cancel.cancel();
                            }
                        }
                        Ok(())
                    },
                    None,
                );
                peer.join().unwrap()?;
                Ok(outcome)
            })?;
            if cancel_wait {
                assert_eq!(outcome?, TurnOutcome::Aborted);
            } else if let Some(status) = terminal_status {
                let code = status.split_once(' ').unwrap().0;
                assert!(
                    outcome
                        .unwrap_err()
                        .to_string()
                        .contains(&format!("HTTP {code}"))
                );
            } else {
                assert_eq!(outcome?, TurnOutcome::Completed);
            }
        }
        let reopened = InteractiveSessions::open(&data)?.history(&workspace, session)?;
        crate::conversation::assert_native_model_status(&committed, &reopened);
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: InteractiveSessions::open(&data)?,
                workspace,
                id: session.into(),
            }),
        )?;
        fixture.exercise("session-model-activity", Some(session))?;
        fixture.close()
    }

    fn managed_fixture_request(
        listener: &TcpListener,
        path: &str,
        key: &str,
    ) -> io::Result<(TcpStream, Value)> {
        authenticated_fixture_request(listener, path, "x-api-key", key)
    }

    fn authenticated_fixture_request(
        listener: &TcpListener,
        path: &str,
        auth_header: &str,
        auth_value: &str,
    ) -> io::Result<(TcpStream, Value)> {
        authenticated_fixture_request_with_timeout(
            listener,
            path,
            auth_header,
            auth_value,
            Duration::from_secs(12),
        )
    }

    fn authenticated_fixture_request_with_timeout(
        listener: &TcpListener,
        path: &str,
        auth_header: &str,
        auth_value: &str,
        timeout: Duration,
    ) -> io::Result<(TcpStream, Value)> {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + timeout;
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(error) => return Err(error),
            }
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut request = BufReader::new(&mut socket);
        let mut line = String::new();
        request.read_line(&mut line)?;
        assert!(
            line.starts_with(&format!("POST {path} ")),
            "unexpected fixture route {line:?}"
        );
        let mut authenticated = false;
        let mut length = None;
        loop {
            line.clear();
            if request.read_line(&mut line)? == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case(auth_header) {
                    authenticated = value.trim() == auth_value;
                }
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse::<usize>().ok();
                }
            }
        }
        assert!(
            authenticated,
            "the Rust request did not use the managed key"
        );
        let mut body = vec![
            0;
            length
                .filter(|n| *n <= 4 * 1024 * 1024)
                .expect("fixture Content-Length")
        ];
        request.read_exact(&mut body)?;
        let body: Value = serde_json::from_slice(&body)?;
        Ok((socket, body))
    }

    const MANAGED_MODEL_REPLY: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Managed connection confirmed.\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    #[test]
    #[ignore = "requires locked Desktop and a local HTTP fixture"]
    fn installed_shared_model_scopes_without_host() -> io::Result<()> {
        use dshr_plugin_host::{CompatModelWorker, DesktopRegistrations};
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("official-desktop");
        fs::create_dir_all(profile.join("profiles/desktop"))?;
        let exe = desktop_installation()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let peer = TcpListener::bind(("127.0.0.1", 0))?;
        let config = |address| {
            json!({
                "desktop":true, "provider":"desktop-fixture", "model":"fixture-model",
                "credentials":{}, "account":null, "baseUrl":null,
                "profile":{"api":"openai-completions","displayName":"Desktop fixture",
                    "baseURL":format!("http://{address}/pi/v1"),"apiKeyEnv":"DSHR_DESKTOP_MANAGED_KEY",
                    "models":[{"id":"fixture-model","name":"Fixture","contextWindow":4096,"maxTokens":64}]}
            })
        };
        let request = json!({"tools":[],"messages":[{"role":"user","content":[{"type":"text","text":"Fixture"}]}]});
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
            let runtime = dshr_agent_core::plugin_runtime();
            let profile_owner = DesktopRegistrations::open(runtime.clone(), &exe, dir.path()).await?;
            let open = |key: &'static str, address| CompatModelWorker::open_desktop(
                runtime.clone(), &exe, &profile, Some(std::ffi::OsStr::new(key)), config(address));
            let (first, second) = tokio::try_join!(
                open("synthetic-first", listener.local_addr()?),
                open("synthetic-second", peer.local_addr()?),
            )?;
            assert_eq!(first.metadata().await?["contextWindow"], 4096);
            assert_eq!(second.catalog().await?[0]["id"], "desktop-fixture");
            let accept = |listener: TcpListener, auth: &'static str| tokio::task::spawn_blocking(move || {
                authenticated_fixture_request(&listener, "/pi/v1/chat/completions", "authorization", auth)
            });
            let mut ignore = |_: &str, _: Value| Ok(Value::Null);
            let mut stalled = {
                let pending = accept(listener, "Bearer synthetic-first");
                tokio::select! {
                    socket = pending => socket.unwrap()?.0,
                    result = first.stream(request.clone(), &mut ignore) => {
                        return Err(io::Error::other(format!("first stream finished early: {result:?}")));
                    }
                }
            };
            // Cancellation must release the first adapter even with its peer
            // socket held open. A late request must not reach the other route.
            tokio::time::timeout(Duration::from_secs(5), first.close()).await?;
            assert!(first.metadata().await.is_err());
            match stalled.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                other => panic!("cancelled provider socket still active: {other:?}"),
            }
            let pending = accept(peer, "Bearer synthetic-second");
            let mut text = String::new();
            let mut receive = |op: &str, value: Value| {
                assert_eq!(op, "model/delta");
                if let Some(delta) = value["text"].as_str() { text.push_str(delta); }
                Ok(Value::Null)
            };
            let response = async {
                let (socket, _) = pending.await.unwrap()?;
                write_managed_fixture(socket, PI_MODEL_REPLY)
            };
            let (answer, ()) = tokio::try_join!(second.stream(request, &mut receive), response)?;
            assert_eq!(answer["finish"], "stop");
            assert_eq!(text, "Pi fixture reply.");
            second.close().await;
            assert!(profile_owner.inventory().await?["plugins"].is_array());
            Ok(())
        })
    }

    const PI_MODEL_REPLY: &str = concat!(
        "data: {\"id\":\"fixture\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"fixture-model\",",
        "\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Pi fixture reply.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"fixture\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"fixture-model\",",
        "\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    fn write_managed_fixture(mut socket: TcpStream, stream: &str) -> io::Result<()> {
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",
            stream.len()
        )?;
        socket.flush()
    }

    struct ManagedFixtureStream {
        finish: mpsc::Sender<()>,
        worker: thread::JoinHandle<io::Result<()>>,
    }

    impl ManagedFixtureStream {
        fn start(mut socket: TcpStream, stream: String, split: usize) -> io::Result<Self> {
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")?;
            Self::chunk(&mut socket, &stream[..split])?;
            let (finish, signal) = mpsc::channel();
            let worker = thread::spawn(move || {
                loop {
                    match signal.recv_timeout(Duration::from_secs(3)) {
                        Ok(()) => {
                            Self::chunk(&mut socket, &stream[split..])?;
                            socket.write_all(b"0\r\n\r\n")?;
                            return socket.flush();
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            Self::chunk(&mut socket, "event: ping\ndata: {\"type\":\"ping\"}\n\n")?
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    }
                }
            });
            Ok(Self { finish, worker })
        }

        fn chunk(socket: &mut TcpStream, text: &str) -> io::Result<()> {
            write!(socket, "{:x}\r\n{text}\r\n", text.len())?;
            socket.flush()
        }

        fn finish(self) -> io::Result<()> {
            let _ = self.finish.send(());
            self.worker
                .join()
                .map_err(|_| io::Error::other("fixture stream panicked"))?
        }
    }

    fn wait_for_desktop_gate(desktop: &mut Child, gate: &Path) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !gate.is_file() {
            if Instant::now() >= deadline || desktop.try_wait()?.is_some() {
                return Err(io::Error::other(format!(
                    "desktop fixture did not release {}",
                    gate.display()
                )));
            }
            thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_delegation_tools_follow_the_official_profile_and_create_rust_children()
    -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_delegation;

        let temp = tempfile::tempdir()?;
        let home = temp.path().join("desktop");
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace)?;
        let data = home.join("sessions");
        let profile_snapshot = home.join(crate::delegation_preferences::FILE);
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let children = ChildTurns::default();
        let manager = FixtureHost::start(&home, None)?;
        manager.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        let request = |prompt: &str| InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: "root".into(),
            prompt: prompt.into(),
            submitted_prompt: None,
            model: None,
            default_model: None,
            default_permission: None,
            input: None,
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: None,
            scripted_model: None,
            allowed_tools: Default::default(),
        };
        let run_plain = |prompt: &str| -> io::Result<()> {
            assert!(
                children
                    .delegation(&home, &workspace, "root", None)
                    .is_none()
            );
            let listener = model.try_clone()?;
            thread::scope(|scope| {
                let reply = scope.spawn(move || {
                    respond_to_managed_model(listener, |body| {
                        assert!(
                            body["tools"]
                                .as_array()
                                .is_none_or(|tools| tools.iter().all(|tool| !matches!(
                                    tool["name"].as_str(),
                                    Some("subagent" | "subagent_fork")
                                )))
                        );
                    })
                });
                let output = run_interactive_turn_with_delegation(
                    request(prompt),
                    children.delegation(&home, &workspace, "root", None),
                    &Cancellation::default(),
                    &mut |_| Ok(()),
                    None,
                );
                reply.join().unwrap()?;
                assert_eq!(output?, TurnOutcome::Completed);
                Ok(())
            })
        };
        run_plain("Prior parent-only context.")?;
        manager.exercise_with_endpoint(
            "delegation-plugin-enable",
            None,
            profile_snapshot.to_str(),
        )?;
        manager.close()?;
        let (tools, _) = crate::delegation_preferences::load(&home, None)?;
        assert_eq!(
            (tools.spawn_depth, tools.fork_depth, tools.max_active),
            (Some(1), Some(1), 8)
        );

        let store = InteractiveSessions::open(&data)?;
        let prior = store.committed_log(&workspace, "root")?;
        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "root".into(),
        };
        let panel = FixtureHost::start_with_children(
            &home,
            Some(active()),
            PluginsPage::Session,
            children.clone(),
        )?;
        let journal = panel.host.journal();
        let subscribed = home.join("native-delegation-subscribed.txt");
        thread::scope(|scope| {
            let client = scope.spawn(|| {
                panel.exercise_with_endpoint("delegation-follow", Some("root"), subscribed.to_str())
            });
            let deadline = Instant::now() + Duration::from_secs(6);
            while !subscribed.exists() {
                if Instant::now() >= deadline {
                    return Err(io::Error::other(
                        "the official client did not subscribe to the parent catalog",
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
            let cancellation = Cancellation::default();
            let watchdog = cancellation.clone();
            let (complete, finished) = mpsc::channel();
            scope.spawn(move || {
                if matches!(
                    finished.recv_timeout(Duration::from_secs(25)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    watchdog.cancel();
                }
            });
            let input = InteractiveInput::default();
            let queued = input.clone();
            let (ready, start) = mpsc::sync_channel(1);
            let sender = scope.spawn(move || -> io::Result<()> {
                start
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(io::Error::other)?;
                thread::sleep(Duration::from_millis(125));
                queued.submit("Parent message while waiting.", InputPlacement::Queue)?;
                Ok(())
            });
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, first) = managed_model_request(&model)?;
                let names: Vec<_> = first["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .filter(|name| matches!(*name, "subagent" | "subagent_fork"))
                    .collect();
                assert_eq!(names, ["subagent", "subagent_fork"]);
                write_managed_fixture(socket, &delegation_tool_calls())?;
                let mut spawn = false;
                let mut fork = false;
                let mut held_spawn = None;
                let mut parent_queued = false;
                for _ in 0..9 {
                    let (socket, body) = managed_model_request(&model)?;
                    let messages = body["messages"].as_array().unwrap();
                    let tail = messages.last().unwrap().to_string();
                    let all = body["messages"].to_string();
                    let text = if messages.last().unwrap()["role"] == "user"
                        && tail.contains("Self-contained spawn task.")
                        && !tail.contains("tool_result")
                    {
                        assert!(!spawn);
                        assert!(!all.contains("Prior parent-only context."));
                        assert!(!children.journals(&active()).is_empty());
                        spawn = true;
                        held_spawn = Some(socket);
                        continue;
                    } else if messages.last().unwrap()["role"] == "user"
                        && tail.contains("Continue previous context in a fork.")
                        && !tail.contains("tool_result")
                    {
                        assert!(!fork);
                        assert!(all.contains("Prior parent-only context."));
                        assert!(!children.journals(&active()).is_empty());
                        fork = true;
                        "Fork confirmed."
                    } else {
                        if !parent_queued && all.contains("Parent message while waiting.") {
                            let spawn = held_spawn
                                .take()
                                .expect("spawn reply held while parent accepted input");
                            write_managed_fixture(
                                spawn,
                                &MANAGED_MODEL_REPLY
                                    .replace("Managed connection confirmed.", "Spawn confirmed."),
                            )?;
                            parent_queued = true;
                        }
                        "Parent processed results."
                    };
                    write_managed_fixture(
                        socket,
                        &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", text),
                    )?;
                    if spawn
                        && fork
                        && parent_queued
                        && all.contains("Spawn confirmed.")
                        && all.contains("Fork confirmed.")
                    {
                        return Ok(());
                    }
                }
                Err(io::Error::other(
                    "parent did not receive both delegated results",
                ))
            });
            let output = run_interactive_turn_with_delegation(
                InteractiveTurn {
                    input: Some(input),
                    ..request("Delegate two tasks.")
                },
                children.delegation(&home, &workspace, "root", None),
                &cancellation,
                &mut |event| {
                    if let Notification::Committed { event, .. } = event {
                        journal.committed(event);
                        if event["type"] == "turn/end" {
                            let _ = ready.try_send(());
                        }
                    }
                    Ok(())
                },
                None,
            );
            let _ = complete.send(());
            sender.join().unwrap()?;
            server.join().unwrap()?;
            assert_eq!(output?, TurnOutcome::Completed);
            client.join().unwrap()?;
            Ok::<_, io::Error>(())
        })?;
        panel.close()?;
        let root = store.committed_log(&workspace, "root")?;
        let entries: Vec<_> = root
            .events()
            .iter()
            .filter(|event| event["type"] == "subagent/catalog")
            .collect();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            let id = entry["data"]["childId"].as_str().unwrap();
            let child = store.committed_log(&workspace, id)?;
            let seed = child.inherited_event_count()?;
            if entry["data"]["name"] == "fork-worker" {
                assert_eq!(seed, prior.events().len());
                assert_eq!(&child.events()[..seed], prior.events());
            } else {
                assert_eq!(seed, 0);
            }
        }

        let manager = FixtureHost::start(&home, None)?;
        manager.exercise_with_endpoint(
            "delegation-plugin-disable",
            None,
            profile_snapshot.to_str(),
        )?;
        manager.close()?;
        run_plain("Delegation tools are disabled again.")
    }

    fn delegation_tool_calls() -> String {
        managed_tool_calls(&[
            (
                "call_0",
                "subagent",
                json!({"name":"spawn-worker","description":"spawn-worker","prompt":"Self-contained spawn task."}),
            ),
            (
                "call_1",
                "subagent_fork",
                json!({"name":"fork-worker","description":"fork-worker","prompt":"Continue previous context in a fork."}),
            ),
        ])
    }

    fn private_ptc_fixture() -> io::Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        // Use the same private workspace ACL as the confined Windows CLI fixtures.
        let identity = Command::new("whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()?;
        let identity = String::from_utf8_lossy(&identity.stdout);
        let sid = identity
            .split('"')
            .find(|value| {
                value.starts_with("S-1-")
                    && value[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
            })
            .ok_or_else(|| io::Error::other("cannot determine the PTC fixture owner SID"))?;
        for args in [
            vec![
                "/grant:r".into(),
                format!("*{sid}:(OI)(CI)F"),
                "*S-1-5-18:(OI)(CI)F".into(),
            ],
            vec!["/inheritance:r".into()],
        ] {
            let acl = Command::new("icacls.exe")
                .arg(root.path())
                .args(args)
                .output()?;
            assert!(
                acl.status.success(),
                "could not set the private fixture ACL: {}",
                String::from_utf8_lossy(&acl.stderr)
            );
        }
        Ok(root)
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_standard_preset_fetches_pages_with_the_official_web_plugin() -> io::Result<()> {
        verify_installed_web_fetch("standard")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_ptc_preset_fetches_pages_with_the_official_web_plugin() -> io::Result<()> {
        verify_installed_web_fetch("ptc")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_standard_preset_searches_with_the_official_web_plugin() -> io::Result<()> {
        verify_installed_web_search("standard")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_ptc_preset_searches_with_the_official_web_plugin() -> io::Result<()> {
        verify_installed_web_search("ptc")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_standard_preset_runs_powershell_with_native_approval_and_jobs() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let nested = workspace.join("nested");
        let data = home.join("sessions");
        let id = "desktop-pwsh";
        fs::create_dir_all(&nested)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let model = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&model))?;
        settings.close()?;
        prepare_catalog(&home, &Cancellation::default())?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        let resolved = children.resolve_preset(&home, &workspace, id, Some("standard"), true)?;
        let shell = resolved.shell.expect("active official PowerShell tools");
        assert_eq!(
            shell.config.grants().collect::<Vec<_>>(),
            ["pwsh", "job_list", "job_output", "job_kill"]
        );
        let read = "Write-Output 'desktop-shell-foreground'; (Get-Location).Path";
        let deny = "Set-Content -LiteralPath 'desktop-denied.txt' -Value 'denied'";
        let approve = "Set-Content -LiteralPath 'desktop-allowed.txt' -Value 'shell-approved'";
        let request = |command| {
            json!({"command":command,"workdir":"nested", "description":"Write a fixture",
            "sandbox_permissions":"workspace-write","justification":"Write one fixture in the selected workspace"})
        };
        let turn = |prompt: &str| InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: prompt.into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: None,
            submitted_prompt: None,
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: None,
            scripted_model: None,
            allowed_tools: crate::child_turns::allowed_tools(),
        };
        let mut approvals = Vec::new();
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request(&listener)?;
                let tools = body["tools"].as_array().unwrap();
                for name in ["pwsh", "job_list", "job_output", "job_kill"] {
                    assert!(tools.iter().any(|tool| tool["name"] == name), "missing {name}");
                }
                let system = body["system"].to_string();
                assert!(system.contains("Track every background job id"));
                assert!(system.contains("Non-zero exits are reported"));
                let pwsh = tools.iter().find(|tool| tool["name"] == "pwsh").unwrap();
                assert!(pwsh["input_schema"]["properties"]["run_in_background"].is_object());
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("foreground", "pwsh", json!({"command":read,"description":"Read the working directory","workdir":"nested"})),
                    ("exit-shell", "pwsh", json!({"command":"Write-Output 'shell-stdout'; Write-Error 'shell-stderr' -ErrorAction Continue; exit 7",
                        "description":"Exercise command output and exit status","workdir":"nested"})),
                    ("denied-write", "pwsh", request(deny)),
                    ("allowed-write", "pwsh", request(approve)),
                    ("background", "pwsh", json!({"command":"Write-Output 'desktop-shell-job'; Start-Sleep -Milliseconds 150",
                        "description":"Start a short background fixture", "run_in_background":true, "workdir":"nested"})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let results: Vec<_> = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result").collect();
                assert_eq!(results.len(), 5, "{results:?}");
                for (result, (id, error)) in results.iter().zip([
                    ("foreground", false), ("exit-shell", false), ("denied-write", true), ("allowed-write", false), ("background", false),
                ]) {
                    assert_eq!(result["tool_use_id"], id);
                    assert_eq!(result["is_error"], error, "{result}");
                }
                let foreground = results[0]["content"].to_string();
                assert!(foreground.contains("desktop-shell-foreground") && foreground.contains("nested"), "{foreground}");
                let log = store.committed_log(&workspace, id)?;
                let registered = log.events().iter().find(|event| event["type"] == "job/registered"
                    && event["data"]["toolCall"]["callId"] == "background").expect("registered background job");
                let job = registered["data"]["jobId"].as_str().unwrap();
                write_managed_fixture(socket, &managed_tool_calls(&[("read-job", "job_output", json!({"job_id":job,"wait":true,"timeout_ms":5000}))]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let job = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .find(|result| result["tool_use_id"] == "read-job").unwrap();
                assert_eq!(job["is_error"], false, "{job}");
                assert!(job["content"].to_string().contains("desktop-shell-job"), "{job}");
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                turn("Run the PowerShell fixture."),
                |recorded, locked| children.resolve_preset(&home, &workspace, id, recorded, locked),
                &Cancellation::with_timeout(Duration::from_secs(35))?,
                &mut |_| Ok(()),
                Some(&mut |request: dshr_agent_core::ApprovalRequest<'_>, _| {
                    assert_eq!(request.session, id);
                    assert_eq!(request.path, nested);
                    assert_eq!(request.mode.name(), "workspace-write");
                    assert!(!nested.join("desktop-allowed.txt").exists());
                    let command = request.command.unwrap().to_owned();
                    approvals.push(command.clone());
                    match command.as_str() {
                        value if value == deny => dshr_agent_core::ApprovalDecision::Reject,
                        value if value == approve => dshr_agent_core::ApprovalDecision::AllowOnce,
                        _ => panic!("unexpected PowerShell approval"),
                    }
                }),
            );
            server.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(())
        })?;
        assert_eq!(approvals, [deny, approve]);
        assert!(!nested.join("desktop-denied.txt").exists());
        assert_eq!(
            fs::read_to_string(nested.join("desktop-allowed.txt"))?.trim(),
            "shell-approved"
        );
        let log = store.committed_log(&workspace, id)?;
        crate::conversation::assert_native_terminal_card(
            log.events(),
            &store.history(&workspace, id)?,
            "exit-shell",
            &nested,
            "退出码 7",
            &["shell-stdout", "[stderr]", "shell-stderr"],
        );
        assert!(
            log.events()
                .iter()
                .any(|event| event["type"] == "job/settled"
                    && event["data"]["status"] == "completed")
        );
        store.set_permission(&workspace, id, "workspace-write")?;
        let cancel = Cancellation::with_timeout(Duration::from_secs(35))?;
        let started = nested.join("desktop-shell.pid");
        let survived = nested.join("desktop-shell-survived.txt");
        let pid = thread::scope(|scope| -> io::Result<u32> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, _) = managed_model_request(&listener)?;
                let command = "Set-Content -LiteralPath 'desktop-shell.pid' -Value $PID -NoNewline; \
                    Start-Sleep -Seconds 22; Set-Content -LiteralPath 'desktop-shell-survived.txt' -Value 'unexpected'";
                write_managed_fixture(socket, &managed_tool_calls(&[(
                    "cancel-shell", "pwsh", json!({"command":command,"description":"Wait for cancellation","workdir":"nested"}),
                )]))
            });
            let interrupt = scope.spawn(|| -> io::Result<u32> {
                let deadline = Instant::now() + Duration::from_secs(15);
                while Instant::now() < deadline {
                    if let Ok(value) = fs::read_to_string(&started)
                        && let Ok(pid) = value.trim().parse::<u32>()
                    {
                        cancel.cancel();
                        return Ok(pid);
                    }
                    thread::sleep(Duration::from_millis(30));
                }
                cancel.cancel();
                Err(io::Error::other(
                    "PowerShell cancellation fixture did not start",
                ))
            });
            let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                turn("Run a cancellable command."),
                |recorded, locked| children.resolve_preset(&home, &workspace, id, recorded, locked),
                &cancel,
                &mut |_| Ok(()),
                None,
            );
            server.join().unwrap()?;
            let pid = interrupt.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Aborted);
            Ok(pid)
        })?;
        let process = Command::new("tasklist.exe")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()?;
        assert!(process.status.success());
        assert!(
            !String::from_utf8_lossy(&process.stdout).contains(&format!(",\"{pid}\",")),
            "the cancelled PowerShell process is still running"
        );
        assert!(!survived.exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_standard_powershell_jobs_survive_desktop_turns() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let owner = "standard-jobs-owner";
        let adjacent = "standard-jobs-neighbor";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        for id in [owner, adjacent] {
            store.set_agent_preset(&workspace, id, "standard", false)?;
            store.set_permission(&workspace, id, "workspace-write")?;
        }
        let children = ChildTurns::default();
        let run = |id: &str, model: &(dyn Fn() -> io::Result<()> + Sync)| -> io::Result<()> {
            thread::scope(|scope| {
                let server = scope.spawn(model);
                let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Run the background test fixture.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    |recorded, locked| {
                        children.resolve_preset(&home, &workspace, id, recorded, locked)
                    },
                    &Cancellation::with_timeout(Duration::from_secs(35))?,
                    &mut |_| Ok(()),
                    None,
                );
                server.join().unwrap()?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })
        };
        let background = |command: &str| json!({"command":command, "description":"Run a background fixture", "run_in_background":true});
        run(owner, &|| {
            let (socket, _) = managed_model_request(&listener)?;
            write_managed_fixture(
                socket,
                &managed_tool_calls(&[
                    (
                        "complete-later",
                        "pwsh",
                        background(
                            "while (!(Test-Path -LiteralPath 'release.txt')) { Start-Sleep -Milliseconds 40 }; Write-Output ('x' * 3000); Write-Output 'cross-turn-output'",
                        ),
                    ),
                    (
                        "stop-later",
                        "pwsh",
                        background(
                            "Set-Content -LiteralPath 'stop.pid' -Value $PID -NoNewline; Start-Sleep -Seconds 55; Set-Content -LiteralPath 'late-stop.txt' -Value 'unexpected'",
                        ),
                    ),
                    (
                        "close-later",
                        "pwsh",
                        background(
                            "Set-Content -LiteralPath 'close.pid' -Value $PID -NoNewline; Start-Sleep -Seconds 55; Set-Content -LiteralPath 'late-close.txt' -Value 'unexpected'",
                        ),
                    ),
                ]),
            )?;
            let (socket, body) = managed_model_request(&listener)?;
            for id in ["complete-later", "stop-later", "close-later"] {
                assert_eq!(fixture_tool_result(&body, id)["is_error"], false);
            }
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        let log = store.committed_log(&workspace, owner)?;
        let job_id = |id: &str| {
            log.events()
                .iter()
                .find(|event| {
                    event["type"] == "job/registered" && event["data"]["toolCall"]["callId"] == id
                })
                .expect("job registered before the first turn ended")["data"]["jobId"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let completed = job_id("complete-later");
        let stopped = job_id("stop-later");
        let closed = job_id("close-later");
        let settled = |job: &str, status: &str, cause: &str| -> io::Result<bool> {
            let log = store.committed_log(&workspace, owner)?;
            Ok(log.events().iter().any(|event| {
                event["type"] == "job/settled"
                    && event["data"]["jobId"] == job
                    && event["data"]["status"] == status
                    && event["data"]["cause"] == cause
            }))
        };
        let pid = |name: &str| -> io::Result<u32> {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                if let Ok(text) = fs::read_to_string(workspace.join(name))
                    && let Ok(pid) = text.trim().parse()
                {
                    return Ok(pid);
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::other(format!("did not record {name}")));
                }
                thread::sleep(Duration::from_millis(40));
            }
        };
        let running = |pid| -> io::Result<bool> {
            let output = Command::new("tasklist.exe")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()?;
            assert!(output.status.success());
            Ok(String::from_utf8_lossy(&output.stdout).contains(&format!(",\"{pid}\",")))
        };
        let stopped_pid = pid("stop.pid")?;
        let closed_pid = pid("close.pid")?;
        assert!(running(stopped_pid)? && running(closed_pid)?);
        assert!(!settled(&completed, "completed", "producer")?);
        fs::write(workspace.join("release.txt"), "finish")?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !settled(&completed, "completed", "producer")? {
            assert!(
                Instant::now() < deadline,
                "job did not settle while the owner was idle"
            );
            thread::sleep(Duration::from_millis(45));
        }
        run(adjacent, &|| {
            let (socket, _) = managed_model_request(&listener)?;
            write_managed_fixture(
                socket,
                &managed_tool_calls(&[
                    ("adjacent-list", "job_list", json!({})),
                    ("adjacent-read", "job_output", json!({"job_id":completed})),
                    ("adjacent-stop", "job_kill", json!({"job_id":stopped})),
                    (
                        "archive-later",
                        "pwsh",
                        json!({
                            "command": "Write-Output 'archive fixture'; Start-Sleep -Seconds 55",
                            "description": "Archive the original PowerShell job",
                            "run_in_background": true,
                        }),
                    ),
                ]),
            )?;
            let (socket, body) = managed_model_request(&listener)?;
            assert!(
                !fixture_tool_result(&body, "adjacent-list")
                    .to_string()
                    .contains(&stopped)
            );
            assert_eq!(
                fixture_tool_result(&body, "adjacent-read")["is_error"],
                true
            );
            assert_eq!(
                fixture_tool_result(&body, "adjacent-stop")["is_error"],
                true
            );
            assert_eq!(
                fixture_tool_result(&body, "archive-later")["is_error"],
                false
            );
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        assert!(running(stopped_pid)?);
        run(owner, &|| {
            let (socket, body) = managed_model_request(&listener)?;
            assert!(
                body["messages"]
                    .to_string()
                    .contains(&format!("background job {completed}"))
            );
            write_managed_fixture(
                socket,
                &managed_tool_calls(&[
                    ("owner-list", "job_list", json!({})),
                    ("owner-read", "job_output", json!({"job_id":completed})),
                    ("owner-stop", "job_kill", json!({"job_id":stopped})),
                ]),
            )?;
            let (socket, body) = managed_model_request(&listener)?;
            for id in ["owner-list", "owner-read", "owner-stop"] {
                assert_eq!(fixture_tool_result(&body, id)["is_error"], false, "{id}");
            }
            assert!(
                fixture_tool_result(&body, "owner-list")
                    .to_string()
                    .contains(&closed)
            );
            assert!(
                fixture_tool_result(&body, "owner-read")
                    .to_string()
                    .contains("cross-turn-output")
            );
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !settled(&stopped, "killed", "kill")? {
            assert!(Instant::now() < deadline, "job stop did not settle");
            thread::sleep(Duration::from_millis(45));
        }
        assert!(!running(stopped_pid)? && running(closed_pid)?);
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let archive_activity = |id| -> io::Result<Vec<dshr_agent_core::DesktopJobActivity>> {
            let task = children
                .archive_job_activity(&workspace, id)?
                .ok_or_else(|| io::Error::other("missing desktop job owner"))?;
            runtime.block_on(task).map_err(io::Error::other)?
        };
        let archive_jobs = archive_activity(adjacent)?;
        assert_eq!(archive_jobs.len(), 1);
        let subject = &archive_jobs[0];
        assert!(subject.label.contains("Write-Output 'archive fixture'"));
        assert_eq!(archive_activity(owner)?[0].id, closed);
        assert!(!WorkspaceState::load(&home)?.flags(adjacent).archived);
        WorkspaceState::change(&home, adjacent, WorkspaceAction::Archive)?;
        let stopping = children
            .stop_archived_jobs(&workspace, adjacent)?
            .ok_or_else(|| io::Error::other("missing archived desktop job owner"))?;
        runtime.block_on(stopping).map_err(io::Error::other)??;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !store
            .committed_log(&workspace, adjacent)?
            .events()
            .iter()
            .any(|event| {
                event["type"] == "job/settled"
                    && event["data"]["jobId"] == subject.id
                    && event["data"]["status"] == "killed"
                    && event["data"]["cause"] == "kill"
                    && event["data"]["detail"]
                        .as_str()
                        .is_some_and(|detail| detail.ends_with("session archived"))
            })
        {
            assert!(
                Instant::now() < deadline,
                "archive job did not settle with the original reason"
            );
            thread::sleep(Duration::from_millis(45));
        }
        assert!(archive_activity(adjacent)?.is_empty());
        assert_eq!(archive_activity(owner)?[0].id, closed);
        assert!(!WorkspaceState::load(&home)?.flags(owner).archived);
        assert!(running(closed_pid)?);
        drop(children);
        assert!(settled(&closed, "killed", "teardown")?);
        assert!(!running(closed_pid)?);
        assert!(!workspace.join("late-stop.txt").exists());
        assert!(!workspace.join("late-close.txt").exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_job_panel_follows_and_stops_the_original_session_job() -> io::Result<()> {
        let browser_fixture = env::var_os("DSHR_TEST_JOB_PANEL_BROWSER_URL").map(PathBuf::from);
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let owner = "panel-owner";
        let neighbor = "panel-neighbor";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        for session in [owner, neighbor] {
            store.set_agent_preset(&workspace, session, "standard", false)?;
            store.set_permission(&workspace, session, "workspace-write")?;
        }
        let children = ChildTurns::default();
        let window = |id: &str| {
            FixtureHost::start_with_children(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
                PluginsPage::Session,
                children.clone(),
            )
        };
        let panel = if browser_fixture.is_none() {
            Some(window(owner)?)
        } else {
            None
        };
        let job_ids = || -> io::Result<(String, String)> {
            let log = store.committed_log(&workspace, owner)?;
            let id_for = |call| {
                log.events()
                    .iter()
                    .find(|event| {
                        event["type"] == "job/registered"
                            && event["data"]["toolCall"]["callId"] == call
                    })
                    .and_then(|event| event["data"]["jobId"].as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| io::Error::other("original PowerShell job did not register"))
            };
            Ok((id_for("panel-job")?, id_for("blocking-job")?))
        };
        let release = workspace.join("release-wait.txt");
        let driven = thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                let background = |command| json!({"command": command, "description":"Run a job panel fixture", "run_in_background":true});
                let (socket, _) = managed_model_request(&listener)?;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("panel-job", "pwsh", background(if browser_fixture.is_some() {
                        "Write-Output 'job-panel-observed-first'; Start-Sleep -Seconds 240"
                    } else {
                        "Write-Output ('x' * 3000); Write-Output 'job-panel-observed-first'; Start-Sleep -Seconds 60"
                    })),
                    ("blocking-job", "pwsh", background("while (!(Test-Path -LiteralPath 'release-wait.txt')) { Start-Sleep -Milliseconds 40 }; Write-Output 'model-wait-finished'")),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                assert_eq!(fixture_tool_result(&body, "panel-job")["is_error"], false);
                assert_eq!(fixture_tool_result(&body, "blocking-job")["is_error"], false);
                if browser_fixture.is_some() {
                    return write_managed_fixture(socket, MANAGED_MODEL_REPLY);
                }
                let (id, blocking) = job_ids()?;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("model-wait", "job_output", json!({"job_id":blocking,"wait":true,"timeout_ms":20_000})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                assert!(fixture_tool_result(&body, "model-wait").to_string().contains("model-wait-finished"));
                assert!(body["messages"].to_string().contains(&format!("background job {id} ")),
                    "the human stop must deliver a completion notice");
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("model-read", "job_output", json!({"job_id":id})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                assert!(fixture_tool_result(&body, "model-read").to_string().contains("job-panel-observed-first"));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let run = scope.spawn(|| {
                dshr_agent_core::run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: owner.into(),
                        prompt: "Exercise the original session job panel.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    |recorded, locked| {
                        children.resolve_preset(&home, &workspace, owner, recorded, locked)
                    },
                    &Cancellation::with_timeout(Duration::from_secs(45))?,
                    &mut |_| Ok(()),
                    None,
                )
            });
            if let Some(locator) = &browser_fixture {
                assert_eq!(run.join().unwrap()?, TurnOutcome::Completed);
                server.join().unwrap()?;
                let browser = window(owner)?;
                let (job, _) = job_ids()?;
                fs::write(locator, browser.url.as_str())?;
                let deadline = Instant::now() + Duration::from_secs(180);
                while Instant::now() < deadline {
                    if store
                        .committed_log(&workspace, owner)?
                        .events()
                        .iter()
                        .any(|event| {
                            event["type"] == "job/settled"
                                && event["data"]["jobId"] == job
                                && event["data"]["status"] == "killed"
                                && event["data"]["detail"]
                                    .as_str()
                                    .is_some_and(|reason| reason.contains("cancelled by the user"))
                        })
                    {
                        thread::sleep(Duration::from_secs(4));
                        return browser.close();
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "browser did not stop the fixture job",
                ));
            }
            let observed = (|| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !store
                    .committed_log(&workspace, owner)?
                    .events()
                    .iter()
                    .any(|event| {
                        event["type"] == "tool/call" && event["data"]["callId"] == "model-wait"
                    })
                {
                    assert!(Instant::now() < deadline, "model wait did not start");
                    thread::sleep(Duration::from_millis(20));
                }
                let (job, blocking) = job_ids()?;
                // Ensure job control is responsive while the worker's main pipe
                // is occupied by the model's independent wait.
                panel
                    .as_ref()
                    .expect("API fixture")
                    .exercise_with_endpoint(
                        "jobs-while-model-waits",
                        Some(owner),
                        Some(&json!({"jobId":job,"blockingId":blocking}).to_string()),
                    )?;
                assert!(
                    !store
                        .committed_log(&workspace, owner)?
                        .events()
                        .iter()
                        .any(|event| {
                            event["type"] == "tool/result"
                                && event["data"]["message"]["toolCallId"] == "model-wait"
                        }),
                    "the job panel must finish while the model's independent wait remains active"
                );
                Ok::<_, io::Error>(())
            })();
            fs::write(&release, "")?;
            observed?;
            assert_eq!(run.join().unwrap()?, TurnOutcome::Completed);
            server.join().unwrap()
        });
        if let Some(panel) = panel {
            panel.close()?;
        }
        driven?;
        if browser_fixture.is_some() {
            return Ok(());
        }
        let stranger = window(neighbor)?;
        stranger.exercise_with_endpoint(
            "jobs-other-session",
            Some(neighbor),
            Some(&job_ids()?.0),
        )?;
        stranger.close()?;
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked Windows Desktop, loopback access and a desktop window"]
    fn installed_desktop_switches_between_live_manual_sessions() -> io::Result<()> {
        let desktop = env::var_os("DSHR_TEST_BACKGROUND_DESKTOP")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .ok_or_else(|| {
                io::Error::other("set DSHR_TEST_BACKGROUND_DESKTOP to the desktop exe")
            })?;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let first_workspace = root.path().join("workspace-first");
        let second_workspace = root.path().join("workspace-second");
        for workspace in [&first_workspace, &second_workspace] {
            fs::create_dir(workspace)?;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let first = "manual-first";
        let second = "manual-second";
        for (workspace, id, title, permission) in [
            (
                &second_workspace,
                second,
                "Second workspace session",
                "workspace-write",
            ),
            (
                &first_workspace,
                first,
                "First workspace session",
                "read-only",
            ),
        ] {
            store.set_agent_preset(workspace, id, "standard", false)?;
            store.set_permission(workspace, id, permission)?;
            store.rename(workspace, id, title, 80)?;
        }
        let mut desktop = DesktopFixture(
            Command::new(desktop)
                .current_dir(&first_workspace)
                .env("DSHR_DESKTOP_HOME", &home)
                .env_remove("DSHR_DESKTOP_SCRIPT")
                .spawn()?,
        );
        let gate = root.path().join("release-manual-stream.txt");
        let second_gate = root.path().join("finish-second-offscreen.txt");
        eprintln!("isolated desktop PID {}", desktop.0.id());

        let request = || {
            authenticated_fixture_request_with_timeout(
                &listener,
                "/desktop-settings/v1/messages",
                "x-api-key",
                "synthetic-desktop-settings-fixture",
                Duration::from_secs(180),
            )
        };
        let (first_socket, body) = request()?;
        assert!(
            body.to_string()
                .contains("Start the first live manual session.")
        );
        let call = "manual-switch-approval";
        let prefix = "First manual stream prefix.";
        let continuation = " First manual stream continued.";
        let stream = managed_tool_calls_with_text(
            &[(
                call,
                "write",
                json!({
                    "file_path":"manual-switch-must-not-write.txt",
                    "content":"isolated fixture only",
                    "justification":"Check the same approval after manual session switches",
                    "sandbox_permissions":"workspace-write"
                }),
            )],
            &[prefix, continuation],
        );
        let split = stream
            .match_indices("event: content_block_delta")
            .nth(1)
            .expect("second text frame")
            .0;
        let first_stream = ManagedFixtureStream::start(first_socket, stream, split)?;
        eprintln!(
            "with the first prefix visible, switch workspace and send Start the second manual session."
        );

        let (second_socket, body) = request()?;
        let second_request = body.to_string();
        assert!(second_request.contains("Start the second manual session."));
        assert!(!second_request.contains(prefix));
        let second_stream = MANAGED_MODEL_REPLY.replace(
            "Managed connection confirmed.",
            "The second manual session completed.",
        );
        let second_split = second_stream
            .find("event: message_delta")
            .expect("end turn frame");
        let second_stream =
            ManagedFixtureStream::start(second_socket, second_stream, second_split)?;
        eprintln!(
            "switch back to the first workspace while both turns run, then create {}",
            second_gate.display()
        );
        wait_for_desktop_gate(&mut desktop.0, &second_gate)?;
        second_stream.finish()?;
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let log = store.committed_log(&second_workspace, second)?;
            if log.events().iter().any(|event| event["type"] == "turn/end") {
                assert_eq!(
                    log.events().last().unwrap()["data"]["reason"]["kind"],
                    "completed"
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "second turn did not finish while the first was streaming",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }
        eprintln!(
            "return to the second workspace to see the completed history, then create {}",
            gate.display()
        );
        wait_for_desktop_gate(&mut desktop.0, &gate)?;
        first_stream.finish()?;
        eprintln!(
            "check the first session's waiting indicator and pending approval, then stop the first turn"
        );
        let deadline = Instant::now() + Duration::from_secs(180);
        let log = loop {
            let log = store.committed_log(&first_workspace, first)?;
            if log.events().iter().any(|event| event["type"] == "turn/end") {
                break log;
            }
            if Instant::now() >= deadline || desktop.0.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "desktop fixture did not stop its first manual turn",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        };
        let events = log.events();
        let stream_text = format!("{prefix}{continuation}");
        assert!(events.iter().any(|event| {
            event["type"] == "assistant/message"
                && event["data"]["message"]["content"]
                    .as_array()
                    .is_some_and(|content| content.iter().any(|part| part["text"] == stream_text))
        }));
        let asked = events
            .iter()
            .find(|event| event["type"] == "approval/asked" && event["data"]["callId"] == call)
            .expect("the first session's approval");
        let decisions = events
            .iter()
            .filter(|event| {
                event["type"] == "approval/decided" && event["data"]["id"] == asked["data"]["id"]
            })
            .collect::<Vec<_>>();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0]["data"]["outcome"], "cancelled");
        assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "aborted");
        let second_log = store.committed_log(&second_workspace, second)?;
        assert_eq!(
            second_log.events().last().unwrap()["data"]["reason"]["kind"],
            "completed"
        );
        assert!(!serde_json::to_string(second_log.events())?.contains(call));
        assert!(
            !first_workspace
                .join("manual-switch-must-not-write.txt")
                .exists()
        );
        let failure_prompt = "Check recovery after switching sessions.";
        eprintln!("manual-session stop verified; send {failure_prompt} in the first session");
        let send_failure = |mut socket: TcpStream, body: Value| -> io::Result<()> {
            let messages = body["messages"].to_string();
            assert!(messages.contains(failure_prompt));
            assert!(!messages.contains("Start the second manual session."));
            let error = r#"{"error":{"message":"isolated continuation fixture failure"}}"#;
            write!(
                socket,
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nContent-Type: application/json\r\nRetry-After: 1\r\nConnection: close\r\n\r\n{error}",
                error.len()
            )
        };
        let (socket, body) = request()?;
        send_failure(socket, body)?;
        let deadline = Instant::now() + Duration::from_secs(100);
        while store
            .history(&first_workspace, first)?
            .retryable_failure
            .is_none()
        {
            if Instant::now() >= deadline || desktop.0.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "the first turn did not reach a retryable failure",
                ));
            }
            match authenticated_fixture_request_with_timeout(
                &listener,
                "/desktop-settings/v1/messages",
                "x-api-key",
                "synthetic-desktop-settings-fixture",
                Duration::from_millis(250),
            ) {
                Ok((socket, body)) => send_failure(socket, body)?,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        eprintln!(
            "retryable failure committed; switch to the second session and back, then continue generation in the first session"
        );
        let (socket, body) = request()?;
        let messages = body["messages"].to_string();
        assert_eq!(messages.matches(failure_prompt).count(), 1);
        assert!(!messages.contains("Start the second manual session."));
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "The original session continued after failure.",
            ),
        )?;
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let first_log = store.committed_log(&first_workspace, first)?;
            if first_log.events().last().is_some_and(|event| {
                event["type"] == "turn/end" && event["data"]["reason"]["kind"] == "completed"
            }) {
                assert!(first_log.events().iter().any(|event| {
                    event["type"] == "user/message" && event["data"]["source"]["kind"] == "retry"
                }));
                assert_eq!(
                    store.committed_log(&second_workspace, second)?.events(),
                    second_log.events()
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "the continued first turn did not complete",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }
        eprintln!("manual-session stop and continuation verified; close the isolated desktop");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(exit) = desktop.0.try_wait()? {
                assert!(exit.success(), "isolated desktop closed with {exit}");
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("desktop fixture window was not closed"));
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    #[test]
    #[ignore = "requires the locked Windows Desktop, PowerShell, loopback access and a desktop window"]
    fn installed_desktop_reattaches_to_offscreen_job_approval() -> io::Result<()> {
        let desktop = env::var_os("DSHR_TEST_BACKGROUND_DESKTOP")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .ok_or_else(|| {
                io::Error::other("set DSHR_TEST_BACKGROUND_DESKTOP to the desktop exe")
            })?;
        let root = private_ptc_fixture()?;
        let workspace = root.path().join("workspace");
        let home = root.path().join("desktop");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let owner = "wake-owner";
        let neighbor = "wake-neighbor";
        for (session, title, preset) in [
            (neighbor, "Neighbor session", "workspace-write"),
            (owner, "Background job owner", "read-only"),
        ] {
            store.set_agent_preset(&workspace, session, "standard", false)?;
            store.set_permission(&workspace, session, preset)?;
            store.rename(&workspace, session, title, 80)?;
        }
        let neighbor_before = store.committed_log(&workspace, neighbor)?.events().to_vec();
        let approval_target = workspace.join("approval-must-not-write.txt");
        let gate = workspace.join("release-wake.txt");

        let mut desktop = DesktopFixture(
            Command::new(desktop)
                .current_dir(&workspace)
                .env("DSHR_DESKTOP_HOME", &home)
                .env_remove("DSHR_DESKTOP_SCRIPT")
                .spawn()?,
        );
        eprintln!("isolated desktop PID {}", desktop.0.id());
        eprintln!(
            "release gate after selecting Neighbor session: {}",
            gate.display()
        );

        let initial = "Start the waiting PowerShell job.";
        let (socket, body) = authenticated_fixture_request_with_timeout(
            &listener,
            "/desktop-settings/v1/messages",
            "x-api-key",
            "synthetic-desktop-settings-fixture",
            Duration::from_secs(180),
        )?;
        assert_eq!(body["model"], "deepseek-flash");
        assert!(body.to_string().contains(initial));
        let tool = "start-offscreen-wake";
        write_managed_fixture(
            socket,
            &managed_tool_calls(&[(
                tool,
                "pwsh",
                json!({
                    "command":"while (!(Test-Path -LiteralPath 'release-wake.txt')) { Start-Sleep -Milliseconds 40 }; Write-Output 'offscreen-wake-output'",
                    "description":"Wait for the isolated wake gate",
                    "run_in_background":true
                }),
            )]),
        )?;
        let (socket, body) = managed_model_request(&listener)?;
        assert_eq!(fixture_tool_result(&body, tool)["is_error"], false);
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "The background job is waiting for its gate.",
            ),
        )?;

        let deadline = Instant::now() + Duration::from_secs(180);
        while !gate.is_file() {
            if Instant::now() >= deadline || desktop.0.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "desktop fixture did not release its job gate",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }
        let (socket, body) = managed_model_request(&listener)?;
        let encoded = body.to_string();
        assert!(encoded.contains(initial));
        assert!(encoded.contains("offscreen-wake-output"));
        assert!(!encoded.contains("approval-must-not-write.txt"));
        let call = "offscreen-approval";
        write_managed_fixture(
            socket,
            &managed_tool_calls(&[(
                call,
                "write",
                json!({
                    "file_path":"approval-must-not-write.txt",
                    "content":"isolated fixture only",
                    "justification":"Check the approval when returning to the original session",
                    "sandbox_permissions":"workspace-write"
                }),
            )]),
        )?;
        eprintln!("return to Background job owner, inspect the pending card, then stop the turn");

        let deadline = Instant::now() + Duration::from_secs(180);
        let log = loop {
            let log = store.committed_log(&workspace, owner)?;
            if log
                .events()
                .iter()
                .any(|event| event["type"] == "turn/end" && event["data"]["turn"] == 2)
            {
                break log;
            }
            if Instant::now() >= deadline || desktop.0.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "desktop fixture did not stop the second turn",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        };
        let events = log.events();
        let asked = events
            .iter()
            .filter(|event| event["type"] == "approval/asked" && event["data"]["callId"] == call)
            .collect::<Vec<_>>();
        assert_eq!(asked.len(), 1);
        let decisions = events
            .iter()
            .filter(|event| {
                event["type"] == "approval/decided" && event["data"]["id"] == asked[0]["data"]["id"]
            })
            .collect::<Vec<_>>();
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0]["data"]["outcome"], "cancelled");
        assert!(decisions[0]["seq"].as_u64() > asked[0]["seq"].as_u64());
        assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "aborted");
        assert!(!approval_target.exists());
        assert_eq!(
            store.committed_log(&workspace, neighbor)?.events(),
            neighbor_before
        );
        eprintln!("verified one stopped approval, the original owner log and untouched neighbor");
        eprintln!("close the isolated desktop after confirming the original card was withdrawn");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(exit) = desktop.0.try_wait()? {
                assert!(exit.success(), "isolated desktop closed with {exit}");
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("desktop fixture window was not closed"));
            }
            thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_powershell_job_wakes_its_idle_owner() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let owner = "job-wake-owner";
        let quiet = "quiet-job-owner";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let catalog = home.join(crate::delegation_preferences::FILE);
        let mut snapshot: Value = serde_json::from_slice(&fs::read(&catalog)?)?;
        snapshot["presets"]["standard"]["shell"]["mounts"]["tool-jobs"]["maxConsecutiveWakes"] =
            json!(1);
        snapshot["presets"]["ptc"]["shell"]["mounts"]["tool-jobs"]["completionDelivery"] =
            json!("quiet");
        fs::write(&catalog, serde_json::to_vec(&snapshot)?)?;
        let store = InteractiveSessions::open(&data)?;
        for (id, preset) in [(owner, "standard"), (quiet, "ptc")] {
            store.set_agent_preset(&workspace, id, preset, false)?;
            store.set_permission(&workspace, id, "workspace-write")?;
        }
        let (send_wake, wakes) = async_channel::unbounded();
        let children = ChildTurns::default().with_job_wakes(send_wake);
        let drive = |id: &str, prompt: &str, wake: Option<&str>| {
            let turn = InteractiveTurn {
                data_dir: data.clone(),
                dsh_home: home.clone(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: prompt.into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                submitted_prompt: None,
                managed_provider_home: Some(home.join("official-desktop")),
                desktop_image_runtime: None,
                scripted_model: None,
                allowed_tools: crate::child_turns::allowed_tools(),
            };
            let resolve = |recorded: Option<&str>, locked| {
                children.resolve_preset(&home, &workspace, id, recorded, locked)
            };
            let cancellation = Cancellation::with_timeout(Duration::from_secs(35))?;
            let outcome = if let Some(notice) = wake {
                dshr_agent_core::run_interactive_job_wake(
                    turn,
                    notice,
                    resolve,
                    &cancellation,
                    &mut |_| Ok(()),
                    None,
                )
            } else {
                dshr_agent_core::run_interactive_turn_with_preset(
                    turn,
                    resolve,
                    &cancellation,
                    &mut |_| Ok(()),
                    None,
                )
            }?;
            assert_eq!(outcome, TurnOutcome::Completed);
            Ok::<_, io::Error>(())
        };
        let run = |id: &str,
                   prompt: &str,
                   wake: Option<&str>,
                   model: &(dyn Fn() -> io::Result<()> + Sync)| {
            thread::scope(|scope| {
                let server = scope.spawn(model);
                drive(id, prompt, wake)?;
                server.join().unwrap()
            })
        };
        let command = |gate: &str| {
            format!(
                "while (!(Test-Path -LiteralPath '{gate}')) {{ Start-Sleep -Milliseconds 40 }}; Write-Output 'fixture-complete'"
            )
        };
        let job_args = |gate| json!({"command":command(gate), "description":"Wait for a fixture gate", "run_in_background":true});
        let job_id = |session: &str, gate: &str| -> io::Result<String> {
            let log = store.committed_log(&workspace, session)?;
            Ok(log
                .events()
                .iter()
                .find(|event| {
                    event["type"] == "job/registered" && event["data"]["label"] == command(gate)
                })
                .expect("registered original job")["data"]["jobId"]
                .as_str()
                .unwrap()
                .into())
        };
        let release = |session: &str, gate: &str, id: &str| -> io::Result<()> {
            fs::write(workspace.join(gate), "")?;
            let deadline = Instant::now() + Duration::from_secs(8);
            while !store
                .committed_log(&workspace, session)?
                .events()
                .iter()
                .any(|event| {
                    event["type"] == "job/settled"
                        && event["data"]["jobId"] == id
                        && event["data"]["status"] == "completed"
                })
            {
                assert!(Instant::now() < deadline, "job {id} did not settle");
                thread::sleep(Duration::from_millis(40));
            }
            Ok(())
        };
        let receive_wake = || {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                if let Ok(wake) = wakes.try_recv() {
                    return wake;
                }
                assert!(Instant::now() < deadline, "missing idle wake");
                thread::sleep(Duration::from_millis(25));
            }
        };
        let notice_count = |body: &Value, id: &str| {
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|message| message["content"].as_array().into_iter().flatten())
                .filter(|block| {
                    block["text"]
                        .as_str()
                        .is_some_and(|text| text.starts_with(&format!("background job {id} ")))
                })
                .count()
        };
        let queued_notice = |session: &str, id: &str, target: &str| -> io::Result<()> {
            let log = store.committed_log(&workspace, session)?;
            let prefix = format!("background job {id} ");
            assert!(
                log.events().iter().any(|event| {
                    event["type"] == "agent/inbox/spliced"
                        && event["data"]["target"] == target
                        && event["data"]["inserted"]
                            .as_array()
                            .is_some_and(|messages| {
                                messages.iter().any(|message| {
                                    message["content"][0]["text"]
                                        .as_str()
                                        .is_some_and(|text| text.starts_with(&prefix))
                                })
                            })
                }),
                "missing {target} completion for {id}"
            );
            Ok(())
        };
        run(owner, "Open three background jobs.", None, &|| {
            let (socket, _) = managed_model_request(&listener)?;
            write_managed_fixture(
                socket,
                &managed_tool_calls(&[
                    ("start-first", "pwsh", job_args("first.txt")),
                    ("start-second", "pwsh", job_args("second.txt")),
                    ("start-third", "pwsh", job_args("third.txt")),
                ]),
            )?;
            let (socket, body) = managed_model_request(&listener)?;
            for call in ["start-first", "start-second", "start-third"] {
                assert_eq!(fixture_tool_result(&body, call)["is_error"], false);
            }
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        let first = job_id(owner, "first.txt")?;
        let second = job_id(owner, "second.txt")?;
        let third = job_id(owner, "third.txt")?;
        release(owner, "first.txt", &first)?;
        let wake = receive_wake();
        assert_eq!(wake.session_id, owner);
        assert_eq!(wake.workspace, workspace);
        let log = store.committed_log(&workspace, owner)?;
        assert!(
            log.events()
                .iter()
                .any(|event| event["type"] == "agent/inbox/spliced"
                    && event["data"]["target"] == "next-turn"
                    && event["data"]["inserted"][0]["id"] == wake.notice_id)
        );
        run(owner, "", Some(&wake.notice_id), &|| {
            let (socket, body) = managed_model_request(&listener)?;
            assert_eq!(notice_count(&body, &first), 1, "{body}");
            write_managed_fixture(
                socket,
                &MANAGED_MODEL_REPLY.replace(
                    "Managed connection confirmed.",
                    "Automatic completion reply.",
                ),
            )
        })?;
        release(owner, "second.txt", &second)?;
        queued_notice(owner, &second, "next-step")?;
        assert!(wakes.try_recv().is_err(), "the wake limit was exceeded");
        run(owner, "Reset the wake allowance.", None, &|| {
            let (socket, body) = managed_model_request(&listener)?;
            assert_eq!(notice_count(&body, &second), 1);
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        release(owner, "third.txt", &third)?;
        let competing = receive_wake();
        queued_notice(owner, &third, "next-turn")?;
        run(
            owner,
            "Manual send while the wake is queued.",
            None,
            &|| {
                let (socket, body) = managed_model_request(&listener)?;
                assert_eq!(notice_count(&body, &third), 1);
                assert!(!body["messages"].to_string().contains("Manual send while"));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                let (socket, body) = managed_model_request(&listener)?;
                assert!(body["messages"].to_string().contains("Manual send while"));
                assert_eq!(notice_count(&body, &third), 1);
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            },
        )?;
        drive(owner, "", Some(&competing.notice_id))?;
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );

        run(quiet, "Start a quiet PTC job.", None, &|| {
            let (socket, _) = managed_model_request(&listener)?;
            let code = format!("return await tools.pwsh({})", job_args("quiet.txt"));
            write_managed_fixture(
                socket,
                &managed_tool_calls(&[(
                    "quiet-start",
                    "run_code",
                    json!({"code":code, "description":"Start PowerShell"}),
                )]),
            )?;
            let (socket, body) = managed_model_request(&listener)?;
            assert_eq!(fixture_tool_result(&body, "quiet-start")["is_error"], false);
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        let quiet_job = job_id(quiet, "quiet.txt")?;
        release(quiet, "quiet.txt", &quiet_job)?;
        queued_notice(quiet, &quiet_job, "next-step")?;
        assert!(
            wakes.try_recv().is_err(),
            "quiet completion woke its session"
        );
        run(quiet, "Read the quiet notice.", None, &|| {
            let (socket, body) = managed_model_request(&listener)?;
            assert_eq!(notice_count(&body, &quiet_job), 1);
            write_managed_fixture(socket, MANAGED_MODEL_REPLY)
        })?;
        let log = store.committed_log(&workspace, owner)?;
        let notices = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "tool-jobs"
            })
            .map(|event| event["seq"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(notices.len(), 3);
        let history = store.history(&workspace, owner)?;
        assert_eq!(history.job_notices.len(), notices.len());
        for (seq, expected_target) in notices.iter().zip(["nextTurn", "nextStep", "nextTurn"]) {
            let evidence = serde_json::to_value(&history.job_notices[seq])?;
            assert_eq!(evidence[expected_target]["contains"], true);
        }
        let quiet_history = store.history(&workspace, quiet)?;
        assert_eq!(quiet_history.job_notices.len(), 1);
        let quiet_evidence =
            serde_json::to_value(quiet_history.job_notices.values().next().unwrap())?;
        assert_eq!(quiet_evidence["nextStep"]["contains"], true);
        assert_eq!(quiet_evidence["nextTurn"]["contains"], false);
        assert!(history.surface.iter().any(|event| {
            event["data"]["message"]["content"]
                .to_string()
                .contains("Automatic completion reply.")
        }));
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_ptc_powershell_jobs_survive_desktop_turns() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        let owner = "ptc-job-owner";
        let neighbor = "ptc-job-neighbor";
        for id in [owner, neighbor] {
            store.set_agent_preset(&workspace, id, "ptc", false)?;
            store.set_permission(&workspace, id, "workspace-write")?;
        }
        let children = ChildTurns::default();
        let run = |id: &str,
                   call: &str,
                   code: &str,
                   expected: &str,
                   timeout: Option<u64>|
         -> io::Result<()> {
            thread::scope(|scope| {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let tools = body["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0]["name"], "run_code");
                    for name in ["pwsh", "job_list", "job_output", "job_kill"] {
                        assert!(
                            body["system"].to_string().contains(name),
                            "missing PTC SDK {name}"
                        );
                    }
                    let mut args = json!({"code":code, "description":"Use the original job SDK"});
                    if let Some(timeout) = timeout {
                        args["timeoutMs"] = json!(timeout);
                    }
                    write_managed_fixture(
                        socket,
                        &managed_tool_calls(&[(call, "run_code", args)]),
                    )?;
                    let start = Instant::now();
                    let (socket, body) = managed_model_request(&listener)?;
                    if timeout.is_some() {
                        assert!(start.elapsed() < Duration::from_secs(10));
                    }
                    let result = fixture_tool_result(&body, call);
                    assert_eq!(result["is_error"], timeout.is_some(), "{result}");
                    assert!(result["content"].to_string().contains(expected), "{result}");
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Exercise PowerShell jobs through the PTC SDK.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    |recorded, locked| {
                        children.resolve_preset(&home, &workspace, id, recorded, locked)
                    },
                    &Cancellation::with_timeout(Duration::from_secs(35))?,
                    &mut |_| Ok(()),
                    None,
                );
                let outcome = outcome?;
                server.join().unwrap()?;
                assert_eq!(outcome, TurnOutcome::Completed);
                Ok(())
            })
        };
        let completes = "while (!(Test-Path -LiteralPath 'release.txt')) { Start-Sleep -Milliseconds 40 }; Write-Output ('x' * 3000); Write-Output 'ptc-cross-turn-output'";
        let stops =
            "Start-Sleep -Seconds 45; Set-Content -LiteralPath 'too-late.txt' -Value 'unexpected'";
        run(
            owner,
            "start-jobs",
            &format!(
                r#"
            const start = command => tools.pwsh({{command, description:'Start PowerShell fixture', run_in_background:true}})
            const complete = await start({})
            const stop = await start({})
            if (complete.kind !== 'background' || stop.kind !== 'background' || complete.jobId === stop.jobId)
                throw Error(JSON.stringify({{complete, stop}}))
            return 'ptc-jobs-started'
        "#,
                json!(completes),
                json!(stops)
            ),
            "ptc-jobs-started",
            None,
        )?;
        let log = store.committed_log(&workspace, owner)?;
        let events = log.events();
        let id_for = |command| {
            let (registered, event) = events
                .iter()
                .enumerate()
                .find(|(_, event)| {
                    event["type"] == "job/registered" && event["data"]["label"] == command
                })
                .expect("original job registration");
            let tool_call = &event["data"]["toolCall"];
            assert_eq!(tool_call["rootCallId"], "start-jobs");
            assert!(events[..registered].iter().any(|event| {
                event["type"] == "tool/ptc-dispatch-start"
                    && event["data"]["subCallId"] == tool_call["callId"]
            }));
            assert!(events[registered + 1..].iter().any(|event| {
                event["type"] == "tool/ptc-dispatch"
                    && event["data"]["subCallId"] == tool_call["callId"]
                    && event["data"]["isError"] == false
            }));
            event["data"]["jobId"].clone()
        };
        let complete = id_for(completes);
        let stop = id_for(stops);
        let wait_for = |job: &Value, status| -> io::Result<()> {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                if store
                    .committed_log(&workspace, owner)?
                    .events()
                    .iter()
                    .any(|event| {
                        event["type"] == "job/settled"
                            && event["data"]["jobId"] == *job
                            && event["data"]["status"] == status
                    })
                {
                    return Ok(());
                }
                assert!(
                    Instant::now() < deadline,
                    "job {job} did not settle as {status}"
                );
                thread::sleep(Duration::from_millis(45));
            }
        };
        fs::write(workspace.join("release.txt"), "")?;
        wait_for(&complete, "completed")?;
        run(
            neighbor,
            "neighbor-jobs",
            &format!(
                r#"
            if ((await tools.job_list({{}})).length !== 0) throw Error('foreign jobs visible')
            const read = await tools.job_output({{job_id:{complete}}}).then(() => false, () => true)
            const kill = await tools.job_kill({{job_id:{stop}}}).then(() => false, () => true)
            if (!read || !kill) throw Error('foreign job accessible')
            return 'ptc-jobs-isolated'
        "#
            ),
            "ptc-jobs-isolated",
            None,
        )?;
        run(
            owner,
            "cancel-job-read",
            &format!(
                "return await tools.job_output({{job_id:{stop}, wait:true, timeout_ms:30_000}})"
            ),
            "timeout",
            Some(1_500),
        )?;
        run(
            owner,
            "resume-jobs",
            &format!(
                r#"
            const jobs = await tools.job_list({{}})
            if (!jobs.some(job => job.id === {stop} && job.status === 'running')) throw Error(JSON.stringify(jobs))
            const output = await tools.job_output({{job_id:{complete}, wait:true, timeout_ms:500}})
            if (!JSON.stringify(output).includes('ptc-cross-turn-output')) throw Error(JSON.stringify(output))
            const stopped = await tools.job_kill({{job_id:{stop}, reason:'end fixture'}})
            if (stopped.outcome !== 'cancellation-requested') throw Error(JSON.stringify(stopped))
            return 'ptc-jobs-resumed'
        "#
            ),
            "ptc-jobs-resumed",
            None,
        )?;
        wait_for(&stop, "killed")?;
        assert!(!workspace.join("too-late.txt").exists());
        Ok(())
    }

    fn fixture_tool_result<'a>(body: &'a Value, id: &str) -> &'a Value {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .find(|block| block["tool_use_id"] == id)
            .expect("fixture tool result")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, PowerShell and loopback access"]
    fn installed_ptc_preset_runs_original_powershell_with_native_approval() -> io::Result<()> {
        use dshr_agent_core::{
            ApprovalDecision, ApprovalRequest, run_interactive_turn_with_preset,
        };
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let nested = workspace.join("nested");
        fs::create_dir_all(&nested)?;
        let data = home.join("sessions");
        let id = "ptc-pwsh";
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        let turn = || InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: "Run the nested PowerShell fixture.".into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: None,
            submitted_prompt: None,
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: None,
            scripted_model: None,
            allowed_tools: crate::child_turns::allowed_tools(),
        };
        let resolve = |recorded: Option<&str>, locked| {
            children.resolve_preset(&home, &workspace, id, recorded, locked)
        };
        let denied = "Set-Content -LiteralPath 'nested-denied.txt' -Value 'denied'";
        let approved = "Set-Content -LiteralPath 'nested-approved.txt' -Value 'ptc-approved'";
        let mut approvals = Vec::new();
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request(&listener)?;
                let names: Vec<_> = body["tools"].as_array().unwrap().iter().map(|tool| &tool["name"]).collect();
                assert_eq!(names, [&json!("run_code")]);
                assert!(body["system"].to_string().contains("pwsh"));
                let code = format!(r#"
                    const shell = (command, extra) => tools.pwsh({{ command, description: 'PowerShell fixture', workdir: 'nested', ...extra }})
                    const request = {{ sandbox_permissions: 'workspace-write', justification: 'Write one fixture' }}
                    const [foreground, denied] = await Promise.all([shell("Write-Output 'nested-pwsh-output'; (Get-Location).Path"),
                        shell({}, request).then(() => false, e => String(e).includes('rejected'))])
                    if (!denied || !JSON.stringify(foreground).includes('nested-pwsh-output')) throw Error(JSON.stringify({{foreground, denied}}))
                    await shell({}, request)
                    await shell("Set-Content -LiteralPath 'nested-after-approval.txt' -Value 'must stay read-only'").catch(() => {{}})
                    await shell("Write-Output 'nested-shell-stdout'; exit 9")
                    return {{foreground, approved: 'nested-pwsh-approved'}}
                "#, json!(denied), json!(approved));
                write_managed_fixture(socket, &managed_tool_calls(&[("nested-shell", "run_code", json!({"code":code,"description":"Use the PowerShell SDK"}))]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let result = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .find(|block| block["tool_use_id"] == "nested-shell").expect("nested shell result");
                assert_eq!(result["is_error"], false, "{result}");
                let content = result["content"].to_string();
                assert!(content.contains("nested-pwsh-approved") && content.contains("nested"), "{content}");
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = run_interactive_turn_with_preset(
                turn(),
                resolve,
                &Cancellation::with_timeout(Duration::from_secs(35))?,
                &mut |_| Ok(()),
                Some(&mut |request: ApprovalRequest<'_>, _| {
                    assert_eq!(request.session, id);
                    assert_eq!(request.path, nested);
                    assert_eq!(request.mode.name(), "workspace-write");
                    assert!(request.call.id.starts_with("nested-shell:ptc:"));
                    assert!(!nested.join("nested-approved.txt").exists());
                    let command = request.command.unwrap().to_owned();
                    approvals.push(command.clone());
                    if command == denied {
                        ApprovalDecision::Reject
                    } else {
                        assert_eq!(command, approved);
                        ApprovalDecision::AllowOnce
                    }
                }),
            );
            let outcome = outcome?;
            server.join().unwrap()?;
            assert_eq!(outcome, TurnOutcome::Completed);
            Ok(())
        })?;
        assert_eq!(approvals, [denied, approved]);
        assert!(!nested.join("nested-denied.txt").exists());
        assert!(!nested.join("nested-after-approval.txt").exists());
        assert_eq!(
            fs::read_to_string(nested.join("nested-approved.txt"))?.trim(),
            "ptc-approved"
        );
        let log = store.committed_log(&workspace, id)?;
        let events = log.events();
        let exit = events
            .iter()
            .find(|event| {
                event["type"] == "tool/ptc-dispatch"
                    && event["data"]["arguments"]["command"]
                        == "Write-Output 'nested-shell-stdout'; exit 9"
            })
            .expect("nested PowerShell exit");
        crate::conversation::assert_native_terminal_card(
            events,
            &store.history(&workspace, id)?,
            exit["data"]["subCallId"].as_str().unwrap(),
            &nested,
            "退出码 9",
            &["nested-shell-stdout"],
        );
        for (command, outcome) in [(denied, "rejected"), (approved, "allowed-once")] {
            let start = events
                .iter()
                .position(|event| {
                    event["type"] == "tool/ptc-dispatch-start"
                        && event["data"]["arguments"]["command"] == command
                })
                .expect("PowerShell start");
            let call = &events[start]["data"]["subCallId"];
            let asked = events
                .iter()
                .position(|event| {
                    event["type"] == "approval/asked" && event["data"]["callId"] == *call
                })
                .expect("PowerShell approval");
            let decision = events
                .iter()
                .position(|event| {
                    event["type"] == "approval/decided"
                        && event["data"]["id"] == events[asked]["data"]["id"]
                        && event["data"]["outcome"] == outcome
                })
                .expect("PowerShell approval decision");
            let settled = events
                .iter()
                .position(|event| {
                    event["type"] == "tool/ptc-dispatch" && event["data"]["subCallId"] == *call
                })
                .expect("PowerShell settlement");
            assert!(start < asked && asked < decision && decision < settled);
            if outcome == "rejected" {
                assert_eq!(
                    events[settled]["data"]["error"]["code"],
                    "SANDBOX_ESCALATION_REJECTED"
                );
            }
        }
        store.set_permission(&workspace, id, "workspace-write")?;
        let cancellation = Cancellation::with_timeout(Duration::from_secs(35))?;
        let started = nested.join("ptc-shell.pid");
        let survived = nested.join("ptc-shell-survived.txt");
        let pid = thread::scope(|scope| -> io::Result<u32> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, _) = managed_model_request(&listener)?;
                let arguments = json!({
                    "command": "Set-Content -LiteralPath 'ptc-shell.pid' -Value $PID -NoNewline; Start-Sleep -Seconds 22; Set-Content -LiteralPath 'ptc-shell-survived.txt' -Value 'unexpected'",
                    "description": "Wait for cancellation", "workdir": "nested"
                });
                let code = format!("return await tools.pwsh({arguments});");
                write_managed_fixture(socket, &managed_tool_calls(&[("cancel-ptc-shell", "run_code",
                    json!({"code":code, "description":"Wait for cancellation"}))]))
            });
            let interrupt = scope.spawn(|| -> io::Result<u32> {
                let deadline = Instant::now() + Duration::from_secs(15);
                while Instant::now() < deadline {
                    if let Ok(value) = fs::read_to_string(&started)
                        && let Ok(pid) = value.trim().parse::<u32>()
                    {
                        cancellation.cancel();
                        return Ok(pid);
                    }
                    thread::sleep(Duration::from_millis(30));
                }
                cancellation.cancel();
                Err(io::Error::other(
                    "PTC PowerShell cancellation fixture did not start",
                ))
            });
            let outcome = run_interactive_turn_with_preset(
                turn(),
                resolve,
                &cancellation,
                &mut |_| Ok(()),
                None,
            );
            server.join().unwrap()?;
            let pid = interrupt.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Aborted);
            Ok(pid)
        })?;
        let process = Command::new("tasklist.exe")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()?;
        assert!(process.status.success());
        assert!(!String::from_utf8_lossy(&process.stdout).contains(&format!(",\"{pid}\",")));
        assert!(!survived.exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_standard_preset_switches_to_the_official_web_api() -> io::Result<()> {
        verify_installed_web_api("standard")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, ConPTY and loopback access"]
    fn installed_minimal_preset_persists_powershell_between_turns() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir_all(workspace.join("nested"))?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        prepare_catalog(&home, &Cancellation::default())?;
        let store = InteractiveSessions::open(&data)?;
        let children = ChildTurns::default();
        let run = |id: &str, cancellation: &Cancellation| {
            dshr_agent_core::run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Run one persistent shell command.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: crate::child_turns::allowed_tools(),
                },
                |recorded, locked| children.resolve_preset(&home, &workspace, id, recorded, locked),
                cancellation,
                &mut |_| Ok(()),
                None,
            )
        };
        let execute = |id: &str, command: &str, expected: &[&str]| -> io::Result<()> {
            thread::scope(|scope| -> io::Result<()> {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let tools = body["tools"].as_array().unwrap();
                    let shell = tools
                        .iter()
                        .find(|tool| tool["name"] == "pwsh")
                        .expect("original persistent PowerShell");
                    assert!(shell["input_schema"]["properties"]["command"].is_object());
                    assert!(
                        shell["input_schema"]["properties"]
                            .get("description")
                            .is_none()
                    );
                    assert!(tools.iter().all(|tool| tool["name"] != "job_list"));
                    let call = format!("minimal-{}", expected[0]);
                    write_managed_fixture(
                        socket,
                        &managed_tool_calls(&[(&call, "pwsh", json!({"command":command}))]),
                    )?;
                    let (socket, body) = managed_model_request(&listener)?;
                    let result = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .flat_map(|message| message["content"].as_array().into_iter().flatten())
                        .find(|block| block["tool_use_id"] == call)
                        .expect("original persistent shell result");
                    assert_eq!(result["is_error"], false, "{result}");
                    let output = result["content"].to_string();
                    for text in expected {
                        assert!(output.contains(text), "missing {text} in {output}");
                    }
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = run(id, &Cancellation::with_timeout(Duration::from_secs(35))?);
                server.join().unwrap()?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })
        };
        for id in ["persistent-root", "persistent-neighbor"] {
            store.set_agent_preset(&workspace, id, "minimal", false)?;
            store.set_permission(&workspace, id, "read-only")?;
        }
        execute(
            "persistent-root",
            "Set-Location -LiteralPath 'nested'; $env:DSHR_PTY_TEST = 'kept'; Write-Output 'setup-ok'",
            &["setup-ok"],
        )?;
        execute(
            "persistent-neighbor",
            "if ($env:DSHR_PTY_TEST -or (Get-Location).Path.EndsWith('nested')) { throw 'wrong session state' }; Write-Output 'isolated-ok'",
            &["isolated-ok"],
        )?;
        execute(
            "persistent-root",
            "if ($env:DSHR_PTY_TEST -ne 'kept') { throw 'state lost' }; Set-Content -LiteralPath 'blocked.txt' -Value 'denied' -ErrorAction SilentlyContinue; Write-Output '状态保留'; (Get-Location).Path",
            &["状态保留", "nested"],
        )?;
        assert!(!workspace.join("nested/blocked.txt").exists());
        store.set_permission_before_mode_change(
            &workspace,
            "persistent-root",
            "workspace-write",
            |session| children.close_session_shell(session),
        )?;
        execute(
            "persistent-root",
            "if ($env:DSHR_PTY_TEST -or (Get-Location).Path.EndsWith('nested')) { throw 'state survived reset' }; Set-Content -LiteralPath 'authorized.txt' -Value 'written'; Write-Output 'reset-ok'",
            &["reset-ok"],
        )?;
        assert_eq!(
            fs::read_to_string(workspace.join("authorized.txt"))?.trim(),
            "written"
        );
        let cancellation = Cancellation::with_timeout(Duration::from_secs(30))?;
        let process_id = workspace.join("persistent.pid");
        let later = workspace.join("persistent-after-stop.txt");
        let pid = thread::scope(|scope| -> io::Result<u32> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, _) = managed_model_request(&listener)?;
                write_managed_fixture(socket, &managed_tool_calls(&[("persistent-cancel", "pwsh", json!({"command":
                    "$env:DSHR_PTY_TEST = 'must-be-reset'; Set-Content -LiteralPath 'persistent.pid' -Value $PID -NoNewline; Start-Sleep -Seconds 20; Set-Content -LiteralPath 'persistent-after-stop.txt' -Value 'unexpected'"}))]))
            });
            let stop = scope.spawn(|| -> io::Result<u32> {
                let deadline = Instant::now() + Duration::from_secs(14);
                while Instant::now() < deadline {
                    if let Ok(value) = fs::read_to_string(&process_id)
                        && let Ok(pid) = value.trim().parse()
                    {
                        cancellation.cancel();
                        return Ok(pid);
                    }
                    thread::sleep(Duration::from_millis(30));
                }
                cancellation.cancel();
                Err(io::Error::other(
                    "persistent PowerShell did not start the cancellation fixture",
                ))
            });
            let outcome = run("persistent-root", &cancellation);
            server.join().unwrap()?;
            let pid = stop.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Aborted);
            Ok(pid)
        })?;
        let process_is_running = |pid| -> io::Result<bool> {
            let process = Command::new("tasklist.exe")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()?;
            assert!(process.status.success());
            Ok(String::from_utf8_lossy(&process.stdout).contains(&format!(",\"{pid}\",")))
        };
        assert!(!process_is_running(pid)?);
        assert!(!later.exists());
        execute(
            "persistent-root",
            "if ($env:DSHR_PTY_TEST) { throw 'state survived cancel' }; Set-Content -LiteralPath 'idle.pid' -Value $PID -NoNewline; Write-Output 'cancel-reset-ok'",
            &["cancel-reset-ok"],
        )?;
        let idle_pid: u32 = fs::read_to_string(workspace.join("idle.pid"))?
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        assert!(process_is_running(idle_pid)?);
        drop(children);
        assert!(!process_is_running(idle_pid)?);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_ptc_preset_switches_to_the_official_web_api() -> io::Result<()> {
        verify_installed_web_api("ptc")
    }

    fn verify_installed_web_api(preset: &str) -> io::Result<()> {
        let ptc = preset == "ptc";
        let root = if ptc {
            private_ptc_fixture()?
        } else {
            tempfile::tempdir()?
        };
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "desktop-web-api";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let base = format!("http://{}", listener.local_addr()?);
        let model = format!("{base}/desktop-settings");
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, preset, false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        let question = "用网页查找中文资料，再读取来源。";
        let requested = "https://fixture.test/page";
        let query = json!({"queries":["会话资料"]});
        let page = json!({"url":requested});
        for (phase, inherit) in [
            ("provider-web-api-configure", false),
            ("provider-web-api-inherit", true),
        ] {
            let settings = FixtureHost::start(&home, None)?;
            settings.exercise_with_endpoint(phase, None, Some(&model))?;
            settings.close()?;
            prepare_catalog(&home, &Cancellation::default())?;
            let resolved = children
                .resolve_preset(&home, &workspace, id, Some(preset), true)?
                .web
                .unwrap();
            assert!(resolved.config.uses_search_api() && resolved.config.uses_fetch_api());
            assert!(!resolved.config.uses_messages_search());
            let api = resolved.config.api.as_ref().unwrap();
            if inherit {
                assert!(api["searchBaseURL"].is_null() && api["fetchBaseURL"].is_null());
            } else {
                assert_eq!(api["searchBaseURL"], format!("{base}/desktop-api-search"));
                assert_eq!(api["fetchBaseURL"], format!("{base}/desktop-api-fetch"));
            }
            let catalog = fs::read_to_string(home.join(crate::delegation_preferences::FILE))?;
            assert!(!catalog.contains("synthetic-desktop-api-"));
            let sequence = if inherit { "inherited" } else { "separate" };
            let search_id = format!("search-{sequence}");
            let fetch_id = format!("fetch-{sequence}");
            thread::scope(|scope| -> io::Result<()> {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let tools = body["tools"].as_array().unwrap();
                    let calls = if ptc {
                        assert_eq!(tools.len(), 1);
                        assert_eq!(tools[0]["name"], "run_code");
                        let code = format!("const search = await tools.web_search({query}); const doc = await tools.web_fetch({page}); return {{sources:search.sources, page:doc.body.content}};");
                        vec![(search_id.as_str(), "run_code", json!({"code":code,"description":"Search and read the source"}))]
                    } else {
                        for name in ["web_search", "web_fetch"] {
                            assert!(tools.iter().any(|tool| tool["name"] == name));
                        }
                        vec![(search_id.as_str(), "web_search", query.clone()), (fetch_id.as_str(), "web_fetch", page.clone())]
                    };
                    write_managed_fixture(socket, &managed_tool_calls(&calls))?;
                    let title = format!("官方搜索结果 {sequence}");
                    let content = format!("官方下载正文 {sequence}");
                    for (capability, uri, result) in [
                        ("search", "/desktop-api-search/search", json!({"results":[{
                            "url":requested,"title":title,"snippet":"Search excerpt","date":null
                        }]})),
                        ("fetch", "/desktop-api-fetch/fetch", json!({"content":content})),
                    ] {
                        let inherited_uri = format!("/v1/tools/{capability}");
                        let auth = if inherit { "Bearer synthetic-desktop-settings-fixture".to_owned() }
                            else { format!("Bearer synthetic-desktop-api-{capability}-fixture") };
                        let (mut socket, body) = authenticated_fixture_request(&listener,
                            if inherit { &inherited_uri } else { uri }, "authorization", &auth)?;
                        if capability == "search" {
                            assert_eq!(body["query"], "会话资料");
                            assert_eq!(body["need_content"], false);
                            if inherit { assert!(body.get("ori_question").is_none()); }
                            else { assert_eq!(body["ori_question"], question); }
                        } else {
                            assert_eq!(body, page);
                        }
                        let result = result.to_string();
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{result}", result.len())?;
                    }
                    let (socket, body) = managed_model_request(&listener)?;
                    for (call_id, text) in [(&search_id, &title), (if ptc { &search_id } else { &fetch_id }, &content)] {
                        let result = body["messages"].as_array().unwrap().iter()
                            .flat_map(|message| message["content"].as_array().into_iter().flatten())
                            .find(|part| part["tool_use_id"] == call_id.as_str()).unwrap();
                        assert_eq!(result["is_error"], false, "{result}");
                        assert!(result["content"].to_string().contains(text.as_str()), "{result}");
                    }
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: question.into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    |recorded, locked| {
                        children.resolve_preset(&home, &workspace, id, recorded, locked)
                    },
                    &Cancellation::with_timeout(Duration::from_secs(35))?,
                    &mut |_| Ok(()),
                    None,
                );
                server.join().unwrap()?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })?;
        }
        let log = store.committed_log(&workspace, id)?;
        assert!(
            !log.events()
                .iter()
                .any(|event| event["type"] == "web/deepseek-search-llm-request")
        );
        assert!(
            !log.events()
                .iter()
                .any(|event| event.to_string().contains("synthetic-desktop-api-"))
        );
        Ok(())
    }

    fn verify_installed_web_search(preset: &str) -> io::Result<()> {
        let ptc = preset == "ptc";
        let root = if ptc {
            private_ptc_fixture()?
        } else {
            tempfile::tempdir()?
        };
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "desktop-web-search";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let base = format!("http://{}", listener.local_addr()?);
        let search_base = format!("{base}/desktop-web-search");
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint(
            "provider-web-search-configure",
            None,
            Some(&format!("{base}/desktop-settings")),
        )?;
        settings.close()?;
        prepare_catalog(&home, &Cancellation::default())?;
        let catalog = fs::read_to_string(home.join(crate::delegation_preferences::FILE))?;
        assert!(!catalog.contains("synthetic-desktop-web-search-fixture"));
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, preset, false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        let configured = children.resolve_preset(&home, &workspace, id, Some(preset), true)?;
        let search = configured
            .web
            .unwrap()
            .config
            .search
            .expect("missing original search provider");
        assert_eq!(search["baseURL"], search_base);
        assert_eq!(search["apiKeyEnv"], "DSHR_FIXTURE_WEB_SEARCH_KEY");
        let terms = ["查询一", "查询二"];
        let args = json!({"queries": terms});
        let run = |id: &str, prompt: &str| -> io::Result<TurnOutcome> {
            dshr_agent_core::run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: prompt.into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: crate::child_turns::allowed_tools(),
                },
                |recorded, locked| children.resolve_preset(&home, &workspace, id, recorded, locked),
                &Cancellation::with_timeout(Duration::from_secs(35))?,
                &mut |_| Ok(()),
                None,
            )
        };
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request(&listener)?;
                let tools = body["tools"].as_array().unwrap();
                assert!(body["system"].to_string().contains("web_search"));
                let call = if ptc {
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0]["name"], "run_code");
                    let code = format!("const pages = await tools.web_search({args}); return pages.sources;");
                    ("search-web", "run_code", json!({"code":code,"description":"Look up the fixture sources"}))
                } else {
                    assert!(tools.iter().any(|tool| tool["name"] == "web_search"));
                    ("search-web", "web_search", args.clone())
                };
                let mut calls = vec![call];
                if ptc {
                    calls.push(("direct-search", "web_search", args.clone()));
                }
                write_managed_fixture(socket, &managed_tool_calls(&calls))?;
                let mut observed = std::collections::BTreeSet::new();
                for _ in terms {
                    let (mut socket, body) = managed_fixture_request(
                        &listener, "/desktop-web-search/messages", "synthetic-desktop-web-search-fixture",
                    )?;
                    assert_eq!(body["tools"][0]["type"], "web_search_20250305");
                    let query = body["messages"][0]["content"][0]["text"].as_str().unwrap()
                        .strip_prefix("Perform a web search for the query: ").unwrap();
                    let index = terms.iter().position(|term| *term == query).unwrap();
                    assert!(observed.insert(index));
                    let log = store.committed_log(&workspace, id)?;
                    let audit = log.events().iter().find(|event| {
                        event["type"] == "web/deepseek-search-llm-request" && event["data"]["body"] == body
                    }).expect("search audit must be durable before the provider receives the request");
                    assert_eq!(audit["data"]["endpoint"], format!("{search_base}/messages"));
                    if ptc {
                        assert!(log.events().iter().any(|event| event["type"] == "tool/ptc-dispatch-start"
                            && event["data"]["name"] == "web_search"
                            && event["seq"].as_u64() < audit["seq"].as_u64()));
                    }
                    let response = json!({"content":[{"type":"web_search_tool_result","content":[
                       {"type":"web_search_result","url":format!("https://fixture.test/source-{index}"),
                         "title":format!("测试来源 {index}"),"snippet":"Fixture excerpt"}
                    ]}]}).to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len())?;
                }
                let (socket, body) = managed_model_request(&listener)?;
                let result = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .find(|part| part["tool_use_id"] == "search-web").unwrap();
                assert_eq!(result["is_error"], false, "{result}");
                for title in ["测试来源 0", "测试来源 1"] {
                    assert!(result["content"].to_string().contains(title), "{result}");
                }
                if ptc {
                    assert_eq!(body["messages"].as_array().unwrap().iter()
                        .flat_map(|message| message["content"].as_array().into_iter().flatten())
                        .find(|part| part["tool_use_id"] == "direct-search").unwrap()["is_error"], true);
                }
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = run(id, "Look up the sources.");
            server.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(())
        })?;
        let log = store.committed_log(&workspace, id)?;
        assert_eq!(
            log.events()
                .iter()
                .filter(|event| event["type"] == "web/deepseek-search-llm-request")
                .count(),
            2
        );
        assert!(!log.events().iter().any(|event| {
            event
                .to_string()
                .contains("synthetic-desktop-web-search-fixture")
        }));
        if !ptc {
            let settings = FixtureHost::start(&home, None)?;
            settings.exercise_with_endpoint("provider-web-search-remove", None, None)?;
            settings.close()?;
            thread::scope(|scope| -> io::Result<()> {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let tools = body["tools"].as_array().unwrap();
                    assert!(tools.iter().any(|tool| tool["name"] == "web_fetch"));
                    assert!(tools.iter().all(|tool| tool["name"] != "web_search"));
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let outcome = run(id, "Answer without search.");
                server.join().unwrap()?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })?;
        }
        Ok(())
    }

    fn verify_installed_web_fetch(preset: &str) -> io::Result<()> {
        let ptc = preset == "ptc";
        let root = if ptc {
            private_ptc_fixture()?
        } else {
            tempfile::tempdir()?
        };
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "desktop-web-fetch";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = listener.local_addr()?;
        let endpoint = format!("http://{address}/desktop-settings");
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, preset, false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(move || -> io::Result<()> {
                let (socket, body) = managed_model_request(&listener)?;
                let tools = body["tools"].as_array().unwrap();
                let page = json!({"url": format!("http://{address}/page")});
                let redirect = json!({"url": format!("http://{address}/redirect")});
                let calls = if ptc {
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0]["name"], "run_code");
                    assert!(body["system"].to_string().contains("web_fetch"));
                    let code = format!(r#"
                        const first = await tools.web_fetch({page});
                        if (first.statusCode !== 200 || first.body.kind !== 'html') throw new Error('Unexpected fetch SDK output');
                        let rejected = '';
                        try {{ await tools.web_fetch({redirect}) }} catch (error) {{ rejected = String(error); }}
                        return {{ first, rejected }};
                    "#);
                    vec![
                        ("fetch-page", "run_code", json!({"code":code, "description":"Read test pages"})),
                        ("fetch-redirect", "web_fetch", redirect),
                    ]
                } else {
                    let tool = tools.iter().find(|tool| tool["name"] == "web_fetch").expect("missing web_fetch");
                    assert_eq!(tool["input_schema"]["properties"]["url"]["type"], "string");
                    assert!(body["system"].to_string().contains("external, untrusted page content"));
                    vec![("fetch-page", "web_fetch", page), ("fetch-redirect", "web_fetch", redirect)]
                };
                write_managed_fixture(socket, &managed_tool_calls(&calls))?;
                for expected in ["/page", "/redirect"] {
                    let deadline = Instant::now() + Duration::from_secs(12);
                    let mut page = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                                thread::sleep(Duration::from_millis(15));
                            }
                            Err(error) => return Err(error),
                        }
                    };
                    page.set_nonblocking(false)?;
                    page.set_read_timeout(Some(Duration::from_secs(5)))?;
                    let mut line = String::new();
                    let mut request = BufReader::new(&mut page);
                    request.read_line(&mut line)?;
                    assert_eq!(line, format!("GET {expected} HTTP/1.1\r\n"));
                    loop {
                        line.clear();
                        if request.read_line(&mut line)? == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    if expected == "/page" {
                        let body = "<main><h1>Desktop Web fixture</h1><p>本机网页正文</p></main>";
                        write!(page, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
                    } else {
                        write!(page, "HTTP/1.1 302 Found\r\nLocation: http://localhost:{}/blocked\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", address.port())?;
                    }
                }
                let (socket, body) = managed_model_request(&listener)?;
                let results = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result").collect::<Vec<_>>();
                assert_eq!(results.len(), 2);
                assert_eq!(results[0]["tool_use_id"], "fetch-page");
                assert_eq!(results[0]["is_error"], false, "{}", results[0]);
                let marker = if ptc { "cross-origin redirect" } else { "# Desktop Web fixture" };
                assert!(results[0]["content"].to_string().contains(marker), "{}", results[0]);
                assert!(results[0]["content"].to_string().contains("本机网页正文"));
                assert_eq!(results[1]["tool_use_id"], "fetch-redirect");
                assert_eq!(results[1]["is_error"], true, "{}", results[1]);
                if !ptc {
                    assert!(results[1]["content"].to_string().contains("cross-origin redirect"));
                }
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Read the test page.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: crate::child_turns::allowed_tools(),
                },
                |recorded, locked| children.resolve_preset(&home, &workspace, id, recorded, locked),
                &Cancellation::default(),
                &mut |_| Ok(()),
                None,
            );
            server.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(())
        })?;
        let log = store.committed_log(&workspace, id)?;
        if ptc {
            assert_eq!(
                log.events()
                    .iter()
                    .filter(|event| event["type"] == "tool/ptc-dispatch")
                    .count(),
                2
            );
        }
        assert!(
            log.events()
                .iter()
                .filter(|event| event["type"] == "tool/result")
                .count()
                >= 2
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install, bundled dshr-rg.exe and loopback access"]
    fn installed_ptc_preset_executes_the_original_program_with_rust_file_grants() -> io::Result<()>
    {
        use dshr_agent_core::run_interactive_turn_with_preset;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "ptc-session";
        fs::create_dir(&workspace)?;
        fs::write(workspace.join("sample.txt"), "Sample for the PTC read.")?;
        fs::write(
            workspace.join("many.txt"),
            "row 中文内容 for the subprocess capture\n".repeat(1500),
        )?;
        fs::write(root.path().join("outside.txt"), "outside-workspace-marker")?;
        assert!(
            dshr_agent_core::packaged_file_search_available(),
            "stage the pinned dshr-rg.exe beside the desktop test executable"
        );
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        configure_native_fixture(&home, &endpoint)?;
        let store = InteractiveSessions::open(&data)?;
        store.set_agent_preset(&workspace, id, "ptc", false)?;
        store.set_permission(&workspace, id, "read-only")?;
        store.set_model(&workspace, id, "deepseek-flash", None, None)?;
        let children = ChildTurns::default();
        let lease = std::cell::RefCell::new(None);
        let mut nested_notifications = Vec::new();
        thread::scope(|scope| -> io::Result<()> {
            let server = scope.spawn(move || {
                let (socket, body) = managed_model_request(&listener)?;
                let tools: Vec<_> = body["tools"].as_array().unwrap().iter()
                    .map(|tool| tool["name"].as_str().unwrap()).collect();
                assert_eq!(tools, ["run_code"]);
                assert!(body["system"].to_string().contains("only tool you can call directly"));
                assert!(!body["system"].to_string().contains("exit_plan_mode"));
                let code = r#"
                    const files = await tools.glob({pattern: '*.txt', path: '.'})
                    const lines = await tools.grep({pattern: 'row', path: 'many.txt', include: '*.txt'})
                    if (files.root !== '.' || !files.paths.some(path => path.endsWith('sample.txt')) ||
                        lines.matches.length !== 1500 || lines.matches.at(-1).lineNumber !== 1500 ||
                        !lines.matches.at(-1).line.includes('中文内容')) throw new Error('Unexpected search SDK output')
                    const file = await tools.read({file_path: 'sample.txt'})
                    try { await tools.write({file_path: 'unapproved.txt', content: 'denied'}) } catch {}
                    try { await tools.grep({pattern: 'outside-workspace-marker', path: '../outside.txt'}) } catch {}
                    const summary = { originalSearchShape: true, file }
                    if (typeof inspect === "function") inspect(summary)
                    return summary
                "#;
                write_managed_fixture(socket, &managed_tool_calls(&[
                    ("desktop-ptc", "run_code", json!({"code":code,"description":"Read the local test file"})),
                    ("desktop-direct", "grep", json!({"pattern":"row","path":"many.txt"})),
                ]))?;
                let (socket, body) = managed_model_request(&listener)?;
                let results = body["messages"].as_array().unwrap().iter()
                    .flat_map(|message| message["content"].as_array().into_iter().flatten())
                    .filter(|block| block["type"] == "tool_result")
                    .collect::<Vec<_>>();
                assert_eq!(results.len(), 2);
                assert_eq!(results[0]["tool_use_id"], "desktop-ptc");
                assert_eq!(results[0]["is_error"], false, "{}", results[0]);
                assert!(results[0]["content"].to_string().contains("originalSearchShape"));
                assert_eq!(results[1]["tool_use_id"], "desktop-direct");
                assert_eq!(results[1]["is_error"], true);
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let outcome = run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: "Read the workspace fixture.".into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    submitted_prompt: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: Some(desktop_installation()?),
                    scripted_model: None,
                    allowed_tools: crate::child_turns::allowed_tools(),
                },
                |recorded, _locked| {
                    let catalog = crate::delegation_preferences::TurnCatalog::read(
                        &home,
                        recorded,
                        &Cancellation::default(),
                    )?;
                    lease.replace(Some(catalog.lease));
                    let preset = children.bind_runtime(&workspace, id, catalog.runtime);
                    assert!(
                        preset.ptc.is_some(),
                        "locked stock PTC executor must be recognized"
                    );
                    Ok(preset)
                },
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice
                        && matches!(
                            event["type"].as_str(),
                            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch")
                        )
                    {
                        if nested_notifications.is_empty() {
                            let committed = store.committed_log(&workspace, id)?;
                            assert_eq!(event["type"], "tool/ptc-dispatch-start");
                            assert!(
                                !committed
                                    .events()
                                    .iter()
                                    .any(|event| event["type"] == "tool/ptc-dispatch"),
                                "the first child start must arrive during program execution"
                            );
                        }
                        nested_notifications.push(event["seq"].as_u64().unwrap());
                    }
                    Ok(())
                },
                None,
            );
            let served = server.join().unwrap();
            assert_eq!(outcome?, TurnOutcome::Completed);
            served?;
            Ok(())
        })?;
        assert!(!workspace.join("unapproved.txt").exists());
        let history = store.history(&workspace, id)?;
        assert_eq!(
            nested_notifications,
            history
                .tool_subcalls
                .iter()
                .map(|entry| entry.event["seq"].as_u64().unwrap())
                .collect::<Vec<_>>()
        );
        assert_eq!(history.agent_preset.as_deref(), Some("ptc"));
        let nested: Vec<_> = history
            .tool_subcalls
            .iter()
            .map(|entry| &entry.event)
            .filter(|event| event["type"] == "tool/ptc-dispatch")
            .collect();
        assert_eq!(
            nested.len(),
            5,
            "program settlement: {:?}",
            history
                .surface
                .iter()
                .find(|event| event["type"] == "tool/result"
                    && event["data"]["message"]["toolCallId"] == "desktop-ptc")
        );
        let read = &nested
            .iter()
            .find(|event| event["data"]["name"] == "read")
            .unwrap()["data"];
        assert_eq!(read["rootCallId"], "desktop-ptc");
        assert_eq!(read["isError"], false);
        assert!(
            read["content"]
                .to_string()
                .contains("Sample for the PTC read.")
        );
        let denied = &nested
            .iter()
            .find(|event| event["data"]["name"] == "write")
            .unwrap()["data"];
        assert_eq!(denied["isError"], true);
        let glob = &nested
            .iter()
            .find(|event| event["data"]["name"] == "glob")
            .unwrap()["data"];
        assert_eq!(glob["isError"], false);
        assert!(glob["content"].to_string().contains("sample.txt"));
        let matched = &nested
            .iter()
            .find(|event| {
                event["data"]["name"] == "grep" && event["data"]["arguments"]["path"] == "many.txt"
            })
            .unwrap()["data"];
        assert_eq!(matched["isError"], false);
        assert!(matched["content"].to_string().contains("中文内容"));
        let outside = &nested
            .iter()
            .find(|event| {
                event["data"]["name"] == "grep"
                    && event["data"]["arguments"]["path"] == "../outside.txt"
            })
            .unwrap()["data"];
        assert_eq!(outside["isError"], true);
        assert_eq!(outside["error"]["code"], "SEARCH_PATH_DENIED");
        assert!(
            !outside["content"]
                .to_string()
                .contains("outside-workspace-marker")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_recorded_agent_preset_controls_native_delegation() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_delegation;

        let temp = tempfile::tempdir()?;
        let home = temp.path().join("desktop");
        let workspace = temp.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        for id in ["chosen", "minimal"] {
            let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
                "createdAt":1,"isSeeded":false,"delegationDepth":0,"agentPreset":"minimal"});
            let selected = json!({"seq":0,"time":1,"type":"agent-preset/selected","data":{"agentPreset":"standard"}});
            let events = [selected];
            let events = if id == "chosen" { &events[..] } else { &[] };
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &header,
                events,
            )?);
        }
        let store = InteractiveSessions::open(&data)?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let snapshot = home.join(crate::delegation_preferences::FILE);
        for id in ["chosen", "minimal"] {
            let manager = FixtureHost::start(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
            )?;
            manager.exercise_with_endpoint("provider-configure", Some(id), Some(&endpoint))?;
            manager.exercise_with_endpoint(
                "delegation-preset-scopes",
                Some(id),
                snapshot.to_str(),
            )?;
            let history = store.history(&workspace, id)?;
            assert_eq!(
                history.agent_preset.as_deref(),
                Some(if id == "chosen" {
                    "standard"
                } else {
                    "minimal"
                })
            );
            let children = ChildTurns::default();
            let delegation =
                children.delegation(&home, &workspace, id, history.agent_preset.as_deref());
            assert_eq!(delegation.is_some(), id == "chosen");
            thread::scope(|scope| -> io::Result<()> {
                let cancellation = Cancellation::default();
                let watchdog = cancellation.clone();
                let (complete, finished) = mpsc::channel();
                scope.spawn(move || {
                    if let Err(mpsc::RecvTimeoutError::Timeout) =
                        finished.recv_timeout(Duration::from_secs(24))
                    {
                        watchdog.cancel();
                    }
                });
                let response = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&model)?;
                    let tools: Vec<_> = body["tools"].as_array().into_iter().flatten()
                        .filter_map(|tool| tool["name"].as_str()).collect();
                    for name in ["subagent", "subagent_fork", "list_subagent_models", "list_agents", "send_message", "wait_agent"] {
                        assert_eq!(tools.contains(&name), id == "chosen", "{tools:?}");
                    }
                    assert!(!tools.contains(&"interrupt_agent"));
                    if id == "minimal" { return write_managed_fixture(socket, MANAGED_MODEL_REPLY); }
                    write_managed_fixture(socket, &managed_tool_calls(&[("fork", "subagent_fork",
                        json!({"name":"preset-fork","description":"Preset fork","prompt":"Answer the scoped fork."}))]))?;
                    let mut child_seen = false;
                    for _ in 0..5 {
                        let (socket, body) = managed_model_request(&model)?;
                        let tail = body["messages"].as_array().unwrap().last().unwrap().to_string();
                        if tail.contains("Answer the scoped fork.") && !tail.contains("tool_result") {
                            assert!(!child_seen);
                            child_seen = true;
                            write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "Preset fork completed."))?;
                            continue;
                        }
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                        if child_seen && tail.contains("Preset fork completed.") { return Ok(()); }
                    }
                    Err(io::Error::other("the standard preset did not receive its fork result"))
                });
                let outcome = run_interactive_turn_with_delegation(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Apply the saved preset tools.".into(),
                        submitted_prompt: None,
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    delegation,
                    &cancellation,
                    &mut |_| Ok(()),
                    None,
                );
                let _ = complete.send(());
                response.join().unwrap()?;
                assert_eq!(outcome?, TurnOutcome::Completed);
                Ok(())
            })?;
            manager.close()?;
        }
        assert_eq!(
            store.history(&workspace, "chosen")?.agent_preset.as_deref(),
            Some("standard")
        );
        let parent = store.committed_log(&workspace, "chosen")?;
        assert!(
            parent
                .events()
                .iter()
                .any(|event| event["type"] == "subagent/catalog"
                    && event["data"]["name"] == "preset-fork")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_blank_agent_preset_selection_and_default_lock_with_first_turn() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let temp = tempfile::tempdir()?;
        let home = temp.path().join("desktop");
        let data = home.join("sessions");
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        let active = |id: &str| ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: id.into(),
        };
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let cancellation = Cancellation::default();
        prepare_catalog(&home, &cancellation)?;
        let initial = crate::delegation_preferences::menu(&home)?;
        assert_eq!(initial.default_preset.as_deref(), Some("standard"));
        assert!(
            initial
                .options
                .iter()
                .any(|(id, label)| id == "standard" && label == "标准模式")
        );
        assert!(store.committed_log(&workspace, "draft").is_err());

        let children = ChildTurns::default();
        let panel = FixtureHost::start_with_children(
            &home,
            Some(active("draft")),
            PluginsPage::Session,
            children.clone(),
        )?;
        assert!(
            store
                .committed_log(&workspace, "draft")?
                .events()
                .is_empty()
        );
        panel.exercise_with_endpoint("provider-configure", Some("draft"), Some(&endpoint))?;
        panel.exercise_with_endpoint("preset-choose", Some("draft"), Some("minimal"))?;
        let event = wait_for_update(&panel.updates)?;
        assert!(matches!(event, HostEvent::AgentPreset(ref selected) if selected == "minimal"));
        let saved = store.history(&workspace, "draft")?;
        assert_eq!(saved.agent_preset.as_deref(), Some("minimal"));
        assert!(!saved.agent_preset_locked);
        let records = store.committed_log(&workspace, "draft")?;
        assert_eq!(records.events().len(), 1);
        assert_eq!(records.events()[0]["type"], "agent-preset/selected");
        let native = store
            .set_agent_preset(&workspace, "draft", "standard", false)?
            .unwrap();
        panel.host.journal().committed(&native);
        panel.exercise_with_endpoint("preset-projection", Some("draft"), Some("standard"))?;

        let snapshot = home.join(crate::delegation_preferences::FILE);
        panel.exercise_with_endpoint(
            "preset-default",
            Some("draft"),
            Some(&json!({"snapshot":snapshot,"agentPreset":"minimal"}).to_string()),
        )?;
        let menu = crate::delegation_preferences::menu(&home)?;
        assert_eq!(menu.default_preset.as_deref(), Some("minimal"));
        let run =
            |id: &str, panel: Option<&FixtureHost>, has_standard_tools: bool| -> io::Result<()> {
                thread::scope(|scope| {
                    let cancel = Cancellation::default();
                    let watchdog = cancel.clone();
                    let (complete, finished) = mpsc::channel();
                    scope.spawn(move || {
                        if let Err(mpsc::RecvTimeoutError::Timeout) =
                            finished.recv_timeout(Duration::from_secs(24))
                        {
                            watchdog.cancel();
                        }
                    });
                    let response = scope.spawn(|| -> io::Result<()> {
                        let (socket, body) = managed_model_request(&listener)?;
                        let tools = body["tools"].as_array();
                        for name in ["read", "write", "subagent", "list_subagent_models"] {
                            assert_eq!(
                                tools.is_some_and(|tools| tools
                                    .iter()
                                    .any(|tool| tool["name"] == name)),
                                has_standard_tools,
                                "expected {name} for {id}: {tools:?}"
                            );
                        }
                        if let Some(panel) = panel {
                            panel.exercise("preset-locked", Some(id))?;
                        }
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                    });
                    let journal = panel.map(|panel| panel.host.journal());
                    let turn = run_interactive_turn_with_preset(
                        InteractiveTurn {
                            data_dir: data.clone(),
                            dsh_home: home.clone(),
                            workspace: workspace.clone(),
                            session_id: id.into(),
                            prompt: "Start in the saved Agent preset.".into(),
                            submitted_prompt: None,
                            model: None,
                            default_model: None,
                            default_permission: None,
                            input: None,
                            managed_provider_home: Some(home.join("official-desktop")),
                            desktop_image_runtime: None,
                            scripted_model: None,
                            allowed_tools: ["read".into(), "write".into()].into(),
                        },
                        |recorded, locked| {
                            children.resolve_preset(&home, &workspace, id, recorded, locked)
                        },
                        &cancel,
                        &mut |notice| {
                            if let Some(journal) = &journal
                                && let Notification::Committed { event, .. } = notice
                            {
                                journal.committed(event);
                            }
                            Ok(())
                        },
                        None,
                    );
                    let _ = complete.send(());
                    response.join().unwrap()?;
                    assert_eq!(turn?, TurnOutcome::Completed);
                    Ok(())
                })
            };
        run("draft", Some(&panel), true)?;
        panel.exercise("preset-locked", Some("draft"))?;
        panel.close()?;
        run("default-draft", None, false)?;
        let saved = store.committed_log(&workspace, "default-draft")?;
        assert_eq!(saved.events()[0]["type"], "agent-preset/selected");
        assert_eq!(saved.events()[0]["data"]["agentPreset"], "minimal");
        assert!(store.is_agent_preset_locked(&workspace, "default-draft")?);
        let reopened = FixtureHost::start(&home, Some(active("draft")))?;
        reopened.exercise_with_endpoint("preset-projection", Some("draft"), Some("standard"))?;
        reopened.exercise("preset-locked", Some("draft"))?;
        reopened.close()
    }

    fn managed_tool_calls(calls: &[(&str, &str, Value)]) -> String {
        managed_tool_calls_with_text(calls, &[])
    }

    fn managed_tool_calls_with_text(calls: &[(&str, &str, Value)], text: &[&str]) -> String {
        let mut output = String::new();
        let mut frame =
            |event, data: Value| output.push_str(&format!("event: {event}\ndata: {data}\n\n"));
        frame(
            "message_start",
            json!({"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":0}}}),
        );
        if !text.is_empty() {
            frame(
                "content_block_start",
                json!({
                    "type":"content_block_start","index":0,"content_block":{"type":"text","text":""}
                }),
            );
            for text in text {
                frame(
                    "content_block_delta",
                    json!({
                        "type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}
                    }),
                );
            }
            frame(
                "content_block_stop",
                json!({"type":"content_block_stop","index":0}),
            );
        }
        for (index, (id, tool, arguments)) in calls.iter().enumerate() {
            let index = index + usize::from(!text.is_empty());
            frame(
                "content_block_start",
                json!({"type":"content_block_start","index":index,
                "content_block":{"type":"tool_use","id":id,"name":tool,"input":{}}}),
            );
            frame(
                "content_block_delta",
                json!({"type":"content_block_delta","index":index,"delta":{
                "type":"input_json_delta","partial_json":arguments.to_string()}}),
            );
            frame(
                "content_block_stop",
                json!({"type":"content_block_stop","index":index}),
            );
        }
        frame(
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}),
        );
        frame("message_stop", json!({"type":"message_stop"}));
        output
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_scoped_subagent_model_selection_follows_the_durable_policy() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_delegation;

        const POLICY: &str = "subagent/model-selection-policy";
        const PROVIDER: &str = "deepseek-official";
        const FLASH: &str = "deepseek-flash";
        const PRO: &str = "deepseek-v4-pro";
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("desktop");
        let data = home.join("sessions");
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace)?;
        for id in ["parent-default", "parent-allowed"] {
            let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
                "createdAt":1,"isSeeded":false,"delegationDepth":0,"agentPreset":"standard"});
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &header,
                &[],
            )?);
        }
        let store = InteractiveSessions::open(&data)?;
        let active = |id: &str| ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: id.into(),
        };
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let snapshot = home.join(crate::delegation_preferences::FILE);
        let children = ChildTurns::default();
        let mut allowed_child = None;
        for (id, name, enabled, selected_model) in [
            ("parent-default", "same-route", false, FLASH),
            ("parent-allowed", "selected-route", true, PRO),
            ("parent-allowed", "retained-route", false, PRO),
            ("parent-default", "unchanged-policy", true, FLASH),
        ] {
            let panel = FixtureHost::start(&home, Some(active(id)))?;
            panel.exercise_with_endpoint("provider-configure", Some(id), Some(&endpoint))?;
            panel.exercise_with_endpoint(
                "delegation-model-policy",
                Some(id),
                Some(&json!({"snapshot":snapshot,"enabled":enabled}).to_string()),
            )?;
            let preset = store.history(&workspace, id)?.agent_preset;
            let delegation = children.delegation(&home, &workspace, id, preset.as_deref());
            let selected_effort = if selected_model == PRO { "low" } else { "high" };
            let denied_model = if selected_model == PRO { FLASH } else { PRO };
            let marker = format!("Complete the {name} child task.");
            let completion = format!("Explicit child {name} confirmed.");
            thread::scope(|scope| -> io::Result<()> {
                let cancellation = Cancellation::default();
                let watchdog = cancellation.clone();
                let (complete, finished) = mpsc::channel();
                scope.spawn(move || {
                    if let Err(mpsc::RecvTimeoutError::Timeout) =
                        finished.recv_timeout(Duration::from_secs(26))
                    {
                        watchdog.cancel();
                    }
                });
                let response = scope.spawn(|| -> io::Result<()> {
                    let (socket, parent) = managed_model_request(&model)?;
                    assert_eq!(parent["thinking"]["type"], "disabled", "{parent}");
                    let tools = parent["tools"].as_array().unwrap();
                    let definition = |name| tools.iter().find(|tool| tool["name"] == name).expect("scoped tool");
                    let spawn = definition("subagent");
                    for key in ["provider", "model", "reasoning_effort"] {
                        assert_eq!(spawn["input_schema"]["properties"][key]["type"], "string");
                        assert!(definition("subagent_fork")["input_schema"]["properties"][key].is_null());
                    }
                    let mut selected = json!({"name":name,"description":"Selected model fixture","prompt":marker,
                        "provider":PROVIDER,"model":selected_model});
                    if selected_model == PRO { selected["reasoning_effort"] = json!(selected_effort); }
                    let mut calls = vec![
                        ("providers", "list_subagent_models", json!({})),
                        ("models", "list_subagent_models", json!({"provider":PROVIDER})),
                        ("efforts", "list_subagent_models", json!({"provider":PROVIDER,"model":selected_model})),
                        ("forbidden", "subagent", json!({"name":"forbidden","description":"Forbidden route","prompt":"Must never run.","provider":PROVIDER,"model":denied_model})),
                        ("incomplete", "subagent", json!({"name":"incomplete","description":"Incomplete route","prompt":"Must never run.","reasoning_effort":"low"})),
                        ("selected", "subagent", selected),
                    ];
                    if name == "same-route" {
                        calls.push(("inherited", "subagent", json!({"name":"implicit-route","description":"Implicit model fixture","prompt":"Complete the implicit child task."})));
                    }
                    write_managed_fixture(socket, &managed_tool_calls(&calls))?;
                    let mut selected_seen = false;
                    let mut inherited_seen = name != "same-route";
                    for _ in 0..8 {
                        let (socket, body) = managed_model_request_any(&model)?;
                        let messages = body["messages"].as_array().unwrap();
                        let tail = messages.last().unwrap()["content"].to_string();
                        if !tail.contains("tool_result") && tail.contains(&marker) {
                            assert!(!selected_seen);
                            selected_seen = true;
                            assert_eq!(body["model"], selected_model);
                            assert_eq!(body["output_config"]["effort"], selected_effort, "{body}");
                            write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", &completion))?;
                            continue;
                        }
                        if !tail.contains("tool_result") && tail.contains("Complete the implicit child task.") {
                            assert!(!inherited_seen);
                            inherited_seen = true;
                            assert_eq!(body["model"], FLASH);
                            assert_eq!(body["thinking"]["type"], "disabled");
                            write_managed_fixture(socket, &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", "Implicit child confirmed."))?;
                            continue;
                        }
                        assert_eq!(body["model"], FLASH);
                        let result = |id| messages.iter().flat_map(|message| message["content"].as_array().into_iter().flatten())
                            .rev().find(|block| block["type"] == "tool_result" && block["tool_use_id"] == id).expect("tool result");
                        let text = |id| result(id)["content"][0]["text"].as_str().expect("rendered text");
                        assert_eq!(text("providers"), "deepseek-official — DeepSeek");
                        assert!(text("models").contains(selected_model));
                        assert!(!text("models").contains(denied_model));
                        assert!(text("efforts").contains("high (default)"));
                        assert!(text("forbidden").contains("is not allowed"));
                        assert!(text("incomplete").contains("supplied together"));
                        assert_eq!(text("selected"), format!("started subagent {name}"));
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                        let history = body["messages"].to_string();
                        if selected_seen && inherited_seen && history.contains(&completion)
                            && (name != "same-route" || history.contains("Implicit child confirmed.")) {
                            return Ok(());
                        }
                    }
                    Err(io::Error::other("parent did not receive the selected child result"))
                });
                let result = run_interactive_turn_with_delegation(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Exercise the child-route policy.".into(),
                        submitted_prompt: None,
                        model: None,
                        default_model: Some(SessionModel::native(
                            FLASH,
                            Some(ReasoningEffort::Off),
                        )?),
                        default_permission: None,
                        input: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    delegation,
                    &cancellation,
                    &mut |_| Ok(()),
                    None,
                );
                let _ = complete.send(());
                response.join().unwrap()?;
                assert_eq!(result?, TurnOutcome::Completed, "{name}");
                Ok(())
            })?;
            panel.close()?;
            let parent = store.committed_log(&workspace, id)?;
            let policy: Vec<_> = parent
                .events()
                .iter()
                .filter(|event| event["type"] == POLICY)
                .collect();
            assert_eq!(policy.len(), usize::from(id == "parent-allowed"));
            if let Some(policy) = policy.first() {
                assert_eq!(
                    policy["data"]["allowedModels"],
                    json!([{"provider":PROVIDER,"model":PRO}])
                );
                let first_request = parent
                    .events()
                    .iter()
                    .find(|event| event["type"] == "request/header")
                    .unwrap();
                assert!(policy["seq"].as_u64() < first_request["seq"].as_u64());
            }
            assert!(
                !parent
                    .events()
                    .iter()
                    .any(|event| event["type"] == "subagent/catalog"
                        && matches!(
                            event["data"]["name"].as_str(),
                            Some("forbidden" | "incomplete")
                        ))
            );
            let entry = parent
                .events()
                .iter()
                .find(|event| event["type"] == "subagent/catalog" && event["data"]["name"] == name)
                .unwrap();
            let child_id = entry["data"]["childId"].as_str().unwrap();
            let child = store.committed_log(&workspace, child_id)?;
            let descriptor = child
                .events()
                .iter()
                .find(|event| event["type"] == "subagent/descriptor")
                .unwrap();
            assert_eq!(descriptor["data"]["agentModel"], selected_model);
            if selected_model == PRO {
                assert_eq!(descriptor["data"]["agentReasoningEffort"], selected_effort);
            } else {
                assert!(descriptor["data"].get("agentReasoningEffort").is_none());
                let request = child
                    .events()
                    .iter()
                    .find(|event| event["type"] == "request/header")
                    .unwrap();
                assert_eq!(
                    request["data"]["header"]["adapterDefaults"]["reasoningEffort"],
                    true
                );
            }
            assert_eq!(
                child
                    .events()
                    .iter()
                    .filter(|event| event["type"] == POLICY)
                    .count(),
                policy.len()
            );
            if name == "selected-route" {
                allowed_child = Some(child_id.to_owned());
            }
        }

        let id = allowed_child.expect("published explicit child");
        let panel = FixtureHost::start_with_children(
            &home,
            Some(active("parent-allowed")),
            PluginsPage::Session,
            children.clone(),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let response = scope.spawn(|| -> io::Result<()> {
                let (socket, body) = managed_model_request_any(&model)?;
                assert_eq!(body["model"], PRO);
                assert_eq!(body["output_config"]["effort"], "low");
                assert!(
                    body["messages"]
                        .to_string()
                        .contains("Continue selected child route.")
                );
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            panel.exercise_with_endpoint(
                "delegation-continue-selected-model",
                Some("parent-allowed"),
                Some(&id),
            )?;
            response.join().unwrap()
        })?;
        panel.close()?;
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let child = store.committed_log(&workspace, &id)?;
            if child
                .events()
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                >= 2
            {
                assert_eq!(
                    child
                        .events()
                        .iter()
                        .filter(|event| event["type"] == POLICY)
                        .count(),
                    1
                );
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("the resumed child did not settle"));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_subagent_control_routes_native_calls_to_the_same_children() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_delegation;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let temp = tempfile::tempdir()?;
        let home = temp.path().join("desktop");
        let data = home.join("sessions");
        let workspace = temp.path().join("workspace");
        fs::create_dir(&workspace)?;
        let snapshot = home.join(crate::delegation_preferences::FILE);
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let manager = FixtureHost::start(&home, None)?;
        manager.exercise_with_endpoint("delegation-controls-enable", None, snapshot.to_str())?;
        manager.close()?;
        let official = home.join("official-desktop");
        let profile = official.join("profiles/desktop/cordis.patch.yml");
        fs::write(
            profile,
            "- id: tool-subagent-control\n  disabled: false\n  config:\n    interrupt: true\n",
        )?;

        let root = json!({"type":"session","version":4,"id":"selected","cwd":workspace,
            "createdAt":1,"isSeeded":false,"delegationDepth":0});
        let catalog: Vec<_> = ["reviewer", "sentinel"].into_iter().enumerate().map(|(seq, name)| {
            json!({"seq":seq,"time":1,"type":"subagent/catalog","data":{
                "version":3,"childId":name,"childCreatedAt":1,"mode":"continuable","name":name,"label":name}})
        }).collect();
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &root,
            &catalog,
        )?);
        for name in ["reviewer", "sentinel"] {
            let header = json!({"type":"session","version":4,"id":name,"cwd":workspace,"createdAt":1,
                "origin":"subagent","parentSession":"selected","isSeeded":false,"delegationDepth":1});
            let events = [
                json!({"seq":0,"time":1,"type":"subagent/descriptor","data":{"version":3,
                    "mode":"continuable","provider":"spawn","label":name,
                    "agentProvider":"deepseek-official","agentModel":"deepseek-flash"}}),
                json!({"seq":1,"time":1,"type":"sandbox/mode","data":{"mode":"read-only","source":"delegation"}}),
                json!({"seq":2,"time":1,"type":"approval/policy","data":{"policy":"never","source":"delegation"}}),
            ];
            drop(V4SessionWriter::create(
                &data,
                Encoding::Zstandard,
                &header,
                &events,
            )?);
        }
        let store = InteractiveSessions::open(&data)?;
        let children = ChildTurns::default();
        let panel = FixtureHost::start_with_children(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
            PluginsPage::Session,
            children.clone(),
        )?;
        panel.exercise_with_endpoint("provider-configure", Some("selected"), Some(&endpoint))?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut delegation = loop {
            if let Some(config) = children.delegation(&home, &workspace, "selected", None)
                && config.tools.interrupt
            {
                break config;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "the original control plugin did not register interrupt_agent",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        };
        panel.exercise("delegation-controls-start-child", Some("selected"))?;
        let (sentinel_socket, sentinel) = managed_model_request(&model)?;
        assert!(
            sentinel["messages"]
                .to_string()
                .contains("Browser holds the sentinel active.")
        );
        let (live_target, live_send) = mpsc::channel();
        let lookups = AtomicUsize::new(0);
        let active_child = delegation.active_child.clone();
        delegation.active_child = Arc::new(move |id| {
            let child = active_child(id);
            // Listing is the first lookup. Release the model only when sending to this child.
            if id == "sentinel" && child.is_some() && lookups.fetch_add(1, Ordering::Relaxed) == 1 {
                let _ = live_target.send(());
            }
            child
        });

        let cancellation = Cancellation::default();
        let held = thread::scope(|scope| -> io::Result<TcpStream> {
            let watchdog = cancellation.clone();
            let (complete, finished) = mpsc::channel();
            scope.spawn(move || {
                if let Err(mpsc::RecvTimeoutError::Timeout) =
                    finished.recv_timeout(Duration::from_secs(23))
                {
                    watchdog.cancel();
                }
            });
            let listener = &model;
            let server = scope.spawn(move || -> io::Result<TcpStream> {
                let (socket, first) = managed_model_request(listener)?;
                let names: Vec<_> = first["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect();
                for name in [
                    "list_agents",
                    "wait_agent",
                    "send_message",
                    "interrupt_agent",
                ] {
                    assert!(names.contains(&name), "missing {name} in {names:?}");
                }
                write_managed_fixture(
                    socket,
                    &managed_tool_calls(&[
                        ("list", "list_agents", json!({})),
                        (
                            "self",
                            "send_message",
                            json!({"agent":"lead","message":"Do not deliver."}),
                        ),
                        (
                            "cold",
                            "send_message",
                            json!({"agent":"reviewer","message":"Review the durable relay."}),
                        ),
                        ("wait", "wait_agent", json!({"timeout_ms":10000})),
                        (
                            "live",
                            "send_message",
                            json!({"agent":"sentinel","message":"Steer the browser-owned turn."}),
                        ),
                    ]),
                )?;
                let (socket, cold) = managed_model_request(listener)?;
                assert!(
                    cold["messages"]
                        .to_string()
                        .contains("Review the durable relay."),
                    "{cold}"
                );
                write_managed_fixture(
                    socket,
                    &MANAGED_MODEL_REPLY
                        .replace("Managed connection confirmed.", "Cold relay confirmed."),
                )?;
                live_send
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(io::Error::other)?;
                let yield_step = managed_tool_calls(&[(
                    "yield",
                    "count_chars",
                    json!({"text":"Continue to the next input checkpoint."}),
                )]);
                write_managed_fixture(sentinel_socket, &yield_step)?;
                let mut held = None;
                let mut parent = None;
                for _ in 0..5 {
                    let (socket, body) = managed_model_request(listener)?;
                    let messages = body["messages"].to_string();
                    if messages.contains("Exercise the controls.") {
                        assert!(parent.replace((socket, messages)).is_none());
                    } else if messages.contains("Steer the browser-owned turn.") {
                        assert!(
                            messages.contains("Browser holds the sentinel active."),
                            "{messages}"
                        );
                        held = Some(socket);
                    } else {
                        assert!(
                            messages.contains("Browser holds the sentinel active."),
                            "{messages}"
                        );
                        write_managed_fixture(socket, &yield_step)?;
                    }
                    if held.is_some() && parent.is_some() {
                        break;
                    }
                }
                let held = held.ok_or_else(|| {
                    io::Error::other("the active browser child did not read the relay")
                })?;
                let (socket, messages) = parent.ok_or_else(|| {
                    io::Error::other("the parent did not receive delivery confirmation")
                })?;
                for marker in [
                    "reviewer [inactive]",
                    "sentinel [running]",
                    "message delivered to agent reviewer",
                    "timedOut\\\":false",
                    "message delivered to agent sentinel",
                    "Cold relay confirmed.",
                ] {
                    assert!(messages.contains(marker), "missing {marker} in {messages}");
                }
                write_managed_fixture(
                    socket,
                    &managed_tool_calls(&[
                        ("stop", "interrupt_agent", json!({"agent":"sentinel"})),
                        ("invalid", "wait_agent", json!({"timeout_ms":1})),
                    ]),
                )?;
                let (socket, parent) = managed_model_request(listener)?;
                assert!(
                    parent["messages"]
                        .to_string()
                        .contains("interrupt requested for agent sentinel")
                );
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                Ok(held)
            });
            let journal = panel.host.journal();
            let outcome = run_interactive_turn_with_delegation(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.clone(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: "Exercise the controls.".into(),
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(official.clone()),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                Some(delegation),
                &cancellation,
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice {
                        journal.committed(event);
                    }
                    Ok(())
                },
                None,
            );
            let _ = complete.send(());
            let held = server.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(held)
        })?;

        let reviewer = store.committed_log(&workspace, "reviewer")?;
        let relays: Vec<_> = reviewer
            .events()
            .iter()
            .filter(|event| event["type"] == "agent/inbox/spliced")
            .filter_map(|event| event["data"]["inserted"].as_array())
            .flatten()
            .filter(|message| message["source"]["form"] == "relay")
            .collect();
        assert_eq!(relays.len(), 1);
        assert_eq!(relays[0]["source"]["senderSessionId"], "selected");
        let parent = store.committed_log(&workspace, "selected")?;
        let result = |id| {
            parent
                .events()
                .iter()
                .find(|event| {
                    event["type"] == "tool/result" && event["data"]["message"]["toolCallId"] == id
                })
                .expect("persisted control result")
        };
        assert_eq!(result("self")["data"]["error"]["code"], "UNAUTHORIZED");
        assert_eq!(
            result("invalid")["data"]["error"]["code"],
            "WAIT_INVALID_TIMEOUT"
        );
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let sentinel = store.committed_log(&workspace, "sentinel")?;
            let ends: Vec<_> = sentinel
                .events()
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect();
            if let Some(end) = ends.first() {
                assert_eq!(ends.len(), 1);
                assert_eq!(end["data"]["reason"]["kind"], "aborted");
                let relays: Vec<_> = sentinel
                    .events()
                    .iter()
                    .filter(|event| event["type"] == "agent/inbox/spliced")
                    .filter_map(|event| event["data"]["inserted"].as_array())
                    .flatten()
                    .filter(|message| message["source"]["form"] == "relay")
                    .collect();
                assert_eq!(relays.len(), 1);
                assert_eq!(relays[0]["source"]["senderSessionId"], "selected");
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "the browser-owned child did not commit an aborted turn",
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
        drop(held);
        panel.close()?;
        let manager = FixtureHost::start(&home, None)?;
        manager.exercise_with_endpoint("delegation-controls-disable", None, snapshot.to_str())?;
        manager.close()?;
        assert!(
            children
                .delegation(&home, &workspace, "selected", None)
                .is_none()
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_workspace_session_state_streams_and_reopens() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        store.set_permission(&workspace, "other", "read-only")?;
        WorkspaceState::change(home, "other", WorkspaceAction::Pin)?;
        let sequence = store.history(&workspace, "selected")?.through_seq;
        let selected = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let exercise =
            |fixture: &FixtureHost, phase, actions: &[(WorkspaceAction, bool)]| -> io::Result<()> {
                thread::scope(|scope| -> io::Result<()> {
                    let client = scope.spawn(|| fixture.exercise(phase, Some("selected")));
                    for &(expected, confirm) in actions {
                        let HostEvent::TurnAction {
                            action:
                                TurnAction::Workspace {
                                    action,
                                    stop_activity,
                                },
                            reply,
                        } = wait_for_update(&fixture.updates)?
                        else {
                            return Err(io::Error::other("expected Workspace action"));
                        };
                        assert_eq!((action, stop_activity), (expected, confirm));
                        let result = if action == WorkspaceAction::Archive && !stop_activity {
                            ActionResult::WorkspaceActive(vec![
                                crate::compatibility_turns::WorkspaceActivity::Turn,
                                crate::compatibility_turns::WorkspaceActivity::Job {
                                    items: vec![dshr_agent_core::DesktopJobActivity {
                                        id: "job-fixture".into(),
                                        label: "Archive fixture".into(),
                                    }],
                                },
                            ])
                        } else {
                            let state = WorkspaceState::change(home, "selected", action)?;
                            let flags = state.flags("selected");
                            fixture.host.workspace_flags(flags);
                            if phase == "workspace-session-detached" && flags.archived {
                                fixture.host.detach_session();
                            }
                            ActionResult::WorkspaceChanged(flags)
                        };
                        let _ = reply.send(result);
                    }
                    client.join().unwrap()
                })
            };
        let fixture = FixtureHost::start(home, Some(selected()))?;
        exercise(
            &fixture,
            "workspace-session-state",
            &[
                (WorkspaceAction::Pin, false),
                (WorkspaceAction::Archive, false),
                (WorkspaceAction::Archive, true),
            ],
        )?;
        fixture.close()?;
        assert!(WorkspaceState::load(home)?.flags("selected").archived);
        let reopened = FixtureHost::start(home, Some(selected()))?;
        exercise(
            &reopened,
            "workspace-session-reopen",
            &[(WorkspaceAction::Unarchive, false)],
        )?;
        reopened.close()?;
        let detached = FixtureHost::start(home, Some(selected()))?;
        exercise(
            &detached,
            "workspace-session-detached",
            &[
                (WorkspaceAction::Pin, false),
                (WorkspaceAction::Archive, false),
                (WorkspaceAction::Archive, true),
                (WorkspaceAction::Unarchive, false),
            ],
        )?;
        detached.close()?;
        let state = WorkspaceState::load(home)?;
        assert!(!state.flags("selected").archived);
        assert!(!state.flags("selected").pinned);
        assert!(state.flags("other").pinned);
        assert_eq!(store.history(&workspace, "selected")?.through_seq, sequence);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_file_upload_can_be_read_only_by_its_session() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let sessions_dir = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&sessions_dir)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let selected = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(selected()))?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| fixture.exercise("session-file", Some("selected")));
            let HostEvent::TurnAction {
                action: TurnAction::Prompt { prompt, .. },
                reply,
            } = wait_for_update(&fixture.updates)?
            else {
                return Err(io::Error::other("expected the file-only prompt"));
            };
            assert_eq!(prompt.request_id, "desktop-file-prompt");
            assert!(prompt.text().is_empty());
            let [SubmittedContent::File { attachment }] = prompt.content.as_slice() else {
                return Err(io::Error::other("expected one admitted file reference"));
            };
            let digest = attachment["attachmentId"]
                .as_str()
                .unwrap()
                .strip_prefix("sha256:")
                .unwrap();
            let path = home
                .join("attachments\\v1\\files")
                .join(&digest[..2])
                .join(digest)
                .join("notes.txt");
            const FILE_TEXT: &str = "The read tool receives the original file bytes.\n";
            assert_eq!(fs::read_to_string(&path)?, FILE_TEXT);
            let spare = path.with_file_name("unattached.txt");
            assert_eq!(fs::read_to_string(&spare)?, FILE_TEXT);
            let response = scope.spawn(move || {
                let (socket, body) = managed_model_request(&model)?;
                let message = body["messages"].as_array().unwrap().last().unwrap();
                let handle = message["content"][0]["text"].as_str().expect("native file handle");
                assert!(handle.contains(&format!("verbatim read-only copy saved at {}", json!(path))));
                assert!(!handle.contains(FILE_TEXT.trim()));
                let mut frames = vec![json!({"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":0}}})];
                for (index, (id, path)) in [("read-attachment", path), ("read-unattached", spare)].into_iter().enumerate() {
                    frames.extend([
                        json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":id,"name":"read","input":{}}}),
                        json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":json!({"file_path":path}).to_string()}}),
                        json!({"type":"content_block_stop","index":index}),
                    ]);
                }
                frames.extend([
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}),
                    json!({"type":"message_stop"}),
                ]);
                let stream: String = frames.iter().map(|frame| format!("event: {}\ndata: {frame}\n\n", frame["type"].as_str().unwrap())).collect();
                write_managed_fixture(socket, &stream)?;
                let (socket, body) = managed_model_request(&model)?;
                let message = body["messages"].as_array().unwrap().last().unwrap();
                let results = message["content"].as_array().unwrap();
                let tool = |id| results.iter().find(|block| block["tool_use_id"] == id).expect("read tool result");
                let attached = tool("read-attachment");
                assert_eq!(attached["is_error"], false, "{attached}");
                assert!(attached["content"][0]["text"].as_str().unwrap().contains(FILE_TEXT.trim()));
                let unattached = tool("read-unattached");
                assert_eq!(unattached["is_error"], true, "{unattached}");
                assert!(unattached["content"][0]["text"].as_str().unwrap().contains("not an attachment in this session"));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let journal = fixture.host.journal();
            let mut pending = Some(reply);
            let outcome = run_interactive_turn(
                InteractiveTurn {
                    data_dir: sessions_dir.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: String::new(),
                    submitted_prompt: Some(prompt),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: None,
                    scripted_model: None,
                    allowed_tools: ["read".to_owned()].into(),
                },
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice {
                        journal.committed(event);
                        if event["type"] == "user/message"
                            && let Some(reply) = pending.take()
                        {
                            let _ = reply.send(ActionResult::Accepted);
                        }
                    }
                    Ok(())
                },
                None,
            );
            response.join().unwrap()?;
            client.join().unwrap()?;
            assert_eq!(outcome?, TurnOutcome::Completed);
            Ok(())
        })?;
        fixture.close()?;
        let reopened = FixtureHost::start(home, Some(selected()))?;
        reopened.exercise("session-file-reopen", Some("selected"))?;
        reopened.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_image_upload_reaches_native_model_and_reopens() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let sessions_dir = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&sessions_dir)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let selected = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(selected()))?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| fixture.exercise("session-image", Some("selected")));
            let HostEvent::TurnAction {
                action: TurnAction::Prompt { prompt, .. },
                reply,
            } = wait_for_update(&fixture.updates)?
            else {
                return Err(io::Error::other("expected the image-only prompt"));
            };
            assert_eq!(prompt.request_id, "desktop-image-prompt");
            assert!(prompt.text().is_empty());
            let [SubmittedContent::Image { attachment }] = prompt.content.as_slice() else {
                return Err(io::Error::other("expected one admitted image reference"));
            };
            let digest = attachment["attachmentId"]
                .as_str()
                .unwrap()
                .strip_prefix("sha256:")
                .unwrap();
            let path = home
                .join("attachments/v1/objects")
                .join(&digest[..2])
                .join(digest);
            assert_eq!(
                fs::metadata(path)?.len(),
                attachment["bytes"].as_u64().unwrap()
            );
            let response = scope.spawn(move || {
                respond_to_managed_model(model, |body| {
                    let content = body["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_array()
                        .unwrap();
                    let image = content
                        .iter()
                        .find(|block| block["type"] == "image")
                        .expect("image delivered to DeepSeek");
                    assert_eq!(image["source"]["type"], "base64");
                    assert!(
                        image["source"]["data"]
                            .as_str()
                            .is_some_and(|data| data.len() > 64)
                    );
                })
            });
            let journal = fixture.host.journal();
            let mut pending = Some(reply);
            let outcome = run_interactive_turn(
                InteractiveTurn {
                    data_dir: sessions_dir.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: prompt.text(),
                    submitted_prompt: Some(prompt),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: Some(desktop_installation()?),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice {
                        journal.committed(event);
                        if event["type"] == "user/message"
                            && let Some(reply) = pending.take()
                        {
                            let _ = reply.send(ActionResult::Accepted);
                        }
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
            response.join().unwrap()?;
            client.join().unwrap()
        })?;
        fixture.close()?;
        let reopened = FixtureHost::start(home, Some(selected()))?;
        reopened.exercise("session-image-reopen", Some("selected"))?;
        reopened.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_message_feedback_uses_the_rust_session_and_reopens() -> io::Result<()> {
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        prepare_session_browser(&home)?;
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let script = root.path().join("message-feedback.json");
        let id = "feedback-owner";
        let other = "feedback-unrelated";
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            br#"[{"text":["A finalized response for feedback."]}]"#,
        )?;
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&workspace, other, "read-only")?;
        let unrelated = store.committed_log(&workspace, other)?;
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: data.clone(),
                dsh_home: home.clone(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Run the feedback fixture.".into(),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script.clone()),
                allowed_tools: Default::default(),
            },
            &Cancellation::default(),
            &mut |_| Ok(()),
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        let initial = store.committed_log(&workspace, id)?;
        let message = |kind: &str| {
            initial
                .events()
                .iter()
                .find(|event| event["type"] == kind)
                .and_then(|event| {
                    event["data"]["message"]["id"]
                        .as_str()
                        .or_else(|| event["data"]["id"].as_str())
                })
                .expect("durable message ID")
        };
        let message_id = message("assistant/message");
        let user_id = message("user/message");
        let open = || {
            FixtureHost::start_page(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.into(),
                }),
                PluginsPage::Session,
            )
        };
        let exercise = |fixture: &FixtureHost, stage| {
            fixture.exercise_with_endpoint(
                "message-feedback",
                Some(id),
                Some(
                    &json!({
                        "messageId": message_id, "userId": user_id, "otherSession": other,
                        "stage":stage, "fixtureRoot":root.path(),
                    })
                    .to_string(),
                ),
            )
        };
        let fixture = open()?;
        exercise(&fixture, "put")?;
        let changed = store.committed_log(&workspace, id)?;
        let changes = &changed.events()[initial.events().len()..];
        assert_eq!(changes.len(), 2);
        assert!(
            changes
                .iter()
                .all(|event| event["type"] == "feedback/message-put"
                    && event["data"]["sessionId"] == id
                    && event["data"]["item"]["messageId"] == message_id
                    && event.get("surfaceOp").is_none())
        );
        assert_eq!(changes[0]["data"]["item"]["rating"], "positive");
        assert_eq!(changes[1]["data"]["item"]["rating"], "negative");
        crate::conversation::assert_native_reply_feedback(
            &store.history(&workspace, id)?,
            changed.events(),
            message_id,
            Some("negative"),
        );
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        assert_eq!(
            mirror.committed_log(&workspace, id)?.events(),
            initial.events()
        );
        expect_feedback_updates(&fixture, 2)?;
        fixture.close()?;

        let reopened = open()?;
        exercise(&reopened, "reopen")?;
        expect_feedback_updates(
            &reopened,
            if env::var_os("DSHR_TEST_CHROME").is_some() {
                3
            } else {
                1
            },
        )?;
        reopened.close()?;
        let final_log = store.committed_log(&workspace, id)?;
        let removed = &final_log.events()[changed.events().len()..];
        if env::var_os("DSHR_TEST_CHROME").is_some() {
            assert_eq!(removed.len(), 3);
            assert_eq!(removed[1]["type"], "feedback/message-put");
            assert_eq!(removed[1]["data"]["item"]["note"], "从原版界面提交。");
            assert_eq!(removed[2]["type"], "feedback/message-delete");
        } else {
            assert_eq!(removed.len(), 1);
        }
        assert_eq!(removed[0]["type"], "feedback/message-delete");
        assert_eq!(
            removed[0]["data"],
            json!({"sessionId":id,"messageId":message_id})
        );
        crate::conversation::assert_native_reply_feedback(
            &store.history(&workspace, id)?,
            final_log.events(),
            message_id,
            None,
        );
        assert_eq!(
            store.committed_log(&workspace, other)?.events(),
            unrelated.events()
        );
        let running = open()?;
        let journal = running.host.journal();
        let input = InteractiveInput::default();
        let turn = InteractiveTurn {
            data_dir: data,
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: "Hold a new turn open while rating the previous reply.".into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(input.clone()),
            submitted_prompt: None,
            managed_provider_home: None,
            desktop_image_runtime: None,
            scripted_model: Some(script),
            allowed_tools: Default::default(),
        };
        thread::scope(|scope| -> io::Result<()> {
            let (started, wait_started) = mpsc::channel();
            let (release, wait_release) = mpsc::channel();
            let worker = scope.spawn(move || {
                run_interactive_turn(
                    turn,
                    &Cancellation::default(),
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice {
                            journal.committed(event);
                            if event["type"] == "turn/start" {
                                started.send(()).map_err(io::Error::other)?;
                                wait_release
                                    .recv_timeout(Duration::from_secs(12))
                                    .map_err(io::Error::other)?;
                            }
                        }
                        Ok(())
                    },
                    None,
                )
            });
            wait_started
                .recv_timeout(Duration::from_secs(8))
                .map_err(io::Error::other)?;
            let browser = scope.spawn(|| exercise(&running, "live"));
            let HostEvent::TurnAction {
                action: TurnAction::MessageFeedback(write),
                reply,
            } = wait_for_update(&running.updates)?
            else {
                return Err(io::Error::other(
                    "feedback did not reach the live session owner",
                ));
            };
            let result = input.commit_message_feedback(write)?;
            release.send(()).map_err(io::Error::other)?;
            let result = result.blocking_recv().map_err(io::Error::other)??;
            assert!(matches!(result, MessageFeedbackResult::Committed));
            reply
                .send(ActionResult::Feedback(result))
                .map_err(io::Error::other)?;
            browser.join().expect("live message feedback client")?;
            assert_eq!(
                worker.join().expect("live message feedback turn")?,
                TurnOutcome::Completed
            );
            Ok(())
        })?;
        expect_feedback_updates(&running, 1)?;
        running.close()?;
        let live = store.committed_log(&workspace, id)?;
        let events = &live.events()[final_log.events().len()..];
        let writes = events
            .iter()
            .filter(|event| event["type"] == "feedback/message-put")
            .collect::<Vec<_>>();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["data"]["item"]["messageId"], message_id);
        Ok(())
    }

    fn expect_feedback_updates(fixture: &FixtureHost, count: usize) -> io::Result<()> {
        for _ in 0..count {
            assert!(matches!(
                wait_for_update(&fixture.updates)?,
                HostEvent::FeedbackChanged
            ));
        }
        Ok(())
    }

    fn prepare_session_browser(home: &Path) -> io::Result<()> {
        if env::var_os("DSHR_TEST_CHROME").is_some() {
            let settings = FixtureHost::start_page(home, None, PluginsPage::Settings)?;
            settings.exercise_with_endpoint(
                "provider-configure",
                None,
                Some("http://127.0.0.1:1/session-browser-test"),
            )?;
            settings.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_feedback_uses_the_original_form_and_command() -> io::Result<()> {
        use crate::conversation::session_export::selected_command;

        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        prepare_session_browser(&home)?;
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let id = "session-feedback";
        let other = "unrelated-feedback";
        store.set_permission(&workspace, id, "read-only")?;
        store.set_permission(&workspace, other, "workspace-write")?;
        let initial = store.committed_log(&workspace, id)?;
        let other_before = store.committed_log(&workspace, other)?;
        let fixture = FixtureHost::start_page(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
            PluginsPage::Session,
        )?;
        fixture.exercise_with_endpoint(
            "session-feedback",
            Some(id),
            Some(
                &json!({
                    "fixtureRoot":root.path(), "otherSession":other,
                })
                .to_string(),
            ),
        )?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let call = |input| {
            runtime.block_on(selected_command(
                &fixture.url,
                id,
                "feedback",
                input,
                Vec::new(),
            ))
        };
        let invalid = call("    ")?;
        assert_eq!(invalid["kind"], "error");
        let saved = call("   通过原版命令保存会话备注。  ")?;
        assert_eq!(saved["kind"], "success");
        let log = store.committed_log(&workspace, id)?;
        let entries = &log.events()[initial.events().len()..];
        let feedback = entries
            .iter()
            .filter(|event| event["type"] == "feedback/record")
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>();
        let mut expected = vec![json!({"text":"分类备注。","category":"product-interaction"})];
        if env::var_os("DSHR_TEST_CHROME").is_some() {
            expected.push(json!({"text":"从会话反馈表单填写。"}));
        }
        expected.push(json!({"text":"通过原版命令保存会话备注。"}));
        assert_eq!(feedback, expected);
        let tail = &entries[entries.len() - 5..];
        assert_eq!(
            tail.iter()
                .map(|event| event["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "command/run",
                "command/done",
                "command/run",
                "feedback/record",
                "command/done"
            ]
        );
        assert!(tail[2]["data"].get("args").is_none());
        assert!(entries.iter().all(|event| event.get("surfaceOp").is_none()));
        assert_eq!(
            other_before.events(),
            store.committed_log(&workspace, other)?.events()
        );
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        assert_eq!(
            mirror.committed_log(&workspace, id)?.events(),
            initial.events()
        );
        expect_feedback_updates(
            &fixture,
            if env::var_os("DSHR_TEST_CHROME").is_some() {
                4
            } else {
                3
            },
        )?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_host_routes_permission_to_the_desktop_process() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().to_path_buf();
        let workspace = home.join("selected-workspace");
        let other_workspace = home.join("other-workspace");
        fs::create_dir(&workspace)?;
        fs::create_dir(&other_workspace)?;
        let sessions = InteractiveSessions::open(&home.join("sessions"))?;
        sessions.set_permission(&workspace, "selected", "read-only")?;
        sessions.set_permission(&other_workspace, "other", "read-only")?;
        let other_seq = sessions.history(&other_workspace, "other")?.through_seq;
        let fixture = FixtureHost::start(
            &home,
            Some(ActiveSession {
                store: sessions.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        let initial = mirror.history(&workspace, "selected")?.through_seq;

        fixture.exercise("permission", Some("selected"))?;
        let HostEvent::Permission(current) =
            fixture.updates.recv_blocking().map_err(io::Error::other)?
        else {
            return Err(io::Error::other("expected native permission notification"));
        };
        assert_eq!(current.current_value, "workspace-write");
        let native = sessions.history(&workspace, "selected")?;
        assert_eq!(native.permission.current_value, "workspace-write");
        assert!(native.through_seq > initial);
        assert_eq!(
            sessions.history(&other_workspace, "other")?.through_seq,
            other_seq
        );
        let isolated = mirror.history(&workspace, "selected")?;
        assert_eq!(isolated.permission.current_value, "read-only");
        assert_eq!(isolated.through_seq, initial);
        assert_eq!(mirror.list()?.len(), 1);

        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_model_picker_uses_the_selected_rust_session() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("selected-workspace");
        let other_workspace = home.join("other-workspace");
        fs::create_dir(&workspace)?;
        fs::create_dir(&other_workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let initial = store.set_model(
            &workspace,
            "selected",
            "deepseek-flash",
            Some(ReasoningEffort::Off),
            None,
        )?;
        store.set_permission(&other_workspace, "other", "read-only")?;
        let other_seq = store.history(&other_workspace, "other")?.through_seq;
        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(active()))?;
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        let original = mirror.history(&workspace, "selected")?.through_seq;
        fixture.exercise("model", Some("selected"))?;
        let HostEvent::Model {
            selected: pro,
            preference_error: None,
        } = fixture.updates.recv_blocking().map_err(io::Error::other)?
        else {
            return Err(io::Error::other("expected native model update"));
        };
        assert_eq!(pro.model, "deepseek-v4-pro");
        assert_eq!(pro.reasoning_effort.as_deref(), Some("high"));
        let HostEvent::Permission(permission) =
            fixture.updates.recv_blocking().map_err(io::Error::other)?
        else {
            return Err(io::Error::other("expected native permission update"));
        };
        assert_eq!(permission.current_value, "workspace-write");
        let HostEvent::Model {
            selected: flash,
            preference_error: None,
        } = fixture.updates.recv_blocking().map_err(io::Error::other)?
        else {
            return Err(io::Error::other("expected native model update"));
        };
        assert_eq!(flash.model, "deepseek-flash");
        assert_eq!(flash.reasoning_effort.as_deref(), Some("max"));
        assert_eq!(model_preferences::load(home)?, flash);
        let native = store.history(&workspace, "selected")?;
        assert_eq!(native.model.as_ref(), Some(&flash));
        assert!(native.through_seq > original);
        let isolated = mirror.history(&workspace, "selected")?;
        assert_eq!(isolated.model.as_ref(), Some(&initial));
        assert_eq!(isolated.through_seq, original);
        assert_eq!(
            store.history(&other_workspace, "other")?.through_seq,
            other_seq
        );
        fixture.close()?;
        let reopened = FixtureHost::start(home, Some(active()))?;
        reopened.exercise("model-reopen", Some("selected"))?;
        reopened.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_plugin_preferences_survive_host_restart() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let original = store.history(&workspace, "selected")?.through_seq;

        let manager = FixtureHost::start(home, None)?;
        assert!(
            InteractiveSessions::open(&manager.files.path().join("host-sessions"))?
                .list()?
                .is_empty()
        );
        manager.exercise("disable", None)?;
        manager.close()?;

        let session = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        session.exercise("reenable", Some("selected"))?;
        session.close()?;

        let reopened = FixtureHost::start(home, None)?;
        reopened.exercise("verify-enabled", None)?;
        reopened.close()?;
        assert_eq!(store.history(&workspace, "selected")?.through_seq, original);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_assistant_stream_reconnects_and_settles_once() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("stream.json");
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            r#"[{"reasoning":["Thinking before text."],"text":["Stream alpha."," 再见。"],"delay_ms":1300}]"#,
        )?;
        let store = InteractiveSessions::open(&data_dir)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store,
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let client =
                scope.spawn(|| fixture.exercise("session-assistant-stream", Some("selected")));
            for (request_id, stop) in [("completed-stream", false), ("interrupted-stream", true)] {
                let HostEvent::TurnAction {
                    action: TurnAction::Prompt { prompt, .. },
                    reply,
                } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other("expected a prompt for the stream fixture"));
                };
                assert_eq!(prompt.request_id, request_id);
                let cancel = Cancellation::default();
                let worker_cancel = cancel.clone();
                let journal = compatibility_journal::TurnJournal::linked(fixture.host.journal());
                let request = InteractiveTurn {
                    data_dir: data_dir.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "selected".into(),
                    prompt: prompt.text(),
                    submitted_prompt: Some(prompt),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: Some(InteractiveInput::default()),
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script.clone()),
                    allowed_tools: Default::default(),
                };
                fixture.host.turn_activity(true, false);
                let turn = scope.spawn(move || {
                    let mut reply = Some(reply);
                    let result = run_interactive_turn(
                        request,
                        &worker_cancel,
                        &mut |notice| {
                            match notice {
                                Notification::Committed { event, .. } => {
                                    journal.committed(event);
                                    if event["type"] == "step/start"
                                        && let Some(reply) = reply.take()
                                    {
                                        let _ = reply.send(ActionResult::Accepted);
                                    }
                                }
                                Notification::AssistantDelta(delta) => {
                                    journal.assistant_delta(delta)
                                }
                                _ => {}
                            }
                            Ok(())
                        },
                        None,
                    );
                    journal.finish();
                    result
                });
                if stop {
                    let action = wait_for_update(&fixture.updates);
                    cancel.cancel();
                    let HostEvent::TurnAction {
                        action: TurnAction::Cancel,
                        reply,
                    } = action?
                    else {
                        return Err(io::Error::other("expected a stop during the text stream"));
                    };
                    let _ = reply.send(ActionResult::Accepted);
                }
                let result = turn.join().unwrap()?;
                assert_eq!(
                    result,
                    if stop {
                        TurnOutcome::Aborted
                    } else {
                        TurnOutcome::Completed
                    }
                );
                fixture.host.turn_activity(false, false);
            }
            client.join().unwrap()
        })?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_nested_tool_history_keeps_the_original_dispatch_edges() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let id = "nested-tools";
        let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
            "createdAt":1,"isSeeded":false,"delegationDepth":0});
        let events = crate::conversation::nested_tool_fixture();
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &events,
        )?);
        let fixture = FixtureHost::start(
            &home,
            Some(ActiveSession {
                store: InteractiveSessions::open(&data)?,
                workspace,
                id: id.into(),
            }),
        )?;
        fixture.exercise("session-nested-tool-history", Some(id))?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_tool_arguments_reconnect_before_native_dispatch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        let id = "live-arguments";
        fs::create_dir(&workspace)?;
        fs::write(workspace.join("文档.txt"), "Result of one read.")?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        store.set_permission(&workspace, id, "read-only")?;
        let fixture = FixtureHost::start(
            &home,
            Some(ActiveSession {
                store,
                workspace: workspace.clone(),
                id: id.into(),
            }),
        )?;
        let input = InteractiveTurn {
            data_dir: data,
            dsh_home: home.clone(),
            workspace,
            session_id: id.into(),
            prompt: "Read 文档.txt.".into(),
            submitted_prompt: None,
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(InteractiveInput::default()),
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime: None,
            scripted_model: None,
            allowed_tools: ["read".to_owned()].into(),
        };
        let journal = compatibility_journal::TurnJournal::linked(fixture.host.journal());
        let cancel = Cancellation::default();
        thread::scope(|scope| -> io::Result<()> {
            let (resume, paused) = mpsc::channel();
            let server = scope.spawn(move || {
                let (mut socket, _) = managed_model_request(&listener)?;
                let frames = [
                    json!({"type":"message_start","message":{"usage":{"input_tokens":3,"output_tokens":0}}}),
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"read-live","name":"read","input":{}}}),
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":\"文"}}),
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"档.txt\"}"}}),
                    json!({"type":"content_block_stop","index":0}),
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":4}}),
                    json!({"type":"message_stop"}),
                ];
                let stream = |frames: &[Value]| frames.iter()
                    .map(|frame| format!("event: {}\ndata: {frame}\n\n", frame["type"].as_str().unwrap()))
                    .collect::<String>();
                let head = stream(&frames[..3]);
                let tail = stream(&frames[3..]);
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{head}", head.len() + tail.len())?;
                socket.flush()?;
                paused.recv_timeout(Duration::from_secs(22)).map_err(io::Error::other)?;
                socket.write_all(tail.as_bytes())?;
                socket.flush()?;
                drop(socket);
                let (socket, body) = managed_model_request(&listener)?;
                assert!(body["messages"].to_string().contains("Result of one read."));
                write_managed_fixture(socket, MANAGED_MODEL_REPLY)
            });
            let turn = scope.spawn(|| {
                let outcome = run_interactive_turn(
                    input,
                    &cancel,
                    &mut |notice| {
                        match notice {
                            Notification::AssistantDelta(delta) => journal.assistant_delta(delta),
                            Notification::Committed { event, .. } => journal.committed(event),
                            _ => (),
                        }
                        Ok(())
                    },
                    None,
                );
                journal.finish();
                outcome
            });
            let live = fixture.exercise("session-live-tool-arguments", Some(id));
            if live.is_err() {
                cancel.cancel();
                drop(resume);
                return live;
            }
            resume.send(()).map_err(io::Error::other)?;
            assert_eq!(turn.join().unwrap()?, TurnOutcome::Completed);
            server.join().unwrap()?;
            fixture.exercise("session-settled-tool-arguments", Some(id))
        })?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_approval_reconnects_and_accepts_one_live_decision() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store,
                workspace,
                id: "selected".into(),
            }),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| fixture.exercise("session-approval", Some("selected")));
            for (suffix, stopped) in [("first", false), ("stopped", true)] {
                let HostEvent::TurnAction {
                    action: TurnAction::Prompt { prompt, .. },
                    reply,
                } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other("expected the official test prompt"));
                };
                assert_eq!(prompt.request_id, format!("approval-{suffix}"));
                fixture.host.approval(ApprovalNotice {
                    id: format!("approval-{suffix}"),
                    tool_name: "write".into(),
                    call_id: format!("call-{suffix}"),
                    reason: format!("{suffix} approval fixture"),
                });
                let _ = reply.send(ActionResult::Accepted);
                let HostEvent::TurnAction { action, reply } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other("expected an approval decision or stop"));
                };
                match (stopped, action) {
                    (
                        false,
                        TurnAction::DecideApproval {
                            approval_id,
                            decision: RemoteApprovalDecision::Rejected,
                        },
                    ) => {
                        assert_eq!(approval_id, "approval-first");
                    }
                    (true, TurnAction::Cancel) => {}
                    _ => {
                        return Err(io::Error::other(
                            "unexpected or duplicate approval decision",
                        ));
                    }
                }
                fixture.host.approval_closed(&format!("approval-{suffix}"));
                let _ = reply.send(ActionResult::Accepted);
            }
            client.join().unwrap()?;
            assert!(
                fixture.updates.is_empty(),
                "a late answer must not reach the desktop"
            );
            Ok(())
        })?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_queue_actions_update_the_selected_rust_log() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["fixture"]}]"#)?;
        let input = InteractiveInput::default();
        let cancellation = Cancellation::default();
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: data_dir.clone(),
                dsh_home: home.to_owned(),
                workspace: workspace.clone(),
                session_id: "selected".into(),
                prompt: "seed the queue".into(),
                submitted_prompt: None,
                model: None,
                default_model: None,
                default_permission: None,
                input: Some(input.clone()),
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: Default::default(),
            },
            &cancellation,
            &mut |notice| {
                if let Notification::Text { .. } = notice {
                    input.submit_remote(
                        &SubmittedPrompt {
                            request_id: "queue-edit-request".into(),
                            client_time_zone: Some("Asia/Shanghai".into()),
                            content: vec![SubmittedContent::Text {
                                text: "edit me".into(),
                            }],
                        },
                        InputPlacement::Queue,
                    )?;
                    input.submit("remove me", InputPlacement::Queue)?;
                    cancellation.cancel();
                }
                Ok(())
            },
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Aborted);
        let store = InteractiveSessions::open(&data_dir)?;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| fixture.exercise("session-queue", Some("selected")));
            for (expected_action, expected_result) in [
                (QueueAction::Steer, QueueActionResult::SteerUnavailable),
                (
                    QueueAction::Edit {
                        texts: vec!["edited ".into(), "by original client".into()],
                    },
                    QueueActionResult::Applied,
                ),
                (QueueAction::Remove, QueueActionResult::Applied),
                (QueueAction::Remove, QueueActionResult::Missing),
            ] {
                let HostEvent::TurnAction {
                    action: TurnAction::UpdateQueue { item, action },
                    reply,
                } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other(
                        "expected the official updateQueue request",
                    ));
                };
                assert_eq!(action, expected_action);
                let (outcome, _) = store.update_queue(&workspace, "selected", &item, action)?;
                assert_eq!(outcome, expected_result);
                fixture.host.journal().refresh();
                let _ = reply.send(outcome.into());
            }
            client.join().unwrap()
        })?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_turn_routes_share_the_rust_writer_and_cancel_signal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["reply"],"delay_ms":10000}]"#)?;
        let store = InteractiveSessions::open(&data_dir)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(active()))?;
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| fixture.exercise("session-turn", Some("selected")));
            let HostEvent::TurnAction {
                action: TurnAction::Prompt { prompt, placement },
                reply,
            } = wait_for_update(&fixture.updates)?
            else {
                return Err(io::Error::other(
                    "expected one prompt from the official remote",
                ));
            };
            assert_eq!(placement, InputPlacement::Queue);
            assert_eq!(prompt.request_id, "official-web-prompt");
            assert_eq!(prompt.client_time_zone.as_deref(), Some("Asia/Shanghai"));
            assert_eq!(prompt.text(), "Official window test");
            let cancel = Cancellation::default();
            let worker_cancel = cancel.clone();
            fixture.host.turn_activity(true, false);
            let journal = fixture.host.journal();
            let data_dir = &data_dir;
            let workspace = &workspace;
            let turn = scope.spawn(move || {
                let mut reply = Some(reply);
                run_interactive_turn(
                    InteractiveTurn {
                        data_dir: data_dir.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: "selected".into(),
                        prompt: prompt.text(),
                        submitted_prompt: Some(prompt),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(script),
                        allowed_tools: Default::default(),
                    },
                    &worker_cancel,
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice {
                            journal.committed(event);
                            if event["type"] == "step/start"
                                && let Some(reply) = reply.take()
                            {
                                let _ = reply.send(ActionResult::Accepted);
                            }
                        }
                        Ok(())
                    },
                    None,
                )
            });
            let action = wait_for_update(&fixture.updates);
            cancel.cancel();
            let HostEvent::TurnAction {
                action: TurnAction::Cancel,
                reply,
            } = action?
            else {
                return Err(io::Error::other("expected stop without a duplicate prompt"));
            };
            let _ = reply.send(ActionResult::Accepted);
            assert_eq!(turn.join().unwrap()?, TurnOutcome::Aborted);
            client.join().unwrap()?;
            fixture.host.turn_activity(false, false);
            Ok(())
        })?;
        fixture.close()?;
        let before = store.history(&workspace, "selected")?.through_seq;
        let reopened = FixtureHost::start(home, Some(active()))?;
        reopened.exercise("session-turn-reopen", Some("selected"))?;
        assert!(
            reopened.updates.is_empty(),
            "a durable retry must not reach the writer"
        );
        reopened.close()?;
        assert_eq!(store.history(&workspace, "selected")?.through_seq, before);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_title_renames_in_both_directions() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let other = home.join("other");
        fs::create_dir(&workspace)?;
        fs::create_dir(&other)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        store.set_permission(&workspace, "selected", "read-only")?;
        store.set_permission(&other, "other", "read-only")?;
        let unchanged = store.rename(&other, "other", "隔离会话", 80)?;

        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(active()))?;
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        let native = thread::scope(|scope| {
            let adapter = scope.spawn(|| {
                let HostEvent::Title(title) = wait_for_update(&fixture.updates)? else {
                    return Err(io::Error::other("expected native title update"));
                };
                assert_eq!(title.title, "同一会话 的标题");
                assert_eq!(store.title(&workspace, "selected")?.as_ref(), Some(&title));
                assert_eq!(mirror.title(&workspace, "selected")?, None);
                let native = store.rename(&workspace, "selected", "原生名称 👩‍💻", 80)?;
                fixture.host.journal().refresh();
                Ok::<_, io::Error>(native)
            });
            fixture.exercise("session-title", Some("selected"))?;
            adapter.join().unwrap()
        })?;
        fixture.close()?;
        assert_eq!(store.title(&other, "other")?, Some(unchanged));
        assert_eq!(store.history(&workspace, "selected")?.title, Some(native));
        let reopened = FixtureHost::start(home, Some(active()))?;
        reopened.exercise("session-title-reopen", Some("selected"))?;
        reopened.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_desktop_experimental_title_bundle_supersedes_older_prompts() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data = home.join("sessions");
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.exercise("bundle-title-enable", None)?;
        settings.close()?;

        let store = InteractiveSessions::open(&data)?;
        let id = "experimental-title";
        let prompts = [
            "Explain the account report.",
            "Include tax reporting details.",
            "Change the topic to monthly forecasts.",
            "Prepare the annual totals.",
        ];
        let (titles, updates) = async_channel::unbounded();
        let desktop = ChildTurns::default().with_title_updates(titles);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let outcome = |prompt: &str| -> io::Result<TurnOutcome> {
            dshr_agent_core::run_interactive_turn_with_preset(
                InteractiveTurn {
                    data_dir: data.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: id.into(),
                    prompt: prompt.into(),
                    model: None,
                    default_model: None,
                    default_permission: None,
                    submitted_prompt: None,
                    input: None,
                    managed_provider_home: Some(home.join("official-desktop")),
                    desktop_image_runtime: Some(desktop_installation()?),
                    scripted_model: None,
                    allowed_tools: Default::default(),
                },
                |recorded, locked| desktop.resolve_preset(home, &workspace, id, recorded, locked),
                &Cancellation::with_timeout(Duration::from_secs(20))?,
                &mut |_| Ok(()),
                None,
            )
        };
        let answer_title = |socket, title: &str| {
            write_managed_fixture(
                socket,
                &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", title),
            )
        };
        let next_title = || -> io::Result<dshr_agent_core::DesktopTitleUpdate> {
            runtime
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(8), updates.recv()).await
                })
                .map_err(io::Error::other)?
                .map_err(io::Error::other)
        };
        thread::scope(|scope| -> io::Result<()> {
            let (send, title_requests) = mpsc::channel();
            let fixture_store = &store;
            let fixture_workspace = &workspace;
            let fixture_listener = &listener;
            let server = scope.spawn(move || -> io::Result<()> {
                for (index, _) in prompts.iter().enumerate() {
                    for _ in 0..2 {
                        let (socket, body) = managed_model_request(fixture_listener)?;
                        let text = body["messages"][0]["content"][0]["text"]
                            .as_str()
                            .unwrap_or_default();
                        let all = text.strip_prefix(
                            "Generate the session title from this JSON array of human messages:\n",
                        );
                        let anchored =
                            text.strip_prefix("Update the session title from this JSON object:\n");
                        let Some(frame) = all.or(anchored) else {
                            write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                            continue;
                        };
                        let frame: Value = serde_json::from_str(frame)?;
                        let messages = if index == 0 {
                            frame
                                .as_array()
                                .expect("first title uses the array framing")
                        } else {
                            let anchor = if index < 3 {
                                "初次报告"
                            } else {
                                "每月预测"
                            };
                            assert_eq!(frame["currentTitle"], anchor);
                            frame["messages"]
                                .as_array()
                                .expect("follow-up title keeps its anchor")
                        };
                        assert_eq!(
                            messages
                                .iter()
                                .map(|message| message["text"].as_str().unwrap())
                                .collect::<Vec<_>>(),
                            prompts[..=index]
                        );
                        assert_eq!(body["max_tokens"], 64);
                        let log = fixture_store.committed_log(fixture_workspace, id)?;
                        assert_eq!(
                            log.events()
                                .iter()
                                .filter(|event| event["type"] == "session/title-llm-request")
                                .count(),
                            index + 1
                        );
                        send.send(socket).map_err(io::Error::other)?;
                    }
                }
                Ok(())
            });
            let take_title_request = || {
                title_requests
                    .recv_timeout(Duration::from_secs(14))
                    .map_err(io::Error::other)
            };
            assert_eq!(outcome(prompts[0])?, TurnOutcome::Completed);
            answer_title(take_title_request()?, "初次报告")?;
            assert_eq!(next_title()?.title.title, "初次报告");

            assert_eq!(outcome(prompts[1])?, TurnOutcome::Completed);
            let superseded = take_title_request()?;
            assert_eq!(outcome(prompts[2])?, TurnOutcome::Completed);
            answer_title(take_title_request()?, "每月预测")?;
            assert_eq!(next_title()?.title.title, "每月预测");
            let _ = answer_title(superseded, "旧报告标题");

            assert_eq!(outcome(prompts[3])?, TurnOutcome::Completed);
            let disabled = take_title_request()?;
            let manager = FixtureHost::start(home, None)?;
            manager.exercise("bundle-title-disable", None)?;
            manager.close()?;
            answer_title(disabled, "已禁用标题")?;
            assert!(
                runtime
                    .block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), updates.recv()).await
                    })
                    .is_err()
            );
            server.join().unwrap()
        })?;
        let log = store.committed_log(&workspace, id)?;
        let title_events: Vec<_> = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "session/title" && event["data"]["source"]["kind"] == "provider"
            })
            .collect();
        assert_eq!(title_events.len(), 2);
        assert_eq!(title_events[1]["data"]["title"], "每月预测");
        assert_eq!(
            title_events[1]["data"]["source"]["provider"],
            "session-title-all-prompts-llm"
        );
        assert_eq!(
            title_events[1]["data"]["messageSeqs"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_desktop_generates_original_model_titles_after_the_main_turn() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data = home.join("sessions");
        let workspace = home.join("workspace");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        let (titles, updates) = async_channel::unbounded();
        let desktop = ChildTurns::default().with_title_updates(titles);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let generated = "标题由原包生成";
        for (id, pin, early) in [
            ("late-model-title", false, false),
            ("keep-manual-title", true, false),
            ("live-model-title", false, true),
        ] {
            let (release_title, ready) = mpsc::channel();
            let (title_started, title_request_received) = mpsc::channel();
            thread::scope(|scope| -> io::Result<()> {
                let server_listener = &listener;
                let server_store = &store;
                let server_workspace = &workspace;
                let server = scope.spawn(move || -> io::Result<()> {
                    let mut title_request = None;
                    let mut main_request = None;
                    for request in 1..=2 {
                        let (socket, body) =
                            managed_model_request(server_listener).map_err(|error| {
                                io::Error::other(format!("{id} request {request}: {error}"))
                            })?;
                        let input = body["messages"][0]["content"][0]["text"]
                            .as_str()
                            .unwrap_or_default();
                        if input.starts_with("Generate the session title from this JSON array") {
                            let log = server_store.committed_log(server_workspace, id)?;
                            assert!(
                                log.events()
                                    .iter()
                                    .any(|event| event["type"] == "session/title-llm-request")
                            );
                            assert!(input.contains("Summarize the first human prompt"));
                            title_request = Some(socket);
                            let _ = title_started.send(());
                        } else if early {
                            main_request = Some(socket);
                        } else {
                            write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                        }
                    }
                    if !early {
                        ready
                            .recv_timeout(Duration::from_secs(12))
                            .map_err(io::Error::other)?;
                    }
                    let socket = title_request
                        .ok_or_else(|| io::Error::other("missing original title request"))?;
                    write_managed_fixture(
                        socket,
                        &MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", generated),
                    )?;
                    if let Some(main) = main_request {
                        let deadline = Instant::now() + Duration::from_secs(6);
                        while server_store
                            .title(server_workspace, id)?
                            .is_none_or(|title| title.title != generated)
                        {
                            assert!(
                                Instant::now() < deadline,
                                "the title must be visible while the main stream is open"
                            );
                            thread::sleep(Duration::from_millis(20));
                        }
                        write_managed_fixture(main, MANAGED_MODEL_REPLY)?;
                    }
                    Ok(())
                });
                let outcome = dshr_agent_core::run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: "Summarize the first human prompt in the title fixture.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: Some(desktop_installation()?),
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        desktop.resolve_preset(home, &workspace, id, recorded, locked)
                    },
                    &Cancellation::with_timeout(Duration::from_secs(15))?,
                    &mut |_| Ok(()),
                    None,
                );
                assert_eq!(outcome?, TurnOutcome::Completed);
                title_request_received
                    .recv_timeout(Duration::from_secs(12))
                    .map_err(io::Error::other)?;
                let before = store
                    .title(&workspace, id)?
                    .expect("the first prompt should provide a fallback");
                assert_eq!(
                    before.title,
                    if early {
                        generated
                    } else {
                        "Summarize the first human prompt"
                    }
                );
                if pin {
                    store.rename(&workspace, id, "手动固定名称", 80)?;
                }
                if !early {
                    release_title.send(()).map_err(io::Error::other)?;
                }
                server.join().unwrap().map_err(|error| {
                    let types = store.committed_log(&workspace, id).map(|log| {
                        log.events()
                            .iter()
                            .filter_map(|event| event["type"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    });
                    io::Error::other(format!("{error}. Committed events {types:?}"))
                })
            })?;
            let update = runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(if pin { 2 } else { 8 }), updates.recv())
                    .await
            });
            let log = store.committed_log(&workspace, id)?;
            let title = store.title(&workspace, id)?.unwrap();
            if pin {
                assert!(update.is_err());
                assert_eq!(title.title, "手动固定名称");
            } else {
                let update = update
                    .map_err(io::Error::other)?
                    .map_err(io::Error::other)?;
                assert_eq!(
                    (update.workspace, update.session_id, update.title),
                    (workspace.clone(), id.into(), title.clone())
                );
                assert_eq!(title.title, generated);
                let end = log
                    .events()
                    .iter()
                    .find(|event| event["type"] == "turn/end")
                    .unwrap();
                assert_eq!(title.seq < end["seq"].as_u64().unwrap(), early);
                let title_event = log
                    .events()
                    .iter()
                    .find(|event| event["seq"] == title.seq)
                    .unwrap();
                assert_eq!(
                    title_event["data"]["source"],
                    json!({
                        "kind":"provider", "provider":"session-title-first-prompt-llm",
                        "model":{"provider":"deepseek-official", "model":"deepseek-flash"}
                    })
                );
            }
        }
        let id = "late-model-title";
        let reopened = FixtureHost::start(
            home,
            Some(ActiveSession {
                store,
                workspace,
                id: id.into(),
            }),
        )?;
        reopened.exercise("session-title-model-reopen", Some(id))?;
        reopened.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_title_fallback_follows_the_committed_first_prompt() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data_dir = home.join("sessions");
        let workspace = home.join("workspace");
        let script = home.join("model.json");
        let subscribed = home.join("title-subscribed");
        let official = home.join("official-desktop");
        let profile = official.join("profiles/desktop");
        fs::create_dir(&workspace)?;
        fs::create_dir_all(&profile)?;
        fs::write(
            profile.join("cordis.patch.yml"),
            "- id: session-title\n  config:\n    fallbackMaxWords: 3\n    fallbackMaxBytes: 11\n    maxTitleBytes: 80\n",
        )?;
        fs::write(&script, r#"[{"text":["title fixture reply"]}]"#)?;
        let store = InteractiveSessions::open(&data_dir)?;
        let active = || ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: "selected".into(),
        };
        let fixture = FixtureHost::start(home, Some(active()))?;
        let journal = fixture.host.journal();
        let model = |session: &str, prompt: &str| {
            assert_eq!(
                run_interactive_turn(
                    InteractiveTurn {
                        data_dir: data_dir.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: session.into(),
                        prompt: prompt.into(),
                        submitted_prompt: None,
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        managed_provider_home: Some(official.clone()),
                        desktop_image_runtime: None,
                        scripted_model: Some(script.clone()),
                        allowed_tools: Default::default(),
                    },
                    &Cancellation::default(),
                    &mut |event| {
                        if let Notification::Committed {
                            event,
                            session: "selected",
                        } = event
                        {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                )?,
                TurnOutcome::Completed
            );
            Ok::<_, io::Error>(())
        };
        thread::scope(|scope| {
            let producer = scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(8);
                while !subscribed.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(20));
                }
                if !subscribed.exists() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "title client did not subscribe",
                    ));
                }
                model("selected", "   \u{200b}请 \t整理 目录 细节")
            });
            fixture.exercise_with_endpoint(
                "session-title-fallback",
                Some("selected"),
                subscribed.to_str(),
            )?;
            producer.join().unwrap()
        })?;
        model("selected", "Second prompt must keep the first title.")?;
        fixture.close()?;
        let log = store.committed_log(&workspace, "selected")?;
        let first = log
            .events()
            .iter()
            .find(|event| event["type"] == "user/message")
            .unwrap();
        let titles: Vec<_> = log
            .events()
            .iter()
            .filter(|event| event["type"] == "session/title")
            .collect();
        assert_eq!(titles.len(), 1);
        assert_eq!(
            titles[0]["data"],
            json!({
                "title": "请 整理",
                "source": {"kind": "fallback"},
                "messageSeqs": [first["seq"]]
            })
        );
        let reopened = FixtureHost::start(home, Some(active()))?;
        reopened.exercise("session-title-fallback-reopen", Some("selected"))?;
        reopened.close()?;

        fs::write(
            profile.join("cordis.patch.yml"),
            "- id: session-title\n  disabled: true\n",
        )?;
        model("disabled", "Disabled title fixture")?;
        assert_eq!(store.title(&workspace, "disabled")?, None);
        fs::write(
            profile.join("cordis.patch.yml"),
            "- id: session-title\n  config:\n    fallbackMaxWords: 3\n",
        )?;
        model("invalid", "Incomplete title configuration")?;
        assert_eq!(store.title(&workspace, "invalid")?, None);
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_fork_uses_official_seed_and_continues_in_rust() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let data_dir = home.join("sessions");
        let workspace = home.join("workspace");
        let script = home.join("model.json");
        let source_file = home.join("fork-source.json");
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            r#"[{"calls":[{"name":"count_chars","arguments":{"text":"abc"}}]},{"text":["fixture answer"]}]"#,
        )?;
        let store = InteractiveSessions::open(&data_dir)?;
        let selected = |id: &str| ActiveSession {
            id: id.into(),
            workspace: workspace.clone(),
            store: store.clone(),
        };
        let empty = FixtureHost::start(home, Some(selected("empty")))?;
        empty.exercise("session-fork-empty", Some("empty"))?;
        empty.close()?;

        store.set_permission(&workspace, "source", "read-only")?;
        store.set_agent_preset(&workspace, "source", "standard", false)?;
        let run = |id: &str, prompt: &str| {
            assert_eq!(
                run_interactive_turn(
                    InteractiveTurn {
                        dsh_home: home.into(),
                        data_dir: data_dir.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: prompt.into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(script.clone()),
                        allowed_tools: ["count_chars".into()].into_iter().collect(),
                    },
                    &Cancellation::default(),
                    &mut |_| Ok(()),
                    None
                )?,
                TurnOutcome::Completed
            );
            Ok::<_, io::Error>(())
        };
        run("source", "Finish the first turn.")?;
        run("source", "Finish the second turn.")?;
        let completed_boundary = store.rename(&workspace, "source", "源会话", 80)?.seq;
        let persistence = SessionPersistence::new(&data_dir, Encoding::Zstandard)?;
        let (mut writer, _) = persistence.open_write("source", None)?;
        writer.append(&[json!({
            "type": "turn/start", "seq": completed_boundary + 1, "time": 10, "data": {"turn": 3}
        })])?;
        let parent = store.committed_log(&workspace, "source")?;
        fs::write(
            &source_file,
            serde_json::to_vec(&json!({
                "events": parent.events(), "completedBoundary": completed_boundary,
            }))?,
        )?;
        let fixture = FixtureHost::start(home, Some(selected("source")))?;
        fixture.exercise_with_endpoint("session-fork", Some("source"), source_file.to_str())?;
        let result: Value =
            serde_json::from_slice(&fs::read(home.join("fork-source.json.branches"))?)?;
        let latest = result["latest"].as_str().unwrap();
        for _ in 0..3 {
            assert!(matches!(
                wait_for_update(&fixture.updates)?,
                HostEvent::ForkCreated
            ));
        }
        assert!(
            matches!(wait_for_update(&fixture.updates)?, HostEvent::ForkTitle { session, title }
            if session == latest && title.title == "源会话 (1)")
        );
        assert!(
            matches!(wait_for_update(&fixture.updates)?, HostEvent::OpenFork(session) if session == latest)
        );
        fixture.close()?;
        drop(writer);

        for name in ["started", "notStarted"] {
            let id = result[name].as_str().unwrap();
            let fork = store.committed_log(&workspace, id)?;
            let cut = fork.inherited_event_count()?;
            assert_eq!(&fork.events()[..cut], &parent.events()[..cut]);
            assert_eq!(
                fork.events().last().unwrap()["data"]["reason"]["kind"],
                "forked"
            );
            run(id, "Continue from the repaired tool cut.")?;
            let resumed = store.committed_log(&workspace, id)?;
            assert_eq!(resumed.events().last().unwrap()["data"]["turn"], 3);
        }
        let fork = store.committed_log(&workspace, latest)?;
        let cut = usize::try_from(completed_boundary + 1).unwrap();
        assert_eq!(fork.inherited_event_count()?, cut);
        assert_eq!(&fork.events()[..cut], &parent.events()[..cut]);
        run(latest, "Continue only the fork.")?;
        assert_eq!(
            store.committed_log(&workspace, "source")?.events(),
            parent.events()
        );
        let fresh = FixtureHost::start(home, Some(selected(latest)))?;
        fresh.exercise("session-fork-reopen", Some(latest))?;
        fresh.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_plan_command_reviews_and_updates_the_next_model_step() -> io::Result<()> {
        verify_installed_plan_review(false)
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_ptc_plan_reviews_share_native_step_boundaries() -> io::Result<()> {
        verify_installed_plan_review(true)
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_questions_use_the_original_answer_stream_in_both_executors() -> io::Result<()> {
        use dshr_agent_core::{SessionModel, run_interactive_turn_with_preset};
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data_dir = home.join("sessions");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data_dir)?;
        for preset in ["standard", "ptc"] {
            let ptc = preset == "ptc";
            store.set_agent_preset(&workspace, preset, preset, false)?;
            store.set_permission(&workspace, preset, "read-only")?;
            let children = ChildTurns::default();
            let fixture = FixtureHost::start_with_children(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: preset.into(),
                }),
                PluginsPage::Session,
                children.clone(),
            )?;
            let marker = root.path().join(format!("{preset}-ready"));
            thread::scope(|scope| -> io::Result<()> {
                let client = scope.spawn(|| {
                    fixture.exercise_with_endpoint(
                        "session-question-answer",
                        Some(preset),
                        marker.to_str(),
                    )
                });
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let questions = json!({"questions":[
                        {"id":"language","header":"Language","question":"Which languages?","options":[
                            {"label":"Rust","description":"Native Core"},{"label":"TypeScript"}],"multi_select":true},
                        {"id":"notes","question":"Any notes?"}
                    ]});
                    let (name, args) = if ptc {
                        assert_eq!(body["tools"][0]["name"], "run_code");
                        assert!(body["system"].to_string().contains("ask_user_question"));
                        ("run_code", json!({"description":"Ask the user", "code":format!("return await tools.ask_user_question({questions});")}))
                    } else {
                        let definition = body["tools"].as_array().unwrap().iter()
                            .find(|tool| tool["name"] == "ask_user_question").expect("legacy tool");
                        assert!(definition["input_schema"]["properties"]["timeout"].is_null());
                        ("ask_user_question", questions)
                    };
                    write_managed_fixture(socket, &managed_tool_calls(&[("ask-fixture", name, args)]))?;
                    let (socket, body) = managed_model_request(&listener)?;
                    let result = body["messages"].as_array().unwrap().iter()
                        .flat_map(|message| message["content"].as_array().into_iter().flatten())
                        .find(|block| block["tool_use_id"] == "ask-fixture").expect("question tool result");
                    assert_eq!(result["is_error"], false, "{result}");
                    let text = result["content"][0]["text"].as_str().unwrap();
                    assert!(text.contains("中文反馈") && text.contains("TypeScript"), "{text}");
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let deadline = Instant::now() + Duration::from_secs(8);
                while !marker.exists() && !client.is_finished() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(20));
                }
                if !marker.exists() {
                    return Err(io::Error::other("question receiver did not subscribe"));
                }
                let cancel = Cancellation::default();
                let (pending, question) = mpsc::channel();
                let journal = fixture.host.journal();
                let model = scope.spawn({
                    let cancel = cancel.clone();
                    let host = &fixture.host;
                    let (data_dir, home, workspace) = (&data_dir, &home, &workspace);
                    let children = &children;
                    move || {
                        run_interactive_turn_with_preset(
                            InteractiveTurn {
                                data_dir: data_dir.clone(),
                                dsh_home: home.clone(),
                                workspace: workspace.clone(),
                                session_id: preset.into(),
                                prompt: "Ask the fixture user.".into(),
                                model: None,
                                default_model: Some(SessionModel::native_default()),
                                default_permission: None,
                                input: Some(InteractiveInput::default()),
                                submitted_prompt: None,
                                managed_provider_home: Some(home.join("official-desktop")),
                                desktop_image_runtime: None,
                                scripted_model: None,
                                allowed_tools: crate::child_turns::allowed_tools(),
                            },
                            |recorded, locked| {
                                let resolved = children
                                    .resolve_preset(home, workspace, preset, recorded, locked)?;
                                assert_eq!(
                                    resolved
                                        .questions
                                        .as_ref()
                                        .map(|question| &question.config["mode"]),
                                    Some(&json!("legacy"))
                                );
                                Ok(resolved)
                            },
                            &cancel,
                            &mut |notification| {
                                match notification {
                                    Notification::Committed { event, .. } => {
                                        journal.committed(event)
                                    }
                                    Notification::Question { request, reply } => {
                                        host.question(request.clone(), reply.clone());
                                        pending
                                            .send((request.clone(), reply))
                                            .map_err(io::Error::other)?;
                                    }
                                    Notification::QuestionClosed { call_id, .. } => {
                                        host.question_closed(call_id)
                                    }
                                    _ => (),
                                }
                                Ok(())
                            },
                            None,
                        )
                    }
                });
                let submitted = (|| -> io::Result<()> {
                    let (request, reply) = question
                        .recv_timeout(Duration::from_secs(12))
                        .map_err(io::Error::other)?;
                    assert_eq!(
                        request.call_id,
                        if ptc {
                            "ask-fixture:ptc:1"
                        } else {
                            "ask-fixture"
                        }
                    );
                    let HostEvent::TurnAction {
                        action: TurnAction::DecideQuestion { call_id, decision },
                        reply: ack,
                    } = wait_for_update(&fixture.updates)?
                    else {
                        return Err(io::Error::other(
                            "expected question answer via original gateway",
                        ));
                    };
                    assert_eq!(call_id, request.call_id);
                    request.validate(&decision)?;
                    reply.send(decision).map_err(io::Error::other)?;
                    let _ = ack.send(ActionResult::Accepted);
                    Ok(())
                })();
                if submitted.is_err() {
                    cancel.cancel();
                }
                submitted?;
                assert_eq!(model.join().unwrap()?, TurnOutcome::Completed);
                server.join().unwrap()?;
                client.join().unwrap()
            })?;
            fixture.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked Windows Desktop, loopback access and a desktop window"]
    fn installed_desktop_preserves_timed_question_draft_after_switching() -> io::Result<()> {
        let desktop = env::var_os("DSHR_TEST_BACKGROUND_DESKTOP")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .ok_or_else(|| {
                io::Error::other("set DSHR_TEST_BACKGROUND_DESKTOP to the desktop exe")
            })?;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        const WAIT_SECONDS: u64 = 65;
        let timed = settings.exercise_output(
            "timed-question-preset-patch",
            None,
            Some(&WAIT_SECONDS.to_string()),
        )?;
        settings.close()?;
        let profile = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
        fs::OpenOptions::new()
            .append(true)
            .open(profile)?
            .write_all(&timed)?;
        prepare_catalog(&home, &Cancellation::default())?;
        let catalog = home.join(crate::delegation_preferences::FILE);
        let snapshot: Value = serde_json::from_slice(&fs::read(&catalog)?)?;
        assert_eq!(
            snapshot["presets"]["standard"]["questions"],
            json!({"mode":"timed","timeout":WAIT_SECONDS})
        );
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let owner = "question-owner";
        let neighbor = "question-neighbor";
        for (id, title) in [
            (neighbor, "邻居会话"),
            (owner, "限时提问：工作区迁移中的用户备注与未发送答复核对"),
        ] {
            store.set_agent_preset(&workspace, id, "standard", false)?;
            store.set_permission(&workspace, id, "read-only")?;
            store.rename(&workspace, id, title, 180)?;
        }
        let neighbor_events = store.committed_log(&workspace, neighbor)?.events().to_vec();
        let mut desktop = DesktopFixture(
            Command::new(desktop)
                .current_dir(&workspace)
                .env("DSHR_DESKTOP_HOME", &home)
                .env_remove("DSHR_DESKTOP_SCRIPT")
                .spawn()?,
        );
        eprintln!("isolated desktop PID {}", desktop.0.id());
        let request = || {
            authenticated_fixture_request_with_timeout(
                &listener,
                "/desktop-settings/v1/messages",
                "x-api-key",
                "synthetic-desktop-settings-fixture",
                Duration::from_secs(180),
            )
        };
        let (socket, body) = request()?;
        assert!(
            body.to_string()
                .contains("Start the timed navigation question.")
        );
        let tool = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "ask_user_question")
            .expect("original timed question tool");
        assert_eq!(
            tool["input_schema"]["properties"]["timeout"]["type"],
            "integer"
        );
        let call = "timed-navigation-note";
        let draft = "切换时保留的答复草稿";
        write_managed_fixture(
            socket,
            &managed_tool_calls(&[(
                call,
                "ask_user_question",
                json!({
                    "timeout": WAIT_SECONDS,
                    "questions":[{"id":"note","question":"为这个测试会话写一条备注。"}]
                }),
            )]),
        )?;
        eprintln!(
            "type {draft} in the native question field, switch to 邻居会话, then wait for expiry"
        );
        let (socket, body) = request()?;
        let messages = body["messages"].to_string();
        assert!(messages.contains("pending") && messages.contains(call));
        assert!(!messages.contains(draft));
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "No answer was submitted before the deadline.",
            ),
        )?;

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let log = store.committed_log(&workspace, owner)?;
            if log.events().iter().any(|event| event["type"] == "turn/end") {
                assert_eq!(
                    store.history(&workspace, owner)?.continued_questions[0].call_id,
                    call
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "the original question did not become a continued question",
                ));
            }
            thread::sleep(Duration::from_millis(40));
        }
        eprintln!(
            "expiry was committed; return to the owner and submit the restored draft without retyping it"
        );
        let (socket, body) = request()?;
        let messages = body["messages"].to_string();
        assert!(messages.contains("answer_to_pending_question") && messages.contains(call));
        assert!(messages.contains(draft));
        assert_eq!(messages.matches(draft).count(), 1);
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "The restored note was received.",
            ),
        )?;

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let log = store.committed_log(&workspace, owner)?;
            let ends = log
                .events()
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count();
            if ends == 2 {
                let history = store.history(&workspace, owner)?;
                assert!(history.continued_questions.is_empty());
                assert_eq!(
                    store.committed_log(&workspace, neighbor)?.events(),
                    neighbor_events
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("the continued answer did not complete"));
            }
            thread::sleep(Duration::from_millis(40));
        }
        eprintln!(
            "timed answer, original call ID and neighbor isolation verified; close the fixture"
        );
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(exit) = desktop.0.try_wait()? {
                assert!(exit.success(), "isolated desktop closed with {exit}");
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("desktop fixture window was not closed"));
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    #[test]
    #[ignore = "requires the locked Windows Desktop, loopback access and a desktop window"]
    fn installed_desktop_restores_plan_review_and_queue_edit_after_switching() -> io::Result<()> {
        use dshr_agent_core::PlanCommand;

        let desktop = env::var_os("DSHR_TEST_BACKGROUND_DESKTOP")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .ok_or_else(|| {
                io::Error::other("set DSHR_TEST_BACKGROUND_DESKTOP to the desktop exe")
            })?;
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let owner = "plan-nav-owner";
        let neighbor = "plan-nav-neighbor";
        for (id, title) in [(neighbor, "邻居会话"), (owner, "原计划会话")] {
            store.set_agent_preset(&workspace, id, "standard", false)?;
            store.set_permission(&workspace, id, "read-only")?;
            store.rename(&workspace, id, title, 180)?;
        }
        let receipt = store.execute_plan_command(
            &workspace,
            owner,
            PlanCommand {
                raw_input: String::new(),
                attachments: Vec::new(),
                attachment_error: None,
            },
        )?;
        assert!(receipt.status.active && !receipt.queued);
        let neighbor_events = store.committed_log(&workspace, neighbor)?.events().to_vec();
        let mut desktop = DesktopFixture(
            Command::new(desktop)
                .current_dir(&workspace)
                .env("DSHR_DESKTOP_HOME", &home)
                .env_remove("DSHR_DESKTOP_SCRIPT")
                .spawn()?,
        );
        eprintln!("isolated desktop PID {}", desktop.0.id());
        let request = |planning| -> io::Result<_> {
            let (socket, body) = authenticated_fixture_request_with_timeout(
                &listener,
                "/desktop-settings/v1/messages",
                "x-api-key",
                "synthetic-desktop-settings-fixture",
                Duration::from_secs(180),
            )?;
            let system = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rfind(|message| message["role"] == "system")
                .map_or(&body["system"], |message| &message["content"])
                .to_string();
            assert_eq!(system.contains("You are in plan mode"), planning);
            Ok((socket, body))
        };
        let original = "排队原稿";
        let edited = "切回后编辑的队列消息";
        let plan = "plan-nav-original";
        let question = "plan-nav-question";
        let answer = "切回原会话后的答复";
        let (socket, body) = request(true)?;
        assert!(body["tools"].to_string().contains("exit_plan_mode"));
        assert!(
            body["messages"]
                .to_string()
                .contains("Prepare the navigation review.")
        );
        write_managed_fixture(
            socket,
            &managed_tool_calls(&[(
                plan,
                "exit_plan_mode",
                json!({"plan": "# Navigation review\nRetain the original plan."}),
            )]),
        )?;
        eprintln!(
            "queue {original}; verify the pending row is disabled; switch to the neighbor and back, then approve the original plan"
        );

        let (socket, body) = request(false)?;
        assert!(
            fixture_tool_result(&body, plan)
                .to_string()
                .contains("Plan approved")
        );
        assert!(!body["messages"].to_string().contains(original));
        let queued = store.history(&workspace, owner)?.queued_turns;
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0]["content"][0]["text"], original);
        let queue_id = queued[0]["id"].clone();
        assert!(queue_id.is_string());
        write_managed_fixture(
            socket,
            &managed_tool_calls(&[(
                question,
                "ask_user_question",
                json!({"questions": [{"id": "note", "question": "Verify the owning session."}]}),
            )]),
        )?;
        eprintln!(
            "original approval verified; draft {answer}, switch to the neighbor and back, verify the restored draft, save the committed row as {edited}, switch again before the edit is acknowledged, then submit the restored answer"
        );

        let (socket, body) = request(false)?;
        assert!(
            fixture_tool_result(&body, question)
                .to_string()
                .contains(answer)
        );
        let messages = body["messages"].to_string();
        assert!(!messages.contains(original) && !messages.contains(edited));
        let queued = store.history(&workspace, owner)?.queued_turns;
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0]["id"], queue_id);
        assert_eq!(queued[0]["content"][0]["text"], edited);
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "The navigation question was answered.",
            ),
        )?;

        let (socket, body) = request(false)?;
        let messages = body["messages"].to_string();
        assert!(!messages.contains(original));
        assert_eq!(messages.matches(edited).count(), 1);
        write_managed_fixture(
            socket,
            &MANAGED_MODEL_REPLY.replace(
                "Managed connection confirmed.",
                "The edited queued message was delivered.",
            ),
        )?;

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let log = store.committed_log(&workspace, owner)?;
            if log
                .events()
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == 2
            {
                assert_eq!(
                    store.committed_log(&workspace, neighbor)?.events(),
                    neighbor_events
                );
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("the edited queued turn did not complete"));
            }
            thread::sleep(Duration::from_millis(40));
        }
        eprintln!("both turns and neighbor isolation verified; close the fixture");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(exit) = desktop.0.try_wait()? {
                assert!(exit.success(), "isolated desktop closed with {exit}");
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("desktop fixture window was not closed"));
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_timed_questions_accept_a_late_reply_after_reopen() -> io::Result<()> {
        use dshr_agent_core::{
            SessionModel, run_armed_interactive_goal, run_interactive_turn_with_preset,
        };
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data)?;
        const WAIT_SECONDS: u64 = 2;
        for id in ["standard", "ptc"] {
            let ptc = id == "ptc";
            let call_id = if ptc { "timed:ptc:1" } else { "timed" };
            store.set_agent_preset(&workspace, id, id, false)?;
            store.set_permission(&workspace, id, "read-only")?;
            let children = ChildTurns::default();
            let selected = || ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            };
            let fixture = FixtureHost::start_with_children(
                &home,
                Some(selected()),
                PluginsPage::Session,
                children.clone(),
            )?;
            let resolve = |preset: Option<&str>, locked| {
                let mut resolved =
                    children.resolve_preset(&home, &workspace, id, preset, locked)?;
                resolved
                    .questions
                    .as_mut()
                    .ok_or_else(|| io::Error::other("missing ask user config"))?
                    .config = json!({"mode":"timed", "timeout":WAIT_SECONDS});
                Ok(resolved)
            };
            let run = |prompt: &str, fixture: &FixtureHost| {
                let journal = fixture.host.journal();
                // Keep the live receiver open so the first batch expires without a reply.
                let mut pending = None;
                let launch = if prompt.is_empty() {
                    run_armed_interactive_goal
                } else {
                    run_interactive_turn_with_preset
                };
                let result = launch(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: prompt.into(),
                        default_model: Some(SessionModel::native_default()),
                        model: None,
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    resolve,
                    &Cancellation::default(),
                    &mut |event| {
                        match event {
                            Notification::Committed { event, .. } => journal.committed(event),
                            Notification::Question { request, reply } => {
                                assert_eq!(request.call_id, call_id);
                                assert_eq!(request.remaining_ms, Some(WAIT_SECONDS * 1000));
                                fixture.host.question(request.clone(), reply.clone());
                                if !ptc {
                                    let HostEvent::TurnAction {
                                        action:
                                            TurnAction::DecideQuestion {
                                                call_id: id,
                                                decision,
                                            },
                                        reply: ack,
                                    } = wait_for_update(&fixture.updates)?
                                    else {
                                        return Err(io::Error::other(
                                            "expected expiry from the original countdown",
                                        ));
                                    };
                                    assert_eq!(id, call_id);
                                    assert!(matches!(decision, QuestionDecision::Expire));
                                    reply.send(decision)?;
                                    let _ = ack.send(ActionResult::Accepted);
                                }
                                pending = Some(reply);
                            }
                            Notification::QuestionClosed {
                                call_id: closed,
                                continued,
                            } => {
                                assert_eq!(closed, call_id);
                                assert!(continued);
                                assert!(pending.take().is_some());
                                fixture.host.question_closed(closed);
                            }
                            _ => (),
                        }
                        Ok(())
                    },
                    None,
                )?;
                assert_eq!(result, TurnOutcome::Completed);
                Ok::<_, io::Error>(())
            };
            thread::scope(|scope| -> io::Result<()> {
                let server = scope.spawn(|| -> io::Result<()> {
                    let (socket, body) = managed_model_request(&listener)?;
                    let args = json!({"questions":[{"id":"note","question":"Anything to add?"}]});
                    let (name, args) = if ptc {
                        assert_eq!(body["tools"][0]["name"], "run_code");
                        ("run_code", json!({"description":"Ask for a note","code":format!("return await tools.ask_user_question({args});")}))
                    } else {
                        let tool = body["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "ask_user_question").unwrap();
                        assert_eq!(tool["input_schema"]["properties"]["timeout"]["type"], "integer");
                        ("ask_user_question", args)
                    };
                    write_managed_fixture(socket, &managed_tool_calls(&[("timed", name, args)]))?;
                    let (socket, body) = managed_model_request(&listener)?;
                    assert!(body["messages"].to_string().contains("pending"));
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                    let (socket, body) = managed_model_request(&listener)?;
                    let content = body["messages"].to_string();
                    assert!(content.contains("answer_to_pending_question") && content.contains("迟到答复") && content.contains(call_id), "{content}");
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)
                });
                let marker = root.path().join(format!("{id}-clock"));
                let endpoint = json!({
                    "marker":marker, "callId":call_id, "expire":!ptc, "limit":WAIT_SECONDS * 1000,
                })
                .to_string();
                thread::scope(|window| -> io::Result<()> {
                    let ready = || {
                        fixture.exercise_with_endpoint(
                            "session-question-clock",
                            Some(id),
                            Some(&endpoint),
                        )
                    };
                    let client = window.spawn(ready);
                    let deadline = Instant::now() + Duration::from_secs(8);
                    while !marker.exists() && !client.is_finished() && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(20));
                    }
                    if !marker.exists() {
                        return Err(io::Error::other("timed question stream did not subscribe"));
                    }
                    run("Ask for a note.", &fixture)?;
                    client.join().unwrap()
                })?;
                assert_eq!(
                    store.history(&workspace, id)?.continued_questions[0].call_id,
                    call_id
                );
                fixture.close()?;
                let fresh = FixtureHost::start(&home, Some(selected()))?;
                thread::scope(|reply_scope| -> io::Result<()> {
                    let handler = reply_scope.spawn(|| -> io::Result<()> {
                        let HostEvent::TurnAction {
                            action:
                                TurnAction::AnswerQuestion {
                                    call_id: received,
                                    answers,
                                },
                            reply,
                        } = wait_for_update(&fresh.updates)?
                        else {
                            return Err(io::Error::other("expected a continued reply"));
                        };
                        assert_eq!(received, call_id);
                        assert!(store.answer_question(&workspace, id, call_id, answers.clone())?);
                        assert!(
                            store
                                .answer_question(&workspace, id, call_id, answers)
                                .is_err()
                        );
                        let _ = reply.send(ActionResult::Accepted);
                        Ok(())
                    });
                    fresh.exercise_with_endpoint(
                        "session-question-continued",
                        Some(id),
                        Some(call_id),
                    )?;
                    handler.join().unwrap()
                })?;
                run("", &fresh)?;
                assert!(
                    store
                        .history(&workspace, id)?
                        .continued_questions
                        .is_empty()
                );
                fresh.close()?;
                server.join().unwrap()
            })?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_desktop_team_members_share_the_root_board_in_both_modes() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let fixture = private_ptc_fixture()?;
        let home = fixture.path().join("desktop");
        let workspace = fixture.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        let model = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", model.local_addr()?);
        let settings = FixtureHost::start_page(&home, None, PluginsPage::Settings)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        for preset in ["standard", "ptc"] {
            let id = format!("team-members-{preset}");
            store.set_agent_preset(&workspace, &id, preset, false)?;
            store.set_permission(&workspace, &id, "read-only")?;
            store.set_team_mode(&workspace, &id, true)?;
            let children = ChildTurns::default();
            let panel = FixtureHost::start_with_children(
                &home,
                Some(ActiveSession {
                    store: store.clone(),
                    workspace: workspace.clone(),
                    id: id.clone(),
                }),
                PluginsPage::Session,
                children.clone(),
            )?;
            let signal = Cancellation::with_timeout(Duration::from_secs(50))?;
            let journal = panel.host.journal();
            let mut notified_tasks = Vec::new();
            thread::scope(|scope| -> io::Result<()> {
                let fixture = scope.spawn(|| -> io::Result<()> {
                    let ptc = preset == "ptc";
                    let text = |text: &str| MANAGED_MODEL_REPLY.replace("Managed connection confirmed.", text);
                    let program = |id: &str, code: &str, calls: &[(&str, &str, Value)]| {
                        if ptc {
                            managed_tool_calls(&[(id, "run_code", json!({"description":id, "code":code}))])
                        } else {
                            managed_tool_calls(calls)
                        }
                    };
                    let task = json!({"subject":"Shared checklist","description":"Verify shared state"});
                    let followup = json!({"subject":"Member follow-up","description":"Created by a different member"});
                    let first = json!({"name":"reviewer","description":"Claim the Team task","prompt":"Review fixture as member one."});
                    let second = json!({"name":"verifier","description":"Check owner-only updates","prompt":"Review fixture as member two."});
                    let action = |rev, action| json!({"task_id":"task-1","expected_revision":rev,"action":action});
                    let mut lead = 0;
                    let mut reviewer = false;
                    let mut verifier = false;
                    for _ in 0..24 {
                        let (socket, body) = managed_model_request(&model)?;
                        let all = body["messages"].to_string();
                        let request_from = |text: &str| body["messages"].as_array().unwrap().iter()
                            .any(|msg| msg["role"] == "user" && msg["content"].to_string().contains(text));
                        let reply = if request_from("Review fixture as member one.") {
                            if reviewer {
                                assert!(all.contains(if ptc { "Reviewer owns the task" } else { "in_progress" }), "{preset} reviewer: {all}");
                                text("Reviewer finished the claim.")
                            } else {
                                reviewer = true;
                                program("reviewer-claim", r#"
                                    const list = await tools.team_task_list({unowned:true});
                                    if (list.tasks.length !== 1 || list.tasks[0].id !== 'task-1') throw Error('missing lead task');
                                    const task = await tools.team_task_update({ task_id:'task-1', expected_revision:1, action:'claim' });
                                    if (task.owner !== 'reviewer' || task.revision !== 2) throw Error('wrong task owner');
                                    return 'Reviewer owns the task';
                                "#, &[("reviewer-list","team_task_list",json!({"unowned":true})),
                                     ("reviewer-claim","team_task_update",action(1,"claim"))])
                            }
                        } else if request_from("Review fixture as member two.") {
                            if verifier {
                                if ptc {
                                    assert!(all.contains("Verifier checked ownership and created a task"), "{preset} verifier: {all}");
                                } else {
                                    for want in ["requires its owner or Team Lead", "stale team task", "Member follow-up"] {
                                        assert!(all.contains(want), "{preset} verifier lacks {want}: {all}");
                                    }
                                }
                                text("Verifier finished the checks.")
                            } else {
                                verifier = true;
                                program("verifier-check", &format!(r#"
                                    const list = await tools.team_task_list({{owner:'reviewer'}});
                                    if (list.tasks.length !== 1 || list.tasks[0].revision !== 2) throw Error('missing member claim');
                                    async function reject(rev, message) {{
                                        try {{ await tools.team_task_update({{task_id:'task-1', expected_revision:rev, action:'complete'}}); }}
                                        catch (err) {{ if (String(err).includes(message)) return; throw err; }}
                                        throw Error('unexpected mutation');
                                    }}
                                    await reject(2, 'requires its owner or Team Lead');
                                    await reject(1, 'stale team task');
                                    const task = await tools.team_task_create({followup});
                                    if (task.id !== 'task-2') throw Error('different board');
                                    return 'Verifier checked ownership and created a task';
                                "#), &[
                                    ("verifier-list", "team_task_list", json!({"owner":"reviewer"})),
                                    ("verifier-owner", "team_task_update", action(2,"complete")),
                                    ("verifier-stale", "team_task_update", action(1,"complete")),
                                    ("verifier-create", "team_task_create", followup.clone()),
                                ])
                            }
                        } else if lead == 0 {
                            lead = 1;
                            program("lead-create", &format!("return await tools.team_task_create({task});"),
                                &[("lead-create", "team_task_create", task.clone())])
                        } else if lead == 1 {
                            lead = 2;
                            program("lead-start-reviewer", &format!(r#"
                                await tools.subagent({first});
                                await tools.wait_agent({{timeout_ms:10000}});
                                const task = await tools.team_task_get({{task_id:'task-1'}});
                                if (task.owner !== 'reviewer' || task.revision !== 2) throw Error('lead saw stale state');
                                return 'Lead sees member claim inside the waiting program';
                            "#), &[("lead-start-reviewer", "subagent", first.clone())])
                        } else if lead == 2 && all.contains("Reviewer finished the claim.") {
                            if ptc { assert!(all.contains("Lead sees member claim inside the waiting program"), "{all}"); }
                            lead = 3;
                            program("lead-start-verifier", &format!("return await tools.subagent_fork({second});"),
                                &[("lead-start-verifier", "subagent_fork", second.clone())])
                        } else if lead == 3 && all.contains("Verifier finished the checks.") {
                            lead = 4;
                            program("lead-complete", &format!("return await tools.team_task_update({});", action(2,"complete")),
                                &[("lead-complete", "team_task_update", action(2,"complete"))])
                        } else if lead == 4 {
                            write_managed_fixture(socket, &text("Lead completed the shared checklist."))?;
                            return Ok(());
                        } else {
                            program("lead-wait", "return await tools.wait_agent({timeout_ms:10000});",
                                &[("lead-wait", "wait_agent", json!({"timeout_ms":10000}))])
                        };
                        write_managed_fixture(socket, &reply)?;
                    }
                    Err(io::Error::other("Team fixture did not reach completion"))
                });
                let result = run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.clone(),
                        prompt: "Start the shared Team fixture.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        children.resolve_root_preset(
                            &home,
                            &workspace,
                            &id,
                            recorded,
                            locked,
                            Some(panel.host.mcp_channel()),
                            &signal,
                        )
                    },
                    &signal,
                    &mut |notice| {
                        if let Notification::Committed { session, event } = notice {
                            if event["type"] == "team/task" {
                                assert_eq!(session, id);
                                notified_tasks.push(event["seq"].clone());
                            }
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                );
                fixture
                    .join()
                    .expect("Team model fixture")
                    .map_err(|error| {
                        io::Error::other(format!("{preset}: {error}; root turn {result:?}"))
                    })?;
                assert_eq!(result?, TurnOutcome::Completed);
                Ok(())
            })?;
            let root = store.committed_log(&workspace, &id)?;
            let members = root
                .events()
                .iter()
                .filter(|event| event["type"] == "subagent/catalog")
                .map(|event| (&event["data"]["name"], &event["data"]["childId"]))
                .collect::<Vec<_>>();
            assert_eq!(members.len(), 2);
            let reviewer = members
                .iter()
                .find(|(name, _)| **name == "reviewer")
                .unwrap()
                .1;
            let tasks = root
                .events()
                .iter()
                .filter(|event| event["type"] == "team/task")
                .map(|event| &event["data"]["task"])
                .collect::<Vec<_>>();
            assert_eq!(tasks.len(), 4);
            assert_eq!(
                notified_tasks,
                root.events()
                    .iter()
                    .filter(|event| event["type"] == "team/task")
                    .map(|event| event["seq"].clone())
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                (&tasks[1]["ownerId"], &tasks[1]["ownerName"]),
                (reviewer, &json!("reviewer"))
            );
            assert_eq!(
                (tasks[2]["id"].as_str(), tasks[2]["revision"].as_u64()),
                (Some("task-2"), Some(1))
            );
            assert_eq!(
                (tasks[3]["status"].as_str(), tasks[3]["revision"].as_u64()),
                (Some("completed"), Some(3))
            );
            for (_, member) in members {
                let child = store.committed_log(&workspace, member.as_str().unwrap())?;
                assert!(
                    child.events()[child.inherited_event_count()?..]
                        .iter()
                        .all(|event| event["type"] != "team/task")
                );
            }
            panel.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_agent_team_modes_and_shared_tasks_follow_the_native_root() -> io::Result<()> {
        use dshr_agent_core::run_interactive_turn_with_preset;

        let fixture = private_ptc_fixture()?;
        let home = fixture.path().join("desktop");
        let workspace = fixture.path().join("workspace");
        let data = home.join("sessions");
        fs::create_dir(&workspace)?;
        let store = InteractiveSessions::open(&data)?;
        for preset in ["standard", "ptc"] {
            let id = format!("team-{preset}");
            store.set_agent_preset(&workspace, &id, preset, false)?;
            store.set_permission(&workspace, &id, "read-only")?;
            store.select_existing_model(&workspace, &id, "deepseek-flash", None)?;
            let children = ChildTurns::default();
            let active = || ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.clone(),
            };
            let panel = FixtureHost::start_with_children(
                &home,
                Some(active()),
                PluginsPage::Session,
                children.clone(),
            )?;
            let switch = |panel: &FixtureHost, enabled| -> io::Result<()> {
                panel.exercise_with_endpoint(
                    "team-mode",
                    Some(&id),
                    Some(&json!({"enabled":enabled}).to_string()),
                )?;
                assert!(
                    matches!(panel.updates.try_recv(), Ok(HostEvent::TeamMode(saved)) if saved == enabled)
                );
                Ok(())
            };
            switch(&panel, true)?;
            let scripted = fixture.path().join(format!("{preset}.json"));
            let subject = "Review fixture checklist";
            let description = "Check the agreed deployment steps.";
            let native = json!([
                {"calls":[{"name":"team_task_create","arguments":{"subject":subject,"description":description}}]},
                {"calls":[{"name":"team_task_update","arguments":{"task_id":"task-1","expected_revision":1,"action":"claim"}}]},
                {"calls":[{"name":"team_task_update","arguments":{"task_id":"task-1","expected_revision":2,"action":"complete"}}]},
                {"calls":[{"name":"team_task_list","arguments":{"status":"completed"}}]},
                {"calls":[{"name":"team_task_get","arguments":{"task_id":"task-1"}}]},
                {"text":["Shared task recorded."]}
            ]);
            let program = format!(
                r#"
                const args = {{}};
                args.subject = {subject:?}; args.description = {description:?};
                const created = await tools.team_task_create(args);
                const claimed = await tools.team_task_update({{task_id:created.id, expected_revision:created.revision, action:"claim"}});
                const done = await tools.team_task_update({{task_id:created.id, expected_revision:claimed.revision, action:"complete"}});
                const list = await tools.team_task_list({{status:"completed"}});
                const fetched = await tools.team_task_get({{task_id:created.id}});
                if (fetched.revision !== done.revision || list.tasks.length !== 1) throw new Error("Team board did not settle");
                return fetched;
            "#
            );
            let program = json!([{"calls":[{"name":"run_code","arguments":{
                "description":"Check the shared task board", "code":program}}]},
                {"text":["Program shared task recorded."]}]);
            let journal = panel.host.journal();
            let run = |script: &Value| -> io::Result<TurnOutcome> {
                fs::write(&scripted, serde_json::to_vec(script)?)?;
                let signal = Cancellation::with_timeout(Duration::from_secs(30))?;
                run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.clone(),
                        prompt: "Check the shared task board.".into(),
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        submitted_prompt: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(scripted.clone()),
                        allowed_tools: Default::default(),
                    },
                    |recorded, locked| {
                        children.resolve_root_preset(
                            &home,
                            &workspace,
                            &id,
                            recorded,
                            locked,
                            Some(panel.host.mcp_channel()),
                            &signal,
                        )
                    },
                    &signal,
                    &mut |notice| {
                        if let Notification::Committed { event, .. } = notice {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                )
            };
            let outcome = run(if preset == "ptc" { &program } else { &native });
            let log = store.committed_log(&workspace, &id)?;
            let results = log
                .events()
                .iter()
                .filter(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("tool/result" | "tool/ptc-dispatch")
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(outcome?, TurnOutcome::Completed);
            let tasks = log
                .events()
                .iter()
                .filter(|event| event["type"] == "team/task")
                .map(|event| &event["data"]["task"])
                .collect::<Vec<_>>();
            assert_eq!(tasks.len(), 3, "{preset}: {results:?}");
            for (index, (task, status)) in tasks
                .iter()
                .zip(["pending", "in_progress", "completed"])
                .enumerate()
            {
                assert_eq!(task["subject"], subject);
                assert_eq!(task["revision"], index + 1);
                assert_eq!(task["status"], status);
            }
            assert_eq!(tasks[2]["ownerId"], id);
            assert!(
                results.iter().all(|event| {
                    event["data"]["isError"] != true && event["data"]["message"]["isError"] != true
                }),
                "{preset}: {results:?}"
            );

            switch(&panel, false)?;
            let disabled_start = store.committed_log(&workspace, &id)?.events().len();
            let probe = if preset == "ptc" {
                json!([{"calls":[{"name":"run_code","arguments":{
                    "description":"Check the disabled Team grant",
                    "code":"return typeof tools.team_task_create === 'function' ? 'Unexpected Team grant' : 'Team grant absent';"}}]},
                    {"text":["Checked the disabled program."]}])
            } else {
                json!([{"calls":[{"name":"team_task_create","arguments":{"subject":"Unexpected task","description":"This must stay disabled."}}]},
                    {"text":["Checked the disabled call."]}])
            };
            assert_eq!(run(&probe)?, TurnOutcome::Completed);
            let disabled = store.committed_log(&workspace, &id)?;
            let disabled = &disabled.events()[disabled_start..];
            assert!(
                disabled.iter().any(|event| {
                    event["type"] == "tool/result"
                        && if preset == "ptc" {
                            event["data"]["message"]["content"]
                                .to_string()
                                .contains("Team grant absent")
                        } else {
                            event["data"]["message"]["isError"] == true
                        }
                }),
                "{preset}: {disabled:?}"
            );
            assert!(disabled.iter().all(|event| event["type"] != "team/task"));
            crate::conversation::assert_native_team_board(
                &store.history(&workspace, &id)?,
                store.committed_log(&workspace, &id)?.events(),
                false,
            );
            panel.close()?;
            let reopened = FixtureHost::start_with_children(
                &home,
                Some(active()),
                PluginsPage::Session,
                children,
            )?;
            switch(&reopened, true)?;
            let after = store.committed_log(&workspace, &id)?;
            crate::conversation::assert_native_team_board(
                &store.history(&workspace, &id)?,
                after.events(),
                true,
            );
            assert_eq!(
                after
                    .events()
                    .iter()
                    .filter(|event| event["type"] == "team/mode")
                    .map(|event| event["data"]["enabled"].as_bool().unwrap())
                    .collect::<Vec<_>>(),
                [true, false, true]
            );
            assert_eq!(
                after
                    .events()
                    .iter()
                    .filter(|event| event["type"] == "team/task")
                    .count(),
                3
            );
            reopened.exercise_with_endpoint("team-board", Some(&id), fixture.path().to_str())?;
            if env::var_os("DSHR_TEST_CHROME").is_some() {
                for enabled in [false, true] {
                    assert!(
                        matches!(reopened.updates.try_recv(), Ok(HostEvent::TeamMode(saved)) if saved == enabled)
                    );
                }
            }
            reopened.close()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_standard_todo_updates_follow_the_same_session() -> io::Result<()> {
        verify_installed_todo_updates("standard")
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_ptc_todo_updates_follow_the_same_session() -> io::Result<()> {
        verify_installed_todo_updates("ptc")
    }

    fn verify_installed_todo_updates(preset: &str) -> io::Result<()> {
        use dshr_agent_core::{SessionModel, TodoStatus, run_interactive_turn_with_preset};
        let ptc = preset == "ptc";
        let root = private_ptc_fixture()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        let data_dir = home.join("sessions");
        let id = "todo-session";
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(&home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data_dir)?;
        store.set_agent_preset(&workspace, id, preset, false)?;
        store.set_permission(&workspace, id, "read-only")?;
        let children = ChildTurns::default();
        let fixture = FixtureHost::start_with_children(
            &home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: id.into(),
            }),
            PluginsPage::Session,
            children.clone(),
        )?;
        let marker = root.path().join("ready");
        assert!(
            children
                .resolve_preset(&home, &workspace, id, Some("minimal"), true)?
                .todo_parallel
                .is_none()
        );
        let initial = [
            ("Review the fixture", "in_progress"),
            ("Check the result", "in_progress"),
        ];
        let revised = [
            ("Review the fixture", "completed"),
            ("Check the result", "pending"),
        ];
        thread::scope(|scope| -> io::Result<()> {
            let client = scope.spawn(|| {
                fixture.exercise_with_endpoint("session-todo-dock", Some(id), marker.to_str())
            });
            let server = scope.spawn(|| -> io::Result<()> {
                for (index, rows) in [initial, revised].into_iter().enumerate() {
                    let (socket, body) = managed_model_request(&listener)?;
                    let direct = body["tools"].as_array().unwrap();
                    if ptc && index == 1 {
                        let refused = body["messages"].as_array().unwrap().iter()
                            .flat_map(|message| message["content"].as_array().into_iter().flatten())
                            .find(|block| block["tool_use_id"] == "todos-outside-program");
                        assert_eq!(refused.map(|block| &block["is_error"]), Some(&Value::Bool(true)));
                    }
                    let args = json!({"todos": rows.map(|(content, status)|
                        json!({"content": format!(" {content} "), "status": status})
                    )});
                    let (name, params) = if ptc {
                        assert_eq!(direct.len(), 1);
                        assert_eq!(direct[0]["name"], "run_code");
                        assert!(body["system"].to_string().contains("todo_write"));
                        ("run_code", json!({
                            "code": format!("const result = await tools.todo_write({args}); return result.counts;"),
                            "description": "Update the task list"
                        }))
                    } else {
                        assert!(direct.iter().any(|tool| tool["name"] == "todo_write"));
                        ("todo_write", args)
                    };
                    let call = format!("todos-{index}");
                    let mut calls: Vec<(&str, &str, Value)> = vec![(&call, name, params)];
                    if ptc && index == 0 {
                        calls.push(("todos-outside-program", "todo_write", json!({"todos": []})));
                    }
                    write_managed_fixture(socket, &managed_tool_calls(&calls))?;
                }
                for (index, expected) in ["1 pending", "Clear the prior list."].into_iter().enumerate() {
                    let (socket, body) = managed_model_request(&listener)?;
                    let messages = body["messages"].to_string();
                    if ptc && index == 0 {
                        assert!(messages.contains(r#"inProgress\": 0"#), "{messages}");
                    } else {
                        assert!(messages.contains(expected), "{messages}");
                    }
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                }
                Ok(())
            });
            let deadline = Instant::now() + Duration::from_secs(8);
            while !marker.exists() {
                if client.is_finished() || Instant::now() >= deadline {
                    return client
                        .join()
                        .unwrap()
                        .and(Err(io::Error::other("todo observer did not subscribe")));
                }
                thread::sleep(Duration::from_millis(20));
            }
            let run = |prompt: &str| -> io::Result<()> {
                let journal = fixture.host.journal();
                let result = run_interactive_turn_with_preset(
                    InteractiveTurn {
                        data_dir: data_dir.clone(),
                        dsh_home: home.clone(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: prompt.into(),
                        model: None,
                        default_model: Some(SessionModel::native_default()),
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: Some(home.join("official-desktop")),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: crate::child_turns::allowed_tools(),
                    },
                    |recorded, locked| {
                        let resolved =
                            children.resolve_preset(&home, &workspace, id, recorded, locked)?;
                        assert_eq!(resolved.todo_parallel, Some(true));
                        Ok(resolved)
                    },
                    &Cancellation::default(),
                    &mut |event| {
                        if let Notification::Committed { event, .. } = event {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                );
                assert_eq!(result?, TurnOutcome::Completed);
                Ok(())
            };
            run("Update the task list.")?;
            let history = store.history(&workspace, id)?;
            assert_eq!(history.todos.len(), 2);
            assert_eq!(history.todos[0].content, "Review the fixture");
            assert_eq!(history.todos[0].status, TodoStatus::Completed);
            assert_eq!(history.todos[1].status, TodoStatus::Pending);
            run("Clear the prior list.")?;
            assert!(store.history(&workspace, id)?.todos.is_empty());
            server.join().unwrap()?;
            client.join().unwrap()
        })?;
        fixture.close()
    }

    fn verify_installed_plan_review(ptc: bool) -> io::Result<()> {
        use dshr_agent_core::{SessionModel, run_armed_interactive_goal};
        let root = if ptc {
            private_ptc_fixture()?
        } else {
            tempfile::tempdir()?
        };
        let desktop = root.path().join("desktop");
        let home = desktop.as_path();
        let workspace = root.path().join("workspace");
        let data_dir = home.join("sessions");
        let official = home.join("official-desktop");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;
        let store = InteractiveSessions::open(&data_dir)?;
        let selected = |id: &str| ActiveSession {
            store: store.clone(),
            workspace: workspace.clone(),
            id: id.into(),
        };
        let id = "plan-session";
        store.set_agent_preset(&workspace, id, if ptc { "ptc" } else { "standard" }, false)?;
        if ptc {
            store.set_permission(&workspace, id, "read-only")?;
        }
        let children = ChildTurns::default();
        let fixture = FixtureHost::start_with_children(
            home,
            Some(selected(id)),
            PluginsPage::Session,
            children.clone(),
        )?;
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                for index in 0..if ptc { 4 } else { 3 } {
                    let (socket, body) = managed_model_request(&listener)?;
                    let system = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .rfind(|message| message["role"] == "system")
                        .map_or(&body["system"], |message| &message["content"])
                        .to_string();
                    assert_eq!(
                        system.contains("You are in plan mode"),
                        index != 2,
                        "model step {index}"
                    );
                    if ptc {
                        let tools = body["tools"].as_array().unwrap();
                        assert_eq!(tools.len(), 1);
                        assert_eq!(tools[0]["name"], "run_code");
                        assert!(system.contains("exit_plan_mode"));
                    } else {
                        assert!(body["tools"].to_string().contains("exit_plan_mode"));
                    }
                    if index == 0 {
                        assert!(body["messages"].to_string().contains("Prepare the fixture"));
                    }
                    if index == 1 {
                        assert!(
                            body["messages"]
                                .to_string()
                                .contains("Include the regression"),
                            "{}",
                            body["messages"]
                        );
                    }
                    if index == 2 {
                        assert!(body["messages"].to_string().contains(if ptc { "approved" } else { "Plan approved" }));
                        write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                    } else {
                        let (id, text) = [
                            ("plan-first", "# Initial plan\nDraft first."),
                            ("plan-revised", "# Revised plan\nInclude the regression."),
                            ("unused", ""),
                            ("plan-dismissed", "# Pending plan\nLeave it open."),
                        ][index];
                        let (name, args) = if ptc {
                            ("run_code", json!({
                                "code": format!("return await tools.exit_plan_mode({{plan:{}}});", json!(text)),
                                "description": "Submit plan for review"
                            }))
                        } else {
                            ("exit_plan_mode", json!({ "plan": text }))
                        };
                        write_managed_fixture(
                            socket,
                            &managed_tool_calls(&[(id, name, args)]),
                        )?;
                    }
                }
                Ok::<_, io::Error>(())
            });
            let client = scope.spawn(|| {
                fixture.exercise_with_endpoint(
                    "session-plan-review",
                    Some(id),
                    ptc.then_some("ptc"),
                )
            });
            let accept_command = |queued| -> io::Result<()> {
                let HostEvent::TurnAction {
                    action: TurnAction::PlanCommand(command),
                    reply,
                } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other("expected original /plan command"));
                };
                let receipt = store.execute_plan_command(&workspace, id, command)?;
                assert_eq!(receipt.queued, queued);
                assert_eq!(receipt.status.active, queued);
                let _ = reply.send(ActionResult::PlanCommand(receipt));
                Ok(())
            };
            for queued in [false, false, true] {
                accept_command(queued)?;
            }
            let journal = fixture.host.journal();
            let (reviews, pending) = mpsc::channel();
            let cancel = Cancellation::default();
            let worker_cancel = cancel.clone();
            let (host, workspace, data_dir, official, children) =
                (&fixture.host, &workspace, &data_dir, &official, &children);
            let model = || {
                run_armed_interactive_goal(
                    InteractiveTurn {
                        data_dir: data_dir.clone(),
                        dsh_home: home.into(),
                        workspace: workspace.clone(),
                        session_id: id.into(),
                        prompt: String::new(),
                        model: None,
                        default_model: Some(SessionModel::native_default()),
                        default_permission: None,
                        input: Some(InteractiveInput::default()),
                        submitted_prompt: None,
                        managed_provider_home: Some(official.clone()),
                        desktop_image_runtime: None,
                        scripted_model: None,
                        allowed_tools: if ptc {
                            crate::child_turns::allowed_tools()
                        } else {
                            Default::default()
                        },
                    },
                    |preset, locked| children.resolve_preset(home, workspace, id, preset, locked),
                    &worker_cancel,
                    &mut |event| {
                        match event {
                            Notification::Committed { event, .. } => journal.committed(event),
                            Notification::PlanReview { request, reply } => {
                                reviews
                                    .send((request.call_id.clone(), reply))
                                    .map_err(io::Error::other)?;
                                host.plan_review(request.clone());
                            }
                            Notification::PlanReviewClosed(id) => host.plan_review_closed(id),
                            _ => (),
                        }
                        Ok(())
                    },
                    None,
                )
            };
            let handle_review = |root_id: &str| -> io::Result<()> {
                let expected = if ptc {
                    format!("{root_id}:ptc:1")
                } else {
                    root_id.into()
                };
                let (pending_id, answer) = pending
                    .recv_timeout(Duration::from_secs(12))
                    .map_err(io::Error::other)?;
                let HostEvent::TurnAction {
                    action: TurnAction::DecidePlan { call_id, decision },
                    reply,
                } = wait_for_update(&fixture.updates)?
                else {
                    return Err(io::Error::other(
                        "expected the original plan review decision",
                    ));
                };
                assert_eq!(call_id, expected);
                assert_eq!(call_id, pending_id);
                match root_id {
                    "plan-revised" => assert!(matches!(decision, PlanReviewDecision::Approve)),
                    "plan-dismissed" => assert!(matches!(decision, PlanReviewDecision::Dismiss)),
                    _ => assert!(matches!(decision, PlanReviewDecision::KeepPlanning { .. })),
                }
                answer.send(decision).map_err(io::Error::other)?;
                let _ = reply.send(ActionResult::Accepted);
                Ok(())
            };
            let run = |steps: &[&str]| -> io::Result<()> {
                thread::scope(|turn| {
                    let running = turn.spawn(model);
                    let result = steps.iter().try_for_each(|id| handle_review(id));
                    if result.is_err() {
                        cancel.cancel();
                    }
                    let finished = running.join().unwrap();
                    result?;
                    assert_eq!(finished?, TurnOutcome::Completed);
                    Ok(())
                })
            };
            run(&["plan-first", "plan-revised"])?;
            if ptc {
                accept_command(true)?;
                run(&["plan-dismissed"])?;
            }
            server.join().unwrap()?;
            client.join().unwrap()
        })?;
        fixture.close()?;
        assert_eq!(store.history(&workspace, id)?.plan.active, ptc);
        if ptc {
            return Ok(());
        }
        let minimal = "plan-minimal";
        store.set_agent_preset(&workspace, minimal, "minimal", false)?;
        let fixture = FixtureHost::start(home, Some(selected(minimal)))?;
        fixture.exercise("session-plan-unavailable", Some(minimal))?;
        fixture.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_compact_command_uses_native_history_and_managed_model() -> io::Result<()> {
        use dshr_agent_core::{
            CompactionConfig, InteractiveCompaction, SessionModel, run_interactive_compaction,
        };
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let official = home.join("official-desktop");
        fs::create_dir(&workspace)?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
        let settings = FixtureHost::start(home, None)?;
        settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
        settings.close()?;

        let store = InteractiveSessions::open(&data_dir)?;
        let id = "compact-session";
        store.set_agent_preset(&workspace, id, "standard", false)?;
        let selected = || ActiveSession {
            id: id.into(),
            workspace: workspace.clone(),
            store: store.clone(),
        };
        let exercise = |phase: &str, count: usize| -> io::Result<()> {
            let fixture = FixtureHost::start(home, Some(selected()))?;
            thread::scope(|scope| {
                let adapter = scope.spawn(|| {
                    for _ in 0..count {
                        let HostEvent::TurnAction {
                            action:
                                TurnAction::CompactCommand {
                                    raw_input,
                                    has_attachments,
                                },
                            reply,
                        } = wait_for_update(&fixture.updates)?
                        else {
                            return Err(io::Error::other("expected the original /compact request"));
                        };
                        let policy = crate::delegation_preferences::compact_policy(
                            home,
                            Some("standard"),
                            true,
                        )?
                        .ok_or_else(|| {
                            io::Error::other(
                                "the original standard compaction policy was not published",
                            )
                        })?;
                        assert!(
                            crate::delegation_preferences::compact_policy(
                                home,
                                Some("minimal"),
                                true
                            )?
                            .is_some()
                        );
                        let config = CompactionConfig::from_desktop_rows(&policy)?;
                        let receipt = run_interactive_compaction(
                            InteractiveCompaction {
                                data_dir: data_dir.clone(),
                                workspace: workspace.clone(),
                                session_id: id.into(),
                                default_model: SessionModel::native_default(),
                                managed_provider_home: official.clone(),
                                desktop_image_runtime: None,
                                scripted_model: None,
                                raw_input,
                                has_attachments,
                            },
                            config,
                            &Cancellation::default(),
                        )?;
                        let _ = reply.send(ActionResult::compact_command(receipt));
                    }
                    Ok::<_, io::Error>(())
                });
                fixture.exercise(phase, Some(id))?;
                adapter.join().unwrap()
            })?;
            fixture.close()
        };
        exercise("session-compact-empty", 3)?;
        assert!(store.history(&workspace, id)?.surface.is_empty());

        thread::scope(|scope| {
            let model = scope.spawn(|| {
                for index in 0..3 {
                    let (socket, body) = managed_model_request(&listener)?;
                    if index == 2 {
                        assert!(
                            body["messages"]
                                .to_string()
                                .contains("You are now acting as a compaction engine")
                        );
                        assert!(body["messages"].to_string().contains("Older topic"));
                        assert!(!body["messages"].to_string().contains("Latest question"));
                    }
                    write_managed_fixture(socket, MANAGED_MODEL_REPLY)?;
                }
                Ok::<_, io::Error>(())
            });
            for prompt in [
                format!(
                    "Older topic. {}",
                    "Retell the details of this project. ".repeat(55)
                ),
                "Latest question".into(),
            ] {
                assert_eq!(
                    run_interactive_turn(
                        InteractiveTurn {
                            data_dir: data_dir.clone(),
                            dsh_home: home.into(),
                            workspace: workspace.clone(),
                            session_id: id.into(),
                            prompt,
                            model: None,
                            default_model: None,
                            default_permission: None,
                            input: None,
                            submitted_prompt: None,
                            managed_provider_home: Some(official.clone()),
                            desktop_image_runtime: None,
                            scripted_model: None,
                            allowed_tools: Default::default(),
                        },
                        &Cancellation::default(),
                        &mut |_| Ok(()),
                        None
                    )?,
                    TurnOutcome::Completed
                );
            }
            exercise("session-compact-summary", 1)?;
            model.join().unwrap()
        })?;
        let history = store.history(&workspace, id)?;
        assert_eq!(history.command_results.len(), 4);
        let result = history.command_results.last().unwrap();
        assert_eq!(result["data"]["name"], "compact");
        let events = store.compaction_command_events(&workspace, id, &result["data"])?;
        assert_eq!(
            events.as_slice(),
            result["compactionEvents"].as_array().unwrap()
        );
        let [summary, checkpoint] = events.as_slice() else {
            panic!("expected the command's summary and checkpoint: {events:?}");
        };
        assert_eq!(summary["type"], "compaction/summary");
        assert_eq!(summary["seq"], result["data"]["sourceEventSeq"]);
        assert_eq!(
            summary["data"]["summary"][0]["text"],
            "Managed connection confirmed."
        );
        assert_eq!(
            checkpoint["data"]["source"]["sourceCommandId"],
            result["data"]["commandId"]
        );
        assert!(
            history
                .surface
                .iter()
                .any(|event| event["data"]["source"]["kind"] == "compact-checkpoint")
        );
        assert!(
            history
                .surface
                .iter()
                .any(|event| event["data"]["content"][0]["text"] == "Latest question")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_goal_command_uses_native_session_and_staged_files() -> io::Result<()> {
        use dshr_agent_core::{GoalActivation, GoalSettings, run_armed_interactive_goal};
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data_dir = home.join("sessions");
        let workspace = home.join("workspace");
        let script = home.join("goal-model.json");
        let official = home.join("official-desktop");
        let mut settings = GoalSettings::desktop_profile(&official)?.unwrap();
        settings.max_rounds = 1;
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            r#"[{"text":["first reference response"]},{"text":["mixed reference response"]},{"text":["fixture goal response"]}]"#,
        )?;
        let store = InteractiveSessions::open(&data_dir)?;
        let selected = |id: &str| ActiveSession {
            id: id.into(),
            workspace: workspace.clone(),
            store: store.clone(),
        };
        let id = "goal-command-session";
        store.set_agent_preset(&workspace, id, "standard", false)?;
        let children = ChildTurns::default();
        let fixture = FixtureHost::start_with_children(
            home,
            Some(selected(id)),
            PluginsPage::Session,
            children.clone(),
        )?;
        let input = InteractiveInput::default();
        let activation = input.goal_activation();
        thread::scope(|scope| {
            let adapter = scope.spawn(|| {
                for index in 0..11 {
                    let HostEvent::TurnAction {
                        action: TurnAction::GoalCommand(command),
                        reply,
                    } = wait_for_update(&fixture.updates)?
                    else {
                        return Err(io::Error::other("expected original /goal command"));
                    };
                    let receipt = store.execute_goal_command(
                        &workspace,
                        id,
                        command,
                        &activation,
                        settings,
                    )?;
                    assert_eq!(receipt.starts_work, matches!(index, 4 | 8 | 10));
                    let _ = reply.send(ActionResult::GoalCommand(receipt));
                }
                Ok::<_, io::Error>(())
            });
            fixture.exercise("session-goal-command", Some(id))?;
            adapter.join().unwrap()
        })?;
        assert_eq!(
            crate::delegation_preferences::goal_command_available(home, Some("standard"), true)?,
            Some(true)
        );
        assert_eq!(
            crate::delegation_preferences::goal_command_available(home, Some("minimal"), true)?,
            Some(false)
        );
        fixture.close()?;

        run_armed_interactive_goal(
            InteractiveTurn {
                data_dir: data_dir.clone(),
                dsh_home: home.into(),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: String::new(),
                model: None,
                default_model: None,
                default_permission: None,
                input: Some(input),
                submitted_prompt: None,
                managed_provider_home: Some(official),
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: Default::default(),
            },
            |preset, locked| children.resolve_preset(home, &workspace, id, preset, locked),
            &Cancellation::default(),
            &mut |_| Ok(()),
            None,
        )?;
        let log = store.committed_log(&workspace, id)?;
        let messages: Vec<_> = log
            .events()
            .iter()
            .filter(|event| event["type"] == "user/message")
            .collect();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["data"]["source"]["kind"], "user");
        assert_eq!(
            messages[0]["data"]["content"][0]["attachment"]["name"],
            "goal-notes.txt"
        );
        assert_eq!(messages[1]["data"]["source"]["kind"], "user");
        assert_eq!(
            messages[1]["data"]["content"][0]["attachment"]["name"],
            "goal.png"
        );
        assert_eq!(messages[2]["data"]["source"]["kind"], "goal");
        let history = store.history(&workspace, id)?;
        assert_eq!(history.goal_command_runs.len(), 11);
        assert_eq!(history.command_results.len(), 11);
        for (run, done) in history
            .goal_command_runs
            .iter()
            .zip(&history.command_results)
        {
            assert_eq!(run["data"]["commandId"], done["data"]["commandId"]);
            assert!(run["seq"].as_u64().unwrap() < done["seq"].as_u64().unwrap());
        }
        assert_eq!(
            store
                .goal(&workspace, id, &GoalActivation::default())?
                .unwrap()["phase"],
            "blocked"
        );
        let minimal = "goal-command-minimal";
        store.set_agent_preset(&workspace, minimal, "minimal", false)?;
        let fixture = FixtureHost::start(home, Some(selected(minimal)))?;
        fixture.exercise("session-goal-command-disabled", Some(minimal))?;
        fixture.close()?;
        assert!(
            store
                .history(&workspace, minimal)?
                .command_results
                .is_empty()
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_goal_card_controls_the_native_round_driver() -> io::Result<()> {
        use dshr_agent_core::{GoalActivation, GoalSettings, run_armed_interactive_goal};
        let root = tempfile::tempdir()?;
        let home = root.path();
        let data_dir = home.join("sessions");
        let workspace = home.join("workspace");
        let script = home.join("goal-model.json");
        let official = home.join("official-desktop");
        let settings = GoalSettings::desktop_profile(&official)?.unwrap();
        fs::create_dir(&workspace)?;
        fs::write(
            &script,
            r#"[{"text":["fixture goal response"],"delay_ms":900}]"#,
        )?;
        let store = InteractiveSessions::open(&data_dir)?;
        let id = "goal-session";
        store.set_permission(&workspace, id, "read-only")?;
        store.set_agent_preset(&workspace, id, "standard", false)?;
        let selected = || ActiveSession {
            id: id.into(),
            workspace: workspace.clone(),
            store: store.clone(),
        };
        let children = ChildTurns::default();
        let fixture = FixtureHost::start_with_children(
            home,
            Some(selected()),
            PluginsPage::Session,
            children.clone(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let standard =
                crate::delegation_preferences::resolve_turn(home, Some("standard"), true)?;
            if standard.goal_tools.contains("create_goal") {
                assert!(
                    standard.goal_tools.contains("get_goal")
                        && standard.goal_tools.contains("update_goal")
                );
                let minimal =
                    crate::delegation_preferences::resolve_turn(home, Some("minimal"), true)?;
                assert!(minimal.goal_tools.is_empty());
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "official standard goal tools were not published",
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
        let journal = fixture.host.journal();
        thread::scope(|scope| {
            let adapter = scope.spawn(|| {
                let mut running: Option<(InteractiveInput, thread::ScopedJoinHandle<'_, io::Result<TurnOutcome>>)> = None;
                for _ in 0..5 {
                    let HostEvent::TurnAction { action: TurnAction::Goal(action), reply } = wait_for_update(&fixture.updates)? else {
                        return Err(io::Error::other("expected original goal action"));
                    };
                    if let Some((input, worker)) = running.take() {
                        assert!(matches!(action, GoalAction::Pause { .. }));
                        let result = input.mutate_goal(action, settings.max_rounds)?
                            .blocking_recv().map_err(io::Error::other)??;
                        assert_eq!(worker.join().unwrap()?, TurnOutcome::Aborted);
                        let _ = reply.send(ActionResult::Goal(result));
                        continue;
                    }
                    let input = InteractiveInput::default();
                    let activation = input.goal_activation();
                    let start = action.may_start_driver();
                    let result = store.apply_goal(&workspace, id, action, &activation, settings)?;
                    journal.refresh();
                    if start && matches!(result, GoalActionResult::Applied(_)) {
                        let worker_input = input.clone();
                        let notify = &fixture.host;
                        let journal = &journal;
                        let workspace = &workspace;
                        let data_dir = &data_dir;
                        let script = &script;
                        let official = &official;
                        let children = &children;
                        let worker = scope.spawn(move || {
                            let publish = || {
                                let active = activation.current().map(|active| json!({
                                    "id": active.id, "revision": active.revision, "activation": "armed",
                                }));
                                notify.goal_activation(active);
                            };
                            publish();
                            let outcome = run_armed_interactive_goal(InteractiveTurn {
                                data_dir: data_dir.clone(), dsh_home: home.into(), workspace: workspace.clone(),
                                session_id: id.into(), prompt: String::new(), model: None, default_model: None,
                                default_permission: None, input: Some(worker_input), submitted_prompt: None,
                                managed_provider_home: Some(official.clone()), desktop_image_runtime: None,
                                scripted_model: Some(script.clone()), allowed_tools: Default::default(),
                            }, |preset, locked| children.resolve_preset(home, workspace, id, preset, locked),
                            &Cancellation::default(), &mut |event| {
                                if let Notification::Committed { event, .. } = event {
                                    journal.committed(event);
                                    if event["type"] == "goal/change" { publish(); }
                                }
                                Ok(())
                            }, None);
                            activation.clear();
                            publish();
                            outcome
                        });
                        running = Some((input, worker));
                    }
                    let _ = reply.send(ActionResult::Goal(result));
                }
                assert_eq!(running.unwrap().1.join().unwrap()?, TurnOutcome::Completed);
                Ok::<_, io::Error>(())
            });
            fixture.exercise("session-goal-live", Some(id))?;
            adapter.join().unwrap()
        })?;
        fixture.close()?;
        let restarted = FixtureHost::start(home, Some(selected()))?;
        thread::scope(|scope| {
            let adapter = scope.spawn(|| {
                for _ in 0..2 {
                    let HostEvent::TurnAction {
                        action: TurnAction::Goal(action),
                        reply,
                    } = wait_for_update(&restarted.updates)?
                    else {
                        return Err(io::Error::other("expected original reopened goal action"));
                    };
                    let result = store.apply_goal(
                        &workspace,
                        id,
                        action,
                        &GoalActivation::default(),
                        settings,
                    )?;
                    restarted.host.journal().refresh();
                    let _ = reply.send(ActionResult::Goal(result));
                }
                Ok::<_, io::Error>(())
            });
            restarted.exercise("session-goal-reopen", Some(id))?;
            adapter.join().unwrap()
        })?;
        restarted.close()?;
        let log = store.committed_log(&workspace, id)?;
        let phases: Vec<_> = log
            .events()
            .iter()
            .filter(|event| event["type"] == "goal/change")
            .map(|event| event["data"]["operation"].as_str().unwrap())
            .collect();
        assert_eq!(
            phases,
            [
                "create", "pause", "edit", "resume", "block", "complete", "clear"
            ]
        );
        let rounds: Vec<_> = log
            .events()
            .iter()
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "goal"
            })
            .map(|event| event["data"]["source"]["round"].as_u64().unwrap())
            .collect();
        assert_eq!(rounds, [1, 2]);
        assert!(
            store
                .goal(&workspace, id, &GoalActivation::default())?
                .is_none()
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_turn_navigation_pages_an_old_compacted_turn() -> io::Result<()> {
        use crate::conversation::turn_navigation::tests::record_and_compact;

        let root = tempfile::tempdir()?;
        let home = root.path();
        let (workspace, outline) = record_and_compact(home, 32)?;
        if env::var_os("DSHR_TEST_CHROME").is_some() {
            let settings = FixtureHost::start(home, None)?;
            let listener = TcpListener::bind(("127.0.0.1", 0))?;
            let endpoint = format!("http://{}/desktop-settings", listener.local_addr()?);
            settings.exercise_with_endpoint("provider-configure", None, Some(&endpoint))?;
            settings.close()?;
        }
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let session_id = "turn-navigation";
        let host = FixtureHost::start(
            home,
            Some(ActiveSession {
                workspace,
                id: session_id.into(),
                store,
            }),
        )?;
        let expected = json!({"outline":outline.entries(),"fixtureRoot":home}).to_string();
        host.exercise_with_endpoint("session-turn-navigation", Some(session_id), Some(&expected))?;
        host.close()
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_session_journal_follows_and_reconnects_to_active_rust_log() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["journal reply"],"delay_ms":2200}]"#)?;
        let store = InteractiveSessions::open(&data_dir)?;
        store.set_permission(&workspace, "selected", "read-only")?;
        store.set_permission(&workspace, "other", "workspace-write")?;
        let initial = store.history(&workspace, "selected")?.through_seq;
        let fixture = FixtureHost::start(
            home,
            Some(ActiveSession {
                store: store.clone(),
                workspace: workspace.clone(),
                id: "selected".into(),
            }),
        )?;
        let mirror = InteractiveSessions::open(&fixture.files.path().join("host-sessions"))?;
        thread::scope(|scope| {
            let producer = scope.spawn(|| {
                let HostEvent::Title(_) = wait_for_update(&fixture.updates)? else {
                    return Err(io::Error::other(
                        "expected the subscribed client to start the fixture",
                    ));
                };
                let journal = fixture.host.journal();
                let outcome = run_interactive_turn(
                    InteractiveTurn {
                        data_dir: data_dir.clone(),
                        dsh_home: home.to_owned(),
                        workspace: workspace.clone(),
                        session_id: "selected".into(),
                        prompt: format!("native-follow-{}", "あ".repeat(22000)),
                        submitted_prompt: None,
                        model: None,
                        default_model: None,
                        default_permission: None,
                        input: None,
                        managed_provider_home: None,
                        desktop_image_runtime: None,
                        scripted_model: Some(script.clone()),
                        allowed_tools: Default::default(),
                    },
                    &Cancellation::default(),
                    &mut |event| {
                        if let Notification::Committed { event, .. } = event {
                            journal.committed(event);
                        }
                        Ok(())
                    },
                    None,
                )?;
                journal.refresh();
                assert_eq!(outcome, TurnOutcome::Completed);
                Ok::<_, io::Error>(())
            });
            fixture.exercise("session-journal", Some("selected"))?;
            producer.join().unwrap()
        })?;
        assert_eq!(mirror.history(&workspace, "selected")?.through_seq, initial);
        assert!(mirror.history(&workspace, "other").is_err());
        assert!(store.history(&workspace, "selected")?.through_seq > initial);
        fixture.close()
    }

    #[tokio::test]
    #[ignore = "requires the locked Windows Desktop install and loopback access"]
    async fn installed_package_lifecycle_without_host() -> io::Result<()> {
        use dshr_agent_core::{Cancellation, DesktopProfileSnapshot, new_id};
        let root = tempfile::tempdir()?;
        let home = root.path();
        let registry = BundleRegistry::start(home)?;
        let exe = desktop_installation()?;
        let dir = home.join("official-desktop/profiles/desktop");
        let name = "dshr-fixture-bundle";
        let package = dir.join("node_modules").join(name);
        let version = || -> io::Result<Value> {
            Ok(serde_json::from_slice::<Value>(&fs::read(package.join("package.json"))?)?["version"].clone())
        };
        let load = || DesktopProfileSnapshot::load(home, &exe);
        let initial = load().await?;
        let spec = format!("{name}@1.0.0");
        let installed = initial
            .install_package(
                &spec,
                Some(&registry.url),
                true,
                &new_id()?,
                &Cancellation::default(),
            )
            .await?;
        assert_eq!(
            installed["value"]["application"], "restart-required",
            "{installed}"
        );
        assert_eq!(version()?, "1.0.0");
        let log = installed["value"]["packageResult"]["logPath"]
            .as_str()
            .expect("retained pnpm output");
        assert!(
            Path::new(log).starts_with(dir.join(".plugin-manager/logs"))
                && Path::new(log).is_file()
        );
        assert!(initial.registries().await.is_err());
        eprintln!("package 1.0.0 installed");
        let one = load().await?;
        let enabled = one.set_bundle_enabled(name, true).await?;
        assert_eq!(enabled["value"]["enabled"], true, "{enabled}");
        let active = load().await?;
        assert!(
            active.inventory()["selection"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item == name)
        );
        let disabled = active.set_bundle_enabled(name, false).await?;
        assert_eq!(disabled["value"]["enabled"], false, "{disabled}");
        eprintln!("package selection toggled");
        let upgrade = load()
            .await?
            .update_package(name, "2.0.0", Some(&registry.url), &new_id()?)
            .await?;
        assert_eq!(
            upgrade["value"]["result"]["application"], "restart-required",
            "{upgrade}"
        );
        assert_eq!(version()?, "2.0.0");
        eprintln!("package 2.0.0 installed");
        let two = load().await?;
        let manifest = fs::read(dir.join("package.json"))?;
        let lock = fs::read(dir.join("pnpm-lock.yaml"))?;
        let broken = two
            .update_package(name, "3.0.0", Some(&registry.url), &new_id()?)
            .await?;
        assert_eq!(
            broken["value"]["result"]["application"], "failed",
            "{broken}"
        );
        assert_eq!(broken["value"]["result"]["changed"], false);
        assert_eq!(manifest, fs::read(dir.join("package.json"))?);
        assert_eq!(lock, fs::read(dir.join("pnpm-lock.yaml"))?);
        assert_eq!(version()?, "2.0.0");
        eprintln!("rejected broken 3.0.0");
        let removed = two.remove_package(name).await?;
        assert_eq!(
            removed["value"]["application"], "restart-required",
            "{removed}"
        );
        assert!(!package.exists());
        assert!(
            !load().await?.inventory()["bundles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["name"] == name)
        );
        assert!(!dir.join("bundle-lifecycle.txt").exists());
        registry.close()?;
        let requests: Vec<String> =
            serde_json::from_slice(&fs::read(home.join("registry-requests.json"))?)?;
        for version in ["1.0.0", "2.0.0", "3.0.0"] {
            assert!(
                requests
                    .iter()
                    .any(|line| line.ends_with(&format!("-{version}.tgz"))),
                "{requests:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the locked Windows Desktop install and loopback access"]
    async fn installed_package_queries_without_host() -> io::Result<()> {
        use dshr_agent_core::DesktopProfileSnapshot;
        let root = tempfile::tempdir()?;
        let home = root.path();
        let registry = BundleRegistry::start(home)?;
        let exe = desktop_installation()?;
        let dir = home.join("official-desktop/profiles/desktop");
        let manifest = dir.join("package.json");
        let before = fs::read(&manifest)?;
        let name = "dshr-fixture-bundle";
        let initial = DesktopProfileSnapshot::load(home, &exe).await?;
        assert!(initial.package_versions(name).await.is_err());
        assert!(
            initial
                .inspect_package(name, Some("file:///tmp/"))
                .await
                .is_err()
        );
        let sources = initial.registries().await?;
        assert_eq!(sources["value"]["registry"], registry.url, "{sources}");
        assert_eq!(sources["value"]["resolved"], registry.url, "{sources}");
        let bad = initial.inspect_package(" ", None).await?;
        assert_eq!(bad["value"]["problem"], "invalid-spec", "{bad}");
        // Accept a real package lookup without replying. Dropping the
        // request must stop pnpm, release the lease and allow another query.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let pending = format!("http://{}/", listener.local_addr()?);
        let mut socket = tokio::select! {
            result = initial.inspect_package("dshr-held-query", Some(&pending)) =>
                panic!("lookup completed before cancellation: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(15), listener.accept()) =>
                result.map_err(|_| io::ErrorKind::TimedOut)??.0,
        };
        let stopped = tokio::time::timeout(Duration::from_secs(8), async {
            let mut buffer = [0; 1024];
            loop {
                match tokio::io::AsyncReadExt::read(&mut socket, &mut buffer).await {
                    Ok(0) => return Ok(()),
                    Ok(_) => continue,
                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
        })
        .await;
        stopped.expect("cancelled package lookup kept the connection open")?;
        let spec = format!("{name}@1.0.0");
        let info = initial.inspect_package(&spec, Some(&registry.url)).await?;
        assert_eq!(info["value"]["status"], "accepted", "{info}");
        assert_eq!(info["value"]["name"], name);
        assert_eq!(info["value"]["version"], "1.0.0");
        assert_eq!(before, fs::read(&manifest)?);
        assert!(!dir.join("node_modules").join(name).exists());

        // Seed a disabled registry dependency using only the fixture's
        // manifest and patch. No install, startup or lifecycle scripts.
        let package = dir.join("node_modules").join(name);
        fs::create_dir_all(&package)?;
        for file in ["package.json", "cordis.patch.yml"] {
            fs::copy(
                home.join("tarballs/1.0.0/package").join(file),
                package.join(file),
            )?;
        }
        let mut document: Value = serde_json::from_slice(&before)?;
        document["dependencies"][name] = json!("1.0.0");
        fs::write(&manifest, serde_json::to_vec(&document)?)?;
        assert!(
            initial
                .inspect_package(&spec, Some(&registry.url))
                .await
                .is_err()
        );
        let snapshot = DesktopProfileSnapshot::load(home, &exe).await?;
        let versions = snapshot.package_versions(name).await?;
        assert_eq!(versions["value"]["status"], "listed", "{versions}");
        let newer = versions["value"]["versions"].as_array().unwrap();
        assert_eq!(
            newer
                .iter()
                .map(|item| &item["version"])
                .collect::<Vec<_>>(),
            ["3.0.0", "2.0.0"]
        );
        assert!(!dir.join("bundle-lifecycle.txt").exists());
        registry.close()?;
        let requests: Vec<String> =
            serde_json::from_slice(&fs::read(home.join("registry-requests.json"))?)?;
        assert!(
            requests
                .iter()
                .any(|line| line == "GET /dshr-fixture-bundle"),
            "{requests:?}"
        );
        assert!(
            !requests.iter().any(|line| line.ends_with(".tgz")),
            "{requests:?}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install and loopback access"]
    fn installed_plugin_bundle_lifecycle_uses_the_official_manager() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let registry = BundleRegistry::start(home)?;
        for phase in [
            "bundle-install",
            "bundle-update",
            "bundle-rollback",
            "bundle-remove",
            "bundle-absent",
        ] {
            let manager = FixtureHost::start(home, None)?;
            manager.exercise_with_endpoint(phase, None, Some(&registry.url))?;
            manager.close()?;
        }
        registry.close()?;

        let profile = home.join("official-desktop/profiles/desktop");
        let manifest: Value = serde_json::from_slice(&fs::read(profile.join("package.json"))?)?;
        assert!(manifest["dependencies"]["dshr-fixture-bundle"].is_null());
        assert!(
            !manifest["dsh"]["profile"]["bundles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|bundle| bundle == "dshr-fixture-bundle")
        );
        assert!(!profile.join("node_modules/dshr-fixture-bundle").exists());
        let markers = fs::read_to_string(profile.join("bundle-lifecycle.txt"))?;
        for version in ["1.0.0", "2.0.0"] {
            let opened = markers
                .lines()
                .filter(|line| *line == format!("open {version}"))
                .count();
            let disposed = markers
                .lines()
                .filter(|line| *line == format!("close {version}"))
                .count();
            assert!(opened > 0, "{markers}");
            assert_eq!(opened, disposed, "{markers}");
        }
        assert!(!markers.contains("3.0.0"), "{markers}");
        let requests: Vec<String> =
            serde_json::from_slice(&fs::read(home.join("registry-requests.json"))?)?;
        assert!(requests.iter().any(|line| line == "GET /market.json"));
        assert!(
            requests
                .iter()
                .any(|line| line == "GET /invalid-index.json")
        );
        for version in ["1.0.0", "2.0.0", "3.0.0"] {
            assert!(
                requests
                    .iter()
                    .any(|line| line.ends_with(&format!("-{version}.tgz"))),
                "{requests:?}"
            );
        }
        Ok(())
    }
}
