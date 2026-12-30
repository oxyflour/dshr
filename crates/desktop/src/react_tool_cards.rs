#[cfg(test)]
use std::time::Duration;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use async_channel::Sender;
use base64::{Engine, engine::general_purpose::STANDARD};
use dshr_agent_core::Cancellation;
use gpui::{
    AnyElement, App, ClipboardItem, Context, DispatchPhase, Entity, EntityInputHandler,
    FocusHandle, Image, ImageFormat, ImageSource, KeyDownEvent, ListOffset, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, ScrollHandle, Size, Task, Window,
    canvas, deferred, div, prelude::*, px,
};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    CommandCard, Conversation, JobNotice, Message, MessageAttachment, TurnScope,
    composer_attachments::thumbnail_path,
    markdown_view::{Markdown, fenced_code},
    message_quotes::{Selection, TextPosition},
    react_file_drag::StagedImage,
    react_file_menu::{self, FileMenu, FileReply, FileRequest, MenuSource, StoredImage},
    react_host::{
        Event, FloatingPanel, FocusStyle, HorizontalScroll, MarkdownPresentation, Node, PanelGrip,
        PopupAnchor, PortalPlacement, Presentation, ReactClient, Scroll, Surface, TextField,
        anchored_portal_at, composing, hosted_listener, modal_overlay, request_reply,
    },
    react_presented_files::{PresentedRequest, application_icon},
    react_protocol::{HostedClient, ProtocolEnvelope, ProtocolFrame},
    session_cordis::{CordisClientPort, CordisInvoke, CordisPanelCommand, cordis_unavailable},
    session_plugins::SessionResourceTarget,
    session_transcript::{PresentedFile, Row, ToolRow, WorkflowRun, reasoning_text},
};
#[cfg(test)]
use crate::compatibility_host::PluginsPage;
use crate::{
    file_preview::{FeedbackRating, FilePreview},
    ui_preferences::TranscriptView,
};

#[path = "document_pages.rs"]
mod document_pages;
#[path = "react_review.rs"]
mod review;

const CARD_CACHE: usize = 128;
const STALE_CARD_CACHE: usize = 512;
const SESSION_VISUAL_CACHE: usize = 4;
const SESSION_VISUAL_CARD_LIMIT: usize = 64;
const QUOTE_SEAT: &str = "transcript-quote";
const DOCKED_SEAT: &str = "docked-file-preview:";
const PREVIEW_SEAT: &str = "floating-file-preview:";
const FILE_DRAG_SEAT: &str = "transcript-file-drag";
const FEEDBACK_SEAT: &str = "feedback";
const SUBMITTED_PLANS_PREFIX: &str = "submitted-plans:";
const LATEST_CONTROL: &str = "chat.return-to-bottom";
const LATEST_BUTTON: &str = "conversation.chat.return-to-bottom.button";

#[derive(Default)]
struct Requests {
    clock: u64,
    cards: HashMap<String, Request>,
    evicted: Vec<(String, CachedCardFingerprint)>,
}

#[derive(Clone, PartialEq, Eq)]
struct CachedCardFingerprint {
    revision: u64,
    child: bool,
    questions: Vec<String>,
    reply: Option<ReplyState>,
    process: Option<Value>,
    workflow: Option<WorkflowView>,
}

struct CachedCard {
    card: Card,
    fingerprint: CachedCardFingerprint,
}

struct Request {
    index: usize,
    fingerprint: CachedCardFingerprint,
    touched: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct ReplyState {
    fork_at: Option<u64>,
    can_fork: bool,
    feedback_id: Option<String>,
    rating: Option<FeedbackRating>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowView {
    abandoned: bool,
    active_members: Vec<WorkflowMember>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct WorkflowMember {
    id: String,
    mode: &'static str,
}

impl WorkflowView {
    fn new(conversation: &Conversation, run: &WorkflowRun) -> Self {
        let turns = conversation.messages.outline.entries();
        let origin = turns.partition_point(|turn| turn.seq <= run.anchor);
        let abandoned = origin.checked_sub(1).is_some_and(|index| {
            turns[index]
                .ending
                .as_ref()
                .is_some_and(|end| matches!(end.reason.as_str(), "interrupted" | "forked"))
        });
        let mut active_members = Vec::new();
        if !abandoned
            && !run.is_ended()
            && conversation.can_open_session_plugins()
            && let Some((workspace, root)) = conversation.selected_scope()
        {
            for id in run.member_ids() {
                if let Some(mode) = conversation
                    .messages
                    .subagents()
                    .iter()
                    .find(|entry| entry.id == id)
                    .and_then(|entry| entry.sidebar_mode)
                    && conversation.child_turns.running_count(
                        &workspace,
                        &root,
                        std::iter::once(id),
                    ) != 0
                {
                    active_members.push(WorkflowMember {
                        id: id.to_owned(),
                        mode,
                    });
                }
            }
        }
        Self {
            abandoned,
            active_members,
        }
    }
}

impl ReplyState {
    fn new(message: &Message, view: &Conversation) -> Self {
        let can_fork = message.reply_actions.is_some() && !view.is_archived();
        let fork_at = message
            .reply_actions
            .as_ref()
            .and_then(|actions| actions.fork_at)
            .filter(|_| can_fork && !view.forking_session && !view.loading && !view.closing);
        let feedback_id = message
            .feedback_id
            .as_ref()
            .filter(|_| view.can_open_feedback())
            .cloned();
        let rating = feedback_id
            .as_deref()
            .and_then(|id| view.messages.feedback_rating(id));
        Self {
            fork_at,
            can_fork,
            feedback_id,
            rating,
        }
    }
}

pub(super) enum CardSource<'a> {
    Tool(&'a ToolRow),
    User(&'a Message),
    Reply(&'a Message),
    Command {
        id: u64,
        command: &'a CommandCard,
    },
    GoalCommandInput {
        seq: u64,
        event: &'a Value,
    },
    JobNotice {
        id: u64,
        notice: &'a JobNotice,
    },
    ModelStatus {
        key: String,
        revision: u64,
        node: Value,
    },
    Process {
        turn: u64,
        projection: Value,
    },
    StepProcess {
        key: String,
        projection: Value,
    },
    AssistantImage {
        id: u64,
        index: usize,
        image: &'a MessageAttachment,
    },
    Assistant {
        id: u64,
        revision: u64,
        text: &'a str,
        reasoning: bool,
        running: bool,
        interrupted: bool,
    },
    Deliverables {
        turn: u64,
        files: &'a [PresentedFile],
    },
    ScheduleCreated {
        turn: u64,
        end_seq: u64,
        events: &'a [Value],
    },
    SubmittedPlans {
        turn: u64,
        end_seq: u64,
        events: &'a [Value],
    },
    WorkflowRun(&'a WorkflowRun),
    WorkspaceReview {
        seq: u64,
        turn: u64,
    },
}

impl CardSource<'_> {
    fn key(&self) -> String {
        match self {
            Self::Tool(tool) => format!("tool:{}", tool.id),
            Self::User(message) => format!("user:{}", message.hosted_text_id),
            Self::Reply(message) => format!("reply:{}", message.hosted_text_id),
            Self::Command { id, .. } => format!("command:{id}"),
            Self::GoalCommandInput { seq, .. } => format!("goal-command-input:{seq}"),
            Self::JobNotice { id, .. } => format!("job-notice:{id}"),
            Self::ModelStatus { key, .. } => key.clone(),
            Self::Process { turn, .. } => format!("process:{turn}"),
            Self::StepProcess { key, .. } => format!("step-process:{key}"),
            Self::Assistant { id, .. } => format!("assistant:{id}"),
            Self::AssistantImage { id, index, .. } => format!("assistant-image:{id}:{index}"),
            Self::Deliverables { turn, .. } => deliverables_key(*turn),
            Self::ScheduleCreated { turn, .. } => schedule_created_key(*turn),
            Self::SubmittedPlans { turn, .. } => format!("{SUBMITTED_PLANS_PREFIX}{turn}"),
            Self::WorkflowRun(run) => workflow_run_key(run.anchor),
            Self::WorkspaceReview { seq, .. } => workspace_review_key(*seq),
        }
    }
}

fn workflow_run_key(anchor: u64) -> String {
    format!("workflow-run:{anchor}")
}

fn deliverables_key(turn: u64) -> String {
    format!("deliverables:{turn}")
}

fn schedule_created_key(turn: u64) -> String {
    format!("schedule-created:{turn}")
}

fn created_schedule_id(event: &Value) -> Option<String> {
    if event["type"] != "tool/result" {
        return None;
    }
    let [part] = event["data"]["message"]["content"].as_array()?.as_slice() else {
        return None;
    };
    if part["type"] != "text" {
        return None;
    }
    let record: Value = serde_json::from_str(part["text"].as_str()?).ok()?;
    record["id"].as_str().map(str::to_owned)
}

fn workspace_review_key(seq: u64) -> String {
    format!("workspace-review:{seq}")
}

struct Card {
    tree: Node,
    has_portal: bool,
    focus: HashMap<u32, FocusHandle>,
    markdown: HashMap<u32, (String, Markdown)>,
    horizontal: HashMap<u32, HorizontalScroll>,
    anchors: HashMap<String, PopupAnchor>,
    inline_images: HashMap<u32, (String, ImageSource)>,
    inputs: HashMap<u32, CardInput>,
}

struct CardInput {
    field: TextField,
    multiline: bool,
    enabled: bool,
    _subscription: gpui::Subscription,
}

impl CardInput {
    fn new(seat: String, id: u32, multiline: bool, cx: &mut Context<Conversation>) -> Self {
        let field = TextField::new(multiline, cx);
        let subscription = cx.subscribe(&field.state, move |this, source, event, cx| {
            let Some(window) = this.main_window else {
                return;
            };
            let owner = cx.weak_entity();
            let seat = seat.clone();
            let event = event.clone();
            let serial = this.react_tool_cards.client.serial;
            // The native input handler can emit candidate and commit events in one dispatch.
            cx.defer(move |app| {
                let _ = window.update(app, |_, window, app| {
                    if composing(&source, window, app)
                        || matches!(&event,
                        InputEvent::Changed(value) if source.read(app).text() != value)
                    {
                        return;
                    }
                    let _ = owner.update(app, |this, _| {
                        let client = &mut this.react_tool_cards;
                        if client.client.serial != serial {
                            return;
                        }
                        let Some(input) = client
                            .cards
                            .get_mut(&seat)
                            .and_then(|card| card.inputs.get_mut(&id))
                            .filter(|input| input.enabled && input.field.state == source)
                        else {
                            return;
                        };
                        match event {
                            InputEvent::Changed(value) => {
                                if let Some(revision) = input.field.edited_versioned(&value) {
                                    client.card_event(
                                        id,
                                        "change",
                                        json!({"value":value.as_ref(), "editRevision":revision}),
                                    );
                                }
                            }
                            InputEvent::Submitted(value) => client.card_event(
                                id,
                                "key",
                                json!({"key":"Enter", "inputValue":value.as_ref()}),
                            ),
                        }
                    });
                });
            });
        });
        Self {
            field,
            multiline,
            enabled: true,
            _subscription: subscription,
        }
    }
}

impl Card {
    fn update(tree: Node, previous: Option<Self>, cx: &mut Context<Conversation>) -> Self {
        let (mut focus, mut markdown, mut horizontal, mut anchors, mut icons, mut inputs) =
            previous.map_or_else(Default::default, |card| {
                (
                    card.focus,
                    card.markdown,
                    card.horizontal,
                    card.anchors,
                    card.inline_images,
                    card.inputs,
                )
            });
        let has_portal = tree.find(|node| node.portal).is_some();
        let mut card = Self {
            tree,
            has_portal,
            focus: HashMap::new(),
            markdown: HashMap::new(),
            horizontal: HashMap::new(),
            anchors: HashMap::new(),
            inline_images: HashMap::new(),
            inputs: HashMap::new(),
        };
        let seat = card.tree.seat.as_ref();
        card.tree.visit(&mut |node| {
            if let (Some(seat), Some(field), Some("cordis-text")) =
                (seat, &node.input, node.native_slot.as_deref())
            {
                let mut input = inputs
                    .remove(&node.id)
                    .filter(|input| input.multiline == field.multiline)
                    .unwrap_or_else(|| CardInput::new(seat.clone(), node.id, field.multiline, cx));
                input.enabled = !node.disabled;
                card.inputs.insert(node.id, input);
            }
            if let Some(name) = &node.style.anchor_name {
                card.anchors
                    .insert(name.clone(), anchors.remove(name).unwrap_or_default());
            }
            if node.style.horizontal_scroll {
                card.horizontal
                    .insert(node.id, horizontal.remove(&node.id).unwrap_or_default());
            }
            if node.focusable() {
                card.focus.insert(
                    node.id,
                    focus.remove(&node.id).unwrap_or_else(|| cx.focus_handle()),
                );
            }
            if let Some(source) = node.markdown.as_ref() {
                let previous = markdown.remove(&node.id).map(|(text, mut renderer)| {
                    if &text != source {
                        renderer.clear();
                    }
                    (source.clone(), renderer)
                });
                card.markdown.insert(
                    node.id,
                    previous.unwrap_or_else(|| (source.clone(), Markdown::default())),
                );
            }
            if let Some(image) = node
                .image
                .as_ref()
                .filter(|image| image.source.starts_with("data:image/"))
            {
                let existing = icons
                    .remove(&node.id)
                    .filter(|(source, _)| *source == image.source);
                if let Some(icon) = existing.or_else(|| {
                    decode_inline_image(&image.source, node.style.color)
                        .map(|decoded| (image.source.clone(), decoded))
                }) {
                    card.inline_images.insert(node.id, icon);
                }
            }
        });
        card
    }
}

fn decode_inline_image(source: &str, color: Option<u32>) -> Option<ImageSource> {
    if let Some(encoded) = source.strip_prefix("data:image/png;mask;base64,") {
        let bytes = STANDARD.decode(encoded).ok()?;
        let image =
            super::markdown_images::tinted_apng(&bytes, color.unwrap_or(0x000000ff)).ok()?;
        return Some(ImageSource::Render(Arc::new(image)));
    }
    application_icon(source).map(ImageSource::Image)
}

const RUNNING_STATUS_SEAT: &str = "chat.running-status";
const RUNNING_STATUS_ROW: &str = "chat.running-status.row";
const SUBMISSION_ECHO: &str = "chat.submission-echo:";

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunningStatus {
    running: bool,
    start_time: Option<u64>,
    holding: bool,
    divider: bool,
    reduced_motion: bool,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CordisSessionStatus {
    running: bool,
    pending_interaction: Option<CordisPendingInteraction>,
    blank: bool,
    prompt_attempted: bool,
    awaiting_first_turn: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct CordisPendingInteraction {
    kind: &'static str,
    key: String,
}

#[derive(Default)]
pub(super) struct ReactToolCards {
    pub(super) client: HostedClient,
    scope: Option<TranscriptScope>,
    requests: RefCell<Requests>,
    cards: HashMap<String, Card>,
    inputs_dirty: bool,
    stale_cards: HashMap<String, CachedCard>,
    stale_order: VecDeque<String>,
    measured_heights: Rc<RefCell<HashMap<String, Pixels>>>,
    measured_height_bucket: Option<(bool, u8, i32)>,
    session_card_cache: VecDeque<(TranscriptScope, HashMap<String, CachedCard>)>,
    statistics: Option<Card>,
    statistics_snapshot: Option<Value>,
    last_statistics_totals: Option<(
        dshr_agent_core::SessionStatsTotals,
        dshr_agent_core::SessionTokenTotals,
    )>,
    running_status: Option<Card>,
    running_status_snapshot: Option<RunningStatus>,
    pending_inputs: Vec<Value>,
    chat_tail_revision: u64,
    latest_control_visible: bool,
    latest_control: Option<Card>,
    schedule_revision: Option<u64>,
    navigation: Option<Card>,
    navigation_snapshot: RefCell<Option<NavigationSnapshot>>,
    review: Option<review::Pane>,
    review_ticket: u64,
    presented_requests: HashMap<u64, Cancellation>,
    cordis_session_status: CordisSessionStatus,
    cordis_prompt_scope: Option<TurnScope>,
    cordis_next_request: u64,
    cordis_client_requests: HashMap<u64, Sender<Value>>,
    file_menu: FileMenu,
    file_menu_card: Option<Card>,
    dock: review::Dock,
    file_preview: Option<DocumentPreview>,
    skill_preview: Option<(u64, Cancellation)>,
    file_drag_card: Option<Card>,
    drag_ticket: u64,
    drag_gesture: Option<ImageDragGesture>,
    active_drag: Option<Cancellation>,
    quote_anchor: PopupAnchor,
    quote_card: Option<Card>,
    quote_selection: Option<Selection>,
    quote_ticket: u64,
    quote_text: Option<String>,
    feedback_card: Option<Card>,
    feedback_input: Option<TextField>,
    feedback_focus: Rc<Cell<bool>>,
    feedback_pending: Option<Value>,
    #[cfg(test)]
    markdown_probe: Option<(&'static str, super::react_host::Geometry, Sender<Value>)>,
    #[cfg(test)]
    layout_probes: HashMap<u32, PopupAnchor>,
}

struct DocumentPreview {
    id: u64,
    file: FilePreview,
    absolute: PathBuf,
    cancel: Cancellation,
    card: Option<Card>,
    native_markdown: Option<Entity<super::native_markdown_view::NativeMarkdownView>>,
    images: Vec<PreviewImage>,
    pages: document_pages::Cache,
    panel: FloatingPanel,
    focus: FocusHandle,
    focus_pending: Rc<Cell<bool>>,
    scroll: ScrollHandle,
    scroll_geometry: Rc<Cell<Option<DocumentGeometry>>>,
    line_bounds: PopupAnchor,
    line_located: Rc<Cell<bool>>,
}

struct PreviewImage {
    source: String,
    display: Arc<RenderImage>,
    original: Arc<[u8]>,
}

struct ImageDragGesture {
    ticket: u64,
    card: String,
    node: u32,
    origin: Point<Pixels>,
    requested: bool,
}

enum ImageDragSource {
    Attachment(StoredImage),
    Preview { name: String, bytes: Arc<[u8]> },
}

impl ImageDragSource {
    fn stage(self) -> std::io::Result<StagedImage> {
        match self {
            Self::Attachment(image) => StagedImage::new(&image.name, &image.read()?),
            Self::Preview { name, bytes } => StagedImage::new(&name, &bytes),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentGeometry {
    id: u32,
    x: f32,
    y: f32,
    left: f32,
    width: f32,
    viewport: f32,
    top: f32,
    height: f32,
    viewport_height: f32,
}

fn should_send_document_geometry(
    prev: Option<DocumentGeometry>,
    next: DocumentGeometry,
    zoom_scroll: bool,
) -> bool {
    let Some(prev) = prev else {
        return true;
    };
    if prev == next {
        return false;
    }
    if zoom_scroll
        || prev.id != next.id
        || (next.x - prev.x).abs() > 0.5
        || (next.y - prev.y).abs() > 0.5
        || (next.width - prev.width).abs() > 0.5
        || (next.height - prev.height).abs() > 0.5
        || (next.viewport - prev.viewport).abs() > 0.5
        || (next.viewport_height - prev.viewport_height).abs() > 0.5
    {
        return true;
    }
    let dx = (next.left - prev.left).abs();
    let dy = (next.top - prev.top).abs();
    if dx >= 64.0 || dy >= 64.0 {
        return true;
    }
    let near_edge =
        next.top <= 400.0 || (next.height - (next.top + next.viewport_height)) <= 600.0;
    near_edge && dy >= 24.0
}

impl Drop for DocumentPreview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct NavigationSnapshot {
    items: Vec<dshr_agent_core::TurnOutlineEntry>,
    active: Option<u64>,
    busy: Option<u64>,
    height: f32,
    preview_width: f32,
}

#[derive(Clone, PartialEq, Eq)]
struct TranscriptScope {
    session: TurnScope,
    appearance: TranscriptAppearance,
    mask_credentials: bool,
    reference_ui: bool,
    skill_ui: bool,
    message_quotes: bool,
    compact_usage: bool,
    transcript_view: TranscriptView,
    defer_process_collapse: bool,
    keep_final_reply: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptAppearance {
    dark: bool,
    system_dark: bool,
    preference: crate::ui_preferences::Appearance,
    font_size: u8,
}

impl TranscriptScope {
    fn appearance_change(&self, next: &Self) -> bool {
        self.appearance != next.appearance
            && *self
                == Self {
                    appearance: self.appearance,
                    ..next.clone()
                }
    }
}

impl ReactToolCards {
    fn previews(&self) -> impl Iterator<Item = &DocumentPreview> {
        self.file_preview.iter().chain(self.dock.file.iter())
    }

    fn preview_mut(&mut self, id: u64) -> Option<&mut DocumentPreview> {
        self.file_preview
            .iter_mut()
            .chain(self.dock.file.iter_mut())
            .find(|preview| preview.id == id)
    }

    pub(super) fn note_session_prompt(&mut self, scope: TurnScope) {
        self.cordis_prompt_scope = Some(scope);
    }

    fn feedback_dialog(&self) -> Option<&Node> {
        self.feedback_card
            .as_ref()?
            .tree
            .find(|node| node.portal && node.dom_role.as_deref() == Some("dialog"))
    }

    fn send(&self, message: Value) -> bool {
        self.client.send(message)
    }

    fn show(&self) {
        if let Some(scope) = &self.scope {
            let (workspace, session) = &scope.session;
            self.send(json!({"kind":"show", "serial":self.client.serial, "session":session,
                "workspace":workspace.to_string_lossy(), "dark":scope.appearance.dark, "theme":scope.appearance,
                "sessionStatus":self.cordis_session_status,
                "maskCredentials":scope.mask_credentials, "referenceUi":scope.reference_ui,
                "messageQuotes":scope.message_quotes, "skillUi":scope.skill_ui,
                "performanceUsage":if scope.compact_usage {"compact"} else {"detailed"},
                "chatPreferences":{
                    "transcriptView":scope.transcript_view,
                    "collapseTiming":if scope.defer_process_collapse {"next-input"} else {"completion"},
                    "foldedReplies":if scope.keep_final_reply {"final"} else {"all"},
                }}));
        } else {
            self.send(json!({"kind":"hide"}));
        }
    }

    fn open_pending_feedback(&mut self) {
        if self.client.worker.is_some()
            && let Some(request) = self.feedback_pending.take()
        {
            self.send(request);
        }
    }

    fn update_chat_tail(&mut self, status: Option<RunningStatus>, pending_inputs: Vec<Value>) {
        let pending_changed = self.pending_inputs != pending_inputs;
        if self.running_status_snapshot == status && !pending_changed {
            return;
        }
        let revision = self.chat_tail_revision + u64::from(pending_changed);
        let has_tail = status.is_some() || !pending_inputs.is_empty();
        let message = if has_tail {
            let mut display = pending_inputs.clone();
            if self
                .scope
                .as_ref()
                .is_some_and(|scope| scope.mask_credentials)
            {
                for echo in &mut display {
                    if let Some(text) = echo["text"].as_str() {
                        echo["text"] = super::credential_display::mask_text(text).into();
                    }
                    for part in echo
                        .get_mut("content")
                        .and_then(Value::as_array_mut)
                        .into_iter()
                        .flatten()
                    {
                        if let Some(text) = part["text"].as_str() {
                            part["text"] = super::credential_display::mask_text(text).into();
                        }
                    }
                }
            }
            json!({"kind":"upsert", "serial":self.client.serial,
                "card":{"key":RUNNING_STATUS_SEAT, "runningStatus":status, "pendingInputs":display,
                    "tailRevision":revision}})
        } else {
            json!({"kind":"evict", "serial":self.client.serial, "key":RUNNING_STATUS_SEAT})
        };
        if self.send(message) {
            self.running_status_snapshot = status;
            self.pending_inputs = pending_inputs;
            self.chat_tail_revision = revision;
            if !has_tail {
                self.running_status = None;
            }
        }
    }

    fn update_latest_control(&mut self, scroll_top: Option<f32>) {
        let visible = scroll_top.is_some();
        if self.latest_control_visible == visible {
            return;
        }
        let message = match scroll_top {
            Some(top) => json!({"kind":"upsert", "serial":self.client.serial, "card":{
                "key":LATEST_CONTROL, "latestControl":{"position":{"anchorKey":"", "anchorTop":0, "scrollTop":top}},
            }}),
            None => json!({"kind":"evict", "serial":self.client.serial, "key":LATEST_CONTROL}),
        };
        if self.send(message) {
            self.latest_control_visible = visible;
            if !visible {
                self.latest_control = None;
            }
        }
    }

    fn is_cacheable_card(key: &str, card: &Card) -> bool {
        const PREFIXES: [&str; 16] = [
            "user:",
            "assistant:",
            "assistant-image:",
            "reply:",
            "tool:",
            "command:",
            "process:",
            "step-process:",
            "deliverables:",
            "workspace-review:",
            "job-notice:",
            "model-status:",
            "goal-command-input:",
            "schedule-created:",
            "submitted-plans:",
            "workflow-run:",
        ];
        card.inputs.is_empty() && PREFIXES.iter().any(|prefix| key.starts_with(prefix))
    }

    fn card_fingerprint(
        source: &CardSource<'_>,
        conversation: &Conversation,
    ) -> CachedCardFingerprint {
        let (revision, child, questions) = match source {
            CardSource::Tool(tool) => (
                tool.hosted_revision,
                tool.hosted_child(conversation).is_some(),
                conversation
                    .questions
                    .iter()
                    .map(|panel| panel.request.call_id.clone())
                    .collect(),
            ),
            CardSource::Deliverables { turn, .. } => (*turn, false, Vec::new()),
            CardSource::ScheduleCreated { end_seq, .. } => (*end_seq, false, Vec::new()),
            CardSource::SubmittedPlans { end_seq, .. } => (*end_seq, false, Vec::new()),
            CardSource::WorkflowRun(run) => (run.revision, false, Vec::new()),
            CardSource::WorkspaceReview { seq, .. } => (*seq, false, Vec::new()),
            CardSource::Process { turn, .. } => (*turn, false, Vec::new()),
            CardSource::StepProcess { .. } => (0, false, Vec::new()),
            CardSource::ModelStatus { revision, .. } => (*revision, false, Vec::new()),
            CardSource::JobNotice { id, .. } => (*id, false, Vec::new()),
            CardSource::Command { id, .. } => (*id, false, Vec::new()),
            CardSource::GoalCommandInput { seq, .. } => (*seq, false, Vec::new()),
            CardSource::User(message) | CardSource::Reply(message) => {
                (message.hosted_text_revision, false, Vec::new())
            }
            CardSource::AssistantImage { id, .. } => (*id, false, Vec::new()),
            CardSource::Assistant {
                revision,
                running,
                interrupted,
                ..
            } => (
                revision * 4 + u64::from(*running) + 2 * u64::from(*interrupted),
                false,
                Vec::new(),
            ),
        };
        let reply = match source {
            CardSource::Reply(message) => Some(ReplyState::new(message, conversation)),
            _ => None,
        };
        let process = match source {
            CardSource::Process { projection, .. } | CardSource::StepProcess { projection, .. } => {
                Some(projection.clone())
            }
            _ => None,
        };
        let workflow = match source {
            CardSource::WorkflowRun(run) => Some(WorkflowView::new(conversation, run)),
            _ => None,
        };
        CachedCardFingerprint {
            revision,
            child,
            questions,
            reply,
            process,
            workflow,
        }
    }

    fn cached_card(&self, key: &str, fingerprint: &CachedCardFingerprint) -> Option<(&Card, bool)> {
        if let Some(card) = self.cards.get(key) {
            return Some((card, true));
        }
        self.stale_cards
            .get(key)
            .filter(|cached| cached.fingerprint == *fingerprint)
            .map(|cached| (&cached.card, false))
    }

    fn insert_stale(&mut self, key: String, cached: CachedCard) {
        if !self.stale_cards.contains_key(&key) {
            while self.stale_cards.len() >= STALE_CARD_CACHE {
                let Some(oldest) = self.stale_order.pop_front() else {
                    break;
                };
                self.stale_cards.remove(&oldest);
            }
            self.stale_order.push_back(key.clone());
        }
        self.stale_cards.insert(key, cached);
    }

    fn drain_evicted_to_stale(&mut self) {
        let evicted = std::mem::take(&mut self.requests.get_mut().evicted);
        for (key, fingerprint) in evicted {
            if let Some(card) = self.cards.remove(&key)
                && Self::is_cacheable_card(&key, &card)
            {
                self.insert_stale(key, CachedCard { card, fingerprint });
            }
        }
    }

    fn request(
        &self,
        key: &str,
        source: CardSource<'_>,
        index: usize,
        conversation: &Conversation,
    ) -> CachedCardFingerprint {
        let fingerprint = Self::card_fingerprint(&source, conversation);
        if self.client.worker.is_none() || self.scope.is_none() || self.client.error.is_some() {
            return fingerprint;
        }
        let mut requests = self.requests.borrow_mut();
        requests.clock += 1;
        let touched = requests.clock;
        if let Some(request) = requests.cards.get_mut(key) {
            request.index = index;
            request.touched = touched;
            if request.fingerprint == fingerprint {
                return fingerprint;
            }
        } else {
            let step_process = matches!(source, CardSource::StepProcess { .. });
            let candidates = requests
                .cards
                .iter()
                .filter(|(key, _)| key.starts_with("step-process:") == step_process)
                .filter(|(key, _)| {
                    !self
                        .review
                        .as_ref()
                        .is_some_and(|pane| pane.source == **key)
                });
            if candidates.clone().count() >= CARD_CACHE
                && let Some((key, _)) = candidates.min_by_key(|(_, request)| request.touched)
            {
                let key = key.clone();
                if let Some(removed) = requests.cards.remove(&key) {
                    requests.evicted.push((key.clone(), removed.fingerprint));
                }
                self.send(json!({"kind":"evict", "serial":self.client.serial, "key":key}));
            }
        }
        let card = match source {
            CardSource::Tool(tool) => json!({ "key":key, "block":tool.hosted_block(None),
                "child":fingerprint.child, "questions":fingerprint.questions }),
            CardSource::Deliverables { files, .. } => {
                let files: Vec<_> = files.iter().map(PresentedFile::hosted).collect();
                json!({"key":key, "files":files})
            }
            CardSource::ScheduleCreated {
                turn,
                end_seq,
                events,
            } => {
                json!({"key":key, "scheduleCreated":{"turn":turn, "endSeq":end_seq, "events":events}})
            }
            CardSource::SubmittedPlans { turn, events, .. } => {
                json!({"key":key, "submittedPlans":{"turn":turn, "events":events}})
            }
            CardSource::WorkflowRun(run) => json!({"key":key, "workflowRun":{
                "events":run.events, "view":&fingerprint.workflow,
            }}),
            CardSource::WorkspaceReview { seq, turn } => {
                json!({"key":key, "changes":{"seq":seq, "turn":turn}})
            }
            CardSource::Process {
                turn,
                ref projection,
            } => {
                json!({"key":key, "turn":turn, "process":projection})
            }
            CardSource::StepProcess { ref projection, .. } => {
                json!({"key":key, "processGroup":projection})
            }
            CardSource::ModelStatus { ref node, .. } => json!({"key":key, "modelStatus":node}),
            CardSource::Command { command, .. } => json!({"key":key, "command":command}),
            CardSource::GoalCommandInput { event, .. } => {
                json!({"key":key, "goalCommandInput":event})
            }
            CardSource::JobNotice { notice, .. } => json!({"key":key, "jobNotice": {
                "event":notice.event, "evidence":notice.evidence,
            }}),
            CardSource::User(message) => {
                let mut content: Vec<_> = message
                    .attachments
                    .iter()
                    .map(MessageAttachment::hosted)
                    .collect();
                content.push(json!({"type":"text", "text":message.text}));
                json!({"key":key, "content":content, "sessionLabels":message.session_references,
                    "skillNames":message.skill_names})
            }
            CardSource::AssistantImage { image, .. } => {
                json!({"key":key, "assistant":{"image":image.hosted()["attachment"]}})
            }
            CardSource::Reply(message) => {
                let state = fingerprint.reply.as_ref().expect("reply state");
                let usage = message.reply_actions.as_ref().and_then(|actions| {
                    conversation.messages.stats.turn_usage_events(actions.turn)
                });
                json!({"key":key, "reply":{
                    "text":message.copy_text().unwrap_or_default(), "forkAt":state.fork_at,
                    "canFork":state.can_fork, "feedbackId":state.feedback_id, "rating":state.rating,
                    "usageEvents":usage,
                }})
            }
            CardSource::Assistant {
                text,
                reasoning,
                running,
                interrupted,
                ..
            } => {
                let display_text = if reasoning {
                    reasoning_text(text)
                } else {
                    text
                };
                let fences = fenced_code(display_text);
                let markdown_fences = (!fences.is_empty()).then(|| {
                    json!({
                        "text":(display_text != text).then_some(display_text), "fences":fences,
                    })
                });
                json!({"key":key, "assistant":{"text":text, "reasoning":reasoning,
                    "running":running, "interrupted":interrupted, "markdownFences":markdown_fences}})
            }
        };
        if self.send(json!({"kind":"upsert", "serial":self.client.serial, "card":card})) {
            requests.cards.insert(
                key.to_owned(),
                Request {
                    index,
                    fingerprint,
                    touched,
                },
            );
            return requests
                .cards
                .get(key)
                .expect("inserted request")
                .fingerprint
                .clone();
        }
        fingerprint
    }

    fn card_event(&self, id: u32, event: &str, fields: Value) {
        let mut message =
            json!({"kind":"event", "serial":self.client.serial, "id":id, "event":event});
        if let Value::Object(fields) = fields {
            message.as_object_mut().unwrap().extend(fields);
        }
        self.send(message);
    }
}

#[derive(Default)]
struct CardBatchEffects {
    dirty_rows: Vec<usize>,
    scroll_tail: bool,
    scroll_to_row: Option<usize>,
    notify: bool,
}

fn contiguous_ranges(mut rows: Vec<usize>, limit: usize) -> Vec<Range<usize>> {
    rows.retain(|&row| row < limit);
    rows.sort_unstable();
    rows.dedup();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for row in rows {
        if let Some(last) = ranges.last_mut()
            && last.end == row
        {
            last.end = row + 1;
        } else {
            ranges.push(row..row + 1);
        }
    }
    ranges
}

impl Conversation {
    pub(super) fn tool_card_text_composing(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.react_tool_cards
            .cards
            .values()
            .flat_map(|card| card.inputs.values())
            .any(|input| {
                let state = &input.field.state;
                state.read(cx).focus_handle_ref().is_focused(window) && composing(state, window, cx)
            })
    }

    pub(super) fn sync_tool_card_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.react_tool_cards.inputs_dirty {
            return;
        }
        self.react_tool_cards.inputs_dirty = false;
        for card in self
            .react_tool_cards
            .cards
            .values_mut()
            .filter(|card| !card.inputs.is_empty())
        {
            card.tree.visit(&mut |node| {
                if let (Some(input), Some(field)) = (card.inputs.get_mut(&node.id), &node.input) {
                    input.field.bind_versioned(node.id, field, window, cx);
                }
            });
        }
    }

    fn initial_echo(&self) -> Option<&Value> {
        if self.closing {
            return None;
        }
        self.initial_draft.as_ref()?.echo.as_ref()
    }

    fn pending_chat_inputs(&self) -> impl Iterator<Item = &Value> {
        self.initial_echo()
            .into_iter()
            .chain(self.queue.steering_inputs())
            .filter(|_| !self.closing)
    }

    fn renders_echo(&self, node: &Node) -> bool {
        let Some(id) = node
            .seat
            .as_deref()
            .and_then(|seat| seat.strip_prefix(SUBMISSION_ECHO))
        else {
            return false;
        };
        self.pending_chat_inputs()
            .any(|input| input["requestId"] == id || input["id"] == id)
    }

    fn offers_return_to_latest(&self) -> bool {
        !self.closing
            && !self.is_archived()
            && !self.follow_tail
            && !self.messages.outline.entries().is_empty()
    }

    pub(super) fn react_latest_control(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.offers_return_to_latest() {
            return None;
        }
        let card = self.react_tool_cards.latest_control.as_ref()?;
        let button = card
            .tree
            .find(|node| node.seat.as_deref() == Some(LATEST_BUTTON))?;
        Some(render_node(
            card,
            button,
            false,
            self,
            &cx.entity(),
            cx,
            None,
        ))
    }

    fn running_status(&self) -> Option<RunningStatus> {
        let cancel = self.cancellation.as_ref()?;
        if self.closing || self.is_archived() || self.selected_scope().is_none() {
            return None;
        }
        let active = self
            .messages
            .outline
            .entries()
            .last()
            .filter(|turn| turn.ending.is_none());
        let running = !cancel.is_cancelled();
        let holding = !running && active.is_some();
        (running || holding).then(|| RunningStatus {
            running,
            start_time: active.and_then(|turn| turn.started_at),
            holding,
            divider: active.is_some() && self.messages.has_current_turn_output(),
            reduced_motion: super::react_workspace::reduced_motion(),
        })
    }

    fn cordis_session_status(&self, scope: &TurnScope) -> CordisSessionStatus {
        let pending = self
            .plan_review
            .as_ref()
            .map(|review| ("plan-review", &review.request.call_id))
            .or_else(|| {
                self.questions
                    .iter()
                    .rfind(|panel| panel.visible && !panel.awaiting_checkpoint)
                    .map(|panel| ("question", &panel.request.call_id))
            })
            .or_else(|| {
                self.approval
                    .as_ref()
                    .map(|approval| ("approval", &approval.id))
            });
        let running = self.cancellation.is_some();
        let prompt_attempted = self.react_tool_cards.cordis_prompt_scope.as_ref() == Some(scope);
        CordisSessionStatus {
            running,
            pending_interaction: pending.map(|(kind, key)| CordisPendingInteraction {
                kind,
                key: key.clone(),
            }),
            blank: self.is_blank_conversation(),
            prompt_attempted,
            awaiting_first_turn: running
                && prompt_attempted
                && self.messages.outline.entries().is_empty(),
        }
    }

    fn place_chat_tail(&self, visible: bool, resize: bool) {
        let tail = self.messages.display_len();
        let count = self.transcript.item_count();
        if count != tail + usize::from(visible) || resize {
            self.transcript.splice(tail..count, usize::from(visible));
            if self.follow_tail {
                self.scroll_to_latest();
            }
        }
    }

    pub(super) fn open_hosted_feedback(
        &mut self,
        message: Option<(&str, FeedbackRating)>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_tool_cards(cx);
        let client = &mut self.react_tool_cards;
        if client.scope.is_none() || client.client.error.is_some() {
            return false;
        }
        client.feedback_pending = Some(match message {
            Some((id, rating)) => {
                json!({"kind":"showMessageFeedback", "serial":client.client.serial, "messageId":id, "rating":rating})
            }
            None => json!({"kind":"showFeedback", "serial":client.client.serial}),
        });
        self.sync_tool_cards(cx);
        true
    }

    pub(super) fn refresh_hosted_feedback(&self) {
        let client = &self.react_tool_cards;
        client.send(json!({"kind":"feedbackRefresh", "serial":client.client.serial}));
    }

    pub(super) fn refresh_hosted_skills(&self) {
        let client = &self.react_tool_cards;
        client.send(json!({"kind":"skillCatalogChanged", "serial":client.client.serial}));
    }

    pub(super) fn can_render_process_control(&self) -> bool {
        self.react_tool_cards.scope.is_some() && self.react_tool_cards.client.error.is_none()
    }

    pub(super) fn cordis_client_port(&mut self, agent_id: &str) -> Option<CordisClientPort> {
        let client = &mut self.react_tool_cards;
        if client.client.error.is_some() || client.scope.as_ref()?.session.1 != agent_id {
            return None;
        }
        let worker = client.client.worker.as_ref()?.clone();
        client
            .cordis_client_requests
            .retain(|_, sender| !sender.is_closed());
        client.cordis_next_request += 1;
        let request = client.cordis_next_request;
        let (reply, replies) = async_channel::bounded(1);
        client.cordis_client_requests.insert(request, reply);
        Some(CordisClientPort {
            worker,
            replies,
            serial: client.client.serial,
            request,
        })
    }

    pub(super) fn sync_tool_cards(&mut self, cx: &mut Context<Self>) {
        self.react_tool_cards.drain_evicted_to_stale();
        let running_status = self.running_status();
        let pending_inputs: Vec<_> =
            if self.initial_echo().is_none() && self.queue.steering_inputs().next().is_none() {
                Vec::new()
            } else {
                self.pending_chat_inputs().cloned().collect()
            };
        let pending = !pending_inputs.is_empty();
        let changed = self.react_tool_cards.pending_inputs != pending_inputs;
        self.place_chat_tail(running_status.is_some() || pending, changed);
        let selected = self
            .selected_scope()
            .filter(|_| !self.closing)
            .map(|session| TranscriptScope {
                session,
                appearance: TranscriptAppearance {
                    dark: cx.theme().mode.is_dark(),
                    system_dark: matches!(
                        cx.window_appearance(),
                        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
                    ),
                    preference: self.ui_preferences.appearance,
                    font_size: self.ui_preferences.conversation_font_size,
                },
                mask_credentials: self.ui_preferences.mask_credentials,
                reference_ui: self.ui_preferences.references.ui,
                skill_ui: self.ui_preferences.skill_client,
                message_quotes: self.ui_preferences.message_quotes,
                compact_usage: self.ui_preferences.compact_performance_usage,
                transcript_view: self.ui_preferences.transcript_view,
                defer_process_collapse: self.ui_preferences.defer_process_collapse,
                keep_final_reply: self.ui_preferences.keep_final_reply,
            });
        let latest_position = self
            .offers_return_to_latest()
            .then(|| f32::from(-self.transcript.scroll_px_offset_for_scrollbar().y).max(0.));
        let session_status = selected
            .as_ref()
            .map(|scope| self.cordis_session_status(&scope.session))
            .unwrap_or_default();
        let client = &mut self.react_tool_cards;
        let appearance = client
            .scope
            .as_ref()
            .zip(selected.as_ref())
            .filter(|(scope, next)| scope.appearance_change(next))
            .map(|(_, next)| next.appearance);
        if let Some(appearance) = appearance {
            if client.client.worker.is_none()
                || client.send(json!({"kind":"appearance", "serial":client.client.serial, "dark":appearance.dark, "theme":appearance}))
            {
                client.session_card_cache.clear();
                client.stale_cards.clear();
                client.stale_order.clear();
                client.measured_heights.borrow_mut().clear();
                client.measured_height_bucket = None;
                client.scope = selected;
            }
        } else if client.scope != selected {
            let old_scope = client.scope.take();
            let appearance_changed = old_scope
                .as_ref()
                .zip(selected.as_ref())
                .is_some_and(|(old, next)| old.appearance != next.appearance);
            if let Some(old_scope) = old_scope {
                if appearance_changed || client.client.error.is_some() {
                    client.session_card_cache.clear();
                } else {
                    let requests = &client.requests.get_mut().cards;
                    let mut saved = HashMap::new();
                    for (key, card) in client.cards.drain() {
                        if saved.len() < SESSION_VISUAL_CARD_LIMIT
                            && ReactToolCards::is_cacheable_card(&key, &card)
                            && let Some(req) = requests.get(&key)
                        {
                            saved.insert(
                                key,
                                CachedCard {
                                    card,
                                    fingerprint: req.fingerprint.clone(),
                                },
                            );
                        }
                    }
                    for (key, cached) in client.stale_cards.drain() {
                        if saved.len() >= SESSION_VISUAL_CARD_LIMIT {
                            break;
                        }
                        saved.entry(key).or_insert(cached);
                    }
                    if !saved.is_empty() {
                        client
                            .session_card_cache
                            .retain(|(scope, _)| scope != &old_scope);
                        if client.session_card_cache.len() >= SESSION_VISUAL_CACHE {
                            client.session_card_cache.pop_front();
                        }
                        client.session_card_cache.push_back((old_scope, saved));
                    }
                }
            }
            client.stale_cards.clear();
            client.stale_order.clear();
            client.measured_heights.borrow_mut().clear();
            client.measured_height_bucket = None;
            if let Some(next_scope) = selected.as_ref()
                && let Some(pos) = client
                    .session_card_cache
                    .iter()
                    .position(|(scope, _)| scope == next_scope)
                && let Some((_, cached)) = client.session_card_cache.remove(pos)
            {
                client.stale_order = cached.keys().cloned().collect();
                client.stale_cards = cached;
            }
            client.client.serial += 1;
            client.scope = selected;
            if client.client.worker.is_none() {
                client.client.error = None;
            }
            client.cordis_session_status = session_status.clone();
            if client.cordis_prompt_scope.as_ref()
                != client.scope.as_ref().map(|scope| &scope.session)
            {
                client.cordis_prompt_scope = None;
            }
            client.cordis_client_requests.clear();
            client.requests.get_mut().cards.clear();
            client.requests.get_mut().evicted.clear();
            client.cards.clear();
            client.inputs_dirty = false;
            client.statistics = None;
            client.statistics_snapshot = None;
            client.last_statistics_totals = None;
            client.running_status = None;
            client.running_status_snapshot = None;
            client.pending_inputs.clear();
            client.chat_tail_revision = 0;
            client.latest_control_visible = false;
            client.latest_control = None;
            client.navigation = None;
            client.navigation_snapshot.get_mut().take();
            client.file_menu.close();
            client.file_menu_card = None;
            client.dock = Default::default();
            client.review = None;
            client.file_preview = None;
            if let Some((_, cancel)) = client.skill_preview.take() {
                cancel.cancel();
            }
            client.file_drag_card = None;
            client.drag_gesture = None;
            if let Some(cancel) = &client.active_drag {
                cancel.cancel();
            }
            client.quote_card = None;
            client.quote_selection = None;
            client.quote_text = None;
            client.feedback_card = None;
            client.feedback_pending = None;
            client.feedback_focus.set(false);
            if let Some(input) = &mut client.feedback_input {
                input.bind(None, cx);
            }
            for (_, request) in client.presented_requests.drain() {
                request.cancel();
            }
            client.show();
        }
        if client.cordis_session_status != session_status && (client.client.worker.is_none()
            || client.send(json!({"kind":"sessionStatus", "serial":client.client.serial, "status":session_status})))
        {
            client.cordis_session_status = session_status;
        }
        let should_start = client.scope.is_some()
            && (self.messages.has_hosted_content()
                || running_status.is_some()
                || pending
                || latest_position.is_some()
                || client.feedback_pending.is_some()
                || client.dock.pending.is_some()
                || client
                    .dock
                    .file
                    .as_ref()
                    .is_some_and(|preview| preview.native_markdown.is_none())
                || client.dock.deferred_preview.is_some()
                || client.review.is_some());
        if client.scope.is_some()
            && client.schedule_revision != Some(self.schedule_revision)
            && client.send(json!({"kind":"scheduleCatalogChanged", "serial":client.client.serial}))
        {
            client.schedule_revision = Some(self.schedule_revision);
        }
        client.open_pending_feedback();
        client.update_chat_tail(running_status, pending_inputs);
        client.update_latest_control(latest_position);
        if should_start && self.messages.has_hosted_content() && client.client.worker.is_some() {
            let totals = (self.messages.stats.totals, self.messages.stats.tokens);
            if client.last_statistics_totals.as_ref() != Some(&totals) {
                let statistics = json!({
                    "sessionStats":totals.0,
                    "tokenUsage":totals.1,
                });
                if client.statistics_snapshot.as_ref() == Some(&statistics)
                    || client.send(json!({"kind":"upsert", "serial":client.client.serial,
                        "card":{"key":"statistics", "statistics":statistics}}))
                {
                    client.statistics_snapshot = Some(statistics);
                    client.last_statistics_totals = Some(totals);
                }
            }
        }
        if let Some(scope) = client.scope.as_ref() {
            let width_bucket =
                (f32::from(self.transcript.viewport_bounds().size.width) / 16.).round() as i32;
            let bucket = (
                scope.appearance.dark,
                scope.appearance.font_size,
                width_bucket,
            );
            if client.measured_height_bucket != Some(bucket) {
                if client.measured_height_bucket.is_some() {
                    client.measured_heights.borrow_mut().clear();
                }
                client.measured_height_bucket = Some(bucket);
            }
        }
        if !should_start {
            return;
        }
        HostedClient::ensure_started_batched(
            self,
            ReactClient::Tools,
            64,
            "工具卡片客户端已退出",
            |this| &mut this.react_tool_cards.client,
            cx,
            |this, cx| {
                let client = &mut this.react_tool_cards;
                client.show();
                client.open_pending_feedback();
                if let Some(deferred) = this.react_tool_cards.dock.deferred_preview.take()
                    && this.is_turn_scope(&deferred.scope)
                {
                    this.mount_preview(
                        &deferred.scope,
                        deferred.id,
                        deferred.file,
                        deferred.absolute,
                        deferred.version,
                        deferred.address,
                        deferred.line,
                        deferred.docked,
                        cx,
                    );
                }
            },
            |this, batch, cx| {
                this.apply_tool_card_batch(batch, cx);
                true
            },
            |this, cx| {
                this.react_tool_cards.cordis_client_requests.clear();
                this.react_tool_cards.feedback_pending = None;
                this.react_tool_cards.feedback_card = None;
                if !this.closing
                    && let Some(delay) = this.react_tool_cards.client.next_recovery_delay()
                {
                    this.react_tool_cards_schedule_recovery(delay, cx);
                }
            },
        );
    }

    fn react_tool_cards_schedule_recovery(
        &mut self,
        delay: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let _ = view.update(cx, |this, cx| {
                if !this.closing && this.react_tool_cards.client.error.is_some() {
                    this.react_tool_cards.client.error = None;
                    this.react_tool_cards.client.worker = None;
                    this.react_tool_cards.scope = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn retry_tool_cards_client(&mut self, cx: &mut Context<Self>) {
        self.react_tool_cards.client.reset_for_retry();
        self.react_tool_cards.scope = None;
        cx.notify();
    }

    fn reply_to_cordis_client(
        &self,
        serial: u64,
        request: u64,
        work: Option<Task<Option<Value>>>,
        cx: &Context<Self>,
    ) {
        let worker = self.react_tool_cards.client.worker.clone();
        cx.background_executor()
            .spawn(async move {
                let result = match work {
                    Some(work) => work.await,
                    None => None,
                }
                .unwrap_or_else(|| cordis_unavailable("Cordis Host 请求暂不可用。"));
                if let Some(worker) = worker {
                    let _ = worker.try_send(request_reply(serial, request, result));
                }
            })
            .detach();
    }

    #[cfg(test)]
    fn apply_tool_card(&mut self, envelope: ProtocolEnvelope, cx: &mut Context<Self>) {
        self.apply_tool_card_batch(vec![envelope], cx);
    }

    fn flush_card_batch_effects(&mut self, effects: &mut CardBatchEffects, cx: &mut Context<Self>) {
        let limit = self.messages.display_len();
        for range in contiguous_ranges(std::mem::take(&mut effects.dirty_rows), limit) {
            let count = range.len();
            self.transcript.splice(range, count);
        }
        if std::mem::take(&mut effects.scroll_tail) && self.follow_tail {
            self.scroll_to_latest();
        } else if let Some(position) = effects.scroll_to_row.take() {
            self.transcript.scroll_to(ListOffset {
                item_ix: position,
                offset_in_item: px(0.),
            });
        }
        if std::mem::take(&mut effects.notify) {
            cx.notify();
        }
    }

    fn apply_tool_card_batch(&mut self, frames: Vec<ProtocolEnvelope>, cx: &mut Context<Self>) {
        let mut effects = CardBatchEffects::default();
        for frame in frames {
            self.apply_tool_card_one(frame, &mut effects, cx);
        }
        self.flush_card_batch_effects(&mut effects, cx);
    }

    fn apply_tool_card_one(
        &mut self,
        envelope: ProtocolEnvelope,
        effects: &mut CardBatchEffects,
        cx: &mut Context<Self>,
    ) {
        let serial = self.react_tool_cards.client.serial;
        let Some(scope) = self
            .react_tool_cards
            .scope
            .as_ref()
            .map(|scope| scope.session.clone())
        else {
            return;
        };
        if self.closing || !envelope.matches(serial) || !self.is_turn_scope(&scope) {
            return;
        }
        match envelope.frame {
            ProtocolFrame::Card { key, tree } if key == QUOTE_SEAT => {
                self.react_tool_cards.client.note_healthy();
                let card = &mut self.react_tool_cards.quote_card;
                *card = (!tree.children.is_empty()).then(|| Card::update(*tree, card.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } if key == react_file_menu::SEAT => {
                let card = &mut self.react_tool_cards.file_menu_card;
                *card = (!tree.children.is_empty()).then(|| Card::update(*tree, card.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } if key == FILE_DRAG_SEAT => {
                let card = &mut self.react_tool_cards.file_drag_card;
                *card = (!tree.children.is_empty()).then(|| Card::update(*tree, card.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } if key.starts_with("changes-review:") => {
                if let Some(pane) = self.react_tool_cards.review.as_mut()
                    && key == format!("changes-review:{}", pane.ticket)
                {
                    pane.card = Some(Card::update(*tree, pane.card.take(), cx));
                    effects.notify = true;
                }
            }
            ProtocolFrame::Card { key, tree }
                if key.starts_with(PREVIEW_SEAT) || key.starts_with(DOCKED_SEAT) =>
            {
                let client = &mut self.react_tool_cards;
                let slot = if key.starts_with(DOCKED_SEAT) {
                    &mut client.dock.file
                } else {
                    &mut client.file_preview
                };
                if let Some(preview) = slot
                    && key.split_once(':').and_then(|(_, id)| id.parse().ok()) == Some(preview.id)
                {
                    preview.card = Some(Card::update(*tree, preview.card.take(), cx));
                    effects.notify = true;
                }
            }
            ProtocolFrame::Card { key, tree } if key == FEEDBACK_SEAT => {
                let field = self.react_tool_cards.feedback_input.get_or_insert_with(|| {
                    let input = TextField::new(true, cx);
                    cx.subscribe(&input.state, |this, _, event, _| {
                        let client = &mut this.react_tool_cards;
                        if let InputEvent::Changed(value) = event
                            && let Some(id) = client
                                .feedback_input
                                .as_mut()
                                .and_then(|input| input.edited(value))
                        {
                            client.client.event(
                                client.client.serial,
                                id,
                                "change",
                                json!({"value":value.as_ref()}),
                            );
                        }
                    })
                    .detach();
                    input
                });
                let field_node = tree
                    .find(|node| node.input.is_some())
                    .and_then(|node| node.input.as_ref().map(|input| (node.id, input)));
                if field.id.is_none() && field_node.is_some() {
                    self.react_tool_cards.feedback_focus.set(true);
                }
                field.bind(field_node, cx);
                let card = &mut self.react_tool_cards.feedback_card;
                *card = (!tree.children.is_empty()).then(|| Card::update(*tree, card.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } if key == "statistics" => {
                let slot = &mut self.react_tool_cards.statistics;
                *slot = Some(Card::update(*tree, slot.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } if key == RUNNING_STATUS_SEAT => {
                let client = &mut self.react_tool_cards;
                let revision = tree
                    .native_slot
                    .as_deref()
                    .and_then(|revision| revision.parse().ok());
                if revision == Some(client.chat_tail_revision)
                    && (client.running_status_snapshot.is_some()
                        || !client.pending_inputs.is_empty())
                {
                    let slot = &mut client.running_status;
                    let resize = slot
                        .as_ref()
                        .is_none_or(|card| card.tree.native_slot != tree.native_slot);
                    *slot = Some(Card::update(*tree, slot.take(), cx));
                    let tail = self.messages.display_len();
                    if resize && self.transcript.item_count() > tail {
                        self.transcript.splice(tail..tail + 1, 1);
                        if self.follow_tail {
                            effects.scroll_tail = true;
                        }
                    }
                    effects.notify = true;
                }
            }
            ProtocolFrame::Card { key, tree } if key == LATEST_CONTROL => {
                let client = &mut self.react_tool_cards;
                if client.latest_control_visible {
                    let slot = &mut client.latest_control;
                    *slot = Some(Card::update(*tree, slot.take(), cx));
                    effects.notify = true;
                }
            }
            ProtocolFrame::Card { key, tree } if key == "navigation" => {
                let slot = &mut self.react_tool_cards.navigation;
                *slot = Some(Card::update(*tree, slot.take(), cx));
                effects.notify = true;
            }
            ProtocolFrame::Card { key, tree } => {
                self.react_tool_cards.drain_evicted_to_stale();
                let client = &mut self.react_tool_cards;
                let requests = &client.requests.get_mut().cards;
                client.cards.retain(|key, _| requests.contains_key(key));
                if let Some(request) = requests.get(&key) {
                    let old = client.cards.remove(&key);
                    let submitted_plans = key.starts_with(SUBMITTED_PLANS_PREFIX);
                    let plan_preview_opened = submitted_plans
                        && tree.find(|node| node.markdown.is_some()).is_some()
                        && old.as_ref().is_none_or(|card| {
                            card.tree.find(|node| node.markdown.is_some()).is_none()
                        });
                    let message_changed = key.starts_with("assistant:")
                        || key.starts_with("schedule-created:")
                        || (old.is_none()
                            && (key.starts_with("user:")
                                || submitted_plans
                                || key.starts_with("process:")
                                || key.starts_with("step-process:")));
                    client.stale_cards.remove(&key);
                    let updated = Card::update(*tree, old, cx);
                    if !updated.inputs.is_empty() {
                        client.inputs_dirty = true;
                    }
                    client.cards.insert(key, updated);
                    let position = self.messages.display_index(request.index);
                    if position < self.messages.display_len() {
                        effects.dirty_rows.push(position);
                        if (message_changed || plan_preview_opened) && self.follow_tail {
                            effects.scroll_tail = true;
                        } else if plan_preview_opened {
                            effects.scroll_to_row = Some(position);
                        }
                    }
                    effects.notify = true;
                }
            }
            ProtocolFrame::Cancel { request } => {
                if let Some(cancel) = self.react_tool_cards.presented_requests.remove(&request) {
                    cancel.cancel();
                }
            }
            ProtocolFrame::Invoke(invoke) => {
                match (invoke.service.as_str(), invoke.method.as_str()) {
                    ("quote", "insert") => {
                        let Some(selection) = invoke.params["selection"].as_u64() else {
                            return;
                        };
                        let client = &mut self.react_tool_cards;
                        if client.quote_ticket != selection {
                            return;
                        }
                        let Some(text) = client.quote_text.take() else {
                            return;
                        };
                        self.clear_transcript_quote();
                        if let Some(window) = self.main_window {
                            let owner = cx.weak_entity();
                            cx.defer(move |app| {
                                let _ = window.update(app, |_, window, app| {
                                    let _ = owner.update(app, |this, cx| {
                                        if this.react_tool_cards.client.serial == serial
                                            && this.is_turn_scope(&scope)
                                        {
                                            let markdown = text
                                                .split('\n')
                                                .map(|line| format!("> {line}"))
                                                .collect::<Vec<_>>()
                                                .join("\n");
                                            this.insert_draft_quote(text, markdown, window, cx);
                                        }
                                    });
                                });
                            });
                        }
                        cx.notify();
                    }
                    ("quote", "dismiss") => {
                        let Some(selection) = invoke.params["selection"].as_u64() else {
                            return;
                        };
                        if self.react_tool_cards.quote_ticket == selection {
                            self.clear_transcript_quote();
                            cx.notify();
                        }
                    }
                    ("tools", "file") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(path) = invoke.params["path"].as_str() else {
                            return;
                        };
                        let line = invoke.params["line"].as_u64();
                        let file = match self.hosted_row(card) {
                            Some(Row::Tool(tool))
                                if card.strip_prefix("tool:") == Some(tool.id.as_str())
                                    && tool.has_file_target(&scope.0, path) =>
                            {
                                FilePreview::new(path.to_owned(), line)
                            }
                            Some(Row::Deliverables { turn, files })
                                if deliverables_key(*turn) == card =>
                            {
                                files
                                    .iter()
                                    .find(|file| file.file.path == path)
                                    .map(|file| file.file.clone())
                            }
                            _ => None,
                        };
                        if let Some(file) = file {
                            self.open_workspace_sidebar(&scope, file, cx);
                        }
                    }
                    ("tools", "presentedFile") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Ok(action) = serde_json::from_value::<PresentedRequest>(invoke.params)
                        else {
                            return;
                        };
                        self.request_presented_file(scope, serial, request, action, cx);
                    }
                    ("tools", "openChangesReview") => {
                        let Some(card) = invoke.params["card"].as_str().map(str::to_owned) else {
                            return;
                        };
                        let Some(seq) = invoke.params["seq"].as_u64() else {
                            return;
                        };
                        let Some(turn) = invoke.params["turn"].as_u64() else {
                            return;
                        };
                        let Some(index) = invoke.params["index"].as_u64().map(|v| v as usize)
                        else {
                            return;
                        };
                        if let Some(Row::WorkspaceReview {
                            seq: recorded,
                            turn: owner,
                        }) = self.hosted_row(&card)
                            && *recorded == seq
                            && *owner == turn
                            && card == workspace_review_key(seq)
                        {
                            self.show_review(card, seq, turn, index, cx);
                        }
                    }
                    ("tools", "reviewResource") => {
                        let Some(ticket) = invoke.params["ticket"].as_u64() else {
                            return;
                        };
                        let Some(seq) = invoke.params["seq"].as_u64() else {
                            return;
                        };
                        let Some(index) = invoke.params["index"].as_u64().map(|v| v as usize)
                        else {
                            return;
                        };
                        let Some(address) = invoke.params["address"].as_str().map(str::to_owned)
                        else {
                            return;
                        };
                        self.open_review_resource(scope, ticket, seq, index, address, cx);
                    }
                    ("fileMenu", "fileMenuTarget") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(path) = invoke.params["path"].as_str() else {
                            return;
                        };
                        let line = invoke.params["line"].as_u64();
                        let own_preview = self.react_tool_cards.previews().any(|preview| {
                            card.strip_prefix("preview:")
                                .and_then(|id| id.parse::<u64>().ok())
                                == Some(preview.id)
                                && Path::new(path) == preview.absolute
                                && line == preview.file.line
                        });
                        let recorded = own_preview
                            || match self.hosted_row(card) {
                                Some(Row::Deliverables { turn, files })
                                    if deliverables_key(*turn) == card =>
                                {
                                    files.iter().any(|file| file.file.path == path)
                                }
                                Some(Row::Tool(tool))
                                    if card.strip_prefix("tool:") == Some(&tool.id) =>
                                {
                                    tool.has_file_target(&scope.0, path)
                                }
                                _ => false,
                            };
                        if recorded && let Some(file) = FilePreview::new(path.to_owned(), line) {
                            self.show_transcript_file_menu(&scope, file, None, cx);
                        }
                    }
                    ("fileMenu", "imageMenuTarget") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(attachment_id) = invoke.params["attachmentId"].as_str() else {
                            return;
                        };
                        if let Some(image) = self.transcript_image_target(card, attachment_id) {
                            self.show_transcript_menu(
                                &scope,
                                MenuSource::Attachment(image),
                                None,
                                cx,
                            );
                        }
                    }
                    ("fileMenu", "previewImageMenuTarget") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(url) = invoke.params["url"].as_str().map(str::to_owned) else {
                            return;
                        };
                        let Some(media_type) =
                            invoke.params["mediaType"].as_str().map(str::to_owned)
                        else {
                            return;
                        };
                        let target = self
                            .react_tool_cards
                            .previews()
                            .find(|preview| {
                                card.strip_prefix("preview:")
                                    .and_then(|id| id.parse::<u64>().ok())
                                    == Some(preview.id)
                                    && preview.images.iter().any(|image| image.source == url)
                            })
                            .map(|preview| (preview.file.clone(), preview.absolute.clone()));
                        if let Some((file, absolute)) = target
                            && let Some(menu) = self.open_transcript_menu(
                                &scope,
                                MenuSource::Workspace(file.clone()),
                                None,
                                cx,
                            )
                        {
                            let client = &mut self.react_tool_cards;
                            if let Some(target) = client.file_menu.target.as_mut() {
                                target.absolute = Some(absolute);
                            }
                            client.send(json!({"kind":"showFileMenu", "serial":client.client.serial, "menu":menu,
                            "image":{"sessionId":scope.1,"path":file.path,"url":url,"mediaType":media_type}}));
                        }
                    }
                    ("fileMenu", "request") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(menu) = invoke.params["menu"].as_u64() else {
                            return;
                        };
                        let Ok(action) = serde_json::from_value::<FileRequest>(invoke.params)
                        else {
                            return;
                        };
                        self.request_file_menu_action(scope, serial, menu, request, action, cx);
                    }
                    ("fileMenu", "notice") => {
                        let Some(menu) = invoke.params["menu"].as_u64() else {
                            return;
                        };
                        let Some(text) = invoke.params["text"].as_str().map(str::to_owned) else {
                            return;
                        };
                        if self
                            .react_tool_cards
                            .file_menu
                            .target
                            .as_ref()
                            .is_some_and(|target| target.id == menu)
                        {
                            self.status = Some(text);
                            cx.notify();
                        }
                    }
                    ("fileMenu", "dismissed") => {
                        let Some(menu) = invoke.params["menu"].as_u64() else {
                            return;
                        };
                        if self
                            .react_tool_cards
                            .file_menu
                            .target
                            .as_ref()
                            .is_some_and(|target| target.id == menu)
                        {
                            self.react_tool_cards.file_menu.close();
                        }
                    }
                    ("filePreview", "request") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(preview) = invoke.params["preview"].as_u64() else {
                            return;
                        };
                        let offset = invoke.params["offset"].as_u64();
                        let page = invoke.params["page"]
                            .as_u64()
                            .and_then(|v| u32::try_from(v).ok());
                        let workbook = invoke.params["workbook"].as_bool().unwrap_or(false);
                        let image = invoke.params["image"].as_bool().unwrap_or(false);
                        let action = if workbook && offset.is_none() && !image && page.is_none() {
                            Some(FileRequest::Read)
                        } else if workbook {
                            None
                        } else {
                            match (offset, image, page) {
                                (Some(offset), false, None) if (1..1 << 53).contains(&offset) => {
                                    Some(FileRequest::ReadPage { offset })
                                }
                                (None, false, None) => Some(FileRequest::Stat),
                                (None, true, None) => Some(FileRequest::ReadPreviewImage),
                                (None, false, Some(_)) => Some(FileRequest::Read),
                                _ => None,
                            }
                        };
                        self.request_preview_file(
                            &scope, serial, preview, request, action, page, cx,
                        );
                    }
                    ("filePreview", "close") => {
                        let Some(preview) = invoke.params["preview"].as_u64() else {
                            return;
                        };
                        if self
                            .react_tool_cards
                            .file_preview
                            .as_ref()
                            .is_some_and(|active| active.id == preview)
                        {
                            self.close_floating_file(cx);
                        } else if self
                            .react_tool_cards
                            .dock
                            .file
                            .as_ref()
                            .is_some_and(|active| active.id == preview)
                        {
                            self.close_docked_file(cx);
                        }
                    }
                    ("tools", "startImageDrag") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(ticket) = invoke.params["ticket"].as_u64() else {
                            return;
                        };
                        let Some(source) = invoke.params["source"].as_str() else {
                            return;
                        };
                        self.start_image_drag(serial, request, ticket, source, cx);
                    }
                    ("tools", "referenceStat") => {
                        use super::react_file_menu::workspace_read::{self, Access};
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(path) = invoke.params["path"].as_str().map(str::to_owned) else {
                            return;
                        };
                        let worker = self.react_tool_cards.client.worker.clone();
                        let home = self.data_home.as_ref().ok().cloned();
                        let enabled = self.ui_preferences.references.ui;
                        cx.background_executor()
                            .spawn(async move {
                                // Mentions are untrusted text. Probe only the selected workspace
                                // and never return file metadata or use the external preview route.
                                let probe = || -> Option<Value> {
                                    let home = home.filter(|_| enabled)?;
                                    let cancel = Cancellation::default();
                                    let runtime = tokio::runtime::Builder::new_current_thread()
                                        .enable_all()
                                        .build()
                                        .ok()?;
                                    let _lease = runtime
                                        .block_on(workspace_read::authorize(
                                            &home,
                                            Access::File,
                                            &cancel,
                                        ))
                                        .ok()?;
                                    let FileReply::Result(result) = workspace_read::read(
                                        FileRequest::Stat,
                                        &scope.0,
                                        &path,
                                        None,
                                        &cancel,
                                    )
                                    .ok()?
                                    else {
                                        return None;
                                    };
                                    if result["ok"] == true
                                        || result["error"]["code"]
                                            == "workspace-file/not-regular-file"
                                    {
                                        Some(json!({"ok":true}))
                                    } else {
                                        None
                                    }
                                };
                                let result = probe().unwrap_or_else(
                                || json!({"ok":false,"error":{"code":"workspace-file/not-found"}}),
                            );
                                if let Some(worker) = worker {
                                    let _ = worker.try_send(request_reply(serial, request, result));
                                }
                            })
                            .detach();
                    }
                    ("tools", "resource") => {
                        if self.ui_preferences.references.ui
                            && let Some(address) = invoke.params["address"].as_str()
                            && let Some(file) = FilePreview::session_resource(address, &scope.1)
                        {
                            self.open_workspace_sidebar(&scope, file, cx);
                        }
                    }
                    ("tools", "skillResource") => {
                        if self.ui_preferences.skill_client
                            && let Some(address) =
                                invoke.params["address"].as_str().map(str::to_owned)
                        {
                            self.open_selected_preview(scope, serial, address, None, false, cx);
                        }
                    }
                    ("tools", "child") => {
                        if let Some(card) = invoke.params["card"].as_str()
                            && let Some(child) = self
                                .hosted_tool(card)
                                .and_then(|tool| tool.hosted_child(self))
                                .map(str::to_owned)
                        {
                            self.open_subagent_sidebar(&scope, &child, cx);
                        }
                    }
                    ("tools", "question") => {
                        if let Some(card) = invoke.params["card"].as_str()
                            && let Some(id) = invoke.params["id"].as_str()
                            && self.hosted_tool(card).is_some()
                            && let Some(question) = self
                                .questions
                                .iter_mut()
                                .find(|question| question.request.call_id == id)
                        {
                            question.visible = true;
                            cx.notify();
                        }
                    }
                    ("tools", "branch") => {
                        if let Some(card) = invoke.params["card"].as_str()
                            && let Some(seq) = invoke.params["seq"].as_u64()
                            && self.hosted_reply(card).is_some_and(|message| {
                                ReplyState::new(message, self).fork_at == Some(seq)
                            })
                        {
                            self.fork_after_reply(seq, cx);
                        }
                    }
                    ("feedback", "request") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Ok(operation) =
                            serde_json::from_value::<super::session_feedback::FeedbackOperation>(
                                invoke.params["operation"].clone(),
                            )
                        else {
                            return;
                        };
                        let args = invoke.params["args"].clone();
                        let worker = self.react_tool_cards.client.worker.clone();
                        self.request_hosted_feedback(
                            scope,
                            operation,
                            args,
                            move |result| {
                                if let Some(worker) = worker {
                                    let _ = worker.try_send(request_reply(serial, request, result));
                                }
                            },
                            cx,
                        );
                    }
                    ("tools", "scheduleCatalogRequest") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let worker = self.react_tool_cards.client.worker.clone();
                        let work = self.request_hosted_schedule(
                            super::session_schedule::CatalogScope::All,
                            None,
                            cx,
                        );
                        cx.background_executor()
                            .spawn(async move {
                                let result = match work {
                                    Some(work) => work.await,
                                    None => None,
                                }
                                .unwrap_or_else(|| json!({"ok":false}));
                                if let Some(worker) = worker {
                                    let _ = worker.try_send(request_reply(serial, request, result));
                                }
                            })
                            .detach();
                    }
                    ("cordis", "inventoryRequest") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let work = self.request_cordis_inventory(scope.1, cx);
                        self.reply_to_cordis_client(serial, request, work, cx);
                    }
                    ("cordis", "projections") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Ok(keys) =
                            serde_json::from_value::<Vec<String>>(invoke.params["keys"].clone())
                        else {
                            return;
                        };
                        let after = invoke.params["after"].as_i64();
                        let activation = self
                            .active_input
                            .as_ref()
                            .map(|input| input.goal_activation())
                            .unwrap_or_default();
                        let work = self.store().ok().map(|store| {
                            cx.background_executor().spawn(async move {
                                store
                                    .client_projections(
                                        &scope.0,
                                        &scope.1,
                                        &keys,
                                        after,
                                        &activation,
                                    )
                                    .ok()
                            })
                        });
                        self.reply_to_cordis_client(serial, request, work, cx);
                    }
                    ("cordis", "themeSettings") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Ok(edits) =
                            serde_json::from_value::<Vec<Value>>(invoke.params["edits"].clone())
                        else {
                            return;
                        };
                        let work = self.request_cordis_theme(edits, cx);
                        self.reply_to_cordis_client(serial, request, work, cx);
                    }
                    ("cordis", "clientLoaded") => {
                        let Some(request) = invoke.params["request"].as_u64() else {
                            return;
                        };
                        let result = invoke.params["result"].clone();
                        if let Some(reply) = self
                            .react_tool_cards
                            .cordis_client_requests
                            .remove(&request)
                        {
                            let _ = reply.try_send(result);
                        }
                    }
                    ("cordis", "clientInvoke") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Ok(action) = serde_json::from_value::<CordisInvoke>(invoke.params)
                        else {
                            return;
                        };
                        let work = self.request_cordis_invoke(scope.1, action, cx);
                        self.reply_to_cordis_client(serial, request, work, cx);
                    }
                    ("cordis", "clientResume") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(approval_request_id) = invoke.params["approvalRequestId"]
                            .as_str()
                            .map(str::to_owned)
                        else {
                            return;
                        };
                        let work = self.request_cordis_panel(
                            CordisPanelCommand::ResumeClient {
                                request_id: approval_request_id,
                            },
                            cx,
                        );
                        self.reply_to_cordis_client(serial, request, work, cx);
                    }
                    ("tools", "skillCatalogRequest") => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        self.request_skill_catalog(scope.1, serial, request, cx);
                    }
                    ("tools", "scheduleTask") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(task) = invoke.params["task"].as_str().map(str::to_owned) else {
                            return;
                        };
                        if let Some(Row::ScheduleCreated { turn, events, .. }) =
                            self.hosted_row(card)
                            && card == schedule_created_key(*turn)
                            && events
                                .iter()
                                .any(|event| created_schedule_id(event).as_deref() == Some(&task))
                        {
                            self.open_schedule_task(scope, task, cx);
                        }
                    }
                    ("tools", "workflowMember") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(child) = invoke.params["child"].as_str() else {
                            return;
                        };
                        if let Some(Row::WorkflowRun(run)) = self.hosted_row(card)
                            && card == workflow_run_key(run.anchor)
                            && let Some(member) = WorkflowView::new(self, run)
                                .active_members
                                .into_iter()
                                .find(|member| member.id == child)
                        {
                            self.show_child(
                                &scope,
                                scope.1.clone(),
                                member.id,
                                member.mode,
                                true,
                                cx,
                            );
                        }
                    }
                    ("tools", "returnToLatest") => {
                        if self.react_tool_cards.latest_control_visible
                            && self.offers_return_to_latest()
                        {
                            self.return_to_latest_turn(cx);
                        }
                    }
                    ("tools", "navigateTurn") => {
                        let Some(turn) = invoke.params["turn"].as_u64() else {
                            return;
                        };
                        let Some(seq) = invoke.params["seq"].as_u64() else {
                            return;
                        };
                        let entries = self.messages.outline.entries();
                        if entries
                            .binary_search_by_key(&turn, |entry| entry.turn)
                            .is_ok_and(|index| entries[index].seq == seq)
                        {
                            self.jump_to_turn(turn, cx);
                        }
                    }
                    ("tools", "processDisclosure") => {
                        let Some(card) = invoke.params["card"].as_str() else {
                            return;
                        };
                        let Some(turn) = invoke.params["turn"].as_u64() else {
                            return;
                        };
                        let Some(open) = invoke.params["open"].as_bool() else {
                            return;
                        };
                        if card != format!("process:{turn}") {
                            return;
                        }
                        self.flush_card_batch_effects(effects, cx);
                        let index = self
                            .react_tool_cards
                            .requests
                            .borrow()
                            .cards
                            .get(card)
                            .map(|request| request.index);
                        if let Some(rows) = index.and_then(|index| {
                            self.messages
                                .set_process_open(index, turn, open, self.ui_preferences)
                        }) {
                            let count = rows.len();
                            self.transcript.splice(rows, count);
                            effects.notify = true;
                        }
                    }
                    _ => {}
                }
            }
            ProtocolFrame::External { url } => {
                if let Ok(parsed) = url::Url::parse(&url)
                    && matches!(parsed.scheme(), "http" | "https")
                {
                    cx.open_url(parsed.as_str());
                }
            }
            ProtocolFrame::Copy { text } => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            ProtocolFrame::Focus { .. } => {}
            ProtocolFrame::Scroll { id, horizontal } => {
                if let Some(preview) = self.react_tool_cards.previews().find(|preview| {
                    preview.card.as_ref().is_some_and(|card| {
                        card.tree
                            .find(|node| node.id == id && node.zoom_scroll)
                            .is_some()
                    })
                }) && let Some(request) = &horizontal
                {
                    let offset = request.document_offset(preview.scroll.offset());
                    preview.scroll.set_offset(offset);
                    cx.notify();
                    return;
                }
                if let Some(request) = horizontal
                    && let Some(scroll) = self
                        .react_tool_cards
                        .cards
                        .values()
                        .chain(self.visible_review_card())
                        .find_map(|card| card.horizontal.get(&id))
                {
                    scroll.request(request);
                    cx.notify();
                }
            }
            ProtocolFrame::Error { text } => {
                self.react_tool_cards.client.error = Some(text);
                if !self.closing
                    && let Some(delay) = self.react_tool_cards.client.next_recovery_delay()
                {
                    self.react_tool_cards_schedule_recovery(delay, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn request_presented_file(
        &mut self,
        scope: TurnScope,
        serial: u64,
        request: u64,
        action: PresentedRequest,
        cx: &mut Context<Self>,
    ) {
        let send = move |client: &ReactToolCards, status: u16, body: Option<Value>| {
            client
                .client
                .reply(serial, request, json!({"status": status, "body": body}));
        };
        if let Some((card, seq, index)) = action.coordinates() {
            let valid = match self.hosted_row(card) {
                Some(Row::WorkspaceReview { seq: recorded, .. }) => {
                    action.is_review()
                        && *recorded == seq
                        && card == workspace_review_key(seq)
                        && action
                            .review_ticket()
                            .is_none_or(|ticket| self.active_review(ticket, seq))
                }
                Some(Row::Deliverables { turn, files }) => {
                    !action.is_review()
                        && card == deliverables_key(*turn)
                        && index.is_some_and(|index| {
                            files.iter().any(|file| file.has_coordinates(seq, index))
                        })
                }
                _ => false,
            };
            if !valid {
                send(&self.react_tool_cards, 404, None);
                return;
            }
        }
        let home = self.data_home.as_ref().ok().cloned();
        let cancel = Cancellation::default();
        if let Some(old) = self
            .react_tool_cards
            .presented_requests
            .insert(request, cancel.clone())
        {
            old.cancel();
        }
        let work = cancel.clone();
        let task = cx.background_executor().spawn(async move {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            runtime.block_on(action.local(&home?, &scope, &work)).ok()
        });
        cx.spawn(async move |owner, cx| {
            let (status, body) = task.await.unwrap_or((503, None));
            if !cancel.is_cancelled() {
                let _ = owner.update(cx, |this, _| {
                    let client = &mut this.react_tool_cards;
                    if client.client.serial == serial
                        && client.presented_requests.remove(&request).is_some()
                    {
                        send(client, status, body);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn show_transcript_file_menu(
        &mut self,
        scope: &TurnScope,
        file: FilePreview,
        position: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        self.show_transcript_menu(scope, MenuSource::Workspace(file), position, cx);
    }

    fn transcript_image_target(&self, card: &str, id: &str) -> Option<StoredImage> {
        let digest = id.strip_prefix("sha256:")?;
        let home = self.data_home.as_ref().ok()?;
        if card == RUNNING_STATUS_SEAT {
            let name = self
                .initial_draft
                .as_ref()
                .and_then(|draft| draft.image_name(id))
                .or_else(|| self.queue.steering_image_name(id))?;
            return StoredImage::new(home, id, name);
        }
        let image = |attachment: &MessageAttachment| match attachment {
            MessageAttachment::Image {
                digest: recorded,
                name,
                ..
            } if recorded == digest => StoredImage::new(home, id, name),
            _ => None,
        };
        match self.hosted_row(card)? {
            Row::Message(message) if card == format!("user:{}", message.hosted_text_id) => {
                message.attachments.iter().find_map(image)
            }
            Row::Message(message) => {
                let (message_id, index) = card.strip_prefix("assistant-image:")?.split_once(':')?;
                if message_id.parse::<u64>().ok()? != message.hosted_text_id {
                    return None;
                }
                image(message.attachments.get(index.parse::<usize>().ok()?)?)
            }
            Row::Tool(tool) if card.strip_prefix("tool:") == Some(tool.id.as_str()) => {
                image(&tool.image_attachment(id)?)
            }
            _ => None,
        }
    }

    fn draggable_image(&self, card: &str, node: u32) -> Option<&str> {
        let client = &self.react_tool_cards;
        let tree = if card.starts_with(PREVIEW_SEAT) || card.starts_with(DOCKED_SEAT) {
            &client
                .previews()
                .find_map(|preview| {
                    preview
                        .card
                        .as_ref()
                        .filter(|active| active.tree.seat.as_deref() == Some(card))
                })?
                .tree
        } else if card == RUNNING_STATUS_SEAT {
            client
                .running_status
                .as_ref()?
                .tree
                .children
                .iter()
                .find(|row| {
                    self.renders_echo(row) && row.find(|entry| entry.id == node).is_some()
                })?
        } else {
            &client.cards.get(card)?.tree
        };
        tree.find(|entry| entry.id == node)?
            .image
            .as_ref()
            .filter(|image| image.drag)
            .map(|image| image.source.as_str())
    }

    fn begin_image_drag(&mut self, card: &str, node: u32, position: Point<Pixels>) {
        if self.draggable_image(card, node).is_none() {
            return;
        }
        let client = &mut self.react_tool_cards;
        client.drag_ticket += 1;
        client.drag_gesture = Some(ImageDragGesture {
            ticket: client.drag_ticket,
            card: card.to_owned(),
            node,
            origin: position,
            requested: false,
        });
    }

    pub(super) fn track_hosted_image_drag(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                // The image can sit in an occluding portal. Follow the captured
                // window input after the image's own mouse-down hit test.
                let moving = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moving.update(cx, |this, _| {
                            if event.dragging() {
                                this.advance_image_drag(event.position);
                            } else {
                                this.react_tool_cards.drag_gesture = None;
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ =
                            owner.update(cx, |this, _| this.react_tool_cards.drag_gesture = None);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn advance_image_drag(&mut self, position: Point<Pixels>) {
        let client = &mut self.react_tool_cards;
        if let Some(gesture) = client
            .drag_gesture
            .as_mut()
            .filter(|gesture| !gesture.requested)
            && ((position.x - gesture.origin.x).abs() > px(5.)
                || (position.y - gesture.origin.y).abs() > px(5.))
        {
            gesture.requested = true;
            let (node, ticket) = (gesture.node, gesture.ticket);
            client.card_event(node, "dragStart", json!({"ticket":ticket}));
        }
    }

    fn image_drag_source(
        &self,
        gesture: &ImageDragGesture,
        source: &str,
    ) -> Option<ImageDragSource> {
        if self.draggable_image(&gesture.card, gesture.node) != Some(source) {
            return None;
        }
        if let Some(attachment) = source.strip_prefix("dshr-tool-image:") {
            return self
                .transcript_image_target(&gesture.card, attachment)
                .map(ImageDragSource::Attachment);
        }
        let (preview, image) = self.react_tool_cards.previews().find_map(|preview| {
            preview
                .images
                .iter()
                .find(|image| image.source == source)
                .map(|image| (preview, image))
        })?;
        Some(ImageDragSource::Preview {
            name: preview.absolute.file_name()?.to_string_lossy().into_owned(),
            bytes: image.original.clone(),
        })
    }

    fn start_image_drag(
        &mut self,
        serial: u64,
        request: u64,
        ticket: u64,
        source: &str,
        cx: &mut Context<Self>,
    ) {
        let reply = move |client: &ReactToolCards, started: bool| {
            client
                .client
                .reply(serial, request, json!({"started": started}));
        };
        let Some(gesture) = self
            .react_tool_cards
            .drag_gesture
            .take_if(|gesture| gesture.ticket == ticket && gesture.requested)
        else {
            reply(&self.react_tool_cards, true);
            return;
        };
        let Some(source) = self.image_drag_source(&gesture, source) else {
            reply(&self.react_tool_cards, false);
            return;
        };
        if self.react_tool_cards.active_drag.is_some() {
            reply(&self.react_tool_cards, false);
            return;
        }
        let cancel = Cancellation::default();
        let (send, result) = async_channel::bounded(1);
        let worker_cancel = cancel.clone();
        if std::thread::Builder::new()
            .name("dshr-image-drag".into())
            .spawn(move || {
                let result = if worker_cancel.is_cancelled() {
                    Ok(None)
                } else {
                    source.stage().and_then(|file| {
                        file.drag(&worker_cancel)
                            .map(|copied| copied.then_some(file))
                    })
                };
                let _ = send.send_blocking(result);
            })
            .is_err()
        {
            reply(&self.react_tool_cards, false);
            return;
        }
        self.react_tool_cards.active_drag = Some(cancel);
        cx.spawn(async move |owner, cx| {
            let result = result.recv().await;
            let started = result.as_ref().is_ok_and(|outcome| outcome.is_ok());
            let _ = owner.update(cx, |this, cx| {
                let client = &mut this.react_tool_cards;
                client.active_drag = None;
                if client.client.serial == serial {
                    reply(client, started);
                }
                if let Ok(Ok(Some(file))) = result {
                    // Some drop targets read CF_HDROP now and open its paths on a worker.
                    let timer = cx
                        .background_executor()
                        .timer(std::time::Duration::from_secs(30));
                    cx.background_executor()
                        .spawn(async move {
                            timer.await;
                            drop(file);
                        })
                        .detach();
                }
            });
        })
        .detach();
    }

    fn show_transcript_menu(
        &mut self,
        scope: &TurnScope,
        source: MenuSource,
        position: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.open_transcript_menu(scope, source.clone(), position, cx) else {
            return;
        };
        let client = &self.react_tool_cards;
        client.send(match source {
            MenuSource::Workspace(file) => {
                json!({"kind":"showFileMenu", "serial":client.client.serial, "menu":menu,
                "file":file})
            }
            MenuSource::Attachment(image) => {
                json!({"kind":"showFileMenu", "serial":client.client.serial, "menu":menu,
                "image":{"name":image.name}})
            }
        });
    }

    fn open_transcript_menu(
        &mut self,
        scope: &TurnScope,
        source: MenuSource,
        position: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if !self.is_turn_scope(scope) || self.closing {
            return None;
        }
        let client = &mut self.react_tool_cards;
        if !client
            .scope
            .as_ref()
            .is_some_and(|current| &current.session == scope)
        {
            return None;
        }
        if let Some(position) = position {
            client.file_menu.locate(position);
        }
        let menu = client.file_menu.open(source);
        client.file_menu_card = None;
        cx.notify();
        Some(menu)
    }

    fn request_file_menu_action(
        &mut self,
        scope: TurnScope,
        serial: u64,
        menu: u64,
        request: u64,
        action: FileRequest,
        cx: &mut Context<Self>,
    ) {
        let send = move |client: &ReactToolCards, response: Value| {
            client.client.reply(
                serial,
                request,
                json!({"ok": response["ok"], "value": response["value"]}),
            );
        };
        let Some(target) = self
            .react_tool_cards
            .file_menu
            .target
            .as_mut()
            .filter(|target| target.id == menu)
        else {
            send(&self.react_tool_cards, json!({"ok":false}));
            return;
        };
        if let Some(path) = action.claimed_path()
            && target.absolute.as_deref() != Some(path)
        {
            send(&self.react_tool_cards, json!({"ok":false}));
            return;
        }
        let source = target.source.clone();
        let absolute = target.absolute.clone();
        let cancel = target.cancel.clone();
        match action {
            FileRequest::CopyPath => {
                let MenuSource::Workspace(file) = source else {
                    send(&self.react_tool_cards, json!({"ok":false}));
                    return;
                };
                let path = absolute.unwrap_or_else(|| scope.0.join(&file.path));
                cx.write_to_clipboard(ClipboardItem::new_string(
                    path.to_string_lossy().into_owned(),
                ));
                send(&self.react_tool_cards, json!({"ok":true}));
                return;
            }
            FileRequest::Sidebar => {
                let MenuSource::Workspace(file) = source else {
                    send(&self.react_tool_cards, json!({"ok":false}));
                    return;
                };
                self.open_workspace_sidebar(&scope, file, cx);
                send(&self.react_tool_cards, json!({"ok":true}));
                return;
            }
            FileRequest::Float { address, line } => {
                let version = target.version.clone();
                let opened = match (source, absolute) {
                    (MenuSource::Workspace(file), Some(absolute)) => self.mount_preview(
                        &scope, menu, file, absolute, version, address, line, false, cx,
                    ),
                    _ => false,
                };
                send(&self.react_tool_cards, json!({"ok":opened}));
                return;
            }
            FileRequest::ReadPage { .. } | FileRequest::ReadPreviewImage => {
                send(&self.react_tool_cards, json!({"ok":false}));
                return;
            }
            FileRequest::CopyImage => {
                let Some(image) = target.clipboard_image.take() else {
                    send(&self.react_tool_cards, json!({"ok":false}));
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                send(&self.react_tool_cards, json!({"ok":true}));
                return;
            }
            FileRequest::Save { download } => {
                let bytes = target.bytes.take();
                let name = match &source {
                    MenuSource::Workspace(_) if bytes.is_some() => absolute
                        .as_ref()
                        .and_then(|path| path.file_name())
                        .and_then(|name| name.to_str()),
                    MenuSource::Attachment(image) => Some(image.name.as_str()),
                    _ => None,
                };
                let Some(name) = name else {
                    send(&self.react_tool_cards, json!({"ok":false}));
                    return;
                };
                let downloads = std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .map(|home| home.join("Downloads"))
                    .filter(|folder| folder.is_dir());
                let automatic = downloads
                    .as_ref()
                    .filter(|_| download)
                    .map(|folder| folder.join(name));
                let no_clobber = automatic.is_some();
                let picker = automatic.is_none().then(|| {
                    cx.prompt_for_new_path(downloads.as_deref().unwrap_or(&scope.0), Some(name))
                });
                cx.spawn(async move |owner, cx| {
                    let destination = if let Some(picker) = picker {
                        picker
                            .await
                            .unwrap_or(Ok(None))
                            .map_err(std::io::Error::other)
                    } else {
                        Ok(automatic)
                    };
                    let result = match destination {
                        Ok(Some(path)) if !cancel.is_cancelled() => {
                            cx.background_executor()
                                .spawn(async move {
                                    let bytes = match (source, bytes) {
                                        (MenuSource::Workspace(_), Some(bytes)) => bytes,
                                        (MenuSource::Attachment(image), _) => image.read()?,
                                        _ => {
                                            return Err(std::io::Error::other(
                                                "文件原始内容不可用",
                                            ));
                                        }
                                    };
                                    if cancel.is_cancelled() {
                                        return Ok(json!({"status":"cancelled"}));
                                    }
                                    react_file_menu::save(path, &bytes, no_clobber)
                                        .map(|path| json!({"status":"saved","path":path}))
                                })
                                .await
                        }
                        Ok(_) => Ok(json!({"status":"cancelled"})),
                        Err(error) => Err(error),
                    };
                    let _ = owner.update(cx, |this, _| {
                        if this.react_tool_cards.client.serial == serial {
                            send(
                                &this.react_tool_cards,
                                match result {
                                    Ok(value) => json!({"ok":true,"value":value}),
                                    Err(_) => json!({"ok":false}),
                                },
                            );
                        }
                    });
                })
                .detach();
                return;
            }
            _ => {}
        }
        let stat = matches!(action, FileRequest::Stat);
        let task = match source {
            MenuSource::Attachment(image) if matches!(action, FileRequest::ReadClipboardImage) => {
                cx.background_executor().spawn(async move {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    react_file_menu::clipboard_png(image.read().ok()?)
                        .ok()
                        .map(FileReply::ClipboardImage)
                })
            }
            MenuSource::Workspace(file) => {
                let Some(task) = self.run_file_request(scope.1, file, absolute, cancel, action, cx)
                else {
                    send(&self.react_tool_cards, json!({"ok":false}));
                    return;
                };
                task
            }
            _ => {
                send(&self.react_tool_cards, json!({"ok":false}));
                return;
            }
        };
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |this, _| {
                let client = &mut this.react_tool_cards;
                if client.client.serial != serial {
                    return;
                }
                let response = match (
                    client
                        .file_menu
                        .target
                        .as_mut()
                        .filter(|target| target.id == menu),
                    result,
                ) {
                    (Some(target), Some(FileReply::Bytes(bytes))) => {
                        let encoded = STANDARD.encode(&bytes);
                        target.bytes = Some(bytes);
                        json!({"ok":true,"value":encoded})
                    }
                    (Some(target), Some(FileReply::ClipboardImage(bytes))) => {
                        let encoded = STANDARD.encode(&bytes);
                        target.clipboard_image = Some(Image::from_bytes(ImageFormat::Png, bytes));
                        json!({"ok":true,"value":encoded})
                    }
                    (Some(target), Some(FileReply::Result(value))) => {
                        if stat && value["ok"] == true {
                            target.absolute = value["value"]["absolutePath"]
                                .as_str()
                                .map(PathBuf::from)
                                .filter(|path| path.is_absolute());
                            target.version = value["value"]["version"].as_str().map(str::to_owned);
                        }
                        value
                    }
                    _ => json!({"ok":false}),
                };
                send(client, response);
            });
        })
        .detach();
    }

    fn run_file_request(
        &mut self,
        session: String,
        file: FilePreview,
        absolute: Option<PathBuf>,
        cancel: Cancellation,
        action: FileRequest,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<FileReply>>> {
        use super::react_file_menu::workspace_read;
        let (workspace, selected) = self.selected_scope()?;
        if session != selected || self.closing {
            return None;
        }
        let home = self.data_home.as_ref().ok()?.clone();
        Some(cx.background_executor().spawn(async move {
            workspace_read::execute(
                action,
                &home,
                &workspace,
                &file.path,
                absolute.as_deref(),
                &cancel,
            )
            .ok()
        }))
    }

    fn request_skill_catalog(
        &mut self,
        session: String,
        serial: u64,
        request: u64,
        cx: &mut Context<Self>,
    ) {
        let worker = self.react_tool_cards.client.worker.clone();
        let work = self
            .ui_preferences
            .skill_client
            .then(|| {
                let (workspace, id) = self.selected_scope()?;
                if id != session || self.closing {
                    return None;
                }
                let home = self.data_home.as_ref().ok()?.clone();
                let preset = self.command_preset().map(str::to_owned);
                let current = self.working_directory.clone();
                let locked = self.agent_preset_locked;
                Some(cx.background_executor().spawn(async move {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()?;
                    let rows = runtime
                        .block_on(crate::input_catalog::skills(
                            &home,
                            preset.as_deref(),
                            locked,
                            &workspace,
                            current.as_deref(),
                            &session,
                        ))
                        .ok()?;
                    Some(json!({"ok":true,"value":{"skills":rows}}))
                }))
            })
            .flatten();
        cx.background_executor()
            .spawn(async move {
                let result = match work {
                    Some(work) => work.await,
                    None => None,
                }
                .unwrap_or_else(|| {
                    json!({"ok":false,"error":{
                "code":"gateway/service-unavailable","message":"无法读取当前会话的技能目录。"}})
                });
                if let Some(worker) = worker {
                    let _ = worker.try_send(request_reply(serial, request, result));
                }
            })
            .detach();
    }

    fn open_selected_preview(
        &mut self,
        scope: TurnScope,
        serial: u64,
        address: String,
        line: Option<u64>,
        docked: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut file) = FilePreview::session_resource(&address, &scope.1) else {
            return;
        };
        file.line = line;
        let is_native_md = docked && file.is_markdown();
        if docked && !is_native_md {
            // Finalize client.scope and client.client.serial before storing dock.pending
            // so blank/cold sessions do not increment serial and wipe pending immediately.
            self.sync_tool_cards(cx);
        }
        let serial = if docked {
            self.react_tool_cards.client.serial
        } else {
            serial
        };
        let cancel = Cancellation::default();
        let Some(task) = self.run_file_request(
            scope.1.clone(),
            file.clone(),
            None,
            cancel.clone(),
            FileRequest::Stat,
            cx,
        ) else {
            return;
        };
        let client = &mut self.react_tool_cards;
        let ticket = client.file_menu.next_request();
        let pending = if docked {
            &mut client.dock.pending
        } else {
            &mut client.skill_preview
        };
        if let Some((_, previous)) = pending.replace((ticket, cancel)) {
            previous.cancel();
        }
        if is_native_md {
            cx.notify();
        } else {
            self.sync_tool_cards(cx);
            cx.notify();
        }
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.is_turn_scope(&scope) || this.react_tool_cards.client.serial != serial {
                    return;
                }
                let client = &mut this.react_tool_cards;
                let pending = if docked {
                    &mut client.dock.pending
                } else {
                    &mut client.skill_preview
                };
                if pending.take_if(|(id, _)| *id == ticket).is_none() {
                    return;
                }
                if docked {
                    if !this.can_open_session_plugins()
                        || this.embedded_plugin_page.is_some()
                        || this.workspace_state.flags(&scope.1).archived
                    {
                        return;
                    }
                } else if !this.ui_preferences.skill_client {
                    return;
                }
                if let Some(FileReply::Result(value)) = result
                    && value["ok"] == true
                    && let Some(absolute) = value["value"]["absolutePath"]
                        .as_str()
                        .map(PathBuf::from)
                        .filter(|path| path.is_absolute())
                {
                    let version = value["value"]["version"].as_str().map(str::to_owned);
                    if this.mount_preview(
                        &scope, ticket, file, absolute, version, address, line, docked, cx,
                    ) {
                        return;
                    }
                }
                this.status = Some(
                    if docked {
                        "无法打开该文件。"
                    } else {
                        "无法打开技能说明。"
                    }
                    .into(),
                );
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_preview(
        &mut self,
        scope: &TurnScope,
        id: u64,
        file: FilePreview,
        absolute: PathBuf,
        version: Option<String>,
        address: String,
        line: Option<u64>,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = FilePreview::session_resource(&address, &scope.1) else {
            return false;
        };
        let target = scope.0.join(target.path);
        if file.line != line || (target != scope.0.join(&file.path) && target != absolute) {
            return false;
        }
        if docked
            && file.is_markdown()
            && let Ok(home) = self.data_home.as_ref().cloned()
        {
            let cancel = Cancellation::default();
            let resources = Some(SessionResourceTarget::from_scope(
                cx.weak_entity(),
                scope.clone(),
            ));
            let font_size = f32::from(self.ui_preferences.conversation_font_size);
            let view = cx.new(|cx| {
                super::native_markdown_view::NativeMarkdownView::new(
                    home,
                    scope.clone(),
                    file.clone(),
                    absolute.clone(),
                    version,
                    resources,
                    font_size,
                    cancel.clone(),
                    cx,
                )
            });
            self.hide_docked_file();
            self.child_panel = None;
            self.embedded_sidebar.update(cx, |view, _| view.hide(false));
            let client = &mut self.react_tool_cards;
            client.dock.tabs.retain(|tab| tab.path != file.path);
            client.dock.tabs.push(file.clone());
            client.dock.file = Some(DocumentPreview {
                id,
                file,
                absolute,
                cancel,
                focus: cx.focus_handle(),
                focus_pending: Rc::new(Cell::new(true)),
                card: None,
                native_markdown: Some(view),
                images: Vec::new(),
                pages: Default::default(),
                panel: FloatingPanel::default(),
                scroll: ScrollHandle::new(),
                scroll_geometry: Rc::default(),
                line_bounds: PopupAnchor::default(),
                line_located: Rc::default(),
            });
            cx.notify();
            return true;
        }
        let client = &mut self.react_tool_cards;
        if client.client.worker.is_none() {
            client.dock.deferred_preview = Some(review::DeferredPreview {
                scope: scope.clone(),
                id,
                file,
                absolute,
                version,
                address,
                line,
                docked,
            });
            self.sync_tool_cards(cx);
            return true;
        }
        if !docked && let Some((_, cancel)) = client.skill_preview.take() {
            cancel.cancel();
        }
        if !client.send(json!({"kind":"showFilePreview", "serial":client.client.serial, "preview":id, "docked":docked,
            "file":file, "address":address, "absolute":absolute, "version":version, "paged":file.page_format().is_some(), "workbook":file.workbook_format()}))
        {
            return false;
        }
        let target = if docked {
            self.child_panel = None;
            self.embedded_sidebar.update(cx, |view, _| view.hide(false));
            client.dock.tabs.retain(|tab| tab.path != file.path);
            client.dock.tabs.push(file.clone());
            &mut client.dock.file
        } else {
            &mut client.file_preview
        };
        *target = Some(DocumentPreview {
            id,
            file,
            absolute,
            cancel: Cancellation::default(),
            focus: cx.focus_handle(),
            focus_pending: Rc::new(Cell::new(true)),
            card: None,
            native_markdown: None,
            images: Vec::new(),
            pages: Default::default(),
            panel: FloatingPanel::default(),
            scroll: ScrollHandle::new(),
            scroll_geometry: Rc::default(),
            line_bounds: PopupAnchor::default(),
            line_located: Rc::default(),
        });
        cx.notify();
        true
    }

    fn close_floating_file(&mut self, cx: &mut Context<Self>) {
        let client = &mut self.react_tool_cards;
        if let Some((_, cancel)) = client.skill_preview.take() {
            cancel.cancel();
        }
        if client.file_preview.take().is_some() {
            client.send(json!({"kind":"closeFilePreview", "serial":client.client.serial}));
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn request_preview_file(
        &mut self,
        scope: &TurnScope,
        serial: u64,
        preview: u64,
        request: u64,
        action: Option<FileRequest>,
        page: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let send = move |client: &ReactToolCards, result: Value| {
            client.client.reply(serial, request, result);
        };
        let client = &self.react_tool_cards;
        let Some(target) = client.previews().find(|target| target.id == preview) else {
            return;
        };
        let (file, absolute, cancel) = (
            target.file.clone(),
            target.absolute.clone(),
            target.cancel.clone(),
        );
        let Some(action) = action else {
            send(client, Value::Null);
            return;
        };
        let pages = page.and_then(|index| {
            Some((
                index,
                file.page_format()?,
                target.pages.clone(),
                self.data_home.as_ref().ok()?.clone(),
            ))
        });
        if page.is_some() && pages.is_none()
            || page.is_none()
                && matches!(action, FileRequest::Read)
                && file.workbook_format().is_none()
        {
            send(client, Value::Null);
            return;
        }
        let task = self.run_file_request(
            scope.1.clone(),
            file,
            Some(absolute),
            cancel.clone(),
            action,
            cx,
        );
        let Some(task) = task else {
            send(&self.react_tool_cards, Value::Null);
            return;
        };
        cx.spawn(async move |owner, cx| {
            let result = match (task.await, pages) {
                (Some(FileReply::Bytes(bytes)), Some((index, format, cache, home))) => cx
                    .background_executor()
                    .spawn(async move { cache.page(home, format, &bytes, index, &cancel).ok() })
                    .await
                    .or_else(|| {
                        Some(FileReply::Result(json!({"ok":false,"error":{
                    "message":"无法渲染此页，请检查文档是否损坏或需要密码。"}})))
                    }),
                (Some(FileReply::Bytes(bytes)), None) if bytes.len() <= 16 * 1024 * 1024 => {
                    cx.background_executor()
                        .spawn(async move {
                            Some(FileReply::Result(
                                json!({"ok":true, "value":{"data":STANDARD.encode(bytes)}}),
                            ))
                        })
                        .await
                }
                (other, _) => other,
            };
            let _ = owner.update(cx, |this, _| {
                let client = &mut this.react_tool_cards;
                if client.client.serial == serial
                    && let Some(active) = client.preview_mut(preview)
                {
                    let response = match result {
                        Some(FileReply::Result(result)) => result,
                        Some(FileReply::PreviewImage { mut result, image }) => {
                            let source = format!("dshr-preview-image:{preview}:{request}");
                            if let Some((image, original)) = image {
                                if active.images.len() == 2 {
                                    active.images.remove(0);
                                }
                                active.images.push(PreviewImage {
                                    source: source.clone(),
                                    display: Arc::new(image),
                                    original,
                                });
                            }
                            result["value"]["source"] = source.into();
                            result
                        }
                        _ => Value::Null,
                    };
                    send(client, response);
                }
            });
        })
        .detach();
    }

    fn hosted_tool(&self, key: &str) -> Option<&ToolRow> {
        match self.hosted_row(key)? {
            Row::Tool(tool) if key.strip_prefix("tool:") == Some(tool.id.as_str()) => Some(tool),
            _ => None,
        }
    }

    pub(super) fn can_quote_transcript(&self) -> bool {
        self.react_tool_cards.client.worker.is_some()
            && self.ui_preferences.message_quotes
            && self.composer_enabled()
            && !self.composer_submission_pending()
            && !self.closing
    }

    #[cfg(test)]
    pub(super) fn set_quote_test_transport(&mut self, worker: Sender<Value>) {
        self.react_tool_cards.client.worker = Some(worker);
        self.ui_preferences.message_quotes = true;
    }

    pub(super) fn begin_transcript_quote(
        &mut self,
        source: u64,
        at: TextPosition,
        cx: &mut Context<Self>,
    ) {
        if !self.can_quote_transcript() {
            return;
        }
        self.clear_transcript_quote();
        self.react_tool_cards.quote_selection = Some(Selection {
            source,
            start: at,
            end: at,
            dragging: true,
        });
        cx.notify();
    }

    pub(super) fn extend_transcript_quote(
        &mut self,
        source: u64,
        at: TextPosition,
        cx: &mut Context<Self>,
    ) {
        if let Some(selection) = self.react_tool_cards.quote_selection.as_mut()
            && selection.source == source
            && selection.dragging
            && selection.end != at
        {
            selection.end = at;
            cx.notify();
        }
    }

    pub(super) fn finish_transcript_quote(
        &mut self,
        source: u64,
        at: Point<Pixels>,
        excerpt: impl FnOnce(&Selection) -> String,
        cx: &mut Context<Self>,
    ) {
        let client = &mut self.react_tool_cards;
        let Some(selection) = client
            .quote_selection
            .as_mut()
            .filter(|selection| selection.source == source && selection.dragging)
        else {
            return;
        };
        selection.dragging = false;
        let text = excerpt(selection).replace("\r\n", "\n").replace('\r', "\n");
        if text.trim().is_empty() {
            return;
        }
        client.quote_ticket += 1;
        client
            .quote_anchor
            .set(Some(gpui::Bounds::new(at, gpui::size(px(1.), px(1.)))));
        client.send(json!({"kind":"quoteSelection", "serial":client.client.serial, "selection":client.quote_ticket, "text":text}));
        client.quote_text = Some(text);
        cx.notify();
    }

    pub(super) fn transcript_quote_range(
        &self,
        source: u64,
        block: usize,
        len: usize,
    ) -> Option<Range<usize>> {
        let selection = self
            .react_tool_cards
            .quote_selection
            .as_ref()
            .filter(|selection| selection.source == source)?;
        selection.range(block, len)
    }

    pub(super) fn transcript_quote_dragged(&self, source: u64) -> bool {
        self.react_tool_cards
            .quote_selection
            .as_ref()
            .is_some_and(|selection| selection.source == source && selection.start != selection.end)
    }

    fn clear_transcript_quote(&mut self) {
        let client = &mut self.react_tool_cards;
        client.quote_selection = None;
        if client.quote_text.take().is_some() || client.quote_card.take().is_some() {
            client.quote_card = None;
            client.send(json!({"kind":"quoteClear", "serial":client.client.serial}));
        }
    }

    fn hosted_row(&self, key: &str) -> Option<&Row> {
        let index = self
            .react_tool_cards
            .requests
            .borrow()
            .cards
            .get(key)?
            .index;
        self.messages.get(index)
    }

    fn hosted_reply(&self, key: &str) -> Option<&Message> {
        match self.hosted_row(key)? {
            Row::Message(message) if key == format!("reply:{}", message.hosted_text_id) => {
                Some(message)
            }
            _ => None,
        }
    }

    pub(super) fn react_tool_portals(
        &self,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let client = &self.react_tool_cards;
        let owner = cx.entity();
        client
            .cards
            .values()
            .chain(self.visible_review_card())
            .chain(client.running_status.iter())
            .chain(client.statistics.iter())
            .chain(client.quote_card.iter())
            .chain(client.file_menu_card.iter())
            .chain(client.file_drag_card.iter())
            .filter_map(|card| {
                if !card.has_portal {
                    return None;
                }
                let portal = if card.tree.seat.as_deref() == Some(RUNNING_STATUS_SEAT) {
                    card.tree
                        .children
                        .iter()
                        .filter(|row| self.renders_echo(row))
                        .find_map(|row| row.find(|node| node.portal))
                } else {
                    card.tree.find(|node| node.portal)
                }?;
                if let Some(name) = &portal.style.position_anchor {
                    let quote = name == QUOTE_SEAT;
                    let anchor = if name == QUOTE_SEAT {
                        client.quote_anchor.clone()
                    } else if name == react_file_menu::SEAT {
                        client.file_menu.anchor.clone()
                    } else {
                        card.anchors.get(name)?.clone()
                    };
                    let serial = client.client.serial;
                    return anchored_portal_at(
                        &owner,
                        anchor,
                        render_node(card, portal, true, self, &owner, cx, None),
                        if name.starts_with("presented-apps:")
                            || name == "review-selector"
                            || name == react_file_menu::SEAT
                        {
                            PortalPlacement::Below
                        } else {
                            PortalPlacement::Above
                        },
                        move |this| {
                            if this.react_tool_cards.client.serial == serial {
                                if quote {
                                    this.clear_transcript_quote();
                                } else {
                                    this.react_tool_cards
                                        .send(json!({"kind":"outside", "serial":serial}));
                                }
                            }
                        },
                    );
                }
                Some(
                    deferred(render_node(card, portal, true, self, &owner, cx, None))
                        .with_priority(4)
                        .into_any_element(),
                )
            })
            .chain(self.render_floating_file(viewport, cx))
            .chain(self.render_feedback(cx))
            .collect()
    }

    pub(super) fn hosted_feedback_visible(&self) -> bool {
        self.react_tool_cards.feedback_dialog().is_some()
    }

    fn render_feedback(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let client = &self.react_tool_cards;
        let Some(card) = &client.feedback_card else {
            return Vec::new();
        };
        let owner = cx.entity();
        let mut portals = Vec::new();
        if let Some(dialog) = client.feedback_dialog() {
            let mut overlay =
                modal_overlay(render_node(card, dialog, true, self, &owner, cx, None));
            if client.feedback_focus.get()
                && let Some(input) = &client.feedback_input
            {
                let focus = input.state.read(cx).focus_handle_ref().clone();
                let pending = client.feedback_focus.clone();
                let serial = client.client.serial;
                let owner = owner.downgrade();
                overlay = overlay.child(
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, _| {
                            if pending.replace(false) {
                                let focus = focus.clone();
                                let owner = owner.clone();
                                window.on_next_frame(move |window, cx| {
                                    if owner
                                        .read_with(cx, |this, _| {
                                            this.react_tool_cards.client.serial == serial
                                                && this.hosted_feedback_visible()
                                        })
                                        .unwrap_or(false)
                                    {
                                        FloatingPanel::focus(window, &focus);
                                    }
                                });
                            }
                        },
                    )
                    .absolute()
                    .size_0(),
                );
            }
            portals.push(deferred(overlay).with_priority(6).into_any_element());
        }
        if let Some(toast) = card
            .tree
            .find(|node| node.portal && node.dom_role.as_deref() == Some("alert"))
        {
            portals.push(
                deferred(
                    div()
                        .absolute()
                        .bottom(px(28.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(render_node(card, toast, true, self, &owner, cx, None)),
                )
                .with_priority(7)
                .into_any_element(),
            );
        }
        portals
    }

    pub(super) fn floating_file_visible(&self) -> bool {
        self.react_tool_cards
            .file_preview
            .as_ref()
            .and_then(|preview| preview.card.as_ref())
            .is_some()
    }

    fn render_floating_file(
        &self,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.react_tool_cards.file_preview.as_ref()?;
        let card = preview.card.as_ref()?;
        let portal = card.tree.find(|node| node.portal)?;
        self.render_document(preview, card, portal, Some(viewport), 0, cx)
    }

    fn render_document(
        &self,
        preview: &DocumentPreview,
        card: &Card,
        body: &Node,
        viewport: Option<Size<Pixels>>,
        slot_id: u32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let panel = div()
            .id(gpui::SharedString::from(format!(
                "document-preview:{}:{slot_id}",
                preview.id
            )))
            .when_some(viewport, |panel, size| {
                let bounds = preview.panel.bounds(size);
                panel
                    .absolute()
                    .top(bounds.origin.y)
                    .left(bounds.origin.x)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
            })
            .when(viewport.is_none(), |panel| {
                panel
                    .relative()
                    .flex()
                    .flex_col()
                    .w_full()
                    .h_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
            })
            .occlude()
            .track_focus(&preview.focus)
            .child(render_node(
                card,
                body,
                viewport.is_some(),
                self,
                &cx.entity(),
                cx,
                None,
            ))
            .when(viewport.is_some(), |panel| {
                panel.child(preview.panel.track_drag())
            });
        let panel = if preview.focus_pending.get() {
            let focus = preview.focus.clone();
            let pending = preview.focus_pending.clone();
            let id = preview.id;
            let owner = cx.weak_entity();
            panel.child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        if pending.replace(false) {
                            let focus = focus.clone();
                            let owner = owner.clone();
                            window.on_next_frame(move |window, cx| {
                                if owner
                                    .read_with(cx, |view, _| {
                                        view.react_tool_cards
                                            .previews()
                                            .any(|preview| preview.id == id)
                                    })
                                    .unwrap_or(false)
                                {
                                    FloatingPanel::focus(window, &focus);
                                }
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        } else {
            panel
        };
        let panel = if let Some(body) = card
            .tree
            .find(|node| node.zoom_scroll)
            .or_else(|| card.tree.find(|node| node.preview_body))
        {
            let scroll = preview.scroll.clone();
            let located = preview.line_located.clone();
            let target = preview.line_bounds.clone();
            let worker = self.react_tool_cards.client.worker.clone();
            let serial = self.react_tool_cards.client.serial;
            let geometry = preview.scroll_geometry.clone();
            let id = body.id;
            let is_zoom_scroll = body.zoom_scroll;
            panel.child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        let viewport = scroll.bounds();
                        if viewport.size.height <= px(0.) {
                            return;
                        }
                        let offset = scroll.offset();
                        let extent = viewport.size + scroll.max_offset();
                        let measured = DocumentGeometry {
                            id,
                            x: viewport.origin.x.into(),
                            y: viewport.origin.y.into(),
                            left: (-offset.x).into(),
                            top: (-offset.y).into(),
                            width: extent.width.into(),
                            height: extent.height.into(),
                            viewport: viewport.size.width.into(),
                            viewport_height: viewport.size.height.into(),
                        };
                        if should_send_document_geometry(geometry.get(), measured, is_zoom_scroll)
                            && let Some(worker) = &worker
                        {
                            let mut message = json!(measured);
                            message["kind"] = "event".into();
                            message["serial"] = serial.into();
                            message["event"] = "geometry".into();
                            if worker.try_send(message).is_ok() {
                                geometry.set(Some(measured));
                            }
                        }
                        if !located.get()
                            && let Some(bounds) = target.get()
                        {
                            let current = scroll.offset();
                            let offset = preview_line_offset(current, viewport, bounds);
                            located.set(true);
                            let scroll = scroll.clone();
                            window.on_next_frame(move |window, _| {
                                scroll.set_offset(offset);
                                window.refresh();
                            });
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        } else {
            panel
        };
        Some(if viewport.is_some() {
            deferred(panel).with_priority(3).into_any_element()
        } else {
            panel.into_any_element()
        })
    }

    pub(super) fn react_tool_keyboard(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.key != "escape" {
            return false;
        }
        let client = &self.react_tool_cards;
        if let Some(dialog) = client.feedback_dialog() {
            if !client
                .feedback_input
                .as_ref()
                .is_some_and(|input| composing(&input.state, window, cx))
            {
                client.card_event(dialog.id, "key", json!({"key":"Escape"}));
                cx.stop_propagation();
                return true;
            }
            return false;
        }
        if client.file_menu_card.is_none() && client.quote_card.is_some() {
            client.send(json!({"kind":"quoteEscape", "serial":client.client.serial}));
            cx.stop_propagation();
            return true;
        }
        let Some(dialog) = client
            .file_menu_card
            .iter()
            .chain(client.cards.values())
            .chain(self.visible_review_card())
            .chain(client.statistics.iter())
            .find_map(|card| card.tree.find(|node| node.portal))
        else {
            if client.file_preview.is_some() {
                self.close_floating_file(cx);
                cx.stop_propagation();
                return true;
            }
            return false;
        };
        self.react_tool_cards
            .card_event(dialog.id, "key", json!({"key":"Escape"}));
        cx.stop_propagation();
        true
    }

    pub(super) fn react_statistics(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let card = self.react_tool_cards.statistics.as_ref()?;
        Some(render_node(
            card,
            &card.tree,
            false,
            self,
            &cx.entity(),
            cx,
            None,
        ))
    }

    pub(super) fn react_turn_rail(
        &self,
        active: Option<u64>,
        height: f32,
        preview_width: f32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let client = &self.react_tool_cards;
        if client.client.error.is_some() || client.scope.is_none() {
            return None;
        }
        let entries = self.messages.outline.entries();
        let busy = self.messages.outline.active_turn();
        let mut sent = client.navigation_snapshot.borrow_mut();
        if !sent.as_ref().is_some_and(|snapshot| {
            snapshot.items == entries && snapshot.active == active && snapshot.busy == busy
                && snapshot.height == height && snapshot.preview_width == preview_width
        }) && client.send(json!({"kind":"upsert", "serial":client.client.serial, "card":{"key":"navigation",
            "navigation":{"items":entries, "active":active, "busy":busy, "height":height, "previewWidth":preview_width}
        }}))
        {
            *sent = Some(NavigationSnapshot { items: entries.to_vec(), active, busy, height, preview_width });
        }
        let card = client.navigation.as_ref()?;
        let owner = cx.entity();
        let serial = client.client.serial;
        Some(div().w(px(28.)).h(px(height))
            .on_scroll_wheel(hosted_listener(&owner, move |this, event: &gpui::ScrollWheelEvent, _, cx| {
                let client = &this.react_tool_cards;
                if client.client.serial == serial && (this.messages.outline.entries().len() as f32 * 10. + 2.) > height {
                    let delta = -f32::from(event.delta.pixel_delta(px(12.)).y);
                    if delta != 0. {
                        client.send(json!({"kind":"navigationScroll", "serial":serial, "delta":delta}));
                        cx.stop_propagation();
                    }
                }
            })).child(render_node(card, &card.tree, false, self, &owner, cx, None)).into_any_element())
    }
}

fn preview_line_offset(
    current: Point<Pixels>,
    viewport: gpui::Bounds<Pixels>,
    row: gpui::Bounds<Pixels>,
) -> Point<Pixels> {
    gpui::point(
        current.x,
        (current.y - row.top() + viewport.top() + px(12.)).min(px(0.)),
    )
}

#[cfg(test)]
#[test]
fn floating_preview_places_the_requested_line_inside_the_scroller() {
    use gpui::{Bounds, point, size};
    let viewport = Bounds::new(point(px(24.), px(70.)), size(px(400.), px(300.)));
    let row = Bounds::new(point(px(24.), px(500.)), size(px(390.), px(24.)));
    assert_eq!(
        preview_line_offset(point(px(-8.), px(-10.)), viewport, row),
        point(px(-8.), px(-428.))
    );
    assert_eq!(
        preview_line_offset(Point::default(), viewport, viewport),
        Point::default()
    );
}

#[cfg(test)]
#[test]
fn contiguous_ranges_merge_and_bound_batch_splices() {
    assert_eq!(
        contiguous_ranges(vec![5, 2, 3, 2, 4, 8, 12], 10),
        vec![2..6, 8..9]
    );
    assert!(contiguous_ranges(vec![10, 11], 10).is_empty());
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn native_transcript_appearance_keeps_client_requests_until_session_switch() -> std::io::Result<()>
{
    use rok_ui::prelude::Theme;

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            this.sync_tool_cards(cx);
            let show = receive.try_recv().expect("missing transcript show");
            assert_eq!(show["kind"], "show");
            let serial = this.react_tool_cards.client.serial;
            let dark = show["dark"].as_bool().unwrap();
            let mut appearance = show["theme"].clone();
            while receive.try_recv().is_ok() {}

            let (request, result) = async_channel::bounded(1);
            this.react_tool_cards
                .cordis_client_requests
                .insert(42, request);
            Theme::toggle_mode(cx);
            this.sync_tool_cards(cx);
            appearance["dark"] = json!(!dark);
            assert_eq!(
                receive.try_recv().expect("missing transcript appearance"),
                json!({"kind":"appearance", "serial":serial, "dark":!dark, "theme":appearance})
            );
            assert!(!result.is_closed());
            this.ui_preferences.conversation_font_size = 18;
            this.sync_tool_cards(cx);
            appearance["fontSize"] = json!(18);
            assert_eq!(
                receive.try_recv().expect("missing transcript font size"),
                json!({"kind":"appearance", "serial":serial, "dark":!dark, "theme":appearance})
            );
            assert!(!result.is_closed());

            this.session = Ok("neighbor".into());
            this.sync_tool_cards(cx);
            let switched = receive.try_recv().expect("missing replacement transcript");
            assert_eq!(switched["kind"], "show");
            assert_eq!(switched["serial"], serial + 1);
            assert_eq!(switched["session"], "neighbor");
            assert_eq!(switched["dark"], !dark);
            assert_eq!(switched["theme"]["fontSize"], 18);
            assert!(result.is_closed());
        });
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn native_transcript_publishes_only_its_current_session_status() -> std::io::Result<()> {
    use super::{ApprovalPrompt, TurnUpdate, TurnWorker};
    use crate::compatibility_journal::TurnJournal;
    use dshr_agent_core::{InteractiveInput, PlanReviewRequest, QuestionRequest, TurnOutlineEvent};

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop =
            app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            let next = |kind| loop {
                let message = receive.try_recv().expect("missing transcript status");
                if message["kind"] == kind {
                    break message;
                }
            };
            this.sync_tool_cards(cx);
            let shown = next("show");
            assert_eq!(
                shown["sessionStatus"],
                json!({"running":false,"pendingInteraction":null,
                "blank":true,"promptAttempted":false,"awaitingFirstTurn":false})
            );
            let serial = shown["serial"].as_u64().unwrap();

            let (_finish, completion) = async_channel::bounded(1);
            this.activate_worker(
                TurnWorker {
                    cancellation: Cancellation::default(),
                    input: InteractiveInput::default(),
                    journal: TurnJournal::new(),
                    completion,
                },
                true,
            );
            this.react_tool_cards
                .note_session_prompt(this.selected_scope().unwrap());
            this.sync_tool_cards(cx);
            assert_eq!(
                next("sessionStatus"),
                json!({"kind":"sessionStatus", "serial":serial,
                "status":{"running":true,"pendingInteraction":null,
                    "blank":false,"promptAttempted":true,"awaitingFirstTurn":true}})
            );

            let started = TurnOutlineEvent::capture(
                &json!({"type":"turn/start","seq":1,"time":10,"data":{"turn":1}}),
            )
            .unwrap();
            this.apply(TurnUpdate::Outline(started), cx);
            this.sync_tool_cards(cx);
            let active = next("sessionStatus");
            assert_eq!(active["status"]["promptAttempted"], true);
            assert_eq!(active["status"]["awaitingFirstTurn"], false);

            let (reply, _decision) = std::sync::mpsc::channel();
            this.approval = Some(ApprovalPrompt {
                id: "permit-1".into(),
                tool: "fixture".into(),
                call_id: "invocation".into(),
                path: workspace.join("sample.txt"),
                justification: "fixture".into(),
                command: None,
                mode: "read",
                reply,
            });
            this.sync_tool_cards(cx);
            assert_eq!(
                next("sessionStatus"),
                json!({"kind":"sessionStatus", "serial":serial,
                "status":{"running":true,"pendingInteraction":{"kind":"approval","key":"permit-1"},
                    "blank":false,"promptAttempted":true,"awaitingFirstTurn":false}})
            );

            this.restore_continued_questions(
                vec![QuestionRequest {
                    call_id: "ask-1".into(),
                    questions: Vec::new(),
                    remaining_ms: None,
                    keyed: true,
                }],
                cx,
            );
            this.sync_tool_cards(cx);
            assert_eq!(
                next("sessionStatus")["status"]["pendingInteraction"],
                json!({"kind":"question","key":"ask-1"})
            );

            let (reply, _decision) = std::sync::mpsc::channel();
            this.receive_plan_review(
                PlanReviewRequest {
                    call_id: "plan-1".into(),
                    plan: "fixture".into(),
                },
                reply,
            );
            this.sync_tool_cards(cx);
            assert_eq!(
                next("sessionStatus")["status"]["pendingInteraction"],
                json!({"kind":"plan-review","key":"plan-1"})
            );
            drop(this.close_plan_review(None));
            this.sync_tool_cards(cx);
            assert_eq!(
                next("sessionStatus")["status"]["pendingInteraction"],
                json!({"kind":"question","key":"ask-1"})
            );

            this.suspend_selected_turn(cx);
            this.session = Ok("neighbor".into());
            this.sync_tool_cards(cx);
            let switched = next("show");
            assert_eq!(switched["serial"], serial + 1);
            assert_eq!(switched["session"], "neighbor");
            assert_eq!(
                switched["sessionStatus"],
                json!({"running":false,"pendingInteraction":null,
                "blank":true,"promptAttempted":false,"awaitingFirstTurn":false})
            );
        });
        app.quit();
    });
    Ok(())
}

pub(super) fn render_card(
    source: CardSource<'_>,
    index: usize,
    owner: &Entity<Conversation>,
    cx: &App,
) -> AnyElement {
    let view = owner.read(cx);
    let client = &view.react_tool_cards;
    let key = source.key();
    let optional_tail = matches!(
        source,
        CardSource::ScheduleCreated { .. } | CardSource::SubmittedPlans { .. }
    );
    let command_input = matches!(source, CardSource::GoalCommandInput { .. });
    let fingerprint = client.request(&key, source, index, view);
    let frame = client.cached_card(&key, &fingerprint);
    if optional_tail && frame.is_some_and(|(card, _)| card.tree.children.is_empty()) {
        return div().into_any_element();
    }
    let cached_height = frame
        .is_none()
        .then(|| client.measured_heights.borrow().get(&key).copied())
        .flatten();
    div()
        .w_full()
        .min_w_0()
        .when(command_input, |row| {
            row.px(px(super::TRANSCRIPT_ROW_PADDING)).py_3()
        })
        .when(!command_input, |row| row.px_2().py_1())
        .child(match frame {
            Some((card, live)) => {
                let heights = Rc::clone(&client.measured_heights);
                let measure_key = key.clone();
                div()
                    .relative()
                    .w_full()
                    .min_w_0()
                    .child(render_node_with_live(
                        card, &card.tree, false, live, true, view, owner, cx, None,
                    ))
                    .child(div().absolute().inset_0().child(canvas(
                        move |bounds, _, _| {
                            if bounds.size.height > px(0.) {
                                heights
                                    .borrow_mut()
                                    .insert(measure_key.clone(), bounds.size.height);
                            }
                        },
                        |_, (), _, _| {},
                    )))
                    .into_any_element()
            }
            None => match client.client.error.as_ref() {
                Some(error) => {
                    let summary = error.lines().next().unwrap_or(error);
                    div()
                        .h(cached_height.unwrap_or(px(28.)))
                        .overflow_hidden()
                        .text_sm()
                        .text_color(cx.theme().colors.muted_foreground)
                        .child(format!("会话卡片加载失败 · {summary}"))
                        .into_any_element()
                }
                None => div().h(cached_height.unwrap_or(px(0.))).into_any_element(),
            },
        })
        .into_any_element()
}

pub(super) fn render_chat_tail(
    owner: &Entity<Conversation>,
    bubble_width: Pixels,
    cx: &App,
) -> AnyElement {
    let view = owner.read(cx);
    let card = view.react_tool_cards.running_status.as_ref();
    let height = f32::from(view.ui_preferences.conversation_font_size) + 18.;
    let running = view.react_tool_cards.running_status_snapshot.is_some();
    let mut painted_status = false;
    let mut rows = Vec::new();
    if let Some(card) = card {
        for row in &card.tree.children {
            if running && row.seat.as_deref() == Some(RUNNING_STATUS_ROW) {
                painted_status = true;
                rows.push(
                    div()
                        .h(px(height))
                        .w_full()
                        .child(render_node(card, row, false, view, owner, cx, None))
                        .into_any_element(),
                );
            } else if view.renders_echo(row) {
                rows.push(render_node(
                    card,
                    row,
                    false,
                    view,
                    owner,
                    cx,
                    Some(bubble_width),
                ));
            }
        }
    }
    if running && !painted_status {
        rows.push(div().h(px(height)).w_full().into_any_element());
    }
    div()
        .w_full()
        .flex()
        .flex_col()
        .px(px(super::TRANSCRIPT_ROW_PADDING))
        .children(rows)
        .into_any_element()
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn native_steering_echo_follows_the_owning_inbox_and_its_committed_message() -> std::io::Result<()>
{
    use super::{TurnUpdate, TurnWorker};
    use crate::compatibility_journal::TurnJournal;
    use dshr_agent_core::{InputPlacement, InteractiveInput};

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop =
            app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            let scope = this.selected_scope().unwrap();
            let mailbox = InteractiveInput::default();
            let (_finished, completion) = async_channel::bounded(1);
            this.activate_worker(
                TurnWorker {
                    cancellation: Cancellation::default(),
                    input: mailbox.clone(),
                    journal: TurnJournal::new(),
                    completion,
                },
                true,
            );
            let stage = |this: &mut Conversation, text: &str, cx: &mut Context<Conversation>| {
                this.composer
                    .update(cx, |input, cx| input.set_text(text.to_owned(), cx));
                let draft = this.take_native_draft(text.into(), cx);
                let id = mailbox.submit(text, InputPlacement::Steer).unwrap();
                this.queue
                    .stage(id.clone(), text.into(), InputPlacement::Steer, Some(draft));
                id
            };
            let next_tail = || loop {
                let message = receive.try_recv().expect("missing Chat tail");
                if message["card"]["key"] == RUNNING_STATUS_SEAT {
                    break message["card"].clone();
                }
            };
            let id = stage(this, "steer first", cx);
            this.sync_tool_cards(cx);
            let local = next_tail();
            assert_eq!(local["pendingInputs"][0]["requestId"], id);
            assert_eq!(local["pendingInputs"][0]["placement"], "steering");

            this.suspend_selected_turn(cx);
            this.session = Ok("neighbor".into());
            this.reset_transcript();
            this.sync_tool_cards(cx);
            assert_eq!(this.pending_chat_inputs().count(), 0);
            let admitted = json!({"id":id, "source":{"kind":"user"},
                "content":[{"type":"text", "text":"steer first"}]});
            this.receive_turn_update(
                &scope,
                TurnUpdate::Inbox(json!({"target":"next-step", "start":0,
                "inserted":[{"id":"notice", "source":{"kind":"tool-jobs"}}, admitted]})),
                cx,
            );
            this.open_session(workspace, scope.1.clone(), cx);
            this.sync_tool_cards(cx);
            let accepted = next_tail();
            assert_eq!(accepted["pendingInputs"], json!([admitted]));
            assert!(!this.queue.submission_pending());

            let deferred = stage(this, "next turn instead", cx);
            this.sync_tool_cards(cx);
            assert_eq!(next_tail()["pendingInputs"].as_array().unwrap().len(), 2);
            this.apply(
                TurnUpdate::Inbox(json!({"target":"next-turn","start":0,
                "inserted":[{"id":deferred, "source":{"kind":"user"},
                "content":[{"type":"text","text":"next turn instead"}]}]})),
                cx,
            );
            this.sync_tool_cards(cx);
            assert_eq!(next_tail()["pendingInputs"], json!([admitted]));
            assert!(this.queue.contains_user_row(&deferred));

            this.apply(
                TurnUpdate::Inbox(json!({"target":"next-step","start":0,
                "removedCount":2,"inserted":[]})),
                cx,
            );
            let message =
                Message::visible_user(&json!({"type":"user/message", "data":admitted}), None)
                    .unwrap();
            this.apply(TurnUpdate::User(message), cx);
            this.sync_tool_cards(cx);
            assert_eq!(next_tail()["pendingInputs"], json!([]));
            assert_eq!(this.messages.len(), 1);
        });
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn native_submission_echo_settles_with_its_own_message_and_restores_a_rejected_draft()
-> std::io::Result<()> {
    use super::{InitialSubmission, TurnUpdate, TurnWorker};
    use crate::compatibility_journal::TurnJournal;
    use dshr_agent_core::InteractiveInput;

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop =
            app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            let owner = this.selected_scope().unwrap().1;
            let (_finished, completion) = async_channel::bounded(1);
            this.activate_worker(
                TurnWorker {
                    cancellation: Cancellation::default(),
                    input: InteractiveInput::default(),
                    journal: TurnJournal::new(),
                    completion,
                },
                true,
            );
            const DRAFT: &str = "First line\nSecond line";
            let submit =
                |this: &mut Conversation, id: &str, text: &str, cx: &mut Context<Conversation>| {
                    this.composer
                        .update(cx, |input, cx| input.set_text(text.to_owned(), cx));
                    this.initial_draft = Some(InitialSubmission::new(
                        this.take_native_draft(text.into(), cx),
                        id.into(),
                    ));
                    this.composer.update(cx, |input, cx| input.set_text("", cx));
                    this.sync_tool_cards(cx);
                };
            let next_tail = || loop {
                let message = receive.try_recv().expect("missing Chat tail");
                if message["card"]["key"] == RUNNING_STATUS_SEAT
                    || message["key"] == RUNNING_STATUS_SEAT
                {
                    break message;
                }
            };
            submit(this, "accepted", DRAFT, cx);
            let first = this.react_tool_cards.client.serial;
            assert_eq!(next_tail()["card"]["pendingInputs"][0]["text"], DRAFT);
            assert_eq!(
                this.transcript.item_count(),
                this.messages.display_len() + 1
            );

            this.suspend_selected_turn(cx);
            this.session = Ok("reader".into());
            this.reset_transcript();
            this.sync_tool_cards(cx);
            assert!(this.initial_echo().is_none());
            assert_eq!(this.transcript.item_count(), this.messages.display_len());
            let stale = serde_json::from_value(
                json!({"kind":"card", "serial":first, "key":RUNNING_STATUS_SEAT,
                "tree":{"id":1, "children":[], "events":[]}}),
            )
            .unwrap();
            this.apply_tool_card(stale, cx);
            assert!(this.react_tool_cards.running_status.is_none());

            this.open_session(workspace, owner, cx);
            this.sync_tool_cards(cx);
            assert_eq!(
                next_tail()["card"]["pendingInputs"][0]["requestId"],
                "accepted"
            );
            let message = Message::visible_user(
                &json!({"type":"user/message", "data":{
                    "source":{"kind":"user", "rpcId":"accepted"},
                    "content":[{"type":"text", "text":DRAFT}],
                }}),
                None,
            )
            .unwrap();
            this.apply(TurnUpdate::Submitted(Some(message)), cx);
            this.sync_tool_cards(cx);
            assert_eq!(next_tail()["card"]["pendingInputs"], json!([]));
            assert_eq!(this.messages.len(), 1);
            assert!(this.composer_draft(cx).is_empty());

            submit(this, "rejected", "Keep this draft", cx);
            assert_eq!(
                next_tail()["card"]["pendingInputs"][0]["requestId"],
                "rejected"
            );
            this.apply(
                TurnUpdate::Finished(Err(std::io::Error::other("rejected")), None, true),
                cx,
            );
            this.sync_tool_cards(cx);
            assert_eq!(next_tail()["kind"], "evict");
            assert_eq!(this.messages.len(), 1);
            assert_eq!(this.composer_draft(cx).text(), "Keep this draft");
        });
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn hosted_latest_button_follows_the_current_native_list() -> std::io::Result<()> {
    use super::TurnUpdate;
    use dshr_agent_core::TurnOutlineEvent;

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            let project = |event| TurnUpdate::Outline(TurnOutlineEvent::capture(&event).unwrap());
            for turn in [1, 2] {
                this.apply(project(json!({
                    "type":"turn/start", "seq":turn * 2 - 1, "time":1000, "data":{"turn":turn},
                })), cx);
                this.apply(project(json!({
                    "type":"turn/end", "seq":turn * 2, "time":2000, "data":{"reason":{"kind":"completed"}},
                })), cx);
            }
            this.sync_tool_cards(cx);
            let old_serial = this.react_tool_cards.client.serial;
            assert!(!this.react_tool_cards.latest_control_visible);

            this.jump_to_turn(1, cx);
            assert!(!this.follow_tail);
            let earlier = this.transcript.logical_scroll_top().item_ix;
            assert!(earlier < this.transcript.item_count());
            this.sync_tool_cards(cx);
            let next_control = || loop {
                let message = receive.try_recv().expect("missing return-to-bottom update");
                if message["card"]["key"] == LATEST_CONTROL || message["key"] == LATEST_CONTROL {
                    break message;
                }
            };
            assert_eq!(next_control()["kind"], "upsert");
            assert_eq!(this.transcript.logical_scroll_top().item_ix, earlier);

            this.session = Ok("neighbor".into());
            this.sync_tool_cards(cx);
            let serial = this.react_tool_cards.client.serial;
            assert_ne!(serial, old_serial);
            assert_eq!(next_control()["serial"], serial);
            this.apply_tool_card(
                serde_json::from_value(json!({"kind":"invoke", "serial":old_serial, "service":"tools", "method":"returnToLatest", "params":{}})).unwrap(),
                cx,
            );
            assert!(!this.follow_tail);
            assert_eq!(this.transcript.logical_scroll_top().item_ix, earlier);

            this.apply_tool_card(
                serde_json::from_value(json!({"kind":"invoke", "serial":serial, "service":"tools", "method":"returnToLatest", "params":{}})).unwrap(),
                cx,
            );
            assert!(this.follow_tail);
            assert_eq!(this.transcript.logical_scroll_top().item_ix, this.transcript.item_count());
            this.sync_tool_cards(cx);
            assert_eq!(next_control()["kind"], "evict");

            this.cancellation = Some(Cancellation::default());
            this.apply(project(json!({
                "type":"turn/start", "seq":5, "time":3000, "data":{"turn":3},
            })), cx);
            this.sync_tool_cards(cx);
            this.append_message(Message::assistant("streamed reply".into()));
            assert_eq!(this.transcript.item_count(), this.messages.display_len() + 1);
            assert_eq!(this.transcript.logical_scroll_top().item_ix, this.transcript.item_count());
            assert!(!this.react_tool_cards.latest_control_visible);
        });
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires the locked Windows DSH installation"]
fn locked_chat_fences_use_native_markdown_order_without_a_window()
-> Result<(), Box<dyn std::error::Error>> {
    use super::markdown_view::FenceBodyKind;

    const SOURCE: &str = concat!(
        "前文\n\n> ```PATCH file=notes\n> @@\n> -old\n> +new\n> ```\n\n",
        "1. ~~~rust\n     let note = \"保留缩进\";\n   ~~~\n\n",
        "```math\nx^{2}\n```\n\n后文",
    );
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    let (worker, receive) = ReactClient::Tools.open::<ProtocolEnvelope>()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace), cx));
        desktop.update(app, |this, cx| {
            this.react_tool_cards.client.worker = Some(worker.clone());
            this.sync_tool_cards(cx);
            this.append_message(Message::assistant(SOURCE.into()));
        });
        let prepare = || CardSource::Assistant {
            id: 61,
            revision: 1,
            text: SOURCE,
            reasoning: false,
            running: false,
            interrupted: false,
        };
        let key = prepare().key();
        assert!(render_message_text(prepare(), 0, None, &desktop, app).is_none());
        assert!(
            desktop
                .read(app)
                .react_tool_cards
                .requests
                .borrow()
                .cards
                .contains_key(&key)
        );
        let receive_until = |predicate: &dyn Fn(&ProtocolEnvelope) -> bool| {
            runtime
                .block_on(async {
                    tokio::time::timeout(Duration::from_secs(10), async {
                        loop {
                            let frame = receive
                                .recv()
                                .await
                                .expect("Worker closed")
                                .expect("Worker frame");
                            if predicate(&frame) {
                                break frame;
                            }
                        }
                    })
                    .await
                })
                .expect("locked Chat Worker timed out")
        };
        let frame = receive_until(
            &|envelope| matches!(&envelope.frame, ProtocolFrame::Card { key: actual, .. } if actual == &key),
        );
        let (Some(serial), ProtocolFrame::Card { tree, .. }) = (frame.serial, &frame.frame) else {
            unreachable!()
        };
        let markdown = tree
            .find(|node| node.markdown.as_deref() == Some(SOURCE))
            .expect("assistant Markdown");
        let bodies: Vec<_> = markdown
            .children
            .iter()
            .map(|child| {
                child
                    .find(|node| node.fence_body.is_some())
                    .and_then(|node| node.fence_body)
            })
            .collect();
        assert_eq!(
            bodies,
            [
                Some(FenceBodyKind::Code {
                    diff: true,
                    wrapped: true
                }),
                Some(FenceBodyKind::Code {
                    diff: false,
                    wrapped: true
                }),
                Some(FenceBodyKind::Math),
            ]
        );
        let copy = markdown.children[1]
            .find(|node| {
                node.handles("click")
                    && node
                        .find(|label| label.text.as_deref() == Some("复制"))
                        .is_some()
            })
            .expect("the Rust fence copy button");
        worker
            .send_blocking(json!({"kind":"event", "serial":serial, "id":copy.id, "event":"click"}))
            .unwrap();
        let copy = receive_until(&|envelope| matches!(envelope.frame, ProtocolFrame::Copy { .. }));
        assert!(matches!(copy.frame, ProtocolFrame::Copy { text, .. } if text == "  let note = \"保留缩进\";"));

        desktop.update(app, |this, cx| {
            this.apply_tool_card(frame, cx);
            assert!(this.react_tool_cards.cards.contains_key(&key));
        });
        render_message_text(prepare(), 0, None, &desktop, app)
            .expect("rendering the hosted Markdown");
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires the locked Windows DSH installation"]
fn locked_chat_running_mask_decodes_to_native_animation_frames()
-> Result<(), Box<dyn std::error::Error>> {
    let (send, receive) = ReactClient::Tools.open::<ProtocolEnvelope>()?;
    send.send_blocking(
        json!({"kind":"show", "serial":1, "session":"probe", "workspace":"C:/workspace"}),
    )?;
    send.send_blocking(json!({"kind":"upsert", "serial":1, "card":{
        "key":RUNNING_STATUS_SEAT, "runningStatus":{"running":true, "reducedMotion":false},
    }}))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let tree = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let ProtocolEnvelope {
                    frame: ProtocolFrame::Card { key, tree },
                    ..
                } = receive.recv().await.map_err(std::io::Error::other)??
                    && key == RUNNING_STATUS_SEAT
                {
                    return Ok::<_, std::io::Error>(tree);
                }
            }
        })
        .await
    })??;
    let mask = tree
        .find(|node| node.image.is_some())
        .ok_or("missing running whale")?;
    let color = mask.style.color.ok_or("missing theme color")?;
    let source = &mask.image.as_ref().unwrap().source;
    let Some(ImageSource::Render(image)) = decode_inline_image(source, Some(color)) else {
        return Err("published APNG could not be decoded".into());
    };
    assert!(image.frame_count() > 1);
    assert_eq!(image.size(0).width.0, 28);
    assert_ne!(image.as_bytes(0), image.as_bytes(image.frame_count() / 2));
    let [r, g, b, _] = color.to_be_bytes();
    assert!(
        image
            .as_bytes(0)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[..3] == [b, g, r] && pixel[3] > 0)
    );
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "runs the Windows GPUI application loop without opening a window"]
fn running_chat_tail_belongs_to_the_selected_live_turn() -> std::io::Result<()> {
    use super::{TurnUpdate, TurnWorker};
    use crate::compatibility_journal::TurnJournal;
    use dshr_agent_core::{InteractiveInput, TurnOutlineEvent};

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    gpui::Application::headless().run(move |app| {
        rok_ui::init(app);
        let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace.clone()), cx));
        desktop.update(app, |this, cx| {
            let (send, receive) = async_channel::unbounded();
            this.react_tool_cards.client.worker = Some(send);
            let owner = this.selected_scope().unwrap().1;
            let cancel = Cancellation::default();
            let (_finished, completion) = async_channel::bounded(1);
            this.activate_worker(TurnWorker {
                cancellation: cancel.clone(), input: InteractiveInput::default(),
                journal: TurnJournal::new(), completion,
            }, true);
            let project = |event| TurnUpdate::Outline(TurnOutlineEvent::capture(&event).unwrap());
            this.apply(project(json!({"type":"turn/start", "seq":1, "time":1000, "data":{"turn":1}})), cx);
            this.sync_tool_cards(cx);
            let first = this.react_tool_cards.client.serial;
            assert_eq!(this.transcript.item_count(), this.messages.display_len() + 1);
            assert_eq!(this.running_status().unwrap().start_time, Some(1000));
            let next_status = || loop {
                let message = receive.try_recv().expect("missing live status message");
                if message["card"]["key"] == RUNNING_STATUS_SEAT || message["key"] == RUNNING_STATUS_SEAT {
                    break message;
                }
            };
            assert_eq!(next_status()["card"]["runningStatus"]["startTime"], 1000);

            this.suspend_selected_turn(cx);
            this.session = Ok("idle-neighbor".into());
            this.reset_transcript();
            this.sync_tool_cards(cx);
            assert!(this.running_status().is_none());
            assert_eq!(this.transcript.item_count(), this.messages.display_len());
            let past = serde_json::from_value(json!({"kind":"card", "serial":first, "key":RUNNING_STATUS_SEAT,
                "tree":{"id":1, "children":[], "events":[]}})).unwrap();
            this.apply_tool_card(past, cx);
            assert!(this.react_tool_cards.running_status.is_none());

            this.open_session(workspace, owner, cx);
            this.sync_tool_cards(cx);
            assert_eq!(this.transcript.item_count(), this.messages.display_len() + 1);
            assert_eq!(next_status()["card"]["runningStatus"]["startTime"], 1000);
            cancel.cancel();
            this.sync_tool_cards(cx);
            assert_eq!(next_status()["card"]["runningStatus"]["holding"], true);
            assert_eq!(this.transcript.item_count(), this.messages.display_len() + 1);
            this.apply(project(json!({"type":"turn/end", "seq":2, "time":4500, "data":{"reason":{"kind":"aborted"}}})), cx);
            this.sync_tool_cards(cx);
            assert_eq!(next_status()["kind"], "evict");
            assert_eq!(this.transcript.item_count(), this.messages.display_len());
        });
        app.quit();
    });
    Ok(())
}

#[cfg(test)]
pub(super) async fn wait_for_main_window(
    window: gpui::WindowHandle<Conversation>,
    cx: &mut gpui::AsyncApp,
    description: &str,
    ready: impl Fn(&Conversation, &Window) -> bool,
) -> std::io::Result<()> {
    let handle: gpui::AnyWindowHandle = window.into();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        handle
            .update(cx, |_, window, app| {
                assert!(!window.is_window_active());
                window.refresh();
                window.draw(app).clear();
            })
            .expect("draw hidden main window");
        if window
            .update(cx, |this, window, _| {
                assert!(
                    this.react_tool_cards.client.error.is_none(),
                    "transcript Worker error: {:?}",
                    this.react_tool_cards.client.error
                );
                ready(this, window)
            })
            .expect("read hidden main window")
        {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(std::io::Error::other(format!(
                "hidden GPUI window did not display {description}"
            )));
        }
        cx.background_executor()
            .timer(Duration::from_millis(30))
            .await;
    }
}

#[cfg(test)]
#[path = "react_tool_cards_window_tests.rs"]
mod window_tests;

#[cfg(test)]
#[test]
#[ignore = "requires the locked Windows DSH installation and a hidden GPUI window"]
fn installed_main_window_keeps_live_docks_and_tools_with_their_sessions() -> std::io::Result<()> {
    use std::io;

    use dshr_agent_core::{InteractiveInput, SessionTodo, TodoStatus, TurnOutlineEvent};
    use gpui::{WindowOptions, point, size};

    use super::{
        TurnUpdate, TurnWorker, code_highlights::CodeHighlights, react_host::hidden_window_size,
    };
    use crate::{compatibility_journal::TurnJournal, ui_preferences::TranscriptView};

    const TOOL: &str = "tool:shared-call";
    const QUEUE: &str = "shared-queue-item";
    const EDIT: &str = "编辑排队消息";

    fn run_turn(this: &mut Conversation, cx: &mut Context<Conversation>) -> TurnScope {
        let (_, completion) = async_channel::bounded(1);
        this.activate_worker(
            TurnWorker {
                cancellation: Cancellation::default(),
                input: InteractiveInput::default(),
                journal: TurnJournal::new(),
                completion,
            },
            true,
        );
        let scope = this.selected_scope().unwrap();
        let start = json!({"type":"turn/start", "seq":1, "time":1000, "data":{"turn":1}});
        this.receive_turn_update(
            &scope,
            TurnUpdate::Outline(TurnOutlineEvent::capture(&start).unwrap()),
            cx,
        );
        scope
    }

    fn update_docks(
        this: &mut Conversation,
        scope: &TurnScope,
        task: &str,
        status: TodoStatus,
        queued: &str,
        removed: usize,
        cx: &mut Context<Conversation>,
    ) {
        this.receive_turn_update(
            scope,
            TurnUpdate::Todos(vec![SessionTodo {
                content: task.into(),
                status,
            }]),
            cx,
        );
        this.receive_turn_update(
            scope,
            TurnUpdate::Inbox(json!({
                "target":"next-turn", "start":0, "removedCount":removed,
                "inserted":[{"id":QUEUE, "source":{"kind":"user", "rpcId":QUEUE},
                    "content":[{"type":"text", "text":queued}]}],
            })),
            cx,
        );
    }

    fn start_tool(
        this: &mut Conversation,
        scope: &TurnScope,
        name: &str,
        cx: &mut Context<Conversation>,
    ) {
        this.receive_turn_update(
            scope,
            TurnUpdate::Activity(json!({
                "type":"tool/call", "seq":2, "data":{"turn":1, "step":1, "callId":"shared-call",
                    "name":name, "arguments":"{\"query\":\"switch fixture\"}"},
            })),
            cx,
        );
    }

    fn has(node: &Node, text: &str) -> bool {
        let contains = |value: &str| value.contains(text);
        node.find(|node| {
            node.text.as_deref().is_some_and(contains)
                || node.markdown.as_deref().is_some_and(contains)
        })
        .is_some()
    }

    fn open_tasks(this: &Conversation) {
        let toggle = this
            .react_composer
            .hosted_tree()
            .unwrap()
            .find(|node| node.seat.as_deref() == Some("todos"))
            .unwrap()
            .find(|node| node.events.iter().any(|event| event == "click") && has(node, "任务"))
            .unwrap();
        this.react_composer.activate_hosted_node(toggle.id);
    }

    crate::compatibility_host::desktop_installation()?;
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let first = root.path().join("workspace-first");
    let second = root.path().join("workspace-second");
    std::fs::create_dir_all(&first)?;
    std::fs::create_dir_all(&second)?;
    let (send_result, result) = std::sync::mpsc::channel();
    gpui::Application::new().with_assets(rok_ui::prelude::Assets).run(move |app| {
        rok_ui::init(app);
        CodeHighlights::install(app);
        let bounds = gpui::Bounds::new(point(px(24.), px(24.)), size(px(1180.), px(780.)));
        let window = app.open_window(WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            show: false, focus: false, ..Default::default()
        }, |window, app| app.new(|cx| {
            let mut view = Conversation::with_location(Ok(home), Ok(first), cx);
            view.main_window = Some(window.window_handle());
            view.ui_preferences.transcript_view = TranscriptView::Verbose;
            view
        })).expect("open a hidden GPUI main window");
        let resize = window.update(app, |_, window, _| hidden_window_size(window, bounds.size)).unwrap();
        app.spawn(async move |cx| {
            let checked = async {
                resize()?;
                let first = window.update(cx, |this, _, cx| {
                    let scope = run_turn(this, cx);
                    update_docks(this, &scope, "Task A", TodoStatus::InProgress, "Queue A initial", 0, cx);
                    start_tool(this, &scope, "Tool A", cx);
                    scope
                }).unwrap();
                let docks = |this: &Conversation, queue, count| this.react_composer.hosted_tree()
                    .is_some_and(|tree| has(tree, queue) && has(tree, count));
                let running = |tree: &Node| tree.find(|node| node.label.as_deref() == Some("运行中")).is_some();
                let tool = |this: &Conversation, name, detail| this.react_tool_cards.cards.get(TOOL)
                    .is_some_and(|card| has(&card.tree, name) && if detail == "运行中" {
                        running(&card.tree) && !has(&card.tree, detail)
                    } else {
                        has(&card.tree, detail)
                    });
                wait_for_main_window(window, cx, "A's running tool, task and queue", |this, _| {
                    docks(this, "Queue A initial", "1 进行中") && tool(this, "Tool A", "运行中")
                }).await?;
                let first_serial = window.update(cx, |this, _, _| {
                    let tree = this.react_composer.hosted_tree().unwrap();
                    let edit = tree.find(|node| node.label.as_deref() == Some(EDIT) && !node.disabled).unwrap();
                    this.react_composer.activate_hosted_node(edit.id);
                    this.react_tool_cards.client.serial
                }).unwrap();
                wait_for_main_window(window, cx, "A's queue editor", |this, _| this.react_composer.hosted_tree()
                    .and_then(|tree| tree.find(|node| node.input.as_ref().is_some_and(|input| input.value == "Queue A initial")))
                    .is_some()).await?;

                window.update(cx, |this, _, cx| {
                    this.new_session_in(Some(second), cx);
                    let scope = run_turn(this, cx);
                    assert_ne!(scope, first);
                    update_docks(this, &scope, "Task B", TodoStatus::InProgress, "Queue B", 0, cx);
                    start_tool(this, &scope, "Tool B", cx);
                    update_docks(this, &first, "Task A", TodoStatus::Completed, "Queue A updated", 1, cx);
                    this.receive_turn_update(&first, TurnUpdate::Activity(json!({
                        "type":"tool/result", "seq":3, "data":{"turn":1, "step":1, "message":{
                            "toolCallId":"shared-call", "content":[{"type":"text","text":"Tool A settled result"}]
                        }},
                    })), cx);
                }).unwrap();
                wait_for_main_window(window, cx, "B's own task, queue and running tool", |this, _| {
                    docks(this, "Queue B", "1 进行中") && tool(this, "Tool B", "运行中")
                }).await?;
                window.update(cx, |this, _, _| open_tasks(this)).unwrap();
                wait_for_main_window(window, cx, "B's expanded task dock", |this, _| {
                    this.react_composer.hosted_tree().is_some_and(|tree| {
                        has(tree, "Task B") && !has(tree, "Task A")
                    })
                }).await?;
                window.update(cx, |this, _, cx| {
                    let tree = this.react_composer.hosted_tree().unwrap();
                    assert!(!has(tree, "Queue A") && tree.find(|node| node.input.is_some()).is_none());
                    assert!(!has(&this.react_tool_cards.cards[TOOL].tree, "Tool A"));
                    assert!(this.react_tool_cards.client.serial > first_serial);
                    this.open_session(first.0.clone(), first.1.clone(), cx);
                }).unwrap();

                wait_for_main_window(window, cx, "A's updated queue and completed task", |this, _| {
                    this.is_turn_scope(&first) && docks(this, "Queue A updated", "1 已完成")
                        && this.react_tool_cards.cards.get(TOOL).is_some_and(|card| has(&card.tree, "Tool A"))
                }).await?;
                window.update(cx, |this, _, _| {
                    let card = &this.react_tool_cards.cards[TOOL];
                    assert!(!has(&card.tree, "Tool B") && !running(&card.tree) && !has(&card.tree, "运行中"));
                    let disclosure = card.tree.find(|node| node.events.iter().any(|event| event == "click")).unwrap();
                    this.react_tool_cards.card_event(disclosure.id, "key", json!({"key":"Enter"}));
                    open_tasks(this);
                    let tree = this.react_composer.hosted_tree().unwrap();
                    assert!(!has(tree, "Queue B") && !has(tree, "Queue A initial"));
                    let edit = tree.find(|node| node.label.as_deref() == Some(EDIT) && !node.disabled).unwrap();
                    this.react_composer.activate_hosted_node(edit.id);
                }).unwrap();
                wait_for_main_window(window, cx, "A's expanded tool result, completed task and updated queue editor", |this, _| {
                    tool(this, "Tool A", "Tool A settled result") && this.react_composer.hosted_tree()
                        .filter(|tree| has(tree, "Task A") && !has(tree, "Task B"))
                        .and_then(|tree| tree.find(|node| node.input.as_ref().is_some_and(|input| input.value == "Queue A updated")))
                        .is_some()
                }).await
            }.await;
            let _ = send_result.send(checked);
            cx.update(|app| app.quit()).unwrap();
        }).detach();
    });
    result.recv().map_err(io::Error::other)?
}

pub(super) fn render_user(
    message: &Message,
    index: usize,
    width: Pixels,
    owner: &Entity<Conversation>,
    cx: &App,
) -> Option<AnyElement> {
    render_message_text(CardSource::User(message), index, Some(width), owner, cx)
}

pub(super) fn render_message_text(
    source: CardSource<'_>,
    index: usize,
    width: Option<Pixels>,
    owner: &Entity<Conversation>,
    cx: &App,
) -> Option<AnyElement> {
    let view = owner.read(cx);
    let client = &view.react_tool_cards;
    if client.client.error.is_some() || client.scope.is_none() {
        return None;
    }
    let key = source.key();
    let fingerprint = client.request(&key, source, index, view);
    client.cached_card(&key, &fingerprint).map(|(card, live)| {
        render_node_with_live(card, &card.tree, false, live, true, view, owner, cx, width)
    })
}

pub(super) fn render_step_process(
    key: String,
    projection: Value,
    range: &Range<usize>,
    owner: &Entity<Conversation>,
    cx: &App,
) -> Option<AnyElement> {
    let view = owner.read(cx);
    let client = &view.react_tool_cards;
    let limit = projection["maxHeight"].as_f64()? as f32;
    let source = CardSource::StepProcess { key, projection };
    let key = source.key();
    let fingerprint = client.request(&key, source, range.start, view);
    let (card, live) = client.cached_card(&key, &fingerprint)?;
    let font_size = f32::from(view.ui_preferences.conversation_font_size);
    Some(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .children(
                card.tree
                    .children
                    .iter()
                    .flat_map(|group| &group.children)
                    .map(|node| {
                        if node.seat.as_deref() != Some("step-process-body") {
                            return render_node_with_live(
                                card, node, false, live, true, view, owner, cx, None,
                            );
                        }
                        // Compose the body at the list row, alongside its React header.
                        // Native members already render their own hosted trees.
                        let mut children = Vec::new();
                        node.visit(&mut |member| {
                            if let Some(slot) = member.native_slot.as_deref()
                                && let Some(child) = view
                                    .messages
                                    .render_process_member(range, slot, owner, font_size, cx)
                            {
                                children.push(child);
                            }
                        });
                        div()
                            .id(("react-step-process-body", node.id as usize))
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .when(node.style.scroll, |body| {
                                body.max_h(px(limit)).overflow_y_scroll()
                            })
                            .children(children)
                            .into_any_element()
                    }),
            )
            .into_any_element(),
    )
}

fn render_node(
    card: &Card,
    node: &Node,
    portal: bool,
    view: &Conversation,
    owner: &Entity<Conversation>,
    cx: &App,
    inline_width: Option<Pixels>,
) -> AnyElement {
    render_node_with_live(
        card,
        node,
        portal,
        true,
        false,
        view,
        owner,
        cx,
        inline_width,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_node_with_live(
    card: &Card,
    node: &Node,
    portal: bool,
    live: bool,
    quote_transcript: bool,
    view: &Conversation,
    owner: &Entity<Conversation>,
    cx: &App,
    inline_width: Option<Pixels>,
) -> AnyElement {
    #[cfg(any(test, feature = "render-probe"))]
    let _scroll_guard = (quote_transcript && super::bbox_probe::is_active())
        .then(super::bbox_probe::enter_scrollable);
    let client = &view.react_tool_cards;
    let serial = client.client.serial;
    let seat = card.tree.seat.clone();
    let assistant = card
        .tree
        .seat
        .as_ref()
        .is_some_and(|key| key.starts_with("assistant:"));
    let preview = match card.tree.seat.as_deref() {
        Some(key) if key.starts_with(PREVIEW_SEAT) => client.file_preview.as_ref(),
        Some(key) if key.starts_with(DOCKED_SEAT) => client.dock.file.as_ref(),
        _ => None,
    };
    let feedback_input = (seat.as_deref() == Some(FEEDBACK_SEAT))
        .then_some(client.feedback_input.as_ref())
        .flatten();
    let zoomable = preview.is_some() && card.tree.find(|node| node.zoom_scroll).is_some();
    let resources = assistant
        .then(|| SessionResourceTarget::new(owner, cx))
        .flatten();
    let font_size = if assistant {
        f32::from(view.ui_preferences.conversation_font_size)
    } else {
        14.
    };
    let surface = Surface {
        namespace: "react-tool-card",
        show_portals: portal,
        inline_text: true,
        omit_native_slot: None,
        markdown: None,
        present: &|node| Presentation {
            pointer_serial: if live { serial } else { 0 },
            #[cfg(test)]
            geometry: client
                .markdown_probe
                .as_ref()
                .filter(|(text, _, _)| node.markdown.as_deref() == Some(*text))
                .map(|(_, geometry, sender)| (geometry, sender.clone(), serial)),
            input: if live {
                feedback_input
                    .filter(|input| input.id == Some(node.id))
                    .map(|input| &input.state)
                    .or_else(|| card.inputs.get(&node.id).map(|input| &input.field.state))
            } else {
                None
            },
            panel_grip: preview.and_then(|preview| match node.native_slot.as_deref() {
                Some("file-preview-title-grip") => Some((&preview.panel, PanelGrip::Title)),
                Some("file-preview-corner-grip") => Some((&preview.panel, PanelGrip::Corner)),
                _ => None,
            }),
            scroll: (!(zoomable && node.preview_body)
                && (node.style.scroll
                    || preview.is_some() && (node.preview_body || node.zoom_scroll)))
                .then_some(Scroll {
                    handle: preview
                        .filter(|_| node.preview_body || node.zoom_scroll)
                        .map(|preview| &preview.scroll),
                    max_height: None,
                    shrink: node.preview_body,
                }),
            horizontal: live
                .then(|| {
                    card.horizontal
                        .get(&node.id)
                        .zip(client.client.worker.clone())
                        .map(|(handle, worker)| (handle, worker, serial))
                })
                .flatten(),
            image: card
                .inline_images
                .get(&node.id)
                .map(|(_, image)| image.clone())
                .or_else(|| {
                    node.image.as_ref().and_then(|image| {
                        if let Some(display) = preview.and_then(|preview| {
                            preview
                                .images
                                .iter()
                                .find(|entry| entry.source == image.source)
                        }) {
                            return Some(ImageSource::Render(display.display.clone()));
                        }
                        thumbnail_path(
                            view.data_home.as_ref().ok()?,
                            image.source.strip_prefix("dshr-tool-image:")?,
                        )
                        .map(Into::into)
                    })
                }),
            markdown: card
                .markdown
                .get(&node.id)
                .map(|(_, renderer)| MarkdownPresentation {
                    quote_transcript,
                    renderer,
                    resources: resources.clone(),
                    font_size,
                }),
            inline_width,
            highlighted: preview.is_some_and(|preview| {
                node.preview_line.is_some() && node.preview_line == preview.file.line
            }),
            anchor: {
                let anchor = preview
                    .filter(|preview| {
                        node.preview_line.is_some() && node.preview_line == preview.file.line
                    })
                    .map(|preview| preview.line_bounds.clone())
                    .or_else(|| {
                        node.style
                            .anchor_name
                            .as_ref()
                            .and_then(|name| card.anchors.get(name))
                            .cloned()
                    });
                #[cfg(test)]
                let anchor = anchor.or_else(|| client.layout_probes.get(&node.id).cloned());
                anchor
            },
            ..Presentation::control(
                live.then(|| card.focus.get(&node.id)).flatten(),
                FocusStyle::Ring,
            )
        },
        on_event: Rc::new(move |this, id, event, window, cx| {
            let client = &this.react_tool_cards;
            if !live || client.client.serial != serial {
                return;
            }
            match event {
                Event::ContextMenu(position) => {
                    client.file_menu.locate(position);
                    client.card_event(id, "contextMenu", Value::Null);
                }
                Event::Pointer(event) => {
                    let down = client
                        .drag_gesture
                        .as_ref()
                        .is_some_and(|gesture| gesture.node == id);
                    client.card_event(id, event, json!({"detail":{"buttons":u8::from(down)}}));
                }
                Event::PointerPosition(event, position, down) => {
                    client.card_event(
                        id,
                        event,
                        json!({"detail":{"clientX":f32::from(position.x),
                        "clientY":f32::from(position.y), "buttons":u8::from(down)}}),
                    );
                    if event == "pointerDown"
                        && let Some(seat) = &seat
                    {
                        this.begin_image_drag(seat, id, position);
                    }
                }
                Event::ZoomWheel(position, delta) => client.card_event(
                    id,
                    "wheel",
                    json!({
                        "control":true, "x":f32::from(position.x), "y":f32::from(position.y),
                        "deltaX":f32::from(-delta.x), "deltaY":f32::from(-delta.y)
                    }),
                ),
                Event::SubmitText if seat.as_deref() == Some(FEEDBACK_SEAT) => {
                    if let Some(input) = client
                        .feedback_input
                        .as_ref()
                        .filter(|input| input.id == Some(id))
                    {
                        input.state.update(cx, |state, cx| {
                            state.replace_text_in_range(None, "\n", window, cx)
                        });
                    }
                }
                Event::SubmitText
                    if let Some(input) = seat
                        .as_ref()
                        .and_then(|key| client.cards.get(key))
                        .and_then(|card| card.inputs.get(&id)) =>
                {
                    let value = input.field.state.read(cx).text();
                    client.card_event(
                        id,
                        "key",
                        json!({"key":"Enter", "inputValue":value.as_ref()}),
                    );
                    input.field.state.update(cx, |state, cx| {
                        state.replace_text_in_range(None, "\n", window, cx)
                    });
                }
                event => {
                    let keys: &[&str] = if seat
                        .as_ref()
                        .is_some_and(|seat| seat.starts_with(SUBMITTED_PLANS_PREFIX))
                    {
                        &["Enter", " ", "Escape"]
                    } else {
                        &["Enter", " "]
                    };
                    if let Some((name, fields)) = event.control_message(keys) {
                        client.card_event(id, name, fields);
                        if matches!(event, Event::Click | Event::Key(_)) {
                            cx.stop_propagation();
                        }
                    }
                }
            }
        }),
    };
    surface.render_on(node, owner, cx)
}

#[cfg(test)]
mod document_geometry_tests {
    use super::*;

    fn geom(top: f32, height: f32, viewport_height: f32) -> DocumentGeometry {
        DocumentGeometry {
            id: 13,
            x: 700.0,
            y: 80.0,
            left: 0.0,
            width: 520.0,
            viewport: 520.0,
            top,
            height,
            viewport_height,
        }
    }

    #[test]
    fn should_send_document_geometry_coalesces_mid_document_scroll() {
        let initial = geom(800.0, 4000.0, 700.0);
        assert!(should_send_document_geometry(None, initial, false));
        assert!(!should_send_document_geometry(Some(initial), initial, false));
        // Small mid-document scroll is coalesced.
        assert!(!should_send_document_geometry(
            Some(initial),
            geom(832.0, 4000.0, 700.0),
            false
        ));
        // Large mid-document scroll (>= 64px) sends.
        assert!(should_send_document_geometry(
            Some(initial),
            geom(864.0, 4000.0, 700.0),
            false
        ));
        // Zoom scroll always sends even for tiny deltas.
        assert!(should_send_document_geometry(
            Some(initial),
            geom(802.0, 4000.0, 700.0),
            true
        ));
        // Viewport resize or extent change always sends.
        assert!(should_send_document_geometry(
            Some(initial),
            geom(800.0, 4002.0, 700.0),
            false
        ));
        assert!(should_send_document_geometry(
            Some(initial),
            geom(800.0, 4000.0, 702.0),
            false
        ));
        // Near pagination edge sends on >= 24px delta, coalesces < 24px.
        let top_edge = geom(100.0, 4000.0, 700.0);
        assert!(!should_send_document_geometry(
            Some(top_edge),
            geom(120.0, 4000.0, 700.0),
            false
        ));
        assert!(should_send_document_geometry(
            Some(top_edge),
            geom(124.0, 4000.0, 700.0),
            false
        ));
        let bottom_edge = geom(2900.0, 4000.0, 700.0);
        assert!(!should_send_document_geometry(
            Some(bottom_edge),
            geom(2920.0, 4000.0, 700.0),
            false
        ));
        assert!(should_send_document_geometry(
            Some(bottom_edge),
            geom(2924.0, 4000.0, 700.0),
            false
        ));
    }
}
