use std::{
    collections::{HashMap, HashSet},
    env, io,
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use dshr_agent_core::{
    PlanReviewDecision, PlanReviewRequest, PlanStatus, QuestionRequest, QuestionResponder,
};

use dshr_agent_core::{
    ApprovalDecision, ApprovalRequest, Cancellation, DesktopJobWake, GoalCommandResult,
    InputPlacement, InteractiveInput, InteractivePermissionPreset, InteractiveSessions,
    InteractiveTurn, Notification, SessionEntry, SessionHistory, SessionModel, SessionPermission,
    SessionTitle, SubmittedPrompt, TurnOutcome, new_id, run_armed_interactive_goal,
    run_interactive_job_wake, run_interactive_schedule_wake, run_interactive_turn_with_preset,
};
use gpui::{
    App, Context, Div, Entity, EntityInputHandler, ExternalPaths, FocusHandle, FontWeight,
    KeyBinding, ListAlignment, ListOffset, ListState, PathPromptOptions, SharedString, StyledImage,
    Subscription, Window, div, img, list, prelude::*, px,
};
use rok_ui::components::input as input_actions;
use rok_ui::prelude::{
    ActiveTheme, AppRoot, Attachment, Button, Dialog, DropdownMenu, Icon, IconName, InputState,
    Menu, MenuItem, Select,
};
use serde_json::Value;

use crate::child_turns::{ChildTurns, allowed_tools};
use crate::compatibility_journal::TurnJournal;
use crate::compatibility_turns::{ActionReply, ActionResult, TurnAction, WorkspaceActivity};
use crate::ui_preferences::UiPreferences;
use crate::workspace_state::{
    ArchiveFilter, WorkspaceAction, WorkspaceFolders, WorkspaceState, same_workspace,
};

const SIDEBAR_WIDTH: f32 = 250.;
const USER_BUBBLE_WIDTH: f32 = 0.78;
const TRANSCRIPT_ROW_PADDING: f32 = 20.;
const USER_BUBBLE_PADDING: f32 = 16.;
const REFERENCE_SEND_ERROR: &str = "引用插件已停用。请重新启用插件或移除草稿中的引用。";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ComposerPrimary {
    Stop,
    Sending,
    Send,
    Continue,
    Queue,
    Steer,
}

impl ComposerPrimary {
    fn resolve(
        running: bool,
        pending: bool,
        has_draft: bool,
        blocked: bool,
        retryable: bool,
        deliverable: Option<InputPlacement>,
    ) -> Self {
        if pending {
            return Self::Sending;
        }
        if running && (!has_draft || blocked) {
            return Self::Stop;
        }
        if !running && !has_draft && !blocked && retryable {
            return Self::Continue;
        }
        match deliverable.filter(|_| running) {
            Some(InputPlacement::Queue) => Self::Queue,
            Some(InputPlacement::Steer) => Self::Steer,
            None => Self::Send,
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Self::Stop => "停止",
            Self::Sending => "发送中",
            Self::Send => "发送 · Enter",
            Self::Continue => "继续生成",
            Self::Queue => "排队 · Enter",
            Self::Steer => "插入当前回合 · Enter",
        }
    }

    fn button_id(self) -> &'static str {
        match self {
            Self::Stop => "composer-stop",
            Self::Sending => "composer-sending",
            Self::Send => "composer-send",
            Self::Continue => "composer-continue",
            Self::Queue => "composer-enqueue",
            Self::Steer => "composer-steer",
        }
    }
}

#[path = "agent_presets.rs"]
mod agent_presets;
#[path = "background_turns.rs"]
mod background_turns;
#[path = "code_highlights.rs"]
mod code_highlights;
#[path = "composer_attachments.rs"]
mod composer_attachments;
#[path = "composer_queue.rs"]
mod composer_queue;
#[path = "composer_references.rs"]
mod composer_references;
#[path = "composer_todos.rs"]
mod composer_todos;
#[path = "credential_display.rs"]
mod credential_display;
#[path = "file_references.rs"]
mod file_references;
#[path = "markdown_images.rs"]
mod markdown_images;
#[path = "markdown_math.rs"]
mod markdown_math;
#[path = "markdown_view.rs"]
mod markdown_view;
#[path = "message_actions.rs"]
mod message_actions;
#[path = "message_quotes.rs"]
mod message_quotes;
#[path = "models.rs"]
mod models;
#[path = "navigation.rs"]
mod navigation;
#[cfg(feature = "render-probe")]
#[path = "render_probe.rs"]
mod render_probe;
#[path = "session_commands.rs"]
mod session_commands;
#[path = "session_export.rs"]
pub(super) mod session_export;
#[path = "session_feedback.rs"]
mod session_feedback;
#[path = "session_file_diff.rs"]
mod session_file_diff;
#[path = "session_goals.rs"]
mod session_goals;
#[path = "session_import.rs"]
mod session_import;
#[path = "session_plan.rs"]
mod session_plan;
#[path = "session_plugins.rs"]
mod session_plugins;
#[path = "session_questions.rs"]
mod session_questions;
#[path = "session_schedule.rs"]
mod session_schedule;
#[path = "session_search.rs"]
mod session_search;
#[path = "session_statistics.rs"]
pub(super) mod session_statistics;
#[path = "session_subagents.rs"]
mod session_subagents;
#[path = "session_terminal.rs"]
mod session_terminal;
#[path = "session_titles.rs"]
mod session_titles;
#[path = "session_transcript.rs"]
mod session_transcript;
#[path = "session_web.rs"]
mod session_web;
#[path = "turn_navigation.rs"]
pub(super) mod turn_navigation;
#[cfg(test)]
pub(super) use session_transcript::{
    assert_native_deliverables, assert_native_model_status, assert_native_reply_feedback,
    assert_native_subagent_cards, assert_native_team_board, assert_native_terminal_card,
    nested_tool_fixture,
};
#[path = "workspace_navigation.rs"]
mod workspace_navigation;
#[path = "workspace_open.rs"]
pub(super) mod workspace_open;

use crate::compatibility_host::PluginsPage;
use background_turns::{BackgroundTurn, TurnStatus, sidebar_status_dot};
use composer_attachments::{ComposerAttachments, NativeDraft, file_metadata};
use composer_queue::{ComposerQueue, submitted_preview};
use session_import::{ImportJob, ImportSelection};
use session_plugins::SessionPlugins;
use session_search::{SearchSessions, SessionSearch};
use session_titles::{RenameSession, TitleEditor};
use workspace_navigation::{ArchiveSession, ForkSession};

gpui::actions!(
    dshr_composer,
    [
        SubmitMessage,
        AcceleratedSubmit,
        InsertNewline,
        PasteWithAttachments,
        PreviousSlashOption,
        NextSlashOption,
        AcceptSlashOption,
        DismissSlashOptions
    ]
);

pub(crate) fn bind_composer_keys(app: &mut App) {
    session_titles::bind_keys(app);
    workspace_navigation::bind_keys(app);
    workspace_open::bind_keys(app);
    session_search::bind_keys(app);
    let context = Some("DshrComposer > RokUiInput");
    let slash = Some("DshrSlashMenu > RokUiInput");
    app.bind_keys([
        KeyBinding::new("enter", SubmitMessage, context),
        KeyBinding::new("secondary-enter", AcceleratedSubmit, context),
        KeyBinding::new("shift-enter", InsertNewline, context),
        KeyBinding::new("secondary-v", PasteWithAttachments, context),
        KeyBinding::new("up", PreviousSlashOption, slash),
        KeyBinding::new("down", NextSlashOption, slash),
        KeyBinding::new("tab", AcceptSlashOption, slash),
        KeyBinding::new("escape", DismissSlashOptions, slash),
    ]);
}

enum TurnUpdate {
    Baseline(Box<SessionHistory>),
    Assistant(session_transcript::Delta),
    Activity(Value),
    WorkingDirectory(PathBuf),
    SessionReferences(Vec<String>),
    Stats(dshr_agent_core::SessionStatsEvent),
    Outline(dshr_agent_core::TurnOutlineEvent),
    AgentPreset(String),
    Title(SessionTitle),
    GoalChanged(Value),
    Todos(Vec<dshr_agent_core::SessionTodo>),
    GoalRound(u64),
    PlanMode {
        seq: u64,
        status: PlanStatus,
    },
    PlanReview(PlanReviewRequest, mpsc::Sender<PlanReviewDecision>),
    PlanReviewClosed(String),
    Question {
        request: QuestionRequest,
        reply: QuestionResponder,
        received_at: Instant,
    },
    QuestionClosed(String, bool),
    QuestionAnswered(String),
    ContinuedQuestions(Vec<QuestionRequest>),
    Command(Message),
    StepStarted,
    User(Message),
    Submitted(Option<Message>),
    Inbox(Value),
    Approval(ApprovalPrompt),
    Finished(io::Result<TurnOutcome>, Option<SessionHistory>, bool),
}

type TurnScope = (PathBuf, String);

enum SessionWake {
    Job(DesktopJobWake),
    Schedule {
        scope: TurnScope,
        message_id: String,
    },
}

impl SessionWake {
    fn scope(&self) -> TurnScope {
        match self {
            Self::Job(wake) => (wake.workspace.clone(), wake.session_id.clone()),
            Self::Schedule { scope, .. } => scope.clone(),
        }
    }
}

struct TurnWorker {
    cancellation: Cancellation,
    input: InteractiveInput,
    journal: TurnJournal,
    completion: async_channel::Receiver<()>,
}

struct ApprovalPrompt {
    id: String,
    tool: String,
    call_id: String,
    path: PathBuf,
    justification: String,
    command: Option<String>,
    mode: &'static str,
    reply: mpsc::Sender<ApprovalDecision>,
}

fn request_approval(
    request: ApprovalRequest<'_>,
    cancellation: &Cancellation,
    updates: &async_channel::Sender<TurnUpdate>,
) -> ApprovalDecision {
    let (reply, decision) = mpsc::channel();
    let prompt = ApprovalPrompt {
        id: request.id.to_owned(),
        tool: request.call.name.clone(),
        call_id: request.call.id.clone(),
        path: request.path.to_owned(),
        justification: request.justification.to_owned(),
        command: request.command.map(str::to_owned),
        mode: request.mode.name(),
        reply,
    };
    if updates.send_blocking(TurnUpdate::Approval(prompt)).is_err() {
        return ApprovalDecision::Unavailable;
    }
    while !cancellation.is_cancelled() {
        match decision.recv_timeout(Duration::from_millis(40)) {
            Ok(decision) => return decision,
            Err(mpsc::RecvTimeoutError::Disconnected) => return ApprovalDecision::Unavailable,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    ApprovalDecision::Cancel
}

struct Message {
    role: MessageRole,
    text: String,
    attachments: Vec<MessageAttachment>,
    markdown: markdown_view::Markdown,
    job_notice: Option<JobNotice>,
    feedback_id: Option<String>,
    reply_actions: Option<session_transcript::ReplyActions>,
    credentials: OnceLock<credential_display::CredentialDisplay>,
    session_references: Vec<String>,
}

struct JobNotice {
    summary: String,
    open: bool,
}

enum MessageAttachment {
    Image { digest: String, name: String },
    File { name: String, bytes: u64 },
}

impl MessageAttachment {
    fn from_wire(block: &Value) -> Option<Self> {
        let attachment = &block["attachment"];
        match block["type"].as_str()? {
            "file" => Some(Self::File {
                name: attachment["name"].as_str()?.into(),
                bytes: attachment["bytes"].as_u64()?,
            }),
            "image" => {
                let digest = attachment["attachmentId"]
                    .as_str()?
                    .strip_prefix("sha256:")?;
                if digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                {
                    return None;
                }
                Some(Self::Image {
                    digest: digest.into(),
                    name: attachment["name"].as_str().unwrap_or("图片").into(),
                })
            }
            _ => None,
        }
    }

    fn render(&self, index: usize, image_home: Option<&Path>, compact: bool) -> gpui::AnyElement {
        match self {
            Self::File { name, bytes } => Attachment::new(index, name.clone())
                .meta(file_metadata(name, *bytes))
                .into_any_element(),
            Self::Image { digest, name } => {
                let (width, height, fit) = if compact {
                    (64., 64., gpui::ObjectFit::Cover)
                } else {
                    (208., 144., gpui::ObjectFit::Contain)
                };
                let thumbnail = image_home.map(|home| {
                    let path = home
                        .join("attachments/v1/objects")
                        .join(&digest[..2])
                        .join(digest);
                    div()
                        .w(px(width))
                        .h(px(height))
                        .rounded_md()
                        .overflow_hidden()
                        .child(img(path).size_full().object_fit(fit).with_fallback(|| {
                            div().text_sm().child("图片无法读取").into_any_element()
                        }))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(thumbnail)
                    .when(!compact, |image| {
                        image.child(div().text_xs().child(name.clone()))
                    })
                    .into_any_element()
            }
        }
    }
}

impl Message {
    fn visible_user(message: &Value) -> Option<Self> {
        match message["source"]["kind"].as_str()? {
            "user" | "retry" | "tool-jobs" | "schedule" | "user-question-reply" => {
                Self::from_wire(MessageRole::User, message)
            }
            _ => None,
        }
    }

    fn assistant(text: String) -> Self {
        Self {
            role: MessageRole::Assistant,
            text,
            attachments: Vec::new(),
            markdown: Default::default(),
            job_notice: None,
            feedback_id: None,
            reply_actions: None,
            credentials: Default::default(),
            session_references: Vec::new(),
        }
    }

    fn goal_command(result: GoalCommandResult) -> Self {
        let text = match result {
            GoalCommandResult::Success(text) | GoalCommandResult::Error(text) => text,
        };
        Self::command("goal", text)
    }

    fn command(name: &'static str, text: String) -> Self {
        Self {
            role: MessageRole::Command(name),
            text,
            attachments: Vec::new(),
            markdown: Default::default(),
            job_notice: None,
            feedback_id: None,
            reply_actions: None,
            credentials: Default::default(),
            session_references: Vec::new(),
        }
    }

    fn command_event(event: &Value, name: &'static str) -> Option<Self> {
        Some(Self::command(name, event["data"]["text"].as_str()?.into()))
    }

    fn command_name(name: &Value) -> Option<&'static str> {
        match name.as_str()? {
            "goal" => Some("goal"),
            "compact" => Some("compact"),
            "export" => Some("export"),
            "plan" => Some("plan"),
            "feedback" => Some("feedback"),
            _ => None,
        }
    }

    fn from_wire(role: MessageRole, message: &Value) -> Option<Self> {
        let content = message["content"].as_array()?;
        let text: String = content
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect();
        let text =
            if role == MessageRole::User && message["source"]["kind"] == "user-question-reply" {
                session_questions::format_reply(&text).unwrap_or(text)
            } else {
                text
            };
        let attachments: Vec<_> = content
            .iter()
            .filter_map(MessageAttachment::from_wire)
            .collect();
        (!text.is_empty() || !attachments.is_empty()).then_some(Self {
            role,
            text,
            attachments,
            markdown: Default::default(),
            job_notice: (message["source"]["kind"] == "tool-jobs").then(|| JobNotice {
                summary: message["source"]["summary"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                open: false,
            }),
            feedback_id: None,
            reply_actions: None,
            credentials: Default::default(),
            session_references: Vec::new(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MessageRole {
    User,
    Assistant,
    Command(&'static str),
}

pub struct Conversation {
    main_window: Option<gpui::AnyWindowHandle>,
    data_home: io::Result<PathBuf>,
    workspace: io::Result<PathBuf>,
    working_directory: Option<PathBuf>,
    session: io::Result<String>,
    sessions: Vec<SessionEntry>,
    workspace_state: WorkspaceState,
    workspace_folders: WorkspaceFolders,
    archive_filter: ArchiveFilter,
    archive_notice: Option<TurnScope>,
    session_search: SessionSearch,
    archive_confirm: Option<Vec<WorkspaceActivity>>,
    archive_pending: HashSet<TurnScope>,
    schedule_stop_pending: bool,
    forking_session: bool,
    pending_fork: Option<String>,
    import_selection: Option<ImportSelection>,
    import_job: Option<ImportJob>,
    titles: HashMap<String, SessionTitle>,
    goal: Option<Value>,
    plan: PlanStatus,
    plan_seq: Option<u64>,
    plan_review: Option<session_plan::PlanReview>,
    questions: Vec<session_questions::QuestionPanel>,
    todos: composer_todos::ComposerTodos,
    title_editor: Option<TitleEditor>,
    permission: Option<SessionPermission>,
    inherits_default_permission: bool,
    model: Option<SessionModel>,
    model_catalog: Vec<dshr_agent_core::compat_model::DesktopModelGroup>,
    model_catalog_task: Option<gpui::Task<()>>,
    model_picker: models::ModelPicker,
    agent_preset: Option<(String, String)>,
    agent_preset_locked: bool,
    preset_menu: crate::delegation_preferences::PresetMenu,
    preset_catalog_load: Option<agent_presets::PresetCatalogLoad>,
    default_model: SessionModel,
    ui_preferences: UiPreferences,
    composer: Entity<InputState>,
    composer_text: composer_references::ComposerText,
    slash_menu: session_commands::SlashMenu,
    reference_menu: file_references::ReferenceMenu,
    session_exporting: bool,
    statistics_panel: Option<(TurnScope, session_statistics::StatisticsPanel)>,
    workspace_open: workspace_open::WorkspaceOpen,
    markdown_image_preview: Option<(TurnScope, markdown_images::MarkdownImage, String)>,
    attachments: ComposerAttachments,
    initial_draft: Option<NativeDraft>,
    retryable_failure: Option<u64>,
    queue: ComposerQueue,
    messages: session_transcript::TranscriptRows,
    copied_message: Option<message_actions::CopiedMessage>,
    revealed_credentials: HashSet<(u64, usize)>,
    transcript: ListState,
    follow_tail: bool,
    turn_navigation: turn_navigation::TurnNavigation,
    #[cfg(feature = "render-probe")]
    render_probe: Option<render_probe::RenderProbe>,
    retry_tick_pending: bool,
    cancellation: Option<Cancellation>,
    active_input: Option<InteractiveInput>,
    turn_started: bool,
    turn_journal: Option<TurnJournal>,
    turn_completion: Option<async_channel::Receiver<()>>,
    approval: Option<ApprovalPrompt>,
    approval_focus: FocusHandle,
    plugins: Option<SessionPlugins>,
    desktop_host: Option<crate::compatibility_host::Host>,
    embedded_sidebar: Entity<crate::web_compat::SidebarWebView>,
    embedded_sidebar_tab: Option<crate::web_compat::SidebarTab>,
    embedded_sidebar_fullscreen: bool,
    embedded_plugin_page: Option<PluginsPage>,
    settings_focus: FocusHandle,
    child_turns: ChildTurns,
    background_turns: HashMap<TurnScope, BackgroundTurn>,
    background_results: HashMap<TurnScope, (TurnStatus, Option<String>)>,
    closing_hosts: Vec<async_channel::Receiver<()>>,
    closing: bool,
    choosing_workspace: bool,
    loading: bool,
    status: Option<String>,
    _composer_changed: Subscription,
    _embedded_sidebar_subscriptions: [Subscription; 2],
    _release: Subscription,
}

impl Conversation {
    pub fn open(window: &mut Window, app: &mut gpui::App) -> Entity<Self> {
        code_highlights::CodeHighlights::install(app);
        let conversation = app.new(Self::new);
        conversation.update(app, |this, cx| {
            this.main_window = Some(window.window_handle());
            cx.observe_in(&this.composer, window, |this, _, window, cx| {
                this.normalize_reference_selection(window, cx);
                this.update_reference_menu(window, cx);
            })
            .detach();
            cx.observe_global::<code_highlights::CodeHighlights>(|_, cx| cx.notify())
                .detach();
            this.ui_preferences.apply_theme(window.appearance(), cx);
            cx.observe_window_appearance(window, |this, window, cx| {
                this.ui_preferences.apply_theme(window.appearance(), cx);
            })
            .detach();
        });
        let weak = conversation.downgrade();
        window.on_window_should_close(app, move |window, cx| {
            let window = window.window_handle();
            weak.update(cx, |this, cx| this.request_close(window, cx))
                .unwrap_or(true)
        });
        conversation
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut conversation =
            Self::with_location(data_home(), navigation::default_workspace(), cx);
        conversation.refresh_sessions(true, cx);
        conversation.refresh_model_catalog(cx);
        if let Ok(home) = &conversation.data_home {
            let home = home.clone();
            let pending = cx
                .background_executor()
                .spawn(async move { session_schedule::has_saved_schedule_work(&home) });
            cx.spawn(async move |view, cx| {
                if pending.await {
                    let _ = view.update(cx, |this, cx| this.keep_scheduler_running(cx));
                }
            })
            .detach();
        }
        conversation
    }

    fn with_location(
        data_home: io::Result<PathBuf>,
        workspace: io::Result<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            InputState::new(cx)
                .with_multiline(true)
                .with_placeholder("发消息或创建任务，/ 调用指令，@ 文件或对话")
        });
        let composer_changed = cx.observe(&composer, |this, _, cx| this.composer_changed(cx));
        let embedded_sidebar = cx.new(|_| crate::web_compat::SidebarWebView::default());
        let embedded_sidebar_chrome = cx.subscribe(&embedded_sidebar, |this, _, chrome, cx| {
            this.update_embedded_sidebar_chrome(*chrome, cx);
        });
        let embedded_sidebar_preferences = cx.subscribe(
            &embedded_sidebar,
            |this, _, preferences: &UiPreferences, cx| {
                this.apply_ui_preferences(*preferences, cx);
            },
        );
        cx.subscribe(
            &embedded_sidebar,
            |this, _, navigation: &crate::web_compat::sidebar::ScheduleNavigation, cx| {
                this.navigate_schedule(navigation, cx);
            },
        )
        .detach();
        cx.subscribe(
            &embedded_sidebar,
            |this, _, _: &crate::web_compat::sidebar::SettingsClosed, cx| {
                if this.embedded_plugin_page == Some(PluginsPage::Settings) {
                    this.dismiss_plugin_panel(cx);
                }
            },
        )
        .detach();
        let transcript = ListState::new(0, ListAlignment::Top, px(600.));
        let weak = cx.weak_entity();
        transcript.set_scroll_handler(move |event, _, cx| {
            let _ = weak.update(cx, |this: &mut Self, _| {
                this.follow_tail = event.visible_range.end == event.count;
            });
        });
        let release = cx.on_release(|this, cx| {
            this.close_plugins(cx);
            this.cancel_background_turns();
        });
        let (wakes, job_wakes) = async_channel::unbounded();
        let (publish_title, title_updates) =
            async_channel::unbounded::<dshr_agent_core::DesktopTitleUpdate>();
        let (publish_child_activity, child_activity) = async_channel::bounded(1);
        let conversation = Self {
            main_window: None,
            data_home,
            workspace,
            working_directory: None,
            session: new_id(),
            sessions: Vec::new(),
            workspace_state: WorkspaceState::default(),
            workspace_folders: WorkspaceFolders::default(),
            archive_filter: ArchiveFilter::default(),
            archive_notice: None,
            session_search: SessionSearch::default(),
            archive_confirm: None,
            archive_pending: HashSet::new(),
            schedule_stop_pending: false,
            forking_session: false,
            pending_fork: None,
            import_selection: None,
            import_job: None,
            titles: HashMap::new(),
            goal: None,
            plan: PlanStatus::default(),
            plan_seq: None,
            plan_review: None,
            questions: Vec::new(),
            todos: composer_todos::ComposerTodos::default(),
            title_editor: None,
            permission: None,
            inherits_default_permission: true,
            model: None,
            model_catalog: Vec::new(),
            model_catalog_task: None,
            model_picker: models::ModelPicker::new(cx),
            agent_preset: None,
            agent_preset_locked: false,
            preset_menu: Default::default(),
            preset_catalog_load: None,
            default_model: SessionModel::native_default(),
            ui_preferences: UiPreferences::default(),
            composer,
            slash_menu: Default::default(),
            composer_text: Default::default(),
            reference_menu: Default::default(),
            session_exporting: false,
            statistics_panel: None,
            workspace_open: Default::default(),
            markdown_image_preview: None,
            attachments: ComposerAttachments::default(),
            initial_draft: None,
            retryable_failure: None,
            queue: ComposerQueue::default(),
            messages: Default::default(),
            copied_message: None,
            revealed_credentials: HashSet::new(),
            transcript,
            follow_tail: true,
            turn_navigation: Default::default(),
            #[cfg(feature = "render-probe")]
            render_probe: render_probe::RenderProbe::load(),
            retry_tick_pending: false,
            cancellation: None,
            active_input: None,
            turn_started: false,
            turn_journal: None,
            turn_completion: None,
            approval: None,
            approval_focus: cx.focus_handle(),
            plugins: None,
            embedded_sidebar,
            embedded_sidebar_tab: None,
            embedded_sidebar_fullscreen: false,
            embedded_plugin_page: None,
            settings_focus: cx.focus_handle(),
            desktop_host: None,
            child_turns: ChildTurns::new(env::var_os("DSHR_DESKTOP_SCRIPT").map(PathBuf::from))
                .with_job_wakes(wakes)
                .with_title_updates(publish_title)
                .with_activity_updates(publish_child_activity),
            background_turns: HashMap::new(),
            background_results: HashMap::new(),
            closing_hosts: Vec::new(),
            closing: false,
            choosing_workspace: false,
            loading: false,
            status: None,
            _composer_changed: composer_changed,
            _embedded_sidebar_subscriptions: [
                embedded_sidebar_chrome,
                embedded_sidebar_preferences,
            ],
            _release: release,
        };
        cx.spawn(async move |view, cx| {
            while let Ok(wake) = job_wakes.recv().await {
                if view
                    .update(cx, |this, cx| this.wake_session(SessionWake::Job(wake), cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            while let Ok(update) = title_updates.recv().await {
                if view
                    .update(cx, |this, cx| {
                        let scope = (update.workspace, update.session_id);
                        this.record_title(&scope.1, Some(update.title));
                        if this.is_turn_scope(&scope)
                            && let Some(journal) = this.current_session_journal()
                        {
                            journal.refresh();
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            while child_activity.recv().await.is_ok() {
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        conversation
    }

    fn can_navigate(&self) -> bool {
        self.cancellation.is_none() && self.can_change_selection()
    }

    fn can_change_selection(&self) -> bool {
        !self.choosing_workspace
            && !self.attachments.choosing
            && !self.loading
            && !self.closing
            && !self.schedule_stop_pending
    }

    fn store(&self) -> io::Result<InteractiveSessions> {
        let home = self.data_home.as_ref().map_err(copy_io_error)?;
        InteractiveSessions::open(&home.join("sessions"))
    }

    fn new_session(&mut self, cx: &mut Context<Self>) {
        if let Ok(workspace) = &self.workspace {
            self.create_workspace_session(workspace.clone(), cx);
        } else {
            self.new_session_in(None, cx);
        }
    }

    fn new_session_in(&mut self, workspace: Option<PathBuf>, cx: &mut Context<Self>) {
        if !self.can_change_selection() {
            return;
        }
        self.enter_blank_session(workspace, false, cx);
    }

    fn leave_archived_session(&mut self, keep_plugin_window: bool, cx: &mut Context<Self>) {
        self.enter_blank_session(None, keep_plugin_window, cx);
    }

    fn enter_blank_session(
        &mut self,
        workspace: Option<PathBuf>,
        keep_plugin_window: bool,
        cx: &mut Context<Self>,
    ) {
        match new_id() {
            Ok(id) => {
                if keep_plugin_window {
                    self.detach_session_plugins();
                } else {
                    self.close_session_plugins(cx);
                }
                self.embedded_sidebar
                    .update(cx, |view, _| view.detach_session());
                self.embedded_sidebar_tab = None;
                self.embedded_sidebar_fullscreen = false;
                self.embedded_plugin_page = None;
                self.suspend_selected_turn(cx);
                self.markdown_image_preview = None;
                self.statistics_panel = None;
                self.status = None;
                self.save_composer_text(cx);
                self.save_pending_question_drafts(cx);
                if let Some(workspace) = workspace {
                    self.activate_workspace(workspace);
                }
                self.session = Ok(id);
                self.working_directory = None;
                self.title_editor = None;
                self.goal = None;
                self.plan = PlanStatus::default();
                self.plan_seq = None;
                self.todos = composer_todos::ComposerTodos::default();
                self.questions.clear();
                self.archive_confirm = None;
                self.messages = Default::default();
                self.retryable_failure = None;
                self.queue = ComposerQueue::default();
                self.reset_transcript();
                self.model = None;
                self.agent_preset = None;
                self.agent_preset_locked = false;
                self.refresh_preset_menu();
                self.load_blank_session_presets(cx);
                self.inherits_default_permission = true;
                self.load_default_permission();
                self.restore_composer_text(cx);
            }
            Err(error) => self.status = Some(error.to_string()),
        }
        cx.notify();
    }

    fn choose_workspace(&mut self, cx: &mut Context<Self>) {
        if !self.can_change_selection() {
            return;
        }
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择工作区".into()),
        });
        self.choosing_workspace = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let selection = selection.await;
            let _ = view.update(cx, |this, cx| {
                this.choosing_workspace = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.create_workspace_session(path, cx);
                        }
                    }
                    Ok(Err(error)) => this.status = Some(error.to_string()),
                    Ok(Ok(None)) | Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn workspace_picker(&self, editing: bool, cx: &mut Context<Self>) -> DropdownMenu {
        let mut menu = Menu::new();
        for path in self.workspace_paths() {
            let selected = self
                .workspace
                .as_ref()
                .is_ok_and(|current| same_workspace(current, &path));
            menu = menu.item(
                MenuItem::new(path.display().to_string())
                    .checked(selected)
                    .on_select(cx.listener(move |this, _, _, cx| {
                        if !selected {
                            this.create_workspace_session(path.clone(), cx);
                        }
                    })),
            );
        }
        menu = menu.item(
            MenuItem::new("添加工作区…").on_select(cx.listener(|this, _, _, cx| {
                this.choose_workspace(cx);
            })),
        );
        let trigger = Button::new("choose-workspace")
            .label(self.workspace.as_ref().map_or_else(
                |_| "选择工作区".to_owned(),
                |workspace| folder_label(workspace),
            ))
            .icon(IconName::Folder)
            .tooltip("选择工作区")
            .ghost()
            .small()
            .disabled(!editing);
        DropdownMenu::new("workspace-picker")
            .trigger(trigger)
            .menu(menu)
    }

    fn send(&mut self, accelerated: bool, cx: &mut Context<Self>) {
        if self.closing
            || self.loading
            || self.choosing_workspace
            || self.attachments.choosing
            || self.is_archived()
            || self.composer_submission_pending()
        {
            return;
        }
        let draft = self.composer_draft(cx);
        if !self.ui_preferences.references.ui && draft.has_references() {
            self.status = Some(REFERENCE_SEND_ERROR.into());
            cx.notify();
            return;
        }
        let prompt = draft.serialized();
        if session_commands::command_input(&prompt, "file", "文件")
            .is_some_and(|input| input.trim().is_empty())
        {
            self.open_file_from_slash(cx);
            return;
        }
        if let Some(input) = session_commands::command_input(&prompt, "feedback", "反馈")
            && self.can_open_feedback()
            && input.trim().is_empty()
            && !self.has_draft_attachments()
        {
            self.open_session_feedback_form(cx);
            return;
        }
        let submitted = match self.submit_attachments(&prompt) {
            Ok(submitted) => submitted,
            Err(error) => {
                self.status = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        if let Some(raw_input) = session_commands::command_input(&prompt, "export", "导出") {
            self.send_export_command(&prompt, raw_input, submitted, cx);
            return;
        }
        if let Some(raw_input) = session_commands::command_input(&prompt, "feedback", "反馈") {
            self.send_feedback_command(&prompt, raw_input, submitted, cx);
            return;
        }
        if let Some(raw_input) = session_commands::command_input(&prompt, "compact", "压缩")
            && let Ok(home) = &self.data_home
        {
            match crate::delegation_preferences::compact_policy(
                home,
                self.command_preset(),
                self.agent_preset_locked,
            ) {
                Ok(Some(_)) => {
                    self.send_compact_command(
                        &prompt,
                        raw_input,
                        submitted
                            .as_ref()
                            .is_some_and(SubmittedPrompt::has_attachments),
                        cx,
                    );
                    return;
                }
                Ok(None) if !self.preset_menu.ready => {
                    self.load_blank_session_presets(cx);
                    self.status = Some("正在读取当前会话的命令。请稍后重试 /compact。".into());
                    cx.notify();
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    self.status = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        if submitted.as_ref().is_some_and(SubmittedPrompt::has_images) && !self.supports_images() {
            self.status = Some("当前模型不支持图片输入。".into());
            cx.notify();
            return;
        }
        if let Some(raw_input) = session_commands::command_input(&prompt, "plan", "计划") {
            if self.plan_available() {
                self.send_plan_command(&prompt, raw_input, submitted, cx);
                return;
            }
            if !self.preset_menu.ready {
                self.load_blank_session_presets(cx);
                self.status = Some("正在读取当前会话的命令。请稍后重试 /plan。".into());
                cx.notify();
                return;
            }
        }
        if let Some(raw_input) = session_commands::command_input(&prompt, "goal", "目标")
            && let Ok(home) = &self.data_home
        {
            match crate::delegation_preferences::goal_command_available(
                home,
                self.command_preset(),
                self.agent_preset_locked,
            ) {
                Ok(Some(true)) => {
                    self.send_goal_command(&prompt, raw_input, submitted, cx);
                    return;
                }
                Ok(Some(false)) => {}
                Ok(None) => {
                    self.load_blank_session_presets(cx);
                    self.status = Some("正在读取当前会话的命令。请稍后重试 /goal。".into());
                    cx.notify();
                    return;
                }
                Err(error) => {
                    self.status = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        let result = if let Some(input) = &self.active_input {
            if self
                .cancellation
                .as_ref()
                .is_some_and(Cancellation::is_cancelled)
            {
                return;
            }
            if prompt.trim().is_empty() && submitted.is_none() {
                if accelerated {
                    self.queue.steer_all(input);
                    cx.notify();
                }
                return;
            }
            let placement = self.busy_send_placement(accelerated);
            let (result, preview) = if let Some(submitted) = submitted {
                (
                    input.submit_remote(&submitted, placement),
                    submitted_preview(&submitted),
                )
            } else {
                (input.submit(&prompt, placement), prompt.clone())
            };
            result.map(|id| {
                let draft = self.take_native_draft(prompt, cx);
                self.queue.stage(id, preview, placement, Some(draft));
                self.composer.update(cx, |input, cx| input.set_text("", cx));
            })
        } else if self.can_navigate() && (!prompt.trim().is_empty() || submitted.is_some()) {
            self.start_turn(prompt, submitted, None, cx)
        } else {
            return;
        };
        if let Err(error) = result {
            self.status = Some(error.to_string());
        }
        cx.notify();
    }

    fn composer_submission_pending(&self) -> bool {
        self.initial_draft.is_some() || self.queue.submission_pending()
    }

    fn can_continue(&self) -> bool {
        self.retryable_failure.is_some()
            && self.can_navigate()
            && !self.is_archived()
            && self.questions.is_empty()
            && self.plan_review.is_none()
    }

    fn continue_failed_turn(&mut self, cx: &mut Context<Self>) {
        if !self.can_continue()
            || self.composer_submission_pending()
            || !self.composer.read(cx).text().trim().is_empty()
            || self.has_draft_attachments()
        {
            return;
        }
        let result = new_id().and_then(|request_id| {
            self.start_turn(
                String::new(),
                Some(SubmittedPrompt {
                    request_id,
                    client_time_zone: None,
                    content: Vec::new(),
                }),
                None,
                cx,
            )
        });
        if let Err(error) = result {
            self.status = Some(error.to_string());
        }
        cx.notify();
    }

    fn stop_composer_button(id: &'static str, stopping: bool, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .tooltip(ComposerPrimary::Stop.tooltip())
            .w(px(34.))
            .h(px(34.))
            .p_0()
            .rounded_full()
            .disabled(stopping)
            .child(
                div()
                    .size(px(10.))
                    .rounded(px(2.))
                    .bg(cx.theme().colors.primary_foreground),
            )
            .on_click(cx.listener(|this, _, _, cx| this.cancel_turn(cx)))
    }

    fn supports_images(&self) -> bool {
        self.model.as_ref().unwrap_or(&self.default_model).model == "deepseek-flash"
    }

    fn busy_send_placement(&self, accelerated: bool) -> InputPlacement {
        match (self.ui_preferences.busy_enter, accelerated) {
            (InputPlacement::Queue, false) | (InputPlacement::Steer, true) => InputPlacement::Queue,
            _ => InputPlacement::Steer,
        }
    }

    fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        if let Some(signal) = &self.cancellation {
            signal.cancel();
        }
        drop(self.take_approval());
        drop(self.close_plan_review(None));
        self.close_all_questions();
        cx.notify();
    }

    fn accept_remote_action(
        &mut self,
        action: TurnAction,
        reply: ActionReply,
        cx: &mut Context<Self>,
    ) {
        if self.is_archived()
            && matches!(
                &action,
                TurnAction::Prompt { .. } | TurnAction::UpdateQueue { .. }
            )
        {
            let _ = reply.send(ActionResult::WorkspaceArchived);
            return;
        }
        let result = match action {
            TurnAction::Goal(action) => {
                self.submit_goal_action(action, Some(reply), cx);
                return;
            }
            TurnAction::GoalCommand(command) => {
                self.submit_goal_command(command, Some(reply), None, cx);
                return;
            }
            TurnAction::PlanCommand(command) => {
                self.submit_plan_command(command, None, Some(reply), cx);
                return;
            }
            TurnAction::MessageFeedback(write) => {
                if let Some(input) = &self.active_input
                    && let Ok(outcome) = input.commit_message_feedback(write)
                {
                    cx.spawn(async move |_, _| {
                        let result = outcome
                            .await
                            .unwrap_or_else(|error| Err(io::Error::other(error)));
                        let _ = reply.send(ActionResult::feedback(result));
                    })
                    .detach();
                    return;
                }
                ActionResult::Busy
            }
            TurnAction::DecidePlan { call_id, decision } => {
                if self.decide_plan(&call_id, decision) {
                    ActionResult::Accepted
                } else {
                    ActionResult::Unavailable
                }
            }
            TurnAction::DecideQuestion { call_id, decision } => {
                if self.decide_question(&call_id, decision) {
                    ActionResult::Accepted
                } else {
                    ActionResult::Unavailable
                }
            }
            TurnAction::AnswerQuestion { call_id, answers } => {
                self.answer_continued_question(call_id, answers, Some(reply), cx);
                return;
            }
            TurnAction::CompactCommand {
                raw_input,
                has_attachments,
            } => {
                self.submit_compact_command(raw_input, has_attachments, Some(reply), None, cx);
                return;
            }
            TurnAction::Workspace {
                action,
                stop_activity,
            } => {
                if action == WorkspaceAction::Archive {
                    self.begin_archive(stop_activity, Some(reply), cx);
                    return;
                }
                self.workspace_action(action, stop_activity, cx)
            }
            TurnAction::Cancel => {
                self.cancel_turn(cx);
                ActionResult::Accepted
            }
            TurnAction::UpdateQueue { item, action } => {
                self.update_queued(&item, action, reply, cx);
                return;
            }
            TurnAction::DecideApproval {
                approval_id,
                decision,
            } => {
                if self.decide_approval(&approval_id, decision.into(), cx) {
                    ActionResult::Accepted
                } else {
                    ActionResult::Unavailable
                }
            }
            TurnAction::Prompt { prompt, placement } => {
                if prompt.content.is_empty()
                    && (placement != InputPlacement::Queue || !self.can_continue())
                {
                    let _ = reply.send(ActionResult::Busy);
                    return;
                }
                if prompt.has_images() && !self.supports_images() {
                    let _ = reply.send(ActionResult::UnsupportedImageModel);
                    return;
                }
                if let Some(signal) = &self.cancellation {
                    if !self.turn_started || signal.is_cancelled() {
                        ActionResult::Busy
                    } else if let Some(id) = self
                        .active_input
                        .as_ref()
                        .and_then(|input| input.submit_remote(&prompt, placement).ok())
                    {
                        self.queue
                            .stage(id, submitted_preview(&prompt), placement, None);
                        cx.notify();
                        ActionResult::Accepted
                    } else {
                        ActionResult::Busy
                    }
                } else if self.can_navigate() {
                    if let Err(error) =
                        self.start_turn(prompt.text(), Some(prompt), Some(reply.clone()), cx)
                    {
                        self.status = Some(error.to_string());
                        cx.notify();
                        ActionResult::Unavailable
                    } else {
                        return;
                    }
                } else {
                    ActionResult::Busy
                }
            }
        };
        let _ = reply.send(result);
    }

    fn start_turn(
        &mut self,
        prompt: String,
        submitted_prompt: Option<SubmittedPrompt>,
        admission_reply: Option<ActionReply>,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        self.start_session_work(prompt, submitted_prompt, admission_reply, None, cx)
    }

    fn start_session_work(
        &mut self,
        prompt: String,
        submitted_prompt: Option<SubmittedPrompt>,
        admission_reply: Option<ActionReply>,
        armed_goal: Option<InteractiveInput>,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        self.launch_session_work(
            prompt,
            submitted_prompt,
            admission_reply,
            armed_goal,
            None,
            cx,
        )
    }

    fn launch_session_work(
        &mut self,
        prompt: String,
        submitted_prompt: Option<SubmittedPrompt>,
        mut admission_reply: Option<ActionReply>,
        armed_goal: Option<InteractiveInput>,
        wake: Option<SessionWake>,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        let home = self.data_home.as_ref().map_err(copy_io_error)?.clone();
        let scope = if let Some(wake) = &wake {
            wake.scope()
        } else {
            (
                self.workspace.as_ref().map_err(copy_io_error)?.clone(),
                self.session.as_ref().map_err(copy_io_error)?.clone(),
            )
        };
        let detached = wake.is_some() && !self.is_turn_scope(&scope);
        let follow = wake.is_none();
        let (workspace, session_id) = scope.clone();
        let preset_scope = (home.clone(), workspace.clone(), session_id.clone());
        let children = self.child_turns.clone();
        let desktop_image_runtime = crate::compatibility_host::desktop_installation().ok();
        let mcp_host = desktop_image_runtime
            .as_ref()
            .and_then(|_| self.turn_tool_host(cx));
        let goal_only = armed_goal.is_some();
        let input = armed_goal.unwrap_or_default();
        let native = admission_reply.is_none() && !goal_only && wake.is_none();
        let request_id = submitted_prompt
            .as_ref()
            .map(|prompt| prompt.request_id.clone());
        let request = InteractiveTurn {
            data_dir: home.join("sessions"),
            managed_provider_home: Some(home.join("official-desktop")),
            desktop_image_runtime,
            dsh_home: home,
            workspace,
            session_id,
            prompt: prompt.clone(),
            submitted_prompt,
            model: None,
            default_model: Some(self.default_model.clone()),
            default_permission: self.default_permission_preset(),
            input: Some(input.clone()),
            scripted_model: env::var_os("DSHR_DESKTOP_SCRIPT").map(PathBuf::from),
            allowed_tools: allowed_tools(),
        };
        let uses_script = request.scripted_model.is_some();
        let refresh_session = (
            request.data_dir.clone(),
            request.workspace.clone(),
            request.session_id.clone(),
        );
        let mut reload_history = detached
            || self.model.is_none()
            || self.inherits_default_permission
            || !self.questions.is_empty();
        let cancellation = Cancellation::default();
        let worker_cancel = cancellation.clone();
        let (sender, receiver) = async_channel::bounded(128);
        let (completed, completion) = async_channel::bounded::<()>(1);
        let turn_journal = TurnJournal::new(if detached {
            None
        } else {
            self.current_session_journal()
        });
        let journal = turn_journal.clone();
        thread::Builder::new()
            .name("dshr-turn".into())
            .spawn(move || {
                if detached {
                    let (data_dir, workspace, id) = &refresh_session;
                    match InteractiveSessions::open(data_dir)
                        .and_then(|sessions| sessions.history(workspace, id))
                    {
                        Ok(history) => {
                            if sender
                                .send_blocking(TurnUpdate::Baseline(Box::new(history)))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ =
                                sender.send_blocking(TurnUpdate::Finished(Err(error), None, false));
                            return;
                        }
                    }
                }
                let mut admitted = false;
                let mut commands = HashMap::new();
                let resolve = |recorded: Option<&str>, locked: bool| {
                    let (home, workspace, id) = &preset_scope;
                    if !locked || recorded.is_some() {
                        if let Some(host) = &mcp_host {
                            crate::delegation_preferences::wait_for_catalog(
                                home,
                                host,
                                &worker_cancel,
                            )?;
                        } else if !uses_script {
                            crate::delegation_preferences::prepare_catalog(home, &worker_cancel)?;
                        }
                    }
                    children.resolve_root_preset(
                        home,
                        workspace,
                        id,
                        recorded,
                        locked,
                        mcp_host.clone(),
                        &worker_cancel,
                    )
                };
                let mut notify = |event: Notification<'_>| {
                    let update = match event {
                        Notification::Text { .. } => None,
                        Notification::AssistantDelta(delta) => {
                            let native = session_transcript::Delta::from(&delta);
                            journal.assistant_delta(delta);
                            Some(TurnUpdate::Assistant(native))
                        }
                        Notification::PlanReview { request, reply } => {
                            Some(TurnUpdate::PlanReview(request.clone(), reply))
                        }
                        Notification::PlanReviewClosed(id) => {
                            Some(TurnUpdate::PlanReviewClosed(id.into()))
                        }
                        Notification::Question { request, reply } => {
                            reload_history = true;
                            Some(TurnUpdate::Question {
                                request: request.clone(),
                                reply,
                                received_at: Instant::now(),
                            })
                        }
                        Notification::QuestionClosed { call_id, continued } => {
                            Some(TurnUpdate::QuestionClosed(call_id.into(), continued))
                        }
                        Notification::Committed { event, .. } => {
                            journal.committed(event);
                            if let Some(stats) = dshr_agent_core::SessionStatsEvent::capture(event)
                            {
                                let _ = sender.send_blocking(TurnUpdate::Stats(stats));
                            }
                            if let Some(outline) = dshr_agent_core::TurnOutlineEvent::capture(event)
                            {
                                let _ = sender.send_blocking(TurnUpdate::Outline(outline));
                            }
                            if dshr_agent_core::question_result_is_pending(event) {
                                let (data, workspace, session) = &refresh_session;
                                if let Ok(questions) = InteractiveSessions::open(data)
                                    .and_then(|store| store.continued_questions(workspace, session))
                                {
                                    let _ = sender
                                        .send_blocking(TurnUpdate::ContinuedQuestions(questions));
                                }
                            }
                            match event["type"].as_str() {
                                Some(
                                    "assistant/message"
                                    | "assistant/attempt"
                                    | "tool/call"
                                    | "tool/result"
                                    | "tool/ptc-dispatch-start"
                                    | "tool/ptc-dispatch"
                                    | "deliverables/presented"
                                    | "subagent/catalog"
                                    | "team/mode"
                                    | "team/task"
                                    | "workspace/changes"
                                    | "llm/retry"
                                    | "llm/retry-started"
                                    | "step/end"
                                    | "turn/end",
                                ) => session_transcript::capture(event).map(TurnUpdate::Activity),
                                Some("working-directory/change") => event["data"]["cwd"]
                                    .as_str()
                                    .map(PathBuf::from)
                                    .filter(|path| path.is_absolute())
                                    .map(TurnUpdate::WorkingDirectory),
                                Some("step/start") => Some(TurnUpdate::StepStarted),
                                Some("turn/start") => Some(TurnUpdate::Todos(Vec::new())),
                                Some("todo/write") if event["data"]["todos"].is_null() => {
                                    Some(TurnUpdate::Todos(Vec::new()))
                                }
                                Some("todo/write") => {
                                    serde_json::from_value(event["data"]["todos"].clone())
                                        .ok()
                                        .map(TurnUpdate::Todos)
                                }
                                Some("agent-preset/selected") => event["data"]["agentPreset"]
                                    .as_str()
                                    .map(|preset| TurnUpdate::AgentPreset(preset.into())),
                                Some("session/title") => {
                                    SessionTitle::from_event(event).map(TurnUpdate::Title)
                                }
                                Some("goal/change") => {
                                    Some(TurnUpdate::GoalChanged(event["data"].clone()))
                                }
                                Some("plan/mode") => event["seq"]
                                    .as_u64()
                                    .zip(event["data"]["active"].as_bool())
                                    .map(|(seq, active)| TurnUpdate::PlanMode {
                                        seq,
                                        status: PlanStatus {
                                            active,
                                            pending: false,
                                        },
                                    }),
                                Some("command/run") => {
                                    if let Some(id) = event["data"]["commandId"].as_str()
                                        && let Some(name) =
                                            Message::command_name(&event["data"]["name"])
                                    {
                                        commands.insert(id.to_owned(), name);
                                    }
                                    None
                                }
                                Some("command/done") => event["data"]["commandId"]
                                    .as_str()
                                    .and_then(|id| commands.remove(id))
                                    .and_then(|name| Message::command_event(event, name))
                                    .map(TurnUpdate::Command),
                                Some("user/message")
                                    if event["data"]["source"]["kind"] == "goal" =>
                                {
                                    event["data"]["source"]["round"]
                                        .as_u64()
                                        .map(TurnUpdate::GoalRound)
                                }
                                Some("user/message")
                                    if event["data"]["source"]["kind"] == "session-reference" =>
                                {
                                    Some(TurnUpdate::SessionReferences(
                                        file_references::session_reference_labels(event),
                                    ))
                                }
                                Some("user/message") => {
                                    let data = &event["data"];
                                    let submitted = !admitted
                                        && matches!(
                                            data["source"]["kind"].as_str(),
                                            Some("user" | "retry")
                                        )
                                        && request_id
                                            .as_deref()
                                            .is_none_or(|id| data["source"]["rpcId"] == id);
                                    admitted |= submitted;
                                    let visible = Message::visible_user(data);
                                    if native && submitted {
                                        Some(TurnUpdate::Submitted(visible))
                                    } else {
                                        visible.map(TurnUpdate::User)
                                    }
                                }
                                Some("agent/inbox/spliced") => {
                                    if let Some(id) = &request_id
                                        && event["data"]["inserted"].as_array().is_some_and(
                                            |messages| {
                                                messages.iter().any(|message| {
                                                    message["source"]["rpcId"] == *id
                                                })
                                            },
                                        )
                                    {
                                        admitted = true;
                                        if let Some(reply) = admission_reply.take() {
                                            let _ = reply.send(ActionResult::Accepted);
                                        }
                                    }
                                    Some(TurnUpdate::Inbox(event["data"].clone()))
                                }
                                _ => None,
                            }
                        }
                    };
                    if let Some(update) = update {
                        sender.send_blocking(update).map_err(|_| {
                            io::Error::new(io::ErrorKind::BrokenPipe, "desktop closed")
                        })?;
                    }
                    Ok(())
                };
                let mut approve = |request: ApprovalRequest<'_>, cancellation: &Cancellation| {
                    request_approval(request, cancellation, &sender)
                };
                let result = if let Some(SessionWake::Job(wake)) = wake {
                    run_interactive_job_wake(
                        request,
                        &wake.notice_id,
                        resolve,
                        &worker_cancel,
                        &mut notify,
                        Some(&mut approve),
                    )
                } else if let Some(SessionWake::Schedule { message_id, .. }) = wake {
                    run_interactive_schedule_wake(
                        request,
                        &message_id,
                        resolve,
                        &worker_cancel,
                        &mut notify,
                        Some(&mut approve),
                    )
                } else if goal_only {
                    run_armed_interactive_goal(
                        request,
                        resolve,
                        &worker_cancel,
                        &mut notify,
                        Some(&mut approve),
                    )
                } else {
                    run_interactive_turn_with_preset(
                        request,
                        resolve,
                        &worker_cancel,
                        &mut notify,
                        Some(&mut approve),
                    )
                };
                journal.finish();
                let recorded = (reload_history || result.is_err())
                    .then_some(refresh_session)
                    .and_then(|(data_dir, workspace, id)| {
                        InteractiveSessions::open(&data_dir)
                            .and_then(|sessions| sessions.history(&workspace, &id))
                            .ok()
                    });
                if let Some(reply) = admission_reply {
                    let _ = reply.send(match &result {
                        Ok(_) => ActionResult::Accepted,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            ActionResult::Busy
                        }
                        Err(_) => ActionResult::Unavailable,
                    });
                }
                let unsubmitted = native && !admitted && (request_id.is_some() || result.is_err());
                let _ = sender.send_blocking(TurnUpdate::Finished(result, recorded, unsubmitted));
                drop(completed);
            })?;

        let worker = TurnWorker {
            cancellation,
            input,
            journal: turn_journal,
            completion,
        };
        self.background_results.remove(&scope);
        if detached {
            self.background_turns
                .insert(scope.clone(), BackgroundTurn::waiting_for_history(worker));
            cx.notify();
        } else {
            self.activate_worker(worker, follow);
        }
        if native {
            self.initial_draft = Some(self.take_native_draft(prompt, cx));
            self.composer.update(cx, |input, cx| input.set_text("", cx));
        }
        cx.spawn(async move |view, cx| {
            let mut queued = None;
            loop {
                let update = match queued.take() {
                    Some(update) => update,
                    None => match receiver.recv().await {
                        Ok(update) => update,
                        Err(_) => break,
                    },
                };
                let update = if let TurnUpdate::Assistant(mut delta) = update {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    while delta.text.len() < 64 * 1024 {
                        match receiver.try_recv() {
                            Ok(TurnUpdate::Assistant(next)) if delta.same_block(&next) => {
                                delta.text.push_str(&next.text)
                            }
                            Ok(other) => {
                                queued = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    TurnUpdate::Assistant(delta)
                } else {
                    update
                };
                if view
                    .update(cx, |this, cx| this.receive_turn_update(&scope, update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    fn is_turn_scope(&self, scope: &TurnScope) -> bool {
        self.workspace.as_ref().is_ok_and(|path| path == &scope.0)
            && self.session.as_ref().is_ok_and(|id| id == &scope.1)
    }

    fn wake_session(&mut self, wake: SessionWake, cx: &mut Context<Self>) {
        let scope = wake.scope();
        cx.spawn(async move |view, cx| {
            let mut wake = Some(wake);
            loop {
                let state = view.update(cx, |this, cx| {
                    if this.closing || this.workspace_state.flags(&scope.1).archived {
                        return true;
                    }
                    if this.loading
                        || this.choosing_workspace
                        || this.background_turns.contains_key(&scope)
                        || (this.is_turn_scope(&scope) && !this.can_navigate())
                    {
                        return false;
                    }
                    if let Err(error) =
                        this.launch_session_work(String::new(), None, None, None, wake.take(), cx)
                    {
                        if this.is_turn_scope(&scope) {
                            this.status = Some(error.to_string());
                            cx.notify();
                        } else {
                            eprintln!("dshr: session wake: {error}");
                        }
                    }
                    true
                });
                if !matches!(state, Ok(false)) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        })
        .detach();
    }

    fn activate_worker(&mut self, worker: TurnWorker, follow: bool) {
        self.status = None;
        self.cancellation = Some(worker.cancellation);
        self.active_input = Some(worker.input);
        self.turn_started = false;
        worker.journal.bind(self.current_session_journal());
        self.turn_journal = Some(worker.journal);
        self.turn_completion = Some(worker.completion);
        if follow {
            self.follow_tail = true;
            self.scroll_to_latest();
        }
        self.publish_session_turn(true, false);
    }

    fn apply(&mut self, update: TurnUpdate, cx: &mut Context<Self>) {
        match update {
            TurnUpdate::Baseline(_) => {}
            TurnUpdate::Assistant(delta) => {
                for change in self.messages.delta(delta) {
                    self.update_transcript(change);
                }
            }
            TurnUpdate::Activity(event) => {
                for change in self.messages.committed(&event) {
                    self.update_transcript(change);
                }
            }
            TurnUpdate::WorkingDirectory(cwd) => self.working_directory = Some(cwd),
            TurnUpdate::SessionReferences(labels) => {
                if let Some(change) = self.messages.set_session_references(labels) {
                    self.update_transcript(change);
                }
            }
            TurnUpdate::Stats(event) => {
                if !self.messages.stats.apply(event) {
                    return;
                }
            }
            TurnUpdate::Outline(event) => {
                if let Some(change) = self.messages.apply_outline(event) {
                    self.update_transcript(change);
                }
            }
            TurnUpdate::StepStarted => {
                self.turn_started = true;
                self.agent_preset_locked = true;
            }
            TurnUpdate::AgentPreset(preset) => self.restore_agent_preset(Some(preset)),
            TurnUpdate::Title(title) => {
                if let Ok(id) = self.session.as_ref() {
                    self.record_title(&id.clone(), Some(title));
                }
            }
            TurnUpdate::GoalChanged(change) => self.reflect_goal_change(change),
            TurnUpdate::Todos(rows) => self.todos.rows = rows,
            TurnUpdate::PlanMode { seq, status } => self.reflect_plan(status, seq),
            TurnUpdate::PlanReview(request, reply) => self.receive_plan_review(request, reply, cx),
            TurnUpdate::PlanReviewClosed(id) => drop(self.close_plan_review(Some(&id))),
            TurnUpdate::Question {
                mut request,
                reply,
                received_at,
            } => {
                if let Some(remaining_ms) = &mut request.remaining_ms {
                    *remaining_ms = remaining_ms.saturating_sub(
                        u64::try_from(received_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                    );
                }
                if request.remaining_ms != Some(0) {
                    self.receive_question(request, reply, cx);
                }
            }
            TurnUpdate::QuestionClosed(id, continued) => self.settle_question(&id, continued, cx),
            TurnUpdate::QuestionAnswered(id) => self.remove_answered_question(&id),
            TurnUpdate::ContinuedQuestions(requests) => {
                self.restore_continued_questions(requests, cx)
            }
            TurnUpdate::Command(message) => self.append_message(message),
            TurnUpdate::GoalRound(round) => {
                if let Some(goal) = &mut self.goal {
                    goal["roundsStarted"] = round.into();
                }
            }
            TurnUpdate::User(message) => self.append_message(message),
            TurnUpdate::Submitted(message) => {
                self.initial_draft = None;
                if let Some(message) = message {
                    self.append_message(message);
                }
            }
            TurnUpdate::Inbox(splice) => self.queue.apply(&splice),
            TurnUpdate::Approval(prompt) => {
                if self
                    .cancellation
                    .as_ref()
                    .is_some_and(|turn| !turn.is_cancelled())
                {
                    self.publish_session_approval(&prompt);
                    self.approval = Some(prompt);
                }
            }
            TurnUpdate::Finished(result, recorded, unsubmitted) => {
                if let Some(change) = self.messages.discard_live() {
                    self.update_transcript(change);
                }
                for change in self.messages.settle_turn() {
                    self.update_transcript(change);
                }
                drop(self.close_plan_review(None));
                self.close_all_questions();
                self.cancellation = None;
                self.active_input = None;
                self.reflect_goal_activation();
                self.turn_started = false;
                self.turn_journal = None;
                self.publish_session_turn(false, result.is_err());
                self.turn_completion = None;
                drop(self.take_approval());
                self.retryable_failure = recorded
                    .as_ref()
                    .and_then(|history| history.retryable_failure);
                if let Some(history) = recorded {
                    self.working_directory = history.working_directory.clone();
                    if let Some(seq) = history.through_seq {
                        self.reflect_plan(history.plan, seq);
                    }
                    self.restore_permission(&history);
                    self.todos.rows = history.todos;
                    self.restore_continued_questions(history.continued_questions, cx);
                    if let Ok(id) = self.session.as_ref() {
                        self.record_title(&id.clone(), history.title);
                    }
                    self.agent_preset_locked = history.agent_preset_locked;
                    self.restore_agent_preset(history.agent_preset);
                    if let Some(model) = history.model {
                        self.model = Some(model);
                    }
                    self.queue.replace(history.queued_turns);
                }
                let initial = self.initial_draft.take();
                let mut drafts: Vec<_> = initial.into_iter().filter(|_| unsubmitted).collect();
                drafts.extend(self.queue.take_unsubmitted());
                self.restore_native_drafts(drafts, cx);
                self.status = Self::turn_status(result);
                self.refresh_sessions(false, cx);
                if let (Some(fork), Ok(workspace)) = (self.pending_fork.take(), &self.workspace) {
                    self.open_session(workspace.clone(), fork, cx);
                }
            }
        }
        cx.notify();
    }

    fn turn_status(result: io::Result<TurnOutcome>) -> Option<String> {
        match result {
            Ok(TurnOutcome::Completed) => None,
            Ok(TurnOutcome::Aborted) => Some("已停止".into()),
            Ok(TurnOutcome::Blocked) => Some("本轮被插件阻止".into()),
            Ok(TurnOutcome::MaxTokens) => Some("模型达到输出上限".into()),
            Err(error) => Some(error.to_string()),
        }
    }

    fn append_message(&mut self, message: Message) {
        let change = self.messages.push(message);
        self.update_transcript(change);
    }

    fn update_transcript(&mut self, change: session_transcript::ReplaceRows) {
        let change = self.messages.update_layout(change);
        self.transcript.splice(change.range, change.count);
        if self.follow_tail {
            self.scroll_to_latest();
        }
    }

    fn submit_key(&mut self, accelerated: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_submission_pending() {
            return;
        }
        let composing = self.composer.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        });
        if !composing
            && !self.reference_key(session_commands::SlashKey::Accept, true, window, cx)
            && !self.pick_slash_on_enter(cx)
        {
            self.send(accelerated, cx);
        }
    }

    fn reset_transcript(&mut self) {
        self.revealed_credentials.clear();
        self.messages.reset_layout();
        self.transcript.reset(self.messages.display_len());
        self.turn_navigation = Default::default();
        self.follow_tail = true;
        self.scroll_to_latest();
    }

    pub(super) fn apply_ui_preferences(&mut self, settings: UiPreferences, cx: &mut Context<Self>) {
        let mask_changed = self.ui_preferences.mask_credentials != settings.mask_credentials;
        let reference_ui_changed = self.ui_preferences.references.ui != settings.references.ui;
        let quotes_changed = self.ui_preferences.message_quotes != settings.message_quotes;
        let references_changed = self.ui_preferences.references != settings.references;
        if mask_changed {
            self.revealed_credentials.clear();
        }
        if mask_changed
            || reference_ui_changed
            || quotes_changed
            || self.ui_preferences.conversation_font_size != settings.conversation_font_size
        {
            let mut anchor = self.transcript.logical_scroll_top();
            anchor.offset_in_item = px(0.);
            self.transcript.reset(self.messages.display_len());
            if self.follow_tail {
                self.scroll_to_latest();
            } else {
                self.transcript.scroll_to(anchor);
            }
        }
        self.ui_preferences = settings;
        if references_changed {
            self.refresh_reference_menu(cx);
        }
        if settings.references.ui && self.status.as_deref() == Some(REFERENCE_SEND_ERROR) {
            self.status = None;
        }
        if settings.compact_performance_usage {
            self.statistics_panel = None;
        }
        if settings.max_title_bytes.is_none() {
            self.title_editor = None;
        }
        if self.inherits_default_permission {
            self.load_default_permission();
        }
        settings.apply_theme(cx.window_appearance(), cx);
        cx.notify();
    }

    fn load_default_permission(&mut self) {
        self.permission =
            InteractiveSessions::initial_permission(self.ui_preferences.default_permission).ok();
    }

    fn default_permission_preset(&self) -> Option<InteractivePermissionPreset> {
        self.ui_preferences.default_permission.or_else(|| {
            match InteractiveSessions::initial_permission(None)
                .ok()?
                .current_value
                .as_str()
            {
                "read-only" => Some(InteractivePermissionPreset::ReadOnly),
                "workspace-write" => Some(InteractivePermissionPreset::WorkspaceWrite),
                _ => None,
            }
        })
    }

    fn restore_permission(&mut self, history: &SessionHistory) {
        self.inherits_default_permission = history.inherits_default_permission;
        if self.inherits_default_permission {
            self.load_default_permission();
        } else {
            self.permission = Some(history.permission.clone());
        }
    }

    fn restore_agent_preset(&mut self, id: Option<String>) {
        let home = self.data_home.as_ref().ok().map(PathBuf::as_path);
        self.agent_preset = id.map(|id| {
            let name = crate::delegation_preferences::preset_name(home, &id);
            (id, name)
        });
    }

    fn scroll_to_latest(&self) {
        self.transcript.scroll_to(ListOffset {
            item_ix: self.messages.display_len(),
            offset_in_item: px(0.),
        });
    }

    fn take_approval(&mut self) -> Option<ApprovalPrompt> {
        let prompt = self.approval.take()?;
        self.close_session_approval(&prompt.id);
        Some(prompt)
    }

    fn decide_approval(
        &mut self,
        id: &str,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.approval.as_ref().is_some_and(|prompt| prompt.id == id)
            || !self
                .cancellation
                .as_ref()
                .is_some_and(|signal| !signal.is_cancelled())
        {
            return false;
        }
        let Some(prompt) = self.take_approval() else {
            return false;
        };
        cx.notify();
        prompt.reply.send(decision).is_ok()
    }

    fn approval_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let prompt = self.approval.as_ref()?;
        let reject_id = prompt.id.clone();
        let allow_id = prompt.id.clone();
        let keyboard_id = prompt.id.clone();
        let colors = cx.theme().colors.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .bg(colors.muted)
                .p_3()
                .text_sm()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child("等待审批"),
                )
                .child(
                    div()
                        .id("approval-details")
                        .track_focus(&self.approval_focus)
                        .tab_stop(true)
                        .focus(|style| style.border_color(colors.ring))
                        .rounded_sm()
                        .border_1()
                        .border_color(colors.muted)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                            let modifiers = event.keystroke.modifiers;
                            if event.is_held
                                || modifiers.control
                                || modifiers.shift
                                || modifiers.alt
                                || modifiers.platform
                            {
                                return;
                            }
                            let decision = match event.keystroke.key.as_str() {
                                "enter" => ApprovalDecision::AllowOnce,
                                "escape" => ApprovalDecision::Reject,
                                _ => return,
                            };
                            cx.stop_propagation();
                            this.decide_approval(&keyboard_id, decision, cx);
                        }))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("工具 {} 请求越权执行", prompt.tool)),
                        )
                        .child(format!("{} · {}", prompt.mode, prompt.path.display()))
                        .child(prompt.justification.clone())
                        .when_some(prompt.command.clone(), |panel, command| {
                            panel.child(
                                div()
                                    .id("approval-command")
                                    .overflow_y_scroll()
                                    .max_h(px(160.))
                                    .font_family("Consolas")
                                    .child(command),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("reject-approval")
                                .label("拒绝")
                                .outline()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.decide_approval(&reject_id, ApprovalDecision::Reject, cx);
                                })),
                        )
                        .child(Button::new("allow-approval").label("允许一次").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.decide_approval(&allow_id, ApprovalDecision::AllowOnce, cx);
                            }),
                        )),
                ),
        )
    }

    fn workspace_group(
        &self,
        path: PathBuf,
        entries: &[(&PathBuf, &String)],
        cx: &mut Context<Self>,
    ) -> Div {
        let navigating = self.can_change_selection();
        let colors = cx.theme().colors.clone();
        let selected = self
            .workspace
            .as_ref()
            .is_ok_and(|current| same_workspace(current, &path));
        let expanded = self.workspace_expanded(&path);
        let toggle_path = path.clone();
        let create_path = path.clone();
        let label = folder_label(&path);
        let identity = path.display().to_string();
        let header =
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("workspace-{identity}")))
                        .flex_1()
                        .min_w_0()
                        .justify_start()
                        .ghost()
                        .small()
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .tooltip(identity.clone())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(Icon::new(IconName::Folder).size(px(14.)).color(
                                    if selected {
                                        colors.primary
                                    } else {
                                        colors.muted_foreground
                                    },
                                ))
                                .child(div().min_w_0().truncate().child(label)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_workspace_expanded(&toggle_path, !expanded, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("workspace-new-{identity}")))
                        .icon_only(IconName::Plus)
                        .tooltip("在此工作区新建会话")
                        .ghost()
                        .small()
                        .disabled(!navigating)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.create_workspace_session(create_path.clone(), cx);
                        })),
                );
        let group = div().flex().flex_col().gap_1().child(header);
        if !expanded {
            return group;
        }
        let provisional = selected
            && self.archive_filter != ArchiveFilter::Only
            && self
                .session
                .as_ref()
                .is_ok_and(|current| !entries.iter().any(|(_, id)| *id == current));
        let (mut active_entries, archived_entries): (Vec<_>, Vec<_>) = entries
            .iter()
            .copied()
            .filter(|(_, id)| {
                self.archive_filter
                    .includes(self.workspace_state.flags(id).archived)
            })
            .partition(|(_, id)| !self.workspace_state.flags(id).archived);
        active_entries
            .sort_by_key(|(_, id)| self.workspace_state.pin_position(id).unwrap_or(usize::MAX));
        let sessions = active_entries
            .into_iter()
            .map(|(path, id)| {
                let scope = (path.clone(), id.clone());
                let background = self.background_turns.get(&scope);
                let title = self.display_title(id);
                let status = self.navigation_turn_status(&scope);
                let selected = self.is_turn_scope(&scope);
                let tooltip = status.map_or_else(
                    || title.to_owned(),
                    |status| format!("{title} · {}", status.label()),
                );
                let (path, id) = scope.clone();
                let pinned = self.workspace_state.flags(&id).pinned;
                let row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .min_w_0()
                    .child(sidebar_status_dot(status, cx))
                    .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
                    .children(status.map(|status| {
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(status.label())
                    }))
                    .when(pinned, |row| {
                        row.child(
                            div().flex_shrink_0().child(
                                Icon::new(IconName::ArrowUp)
                                    .size(px(12.))
                                    .color(colors.muted_foreground),
                            ),
                        )
                    });
                let button = Button::new(SharedString::from(format!("session-{id}")))
                    .tooltip(tooltip)
                    .w_full()
                    .min_w_0()
                    .child(row)
                    .small()
                    .disabled(!navigating || background.is_some_and(|turn| !turn.ready()));
                let button = if selected {
                    button.outline()
                } else {
                    button.ghost()
                };
                let button = button.on_click(cx.listener(move |this, _, _, cx| {
                    this.open_session(path.clone(), id.clone(), cx)
                }));
                self.workspace_open_row(scope, button, cx)
            })
            .collect::<Vec<_>>();
        let archived = archived_entries
            .into_iter()
            .map(|(path, id)| {
                let title = self.display_title(id).to_owned();
                let restore = self.unarchive_sidebar_button(path, id, cx);
                let (path, id) = (path.clone(), id.clone());
                let scope = (path.clone(), id.clone());
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            self.workspace_open_row(
                                scope,
                                Button::new(SharedString::from(format!("archived-session-{id}")))
                                    .w_full()
                                    .min_w_0()
                                    .small()
                                    .ghost()
                                    .tooltip(title.clone())
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(colors.muted_foreground)
                                            .child(title),
                                    )
                                    .disabled(!navigating)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_session(path.clone(), id.clone(), cx)
                                    })),
                                cx,
                            ),
                        ),
                    )
                    .child(restore)
            })
            .collect::<Vec<_>>();
        group.child(
            div()
                .pl_4()
                .flex()
                .flex_col()
                .gap_1()
                .when(provisional, |rows| {
                    rows.child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(colors.accent)
                            .text_sm()
                            .child("新会话"),
                    )
                })
                .children(sessions)
                .children(archived),
        )
    }

    fn sidebar(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let search = self.session_search_sidebar(window, cx);
        let searching = search.is_some();
        let showing_search_results = self.session_search.has_query();
        let colors = cx.theme().colors.clone();
        let navigating = self.can_change_selection();
        let mut entries: Vec<_> = self
            .sessions
            .iter()
            .map(|entry| (&entry.workspace, &entry.id))
            .collect();
        let visible: HashSet<_> = entries.iter().copied().collect();
        entries.extend(
            self.background_turns
                .keys()
                .filter_map(|(path, id)| (!visible.contains(&(path, id))).then_some((path, id))),
        );
        let workspaces = if showing_search_results {
            Vec::new()
        } else {
            self.workspace_paths()
                .into_iter()
                .filter_map(|workspace| {
                    let members = entries
                        .iter()
                        .copied()
                        .filter(|(path, _)| same_workspace(path, &workspace))
                        .collect::<Vec<_>>();
                    if self.archive_filter == ArchiveFilter::Only
                        && !members
                            .iter()
                            .any(|(_, id)| self.workspace_state.flags(id).archived)
                    {
                        return None;
                    }
                    Some(self.workspace_group(workspace, &members, cx))
                })
                .collect::<Vec<_>>()
        };
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink_0()
            .p_4()
            .bg(colors.muted)
            .border_r_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("DSHR"),
            )
            .child(
                Button::new("new-session")
                    .label("新会话")
                    .icon(IconName::Plus)
                    .justify_center()
                    .secondary()
                    .bg(colors.accent)
                    .disabled(!navigating)
                    .on_click(cx.listener(|this, _, _, cx| this.new_session(cx))),
            )
            .child(
                Button::new("plugins")
                    .label("插件")
                    .icon(IconName::Sparkles)
                    .ghost()
                    .small()
                    .justify_start()
                    .disabled(!editing)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_plugins(PluginsPage::Manager, cx)),
                    ),
            )
            .child(
                Button::new("schedules")
                    .label("自动化任务")
                    .icon(IconName::Calendar)
                    .ghost()
                    .small()
                    .justify_start()
                    .disabled(!navigating)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_plugins(PluginsPage::Schedules, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("工作区"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(!searching, |controls| {
                                controls.child(
                                    Button::new("search-sessions")
                                        .icon_only(IconName::Search)
                                        .tooltip("搜索会话（Ctrl+K）")
                                        .small()
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_session_search(cx)
                                        })),
                                )
                            })
                            .child(self.archive_filter_control(cx))
                            .child(
                                Button::new("add-workspace")
                                    .icon_only(IconName::Plus)
                                    .tooltip("添加工作区")
                                    .small()
                                    .ghost()
                                    .disabled(!navigating)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.choose_workspace(cx)),
                                    ),
                            ),
                    ),
            )
            .children(self.archive_feedback(cx))
            .children(search)
            .when(!showing_search_results, |sidebar| {
                sidebar.child(
                    div()
                        .id("desktop-navigation")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(workspaces.is_empty(), |navigation| {
                            navigation.child(self.empty_session_list(cx))
                        })
                        .children(workspaces),
                )
            })
            .child(
                div().mt_auto().child(
                    DropdownMenu::new("sidebar-more")
                        .side(rok_ui::prelude::Side::Top)
                        .trigger(
                            Button::new("sidebar-more-actions")
                                .label("更多")
                                .icon(IconName::Ellipsis)
                                .ghost()
                                .small()
                                .justify_start(),
                        )
                        .menu(
                            Menu::new()
                                .item(
                                    MenuItem::new("设置")
                                        .icon(IconName::Settings)
                                        .disabled(!navigating)
                                        .on_select(cx.listener(|this, _, window, cx| {
                                            this.open_plugins(PluginsPage::Settings, cx);
                                            if this.embedded_plugin_page
                                                == Some(PluginsPage::Settings)
                                            {
                                                let focus = this.settings_focus.clone();
                                                window.on_next_frame(move |window, _| {
                                                    window.focus(&focus)
                                                });
                                            }
                                        })),
                                )
                                .item(
                                    MenuItem::new("导入官方会话")
                                        .icon(IconName::Inbox)
                                        .disabled(!editing)
                                        .on_select(cx.listener(|this, _, _, cx| {
                                            this.select_official_data(cx);
                                        })),
                                ),
                        ),
                ),
            )
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.child_turns.shutdown();
        if let Some(cancellation) = self.cancellation.take() {
            cancellation.cancel();
        }
        if let Some(job) = self.import_job.take() {
            job.cancel.cancel();
        }
    }
}

fn copy_io_error(error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), error.to_string())
}

fn data_home() -> io::Result<PathBuf> {
    let path = env::var_os("DSHR_DESKTOP_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("DSHR")))
        .ok_or_else(|| io::Error::other("无法确定 DSHR 数据目录"))?;
    std::path::absolute(path)
}

fn folder_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let occluded = self.title_editor.is_some() || self.archive_confirm.is_some();
        self.embedded_sidebar
            .update(cx, |view, _| view.set_occluded(occluded));
        if !self.retry_tick_pending && self.messages.retry_countdown_active() {
            self.retry_tick_pending = true;
            let timer = cx.background_executor().timer(Duration::from_millis(250));
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |this, cx| {
                    this.retry_tick_pending = false;
                    cx.notify();
                });
            })
            .detach();
        }
        let colors = cx.theme().colors.clone();
        let running = self.cancellation.is_some();
        let editing = self.can_navigate();
        let archived = self.is_archived();
        let blank = !archived && !self.agent_preset_locked && !running && self.messages.len() == 0;
        let composing_enabled = !archived
            && !self.closing
            && !self.choosing_workspace
            && !self.attachments.choosing
            && !self.loading;
        let stopping = self
            .cancellation
            .as_ref()
            .is_some_and(Cancellation::is_cancelled);
        let title = self
            .session
            .as_ref()
            .ok()
            .map(|id| self.display_title(id).to_owned())
            .unwrap_or_else(|| "新会话".into());
        let permission = Select::new("active-permission")
            .placeholder("权限")
            .option("read-only", "仅可查看")
            .option("workspace-write", "工作区内修改")
            .disabled_option("danger-full-access", "完全访问 · 需原版运行器")
            .disabled_option("custom", "自定义")
            .value(
                self.permission
                    .as_ref()
                    .map(|state| state.current_value.clone()),
            )
            .small()
            .disabled(!editing)
            .on_change(cx.listener(|this, value, _, cx| this.set_permission(value, cx)));
        let draft = self.composer.read(cx).text().trim();
        let has_draft = !draft.is_empty() || self.has_draft_attachments();
        let blocked = !composing_enabled;
        let can_send = has_draft && !blocked && !stopping && !self.draft_uploads_pending();
        let deliverable =
            (can_send && !draft.starts_with('/')).then(|| self.busy_send_placement(false));
        let primary = ComposerPrimary::resolve(
            running,
            self.composer_submission_pending(),
            has_draft,
            blocked,
            self.can_continue(),
            deliverable,
        );
        let interrupt = (running && primary == ComposerPrimary::Sending)
            .then(|| Self::stop_composer_button("interrupt-submission", stopping, cx));
        let primary_button = if primary == ComposerPrimary::Stop {
            Self::stop_composer_button(primary.button_id(), stopping, cx)
        } else {
            let button = Button::new(primary.button_id());
            let button = if primary == ComposerPrimary::Continue {
                button.label("继续生成").px_3()
            } else {
                button.icon_only(IconName::ArrowUp).w(px(34.)).p_0()
            };
            button
                .tooltip(primary.tooltip())
                .h(px(34.))
                .rounded_full()
                .disabled(!can_send && primary != ComposerPrimary::Continue)
                .loading(primary == ComposerPrimary::Sending)
                .when(primary == ComposerPrimary::Sending, |button| {
                    button.opacity(1.)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if primary == ComposerPrimary::Continue {
                        this.continue_failed_turn(cx);
                    } else {
                        this.send(false, cx);
                    }
                }))
        };
        let entity = cx.entity();
        let image_home = self.data_home.as_ref().ok().cloned();
        let message_font_size = f32::from(self.ui_preferences.conversation_font_size);
        let mask_credentials = self.ui_preferences.mask_credentials;
        let viewport = self.transcript.viewport_bounds().size.width;
        let initial_viewport = window.viewport_size().width - px(SIDEBAR_WIDTH);
        let viewport = if viewport > px(0.) {
            viewport
        } else {
            initial_viewport
        };
        let bubble_content_width = ((viewport - px(TRANSCRIPT_ROW_PADDING * 2.))
            * USER_BUBBLE_WIDTH
            - px(USER_BUBBLE_PADDING * 2.))
        .max(px(24.));
        let transcript = list(self.transcript.clone(), move |index, window, cx| {
            let colors = &cx.theme().colors;
            let messages = &entity.read(cx).messages;
            let index = match messages.display_row(index) {
                Some(session_transcript::DisplayRow::Content(index)) => *index,
                Some(session_transcript::DisplayRow::Process(range)) => {
                    return messages.render_process(
                        range,
                        &entity,
                        image_home.as_deref(),
                        message_font_size,
                        cx,
                    );
                }
                None => return div().into_any_element(),
            };
            let Some(row) = messages.get(index) else {
                return div().into_any_element();
            };
            let session_transcript::Row::Message(message) = row else {
                return row
                    .render_activity(index, &entity, image_home.as_deref(), message_font_size, cx)
                    .unwrap_or_else(|| div().into_any_element());
            };
            if message.text.is_empty() && message.attachments.is_empty() {
                return div().into_any_element();
            }
            if let Some(notice) = &message.job_notice {
                let transcript = entity.clone();
                return div()
                    .w_full()
                    .px_5()
                    .py_1()
                    .text_sm()
                    .child(
                        Button::new(("job-notice", index))
                            .small()
                            .ghost()
                            .w_full()
                            .justify_start()
                            .icon(if notice.open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("后台任务状态更新")
                            .when(!notice.summary.is_empty(), |button| {
                                button.child(
                                    div()
                                        .min_w_0()
                                        .text_color(colors.muted_foreground)
                                        .truncate()
                                        .child(notice.summary.clone()),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                transcript.update(cx, |conversation, cx| {
                                    if let Some(change) = conversation.messages.toggle(index) {
                                        conversation.update_transcript(change);
                                        cx.notify();
                                    }
                                });
                            }),
                    )
                    .when(notice.open, |row| {
                        row.child(div().px_2().py_1().child(message.text.clone()))
                    })
                    .into_any_element();
            }
            let user = message.role == MessageRole::User;
            let row = div()
                .w_full()
                .px(px(TRANSCRIPT_ROW_PADDING))
                .py_3()
                .flex()
                .when(user, |row| row.justify_end())
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(message_font_size))
                        .line_height(px(message_font_size * (22. / 14.)))
                        .when(message.role == MessageRole::Assistant, |stack| {
                            stack.w_full()
                        })
                        .when(user, |stack| {
                            stack.max_w(gpui::relative(USER_BUBBLE_WIDTH)).items_end()
                        })
                        .when_some(
                            match message.role {
                                MessageRole::Command(name) => Some(name),
                                _ => None,
                            },
                            |stack, name| {
                                stack.border_l_1().border_color(colors.border).pl_3().child(
                                    div()
                                        .text_sm()
                                        .text_color(colors.muted_foreground)
                                        .child(format!("/{name}")),
                                )
                            },
                        )
                        .when(!message.attachments.is_empty(), |stack| {
                            let compact = message.attachments.len() > 1;
                            stack.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .when(user, |row| row.justify_end())
                                    .children(message.attachments.iter().enumerate().map(
                                        |(index, attachment)| {
                                            attachment.render(index, image_home.as_deref(), compact)
                                        },
                                    )),
                            )
                        })
                        .when(!message.text.is_empty(), |stack| {
                            if message.role == MessageRole::Assistant {
                                return stack.child(message.markdown.render_with_files(
                                    &message.text,
                                    index,
                                    message_font_size,
                                    session_plugins::SessionResourceTarget::new(&entity, cx),
                                    messages.is_streaming(index),
                                    cx,
                                ));
                            }
                            stack.child(
                                div()
                                    .when(user, |bubble| {
                                        bubble
                                            .rounded_lg()
                                            .bg(colors.secondary)
                                            .text_color(colors.secondary_foreground)
                                            .px(px(USER_BUBBLE_PADDING))
                                            .py_2()
                                    })
                                    .child(if user {
                                        credential_display::render_user_text(
                                            message,
                                            index,
                                            message_font_size,
                                            bubble_content_width,
                                            mask_credentials,
                                            &entity,
                                            window,
                                            cx,
                                        )
                                    } else {
                                        message.text.clone().into_any_element()
                                    }),
                            )
                        })
                        .children(message_actions::row(&entity, index, message, cx)),
                );
            #[cfg(feature = "render-probe")]
            let row = {
                let view = entity.read(cx);
                let marker = view.render_probe.as_ref().and_then(|probe| {
                    probe.marker(view.session.as_ref().ok()?, &message.text, &entity)
                });
                row.when_some(marker, |row, marker| row.relative().child(marker))
            };
            row.into_any_element()
        })
        .min_h_0()
        .flex_1()
        .w_full()
        .max_w(px(780.))
        .mx_auto()
        .pt_4();
        let pending = self
            .initial_draft
            .as_ref()
            .map(|draft| draft.preview(mask_credentials));
        let activity = if stopping {
            Some("正在停止…")
        } else if pending.is_some() {
            Some("正在提交…")
        } else if running
            && (!self.turn_started || !self.messages.has_current_turn_output())
            && self.approval.is_none()
            && self.plan_review.is_none()
            && self.questions.is_empty()
        {
            Some("等待模型回复…")
        } else {
            None
        };
        let transcript = div()
            .relative()
            .min_h_0()
            .flex_1()
            .flex()
            .child(
                div()
                    .min_w_0()
                    .min_h_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(transcript)
                    .children(activity.map(|activity| {
                        div()
                            .w_full()
                            .max_w(px(780.))
                            .mx_auto()
                            .px(px(TRANSCRIPT_ROW_PADDING))
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(pending.filter(|text| !text.is_empty()).map(|text| {
                                div().flex().justify_end().child(
                                    div()
                                        .max_w(gpui::relative(USER_BUBBLE_WIDTH))
                                        .rounded_lg()
                                        .bg(colors.secondary)
                                        .text_color(colors.secondary_foreground)
                                        .px(px(USER_BUBBLE_PADDING))
                                        .py_2()
                                        .child(text),
                                )
                            }))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(activity),
                            )
                    })),
            )
            .children(self.turn_rail(cx))
            .children(self.latest_turn_control(cx));
        let composer_focused = self.composer.read(cx).focus_handle_ref().is_focused(window);
        let slash_menu = self.render_slash_menu(composer_focused, cx);
        let reference_menu = self.render_reference_menu(composer_focused, cx);
        let suggestion_active = slash_menu.is_some() || reference_menu.is_some();
        let composer_input =
            div()
                .key_context(if suggestion_active {
                    "DshrComposer DshrSlashMenu"
                } else {
                    "DshrComposer"
                })
                .on_action(cx.listener(|this, _: &PreviousSlashOption, window, cx| {
                    this.slash_key(session_commands::SlashKey::Previous, window, cx)
                }))
                .on_action(cx.listener(|this, _: &NextSlashOption, window, cx| {
                    this.slash_key(session_commands::SlashKey::Next, window, cx)
                }))
                .on_action(cx.listener(|this, _: &AcceptSlashOption, window, cx| {
                    this.slash_key(session_commands::SlashKey::Accept, window, cx)
                }))
                .on_action(cx.listener(|this, _: &DismissSlashOptions, window, cx| {
                    this.slash_key(session_commands::SlashKey::Dismiss, window, cx)
                }))
                .on_action(cx.listener(|this, _: &SubmitMessage, window, cx| {
                    this.submit_key(false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &AcceleratedSubmit, window, cx| {
                    this.submit_key(true, window, cx)
                }))
                .on_action(cx.listener(|this, _: &InsertNewline, window, cx| {
                    this.composer.update(cx, |input, cx| {
                        if input.marked_text_range(window, cx).is_none() {
                            input.replace_text_in_range(None, "\n", window, cx);
                        }
                    });
                }))
                .on_action(cx.listener(|this, _: &PasteWithAttachments, window, cx| {
                    this.paste_with_attachments(window, cx);
                }))
                .capture_action(
                    cx.listener(|this, _: &input_actions::MoveLeft, window, cx| {
                        this.edit_reference(
                            composer_references::ReferenceEdit::Move { forward: false },
                            window,
                            cx,
                        );
                    }),
                )
                .capture_action(
                    cx.listener(|this, _: &input_actions::MoveRight, window, cx| {
                        this.edit_reference(
                            composer_references::ReferenceEdit::Move { forward: true },
                            window,
                            cx,
                        );
                    }),
                )
                .capture_action(cx.listener(
                    |this, _: &input_actions::DeleteBackward, window, cx| {
                        this.edit_reference(
                            composer_references::ReferenceEdit::Delete { forward: false },
                            window,
                            cx,
                        );
                    },
                ))
                .capture_action(cx.listener(
                    |this, _: &input_actions::DeleteForward, window, cx| {
                        this.edit_reference(
                            composer_references::ReferenceEdit::Delete { forward: true },
                            window,
                            cx,
                        );
                    },
                ))
                .capture_action(cx.listener(|this, _: &input_actions::Copy, window, cx| {
                    this.edit_reference(
                        composer_references::ReferenceEdit::Copy { cut: false },
                        window,
                        cx,
                    );
                }))
                .capture_action(cx.listener(|this, _: &input_actions::Cut, window, cx| {
                    this.edit_reference(
                        composer_references::ReferenceEdit::Copy { cut: true },
                        window,
                        cx,
                    );
                }))
                .child(self.composer_field(composing_enabled, cx));
        let composer = div()
            .w_full()
            .max_w(px(780.))
            .mx_auto()
            .px_5()
            .when(!blank, |composer| composer.pb_5())
            .flex()
            .flex_col()
            .gap_2()
            .when(!self.agent_preset_locked, |composer| {
                composer.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(self.workspace_picker(self.can_change_selection(), cx))
                        .children(
                            self.new_session_preset_selector(editing, cx)
                                .map(|picker| div().max_w(px(240.)).child(picker)),
                        ),
                )
            })
            .children(self.status.iter().cloned().map(|status| {
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(status)
            }))
            .when(
                self.inherits_default_permission
                    && self.ui_preferences.default_permission_unsupported,
                |composer| {
                    composer.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child("所选默认权限需要原版运行器。此会话使用仅可查看。"),
                    )
                },
            )
            .children(self.approval_panel(cx))
            .children(self.goal_dock(cx))
            .children(self.todo_dock(cx))
            .children(self.plan_review_panel(cx))
            .children(self.question_panel(cx))
            .children(self.queue_dock(composing_enabled && !stopping, running, cx))
            .children(slash_menu)
            .children(reference_menu)
            .child(
                div()
                    .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                        this.drop_attachments(files.paths(), cx);
                    }))
                    .rounded_xl()
                    .border_1()
                    .border_color(if composer_focused {
                        colors.ring
                    } else {
                        colors.input
                    })
                    .bg(colors.card)
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.attachment_rail(cx))
                    .child(composer_input)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .justify_between()
                            .gap_2()
                            .px_1()
                            .pb_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("composer-attach")
                                            .icon_only(IconName::Plus)
                                            .tooltip("添加文件")
                                            .ghost()
                                            .small()
                                            .disabled(!composing_enabled || stopping)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.choose_attachments(cx)
                                            })),
                                    )
                                    .child(permission)
                                    .children(self.plan_chip(cx)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(self.model_picker_control(editing, cx))
                                    .children(interrupt)
                                    .child(primary_button),
                            ),
                    ),
            )
            .child(self.statistics_dock(blank, cx));

        let image_preview = self
            .markdown_image_preview
            .as_ref()
            .filter(|(scope, _, _)| self.is_turn_scope(scope))
            .map(|(_, image, alt)| {
                Dialog::new("markdown-image-preview")
                    .open(true)
                    .title(alt.clone())
                    .child(
                        image
                            .render(alt.clone())
                            .w(px(650.))
                            .max_w_full()
                            .h(px(440.)),
                    )
                    .on_close(cx.listener(|this, _, _, cx| {
                        this.markdown_image_preview = None;
                        cx.notify();
                    }))
            });
        AppRoot::new()
            .children(image_preview)
            .children(self.rename_dialog(window, cx))
            .children(self.archive_confirmation(cx))
            .child(
                div()
                    .key_context("DshrConversation")
                    .on_action(
                        cx.listener(|this, _: &RenameSession, _, cx| this.begin_title_edit(cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SearchSessions, _, cx| this.open_session_search(cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ForkSession, _, cx| this.fork_current_session(cx)),
                    )
                    .on_action(cx.listener(|this, _: &ArchiveSession, _, cx| {
                        this.request_archive(false, cx)
                    }))
                    .on_action(cx.listener(
                        |this, _: &workspace_open::OpenWorkspaceInApp, _, cx| {
                            this.open_workspace_in_app(cx);
                        },
                    ))
                    .size_full()
                    .relative()
                    .flex()
                    .bg(colors.background)
                    .text_color(colors.foreground)
                    .child(self.sidebar(editing, window, cx))
                    .when(
                        self.embedded_plugin_page == Some(PluginsPage::Settings)
                            || (!self.embedded_sidebar_fullscreen
                                && self.embedded_plugin_page.is_none()),
                        |frame| {
                            frame.child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .when(!blank, |column| {
                                        column.child(
                                            div()
                                                .pl_5()
                                                .pr_3()
                                                .py_3()
                                                .gap_3()
                                                .border_b_1()
                                                .border_color(colors.border)
                                                .flex()
                                                .items_start()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(self.session_title_row(title, cx))
                                                        .children(
                                                            self.workspace.as_ref().ok().map(
                                                                |path| {
                                                                    div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            colors.muted_foreground,
                                                                        )
                                                                        .truncate()
                                                                        .child(folder_label(path)),
                                                                )
                                                                .children(self.trajectory_button(
                                                                    archived, cx,
                                                                ))
                                                                },
                                                            ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .children(self.workspace_open_control(cx))
                                                        .children(self.subagent_catalog_button(cx))
                                                        .children(self.session_more_menu(cx))
                                                        .children(
                                                            self.embedded_sidebar_trigger(cx),
                                                        ),
                                                ),
                                        )
                                    })
                                    .children(self.import_panel(cx))
                                    .when(!archived, |column| {
                                        if blank {
                                            column.child(
                                                div()
                                                    .id("new-conversation")
                                                    .flex_1()
                                                    .min_h_0()
                                                    .overflow_y_scroll()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .my_auto()
                                                            .py_5()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_3()
                                                            .child(
                                                                div()
                                                                    .text_center()
                                                                    .text_2xl()
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                                    .child("探索未至之境"),
                                                            )
                                                            .child(composer),
                                                    ),
                                            )
                                        } else {
                                            column.child(transcript).child(composer)
                                        }
                                    })
                                    .when(archived, |column| {
                                        column.child(
                                            div()
                                                .flex_1()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_sm()
                                                .text_color(colors.muted_foreground)
                                                .child("会话已归档"),
                                        )
                                    }),
                            )
                        },
                    )
                    .children(self.render_embedded_sidebar(cx))
                    .children(self.settings_overlay(cx)),
            )
    }
}

impl Conversation {
    fn trajectory_button(&self, archived: bool, cx: &Context<Self>) -> Option<Button> {
        let scope = self.selected_scope()?;
        if archived
            || !self.turn_started
                && !self
                    .sessions
                    .iter()
                    .any(|entry| entry.workspace == scope.0 && entry.id == scope.1)
        {
            return None;
        }
        let view = cx.entity();
        Some(
            Button::new("session-trajectory")
                .label("轨迹")
                .tooltip("在兼容窗口打开当前会话的轨迹")
                .small()
                .ghost()
                .disabled(!self.can_open_session_plugins())
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.open_workspace_sidebar(
                            &scope,
                            crate::file_preview::SidebarItem::Trajectory { open: true },
                            PluginsPage::Session,
                            cx,
                        )
                    });
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_admits_visible_user_sources_only() {
        for (source, visible) in [
            ("user", true),
            ("user-question-reply", true),
            ("tool-jobs", true),
            ("schedule", true),
            ("skill-catalog", false),
            ("skill-invocation", false),
            ("working-directory", false),
            ("session-reference", false),
        ] {
            let message = serde_json::json!({
                "role": "user", "source": {"kind": source},
                "content": [{"type": "text", "text": "transcript test"}]
            });
            assert_eq!(
                Message::visible_user(&message).is_some(),
                visible,
                "{source}"
            );
        }
    }

    #[test]
    fn composer_primary_follows_draft_and_submission_state() {
        use ComposerPrimary::{Continue, Queue, Send, Sending, Steer, Stop};
        for (running, pending, draft, blocked, retryable, placement, expected) in [
            (false, false, false, false, false, None, Send),
            (false, false, false, false, true, None, Continue),
            (false, false, false, true, true, None, Send),
            (
                false,
                false,
                true,
                false,
                true,
                Some(InputPlacement::Queue),
                Send,
            ),
            (true, true, false, false, true, None, Sending),
            (true, false, false, false, true, None, Stop),
            (true, false, true, true, false, None, Stop),
            (true, false, true, false, false, None, Send),
            (
                true,
                false,
                true,
                false,
                false,
                Some(InputPlacement::Queue),
                Queue,
            ),
            (
                true,
                false,
                true,
                false,
                false,
                Some(InputPlacement::Steer),
                Steer,
            ),
        ] {
            assert_eq!(
                ComposerPrimary::resolve(running, pending, draft, blocked, retryable, placement),
                expected,
            );
        }
    }

    #[test]
    #[ignore = "runs the Windows GPUI application loop without opening a window"]
    fn archived_current_session_leaves_the_main_view_after_commit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let native = "native-archive";
        let remote = "remote-archive";
        let neighbor = "neighbor";
        for id in [native, remote, neighbor] {
            store.set_permission(&workspace, id, "read-only")?;
            store.rename(&workspace, id, id, 180)?;
        }
        let original = store.committed_log(&workspace, native)?;
        let original_neighbor = store.committed_log(&workspace, neighbor)?;
        let (done, outcome) = std::sync::mpsc::channel();

        gpui::Application::headless().run(move |app| {
            rok_ui::init(app);
            let desktop = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let pending = desktop.update(app, |this, cx| -> io::Result<_> {
                this.sessions = store.list()?;
                this.session = Ok(native.to_owned());
                let cancellation = Cancellation::default();
                let (_finish, completion) = async_channel::bounded(1);
                this.activate_worker(TurnWorker {
                    cancellation: cancellation.clone(),
                    input: InteractiveInput::default(),
                    journal: TurnJournal::new(None),
                    completion,
                }, true);
                this.turn_started = true;
                this.composer.update(cx, |input, cx| input.set_text("保留的草稿", cx));
                this.request_archive(false, cx);
                assert!(this.archive_confirm.is_some());
                assert_eq!(this.session.as_deref().unwrap(), native);
                assert!(!cancellation.is_cancelled());
                assert!(!WorkspaceState::load(&home)?.flags(native).archived);
                this.request_archive(true, cx);
                assert!(cancellation.is_cancelled());
                assert!(WorkspaceState::load(&home)?.flags(native).archived);
                assert_ne!(this.session.as_deref().unwrap(), native);
                assert_eq!(this.workspace.as_ref().unwrap(), &workspace);
                assert!(this.messages.len() == 0);
                assert!(this.composer.read(cx).text().is_empty());
                assert!(this.archive_confirm.is_none());
                assert!(this.background_turns.contains_key(&(workspace.clone(), native.to_owned())));
                assert_eq!(store.committed_log(&workspace, native)?.events(), original.events());

                this.session = Ok(remote.to_owned());
                let (reply, response) = std::sync::mpsc::channel();
                this.accept_remote_action(TurnAction::Workspace {
                    action: WorkspaceAction::Archive,
                    stop_activity: false,
                }, reply, cx);
                Ok(response)
            });
            let response = match pending {
                Ok(response) => response,
                Err(error) => {
                    let _ = done.send(Err(error));
                    app.quit();
                    return;
                }
            };
            // The installed Desktop Host can resolve schedule activity asynchronously.
            let reply = app.background_executor().spawn(async move {
                response.recv_timeout(Duration::from_secs(15)).map_err(io::Error::other)
            });
            app.spawn(async move |cx| {
                let reply = reply.await;
                let _ = cx.update(|app| {
                    let result = desktop.update(app, |this, _| -> io::Result<()> {
                        assert!(matches!(reply?, ActionResult::WorkspaceChanged(flags) if flags.archived));
                        assert_ne!(this.session.as_deref().unwrap(), remote);
                        assert_eq!(this.archive_notice.as_ref().map(|scope| scope.1.as_str()), Some(remote));
                        assert_eq!(store.committed_log(&workspace, neighbor)?.events(), original_neighbor.events());
                        assert!(!WorkspaceState::load(&home)?.flags(neighbor).archived);
                        Ok(())
                    });
                    let _ = done.send(result);
                    app.quit();
                });
            }).detach();
        });
        outcome.recv().map_err(io::Error::other)?
    }
    use dshr_agent_core::run_interactive_turn;

    #[test]
    fn file_approval_waits_for_the_desktop_and_obeys_cancellation() -> io::Result<()> {
        let root = env::temp_dir().join(new_id()?);
        let workspace = root.join("workspace");
        let data_dir = root.join("sessions");
        let script = root.join("model.json");
        let file = workspace.join("approval.txt");
        std::fs::create_dir_all(&workspace)?;
        std::fs::write(
            &script,
            r#"[{"calls":[{"name":"write","arguments":{"file_path":"approval.txt","content":"fixture","sandbox_permissions":"workspace-write","justification":"Write a test fixture"}}]},{"text":["done"]}]"#,
        )?;
        let sessions = InteractiveSessions::open(&data_dir)?;

        for (id, decision, expected_outcome) in [
            (
                "reject",
                Some(ApprovalDecision::Reject),
                TurnOutcome::Completed,
            ),
            ("stop", None, TurnOutcome::Aborted),
            (
                "allow",
                Some(ApprovalDecision::AllowOnce),
                TurnOutcome::Completed,
            ),
        ] {
            if id == "allow" {
                sessions.set_model(
                    &workspace,
                    id,
                    "deepseek-flash",
                    None,
                    Some(InteractivePermissionPreset::ReadOnly),
                )?;
                assert_eq!(
                    sessions.history(&workspace, id)?.permission.current_value,
                    "read-only"
                );
            }
            let cancellation = Cancellation::default();
            let worker_cancel = cancellation.clone();
            let request = InteractiveTurn {
                data_dir: data_dir.clone(),
                dsh_home: root.join("home"),
                workspace: workspace.clone(),
                session_id: id.into(),
                prompt: "Test approval".into(),
                submitted_prompt: None,
                model: None,
                default_model: None,
                default_permission: Some(if id == "allow" {
                    InteractivePermissionPreset::WorkspaceWrite
                } else {
                    InteractivePermissionPreset::ReadOnly
                }),
                input: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script.clone()),
                allowed_tools: ["write".to_owned()].into(),
            };
            let (updates, inbox) = async_channel::bounded(1);
            let outcome = thread::scope(|scope| {
                let worker = scope.spawn(move || {
                    run_interactive_turn(
                        request,
                        &worker_cancel,
                        &mut |_| Ok(()),
                        Some(&mut |request, cancellation| {
                            request_approval(request, cancellation, &updates)
                        }),
                    )
                });
                let Ok(TurnUpdate::Approval(prompt)) = inbox.recv_blocking() else {
                    panic!("turn ended without waiting for a desktop approval");
                };
                assert_eq!(prompt.tool, "write");
                assert_eq!(prompt.path.file_name(), file.file_name());
                assert_eq!(
                    prompt.path.parent().unwrap().canonicalize()?,
                    workspace.canonicalize()?
                );
                assert_eq!(prompt.mode, "workspace-write");
                assert_eq!(prompt.justification, "Write a test fixture");
                assert!(!file.exists());
                if let Some(decision) = decision {
                    prompt.reply.send(decision).unwrap();
                } else {
                    cancellation.cancel();
                }
                worker.join().unwrap()
            })?;
            assert_eq!(outcome, expected_outcome);
            assert_eq!(file.exists(), id == "allow");
            let saved = sessions.history(&workspace, id)?;
            assert!(!saved.inherits_default_permission);
            assert_eq!(saved.permission.current_value, "read-only");
        }
        assert_eq!(std::fs::read_to_string(file)?, "fixture");
        Ok(())
    }
}
