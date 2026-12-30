use std::{collections::HashMap, path::PathBuf, rc::Rc};

use dshr_agent_core::{Cancellation, DesktopJobCommand};
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, FocusHandle, Pixels, Point, ScrollHandle, Window,
    deferred, div, prelude::*, px, relative,
};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::compatibility_turns::ActionResult;
use crate::workspace_state::{
    ArchiveFilter, SidebarPreferences, WorkspaceAction, WorkspaceFolders, WorkspaceState,
    WorkspaceView,
};

use super::{
    Conversation, PluginsPage, TurnScope,
    background_turns::TurnStatus,
    folder_label,
    react_canvas::{CanvasFrame, CanvasSurface, decode_canvas_asset},
    react_host::{
        Event, FloatingPanel, FocusStyle, Geometry, HostedRowDrag, Key, MenuScrolls, Node,
        PopupAnchor, PortalPlacement, Presentation, ReactClient, RequestReceipt, RowDragKind,
        Scroll, Surface, TextField, anchored_portal_at, composing, modal_overlay,
        reveal_scroll_target,
    },
    react_protocol::{HostedClient, ProtocolEnvelope, ProtocolFrame},
    same_workspace,
    session_cordis::{CordisPanelCommand, cordis_unavailable},
    session_export::SessionHeaderAction,
    session_schedule::schedule_task_involves,
    session_subagents::catalog_projections,
    workspace_navigation::ArchiveReply,
};

const COMPOSER_WORKSPACE_SEAT: &str = "conversation.hero.workspace";
const SESSION_HEADER_SEAT: &str = "conversation.session.header";
const SESSION_PANEL_ASIDE_SEAT: &str = "conversation.chat.aside";
const LEFT_SIDEBAR_NAVIGATION: &str = "sidebar.navigation";
const LEFT_SIDEBAR_CAPTION: &str = "sidebar.caption";
const LEFT_SIDEBAR_TOGGLE: &str = "left-sidebar-toggle";
const SHORTCUT_REFERENCE_SEAT: &str = "shortcuts.reference";
const SHORTCUT_SEARCH: &str = "shortcut-search";

#[path = "react_shortcuts.rs"]
mod shortcuts;
use shortcuts::{KeyboardKey, ShortcutBinding, ShortcutCommand, ShortcutInput};

#[cfg(test)]
#[path = "react_workspace_window_tests.rs"]
mod window_tests;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SidebarViewport {
    #[default]
    Wide,
    Narrow,
    Compact,
}

impl SidebarViewport {
    fn from_width(width: f32) -> Self {
        if width >= 1024. {
            Self::Wide
        } else if width >= 768. {
            Self::Narrow
        } else {
            Self::Compact
        }
    }
}

#[derive(Default)]
struct LeftSidebar {
    viewport: SidebarViewport,
    width: Option<f32>,
    drag_offset: Option<Pixels>,
    wide_collapsed: bool,
    narrow_expanded: bool,
}

impl LeftSidebar {
    // DSH-ADAPT[sidebar-width] client-ui-layout 的初始宽度与 setSidebar 按逻辑像素计算。
    fn width(&self) -> f32 {
        self.width.unwrap_or(280.)
    }

    fn drag_to(&mut self, x: Pixels) {
        if let Some(offset) = self.drag_offset {
            self.width = Some(f32::from(x - offset).round().clamp(264., 420.));
        }
    }

    fn collapsed(&self) -> bool {
        if self.viewport == SidebarViewport::Wide {
            self.wide_collapsed
        } else {
            !self.narrow_expanded
        }
    }

    fn resize(&mut self, width: f32) {
        let viewport = SidebarViewport::from_width(width);
        if self.viewport != viewport {
            self.drag_offset = None;
            self.viewport = viewport;
            self.narrow_expanded = false;
        }
    }

    fn set_collapsed(&mut self, collapsed: bool) {
        self.drag_offset = None;
        if self.viewport == SidebarViewport::Wide {
            self.wide_collapsed = collapsed;
            if collapsed {
                self.width = None;
            }
        } else {
            self.narrow_expanded = !collapsed;
        }
    }
}

pub(super) fn reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut animations = 1i32;
    // The SPI operation writes a BOOL to the supplied buffer.
    let queried = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut animations as *mut i32).cast(),
            0,
        )
    };
    queried != 0 && animations == 0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduledSession {
    generation: u64,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleDraft {
    generation: u64,
    prompt: String,
}

impl ScheduledSession {
    fn valid(&self) -> bool {
        !self.id.is_empty() && self.id.len() <= 256 && !self.id.chars().any(char::is_control)
    }
}

impl ScheduleDraft {
    fn valid(&self) -> bool {
        self.prompt.len() <= 2048
            && !self.prompt.trim().is_empty()
            && !self
                .prompt
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum SidebarAction {
    OpenSession {
        id: String,
    },
    NewSession {
        id: String,
    },
    StartSidebarSession,
    StartSidebarDraft {
        session: Option<String>,
        preset: String,
        prompt: String,
        append: bool,
    },
    ToggleLeftSidebar,
    SelectSidebarPanel {
        id: String,
    },
    OpenDesktopSettings,
    CordisPanel {
        request: u64,
        selection: Option<String>,
        command: CordisPanelCommand,
    },
    ExpandSidebar {
        session: String,
    },
    SessionHeaderAction {
        session: String,
        action: SessionHeaderAction,
    },
    SelectTranscriptView {
        session: String,
        view: String,
    },
    WorkspaceFiles {
        request: u64,
        action: String,
        #[serde(default, rename = "session")]
        _session: Option<String>,
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        query: Option<String>,
        #[serde(default, rename = "includeHidden")]
        include_hidden: bool,
        #[serde(default, rename = "excludedPaths")]
        excluded_paths: Vec<String>,
    },
    RightSidebarLayout {
        open: bool,
        #[serde(default)]
        active_kind: Option<String>,
        #[serde(default)]
        fullscreen: Option<bool>,
    },
    TerminalShells {
        request: u64,
        #[serde(default, rename = "session")]
        _session: Option<String>,
    },
    RightSidebarTerminal {
        action: String,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    RightSidebarBrowser {
        action: String,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        direction: Option<i8>,
    },
    RightSidebarSubagent {
        action: String,
    },
    RightSidebarFile {
        name: String,
        dir: bool,
    },
    ReadSubagentCatalog {
        session: String,
        request: u64,
    },
    OpenCatalogChild {
        session: String,
        parent: String,
        child: String,
        mode: String,
        aside: bool,
    },
    JobCommand {
        session: String,
        request: u64,
        command: DesktopJobCommand,
    },
    ReadScheduleCatalog {
        request: u64,
    },
    PanelRequest {
        request: u64,
        generation: u64,
        service: String,
        method: String,
        input: Value,
    },
    OpenScheduledSession(ScheduledSession),
    StartScheduleConversation(ScheduleDraft),
    ClosePanel {
        generation: u64,
        id: String,
    },
    DeleteScheduleTask {
        request: u64,
        session: String,
        task: String,
    },
    OpenScheduleTask {
        session: String,
        task: String,
    },
    ExpandGroup {
        id: String,
        expanded: bool,
    },
    InsertWorkspace {
        id: String,
        before: Option<String>,
    },
    SaveView {
        request: u64,
        view: WorkspaceView,
    },
    ChooseWorkspace,
    PickComposerDirectory {
        session: Option<String>,
        request: u64,
    },
    SelectComposerWorkspace {
        session: Option<String>,
        id: String,
        request: u64,
    },
    Filter {
        filter: String,
    },
    ArchivedNotice,
    Pin {
        id: String,
    },
    Unpin {
        id: String,
    },
    Archive {
        id: String,
    },
    Unarchive {
        id: String,
    },
    Rename {
        id: String,
    },
    SubmitRename {
        id: String,
        ticket: u64,
        request: u64,
        title: String,
    },
    ConfirmArchive {
        id: String,
        ticket: u64,
        request: u64,
    },
    DismissDialog {
        id: String,
        ticket: u64,
    },
    UndoArchiveNotice {
        id: String,
        seq: u64,
    },
    ShowArchivedFromNotice {
        id: String,
        seq: u64,
    },
    DismissArchiveNotice {
        id: String,
        seq: u64,
    },
    Fork {
        id: String,
    },
    Copy {
        id: String,
    },
    LaunchApp {
        request: u64,
        path: PathBuf,
        app: String,
    },
    RememberApp {
        app: String,
    },
    RenameWorkspace {
        id: String,
        title: String,
        request: u64,
    },
    DeleteWorkspace {
        id: String,
        request: u64,
    },
    ArchiveAllWorkspaceSessions {
        id: String,
        request: u64,
    },
}

pub(super) struct ReactWorkspace {
    pub(super) client: HostedClient,
    dark: Option<bool>,
    snapshot: Value,
    pub(super) view_preferences: WorkspaceView,
    tree: Option<std::sync::Arc<Node>>,
    tree_patch: super::react_host::PatchTree,
    input: TextField,
    rename_input: TextField,
    shortcut_input: TextField,
    panel_inputs: HashMap<u32, TextField>,
    panel_scrolls: HashMap<u32, ScrollHandle>,
    panel_documents: HashMap<u32, (String, super::markdown_view::Markdown)>,
    panel_icons: HashMap<u32, (String, gpui::ImageSource)>,
    shortcut_origin: Option<FocusHandle>,
    shortcut_scope: FocusHandle,
    shortcut_keys: ShortcutInput,
    shortcut_home: Option<PathBuf>,
    shortcut_activation: Option<gpui::Subscription>,
    #[cfg(windows)]
    shortcut_keyboard_attached: bool,
    ticket: u64,
    picked_workspace: Option<(Option<String>, PathBuf)>,
    subagent_projections: Option<(TurnScope, Value)>,
    subagent_request: Option<(TurnScope, RequestReceipt, Cancellation)>,
    job_streams: HashMap<String, TurnScope>,
    manager: Option<super::profile_services::Manager>,
    profile_watch: Option<gpui::Task<()>>,
    profile_revision: u64,
    pub(super) settings: Option<(u64, super::profile_services::Settings)>,
    login_generation: Option<u64>,
    panel_reads: HashMap<u64, tokio::sync::oneshot::Sender<()>>,
    pending_terminal_shells: Vec<RequestReceipt>,
    #[cfg(test)]
    registry_reply: Option<Value>,
    schedule_read: Option<RequestReceipt>,
    schedule_records: Vec<Value>,
    restore_dialog_focus: bool,
    restore_settings_focus: bool,
    focus: HashMap<u32, FocusHandle>,
    left_sidebar: LeftSidebar,
    left_sidebar_toggle: FocusHandle,
    pub(super) left_sidebar_scope: FocusHandle,
    requested_focus: Option<u32>,
    anchors: HashMap<String, PopupAnchor>,
    rows: HashMap<u32, PopupAnchor>,
    geometries: HashMap<u32, Geometry>,
    last_viewport: Option<(f32, f32)>,
    last_sync_hash: Option<u64>,
    drag: Option<SidebarDrag>,
    scroller: ScrollHandle,
    menu_scrolls: MenuScrolls,
    #[cfg(test)]
    layout_probes: HashMap<u32, PopupAnchor>,
    #[cfg(test)]
    input_field_probes: HashMap<u32, PopupAnchor>,
    #[cfg(test)]
    hover_probes: HashMap<u32, Rc<std::cell::Cell<bool>>>,
    reveal: Option<u32>,
    search: Option<(u64, Cancellation)>,
    pending_quota_notice: Option<Value>,
    canvas: CanvasSurface,
}

struct SidebarDrag {
    source: u32,
    target_kind: RowDragKind,
    hover: Vec<(u32, bool)>,
}

impl ReactWorkspace {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let input = TextField::new(false, cx);
        cx.subscribe(&input.state, |this, _, event, _| {
            let client = &mut this.react_workspace;
            if let InputEvent::Changed(value) = event
                && let Some(id) = client.input.edited(value)
            {
                client.event(id, "change", json!({"value":value.as_ref()}));
            }
        })
        .detach();
        let rename_input = TextField::new(false, cx);
        cx.subscribe(&rename_input.state, |this, _, event, _| {
            let client = &mut this.react_workspace;
            match event {
                InputEvent::Changed(value) => {
                    if let Some(id) = client.rename_input.edited(value) {
                        client.event(id, "change", json!({"value":value.as_ref()}));
                    }
                }
                InputEvent::Submitted(_) => {
                    if let Some(id) = client.rename_input.id {
                        client.event(id, "key", json!({"key":"Enter"}));
                    }
                }
            }
        })
        .detach();
        let shortcut_input = TextField::new(false, cx);
        cx.subscribe(&shortcut_input.state, |this, _, event, _| {
            let client = &mut this.react_workspace;
            if let InputEvent::Changed(value) = event
                && let Some(id) = client.shortcut_input.edited(value)
            {
                client.event(id, "change", json!({"value":value.as_ref()}));
            }
        })
        .detach();
        Self {
            client: HostedClient::default(),
            dark: None,
            snapshot: Value::Null,
            view_preferences: WorkspaceView::default(),
            tree: None,
            tree_patch: Default::default(),
            input,
            rename_input,
            shortcut_input,
            panel_inputs: Default::default(),
            panel_scrolls: Default::default(),
            panel_documents: Default::default(),
            panel_icons: Default::default(),
            shortcut_origin: None,
            shortcut_scope: cx.focus_handle(),
            shortcut_keys: ShortcutInput::default(),
            shortcut_home: None,
            shortcut_activation: None,
            #[cfg(windows)]
            shortcut_keyboard_attached: false,
            ticket: 0,
            picked_workspace: None,
            subagent_projections: None,
            subagent_request: None,
            job_streams: HashMap::new(),
            manager: None,
            profile_watch: None,
            profile_revision: 0,
            settings: None,
            login_generation: None,
            panel_reads: HashMap::new(),
            pending_terminal_shells: Vec::new(),
            #[cfg(test)]
            registry_reply: None,
            schedule_read: None,
            schedule_records: Vec::new(),
            restore_dialog_focus: false,
            restore_settings_focus: false,
            focus: HashMap::new(),
            left_sidebar: LeftSidebar::default(),
            left_sidebar_toggle: cx.focus_handle(),
            left_sidebar_scope: cx.focus_handle(),
            requested_focus: None,
            anchors: HashMap::new(),
            rows: HashMap::new(),
            geometries: HashMap::new(),
            last_viewport: None,
            last_sync_hash: None,
            drag: None,
            scroller: ScrollHandle::new(),
            menu_scrolls: MenuScrolls::default(),
            #[cfg(test)]
            layout_probes: HashMap::new(),
            #[cfg(test)]
            input_field_probes: HashMap::new(),
            #[cfg(test)]
            hover_probes: HashMap::new(),
            reveal: None,
            search: None,
            pending_quota_notice: None,
            canvas: CanvasSurface::default(),
        }
    }

    fn send(&self, message: Value) -> bool {
        self.client.send_scoped(message)
    }

    fn reply(&self, request: u64, result: Value) {
        self.client.reply(self.client.serial, request, result);
    }

    fn receipt(&self, request: u64) -> RequestReceipt {
        RequestReceipt::new(self.client.serial, request)
    }

    fn portal_dialog(&self, seat: &str) -> Option<&Node> {
        let root = self
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(seat))?;
        let mut dialog = None;
        root.visit(&mut |node| {
            if node.portal && node.dom_role.as_deref() == Some("dialog") {
                dialog = Some(node);
            }
        });
        dialog
    }

    fn dialog(&self) -> Option<&Node> {
        [
            "workspace-dialog",
            "sidebar.workspaces",
            COMPOSER_WORKSPACE_SEAT,
            SHORTCUT_REFERENCE_SEAT,
            "workspace.main",
            "workspace.settings",
        ]
        .into_iter()
        .find_map(|seat| self.portal_dialog(seat))
    }

    fn canvas_id(&self) -> Option<u32> {
        self.tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("conversation.hero.canvas"))
            .map(|node| node.id)
    }

    fn owns_canvas(&self, id: u32) -> bool {
        self.snapshot["emptyHero"] == true && self.canvas_id() == Some(id)
    }

    fn event(&self, id: u32, event: &str, fields: Value) {
        let mut message = json!({"kind":"event", "id":id, "event":event});
        if let Value::Object(fields) = fields {
            message.as_object_mut().unwrap().extend(fields);
        }
        self.send(message);
    }

    fn row_drag_event(&self, id: u32, phase: &str, y: Pixels, bounds: &[(u32, Bounds<Pixels>)]) {
        let bounds: Vec<_> = bounds.iter().map(|(id, rect)| json!({"id":id, "top":f32::from(rect.origin.y),
            "left":f32::from(rect.origin.x), "width":f32::from(rect.size.width), "height":f32::from(rect.size.height)})).collect();
        self.send(json!({"kind":"sidebarDrag", "id":id, "phase":phase, "clientY":f32::from(y), "bounds":bounds}));
    }

    fn row_drag_targets(
        &self,
        cursor: Point<Pixels>,
        kind: RowDragKind,
    ) -> Vec<(u32, Bounds<Pixels>)> {
        let mut targets = Vec::new();
        if self.scroller.bounds().contains(&cursor)
            && let Some(tree) = &self.tree
        {
            tree.visit(&mut |node| {
                if node
                    .row_drag
                    .as_ref()
                    .is_some_and(|drag| drag.kind == kind && drag.target)
                    && let Some(rect) = self.rows.get(&node.id).and_then(|anchor| anchor.get())
                    && rect.contains(&cursor)
                {
                    targets.push((node.id, rect));
                }
            });
        }
        targets
    }

    pub(super) fn request_search(&self) -> bool {
        self.tree.is_some() && self.send(json!({"kind":"openSearch"}))
    }

    fn show(&self) {
        self.send(json!({"kind":"show", "dark":self.dark, "snapshot":self.snapshot, "shortcutHome":self.shortcut_home, "patch":true}));
    }

    pub(super) fn observe_live_turn(&mut self, event: &Value) {
        let reason = &event["data"]["reason"];
        if event["type"] == "turn/end"
            && reason["kind"] == "error"
            && matches!(
                reason["error"]["code"].as_str(),
                Some("QUOTA" | "ACCOUNT_QUOTA")
            )
        {
            self.pending_quota_notice = Some(json!({"type":"turn/end", "data":{"reason":{
                "kind":"error", "error":{"code":reason["error"]["code"]}
            }}}));
            self.flush_quota_notice();
        }
    }

    fn flush_quota_notice(&mut self) {
        if self.tree.is_some()
            && let Some(event) = &self.pending_quota_notice
            && self.send(json!({"kind":"chatAppend", "event":event}))
        {
            self.pending_quota_notice = None;
        }
    }

    fn cancel_search(&mut self) {
        if let Some((_, request)) = self.search.take() {
            request.cancel();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use super::super::react_canvas::CanvasRasterizer;

    #[test]
    fn schedule_navigation_admits_a_session_identity_without_location_arguments() {
        let valid = |value| {
            matches!(serde_json::from_value::<SidebarAction>(value),
            Ok(SidebarAction::OpenScheduledSession(target)) if target.valid())
        };
        let open = json!({"operation":"openScheduledSession","generation":1,"id":"session-known"});
        assert!(valid(open.clone()));
        let mut extra = open.clone();
        extra["cwd"] = json!("somewhere");
        assert!(!valid(extra));
        for id in ["", "invalid\0"] {
            let mut bad = open.clone();
            bad["id"] = json!(id);
            assert!(!valid(bad));
        }
    }

    #[test]
    fn schedule_creation_can_only_request_draft_text() {
        let valid = |value| {
            matches!(serde_json::from_value::<SidebarAction>(value),
            Ok(SidebarAction::StartScheduleConversation(draft)) if draft.valid())
        };
        let start =
            json!({"operation":"startScheduleConversation","generation":2,"prompt":"创建一个任务"});
        assert!(valid(start.clone()));
        let mut extra = start.clone();
        extra["submit"] = json!(true);
        assert!(!valid(extra));
        for text in [" ", "invalid\0"] {
            let mut bad = start.clone();
            bad["prompt"] = json!(text);
            assert!(!valid(bad));
        }
    }

    #[test]
    #[ignore = "runs the Windows GPUI application loop without opening a window"]
    fn sidebar_creator_preserves_owning_draft_and_does_not_start_a_turn() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        gpui::Application::headless().run(move |app| {
            rok_ui::init(app);
            let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace), cx));
            desktop.update(app, |this, cx| {
                const TEMPLATE: &str = "创建一个带左侧栏入口的 DSH 插件。";
                let deliver = |this: &mut Conversation, owner, cx: &mut Context<Conversation>| {
                    let envelope = serde_json::from_value(json!({
                        "kind":"invoke", "serial":this.react_workspace.client.serial,
                        "service":"workspace", "method":"action",
                        "params":{
                            "operation":"startSidebarDraft", "session":owner,
                            "preset":"cordis", "prompt":TEMPLATE, "append":true,
                        },
                    }))
                    .unwrap();
                    this.apply_workspace_frame(envelope, cx);
                };
                let first = this.session.as_ref().unwrap().clone();
                this.restore_agent_preset(Some("standard".into()));
                this.composer
                    .update(cx, |input, cx| input.set_text("已有草稿", cx));
                deliver(this, "stale-session", cx);
                assert_eq!(this.session.as_deref().unwrap(), first);
                assert_eq!(this.composer_draft(cx).text(), "已有草稿");

                deliver(this, first.as_str(), cx);
                let creator = this.session.as_ref().unwrap().clone();
                assert_ne!(creator, first);
                assert_eq!(this.agent_preset.as_ref().unwrap().0, "cordis");
                assert_eq!(this.composer_draft(cx).text(), TEMPLATE);

                this.composer
                    .update(cx, |input, cx| input.set_text("补充细节", cx));
                deliver(this, creator.as_str(), cx);
                assert_eq!(this.session.as_deref().unwrap(), creator);
                assert_eq!(
                    this.composer_draft(cx).text(),
                    format!("补充细节\n{TEMPLATE}")
                );
                assert!(!this.turn_started);
                assert!(this.messages.len() == 0);
                assert!(this.cancellation.is_none());

                this.session = Ok(first);
                this.restore_composer_text(cx);
                assert_eq!(this.composer_draft(cx).text(), "已有草稿");
            });
            app.quit();
        });
        Ok(())
    }

    #[test]
    #[ignore = "runs the Windows GPUI application loop without opening a window"]
    fn live_quota_from_background_turn_reaches_workspace_when_ready() -> std::io::Result<()> {
        use super::super::{TurnUpdate, TurnWorker, background_turns::BackgroundTurn};
        use crate::compatibility_journal::TurnJournal;
        use dshr_agent_core::InteractiveInput;

        let root = tempfile::tempdir()?;
        let home = root.path().join("desktop");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let scope = (workspace.clone(), "background-quota".to_owned());
        let event = json!({"type":"turn/end", "data":{"reason":{
            "kind":"error", "error":{"code":"QUOTA", "message":"HTTP 402"}
        }}});
        gpui::Application::headless().run(move |app| {
            rok_ui::init(app);
            let desktop = app.new(|cx| Conversation::with_location(Ok(home), Ok(workspace), cx));
            desktop.update(app, |this, cx| {
                let (send, receive) = async_channel::bounded(4);
                this.session = Ok("selected-neighbor".to_owned());
                this.react_workspace.client.worker = Some(send);
                this.receive_turn_update(&scope, TurnUpdate::Activity(event.clone()), cx);
                assert!(this.react_workspace.pending_quota_notice.is_none());

                let (_finish, completion) = async_channel::bounded(1);
                this.background_turns.insert(
                    scope.clone(),
                    BackgroundTurn::waiting_for_history(TurnWorker {
                        cancellation: Cancellation::default(),
                        input: InteractiveInput::default(),
                        journal: TurnJournal::new(),
                        completion,
                    }),
                );
                this.receive_turn_update(&scope, TurnUpdate::Activity(event), cx);
                assert!(receive.is_empty());
                assert!(this.react_workspace.pending_quota_notice.is_some());
                this.apply_workspace_frame(
                    ProtocolEnvelope {
                        serial: Some(this.react_workspace.client.serial),
                        frame: ProtocolFrame::Frame {
                            tree: Some(Box::new(
                                serde_json::from_value(json!({"id":1, "children":[], "events":[]}))
                                    .unwrap(),
                            )),
                            extra: Default::default(),
                        },
                    },
                    cx,
                );
                let message = receive.try_recv().expect("pending quota append");
                assert_eq!(message["kind"], "chatAppend");
                assert_eq!(
                    message["event"]["data"]["reason"]["error"],
                    json!({"code":"QUOTA"})
                );
                assert!(this.react_workspace.pending_quota_notice.is_none());
                assert!(receive.is_empty());
                assert_eq!(this.session.as_deref().unwrap(), "selected-neighbor");
            });
            app.quit();
        });
        Ok(())
    }

    #[test]
    fn left_sidebar_keeps_the_wide_preference_when_the_viewport_narrows() {
        let mut sidebar = LeftSidebar::default();
        sidebar.resize(1024.);
        assert!(!sidebar.collapsed());
        sidebar.resize(1023.);
        assert!(sidebar.collapsed());
        sidebar.set_collapsed(false);
        sidebar.resize(768.);
        assert!(!sidebar.collapsed());
        sidebar.resize(767.);
        assert!(sidebar.collapsed());
        sidebar.set_collapsed(false);
        sidebar.resize(1024.);
        assert!(!sidebar.collapsed());
        sidebar.set_collapsed(true);
        sidebar.resize(950.);
        sidebar.set_collapsed(false);
        sidebar.resize(1100.);
        assert!(sidebar.collapsed());
    }

    #[test]
    #[ignore = "requires the locked Windows DSH installation"]
    fn locked_sidebar_navigation_decodes_to_native_frames() -> Result<(), Box<dyn std::error::Error>>
    {
        let (commands, frames) = ReactClient::Workspace.open::<ProtocolEnvelope>()?;
        commands.send_blocking(json!({"kind":"show", "serial":1, "snapshot":{
            "canNavigate":true, "selected":"root", "expanded":{}, "archivedFilter":"default", "statuses":[],
            "sessions":{"phase":"ready", "ids":[], "byId":{}, "projectionsBySession":{}},
            "workspaces":{"phase":"ready", "state":"ready", "items":[], "pinnedSessionIds":[], "archivedSessionIds":[]},
            "sidebarNavigation":{"width":280, "start":true, "plugins":true, "schedules":true, "active":null},
            "sidebarSettings":{"enabled":true,"open":false},
            "sidebarCorner":{"session":"root", "enabled":true, "expanded":false},
            "sessionHeaderMenu":{"session":"root", "rename":true, "fork":true, "pin":true, "archive":true,
                "archived":false, "pinned":false, "plugins":true, "export":true, "feedback":true},
            "composerWorkspace":{"session":null, "enabled":true}, "emptyHero":true,
            "subagentCatalog":{"session":"root", "enabled":true, "running":[], "projections":null,
                "entries":[{"id":"worker", "mode":"one-shot", "label":"Worker fixture", "createdAt":1}]},
        }}))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        runtime.block_on(async {
            // The original shortcut catalog can publish its bindings before the first tree.
            let tree = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    match frames.recv().await.map_err(std::io::Error::other)?? {
                        ProtocolEnvelope { serial: Some(1), frame: ProtocolFrame::Invoke(invoke) }
                            if invoke.service == "workspace" && invoke.method == "shortcutBindings" => continue,
                        ProtocolEnvelope { serial: Some(1), frame: ProtocolFrame::Frame { tree: Some(tree), .. } } => return Ok(*tree),
                        ProtocolEnvelope { frame: ProtocolFrame::Error { text }, .. } => return Err(std::io::Error::other(text)),
                        _ => return Err(std::io::Error::other("unexpected sidebar startup message")),
                    }
                }
            }).await??;
            let sidebar = tree.find(|node| node.seat.as_deref() == Some("sidebar.navigation"))
                .ok_or("missing sidebar navigation")?;
            let settings = tree.find(|node| node.seat.as_deref() == Some("sidebar.settings"))
                .and_then(|node| node.find(Node::focusable)).ok_or("missing original settings launcher")?;
            assert!(settings.find(Node::has_svg).is_some());
            let corner = tree.find(|node| node.seat.as_deref() == Some("conversation.session.header.corner"))
                .ok_or("missing right sidebar corner")?;
            assert!(corner.focusable());
            assert!(corner.find(Node::has_svg).is_some());
            let welcome = tree.find(|node| node.seat.as_deref() == Some("conversation.hero.welcome"))
                .ok_or("missing original welcome area")?;
            let fish = welcome.find(|node| node.children.iter().any(|child| child.has_svg()))
                .ok_or("missing original welcome fish")?;
            commands.send(json!({"kind":"event", "serial":1, "id":fish.id, "event":"pointerEnter", "reducedMotion":false})).await?;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Frame { tree: Some(tree), .. }, .. } = frames.recv().await.map_err(std::io::Error::other)?? {
                        let welcome = tree.find(|node| node.seat.as_deref() == Some("conversation.hero.welcome"));
                        if welcome.is_some_and(|node| node.find(Node::svg_path_changes).is_some()) {
                            return Ok::<_, std::io::Error>(());
                        }
                    }
                }
            }).await??;
            commands.send(json!({"kind":"event", "serial":1, "id":corner.id, "event":"click"})).await?;
            let expansion = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Invoke(invoke), .. } = frames.recv().await.map_err(std::io::Error::other)??
                        && invoke.service == "workspace" && invoke.method == "action"
                    {
                        return Ok::<_, std::io::Error>(serde_json::from_value::<SidebarAction>(invoke.params).map_err(std::io::Error::other)?);
                    }
                }
            }).await??;
            assert!(matches!(expansion, SidebarAction::ExpandSidebar { session } if session == "root"));
            let more = tree.find(|node| node.seat.as_deref() == Some("conversation.session.header.more"))
                .ok_or("missing original session header menu")?;
            assert!(more.focusable());
            commands.send(json!({"kind":"event", "serial":1, "id":more.id, "event":"key", "key":"Enter"})).await?;
            let markdown = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Frame { tree: Some(tree), .. }, .. } = frames.recv().await.map_err(std::io::Error::other)??
                        && let Some(popup) = tree.find(|node| node.portal && node.anchored_menu
                            && node.style.position_anchor.as_deref() == Some("session-header-more"))
                        && let Some(item) = popup.find(|node| node.dom_role.as_deref() == Some("menuitem")
                            && node.find(|text| text.text.as_deref() == Some("复制会话为 Markdown")).is_some())
                    {
                        return Ok::<_, std::io::Error>(item.id);
                    }
                }
            }).await??;
            commands.send(json!({"kind":"event", "serial":1, "id":markdown, "event":"click"})).await?;
            let copy = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Invoke(invoke), .. } = frames.recv().await.map_err(std::io::Error::other)??
                        && invoke.service == "workspace" && invoke.method == "action"
                    {
                        return Ok::<_, std::io::Error>(serde_json::from_value::<SidebarAction>(invoke.params).map_err(std::io::Error::other)?);
                    }
                }
            }).await??;
            assert!(matches!(copy, SidebarAction::SessionHeaderAction { session, action: SessionHeaderAction::CopyMarkdown }
                if session == "root"));
            commands.send(json!({"kind":"event", "serial":1, "id":settings.id, "event":"key", "key":"Enter"})).await?;
            let open_settings = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Invoke(invoke), .. } = frames.recv().await.map_err(std::io::Error::other)??
                        && invoke.service == "workspace" && invoke.method == "action"
                    {
                        return Ok::<_, std::io::Error>(serde_json::from_value::<SidebarAction>(invoke.params).map_err(std::io::Error::other)?);
                    }
                }
            }).await??;
            assert!(matches!(open_settings, SidebarAction::OpenDesktopSettings));
            let start = sidebar.find(Node::focusable).ok_or("missing new session button")?;
            commands.send(json!({"kind":"event", "serial":1, "id":start.id, "event":"key", "key":"Enter"})).await?;
            let action = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let frame = frames.recv().await.map_err(std::io::Error::other)??;
                    if let ProtocolEnvelope { frame: ProtocolFrame::Invoke(invoke), .. } = frame
                        && invoke.service == "workspace" && invoke.method == "action"
                    {
                        return Ok::<_, std::io::Error>(serde_json::from_value::<SidebarAction>(invoke.params).map_err(std::io::Error::other)?);
                    }
                }
            }).await??;
            assert!(matches!(action, SidebarAction::StartSidebarSession));
            let catalog = tree.find(|node| node.seat.as_deref() == Some("subagent.catalog"))
                .ok_or("missing subagent catalog")?;
            let trigger = catalog.find(Node::focusable).ok_or("missing child directory button")?;
            commands.send(json!({"kind":"event", "serial":1, "id":trigger.id, "event":"key", "key":"ArrowDown"})).await?;
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let ProtocolEnvelope { frame: ProtocolFrame::Frame { tree: Some(tree), .. }, .. } = frames.recv().await.map_err(std::io::Error::other)??
                        && tree.find(|node| node.portal && node.anchored_menu && node.focusable()
                            && node.style.position_anchor.as_deref() == trigger.style.anchor_name.as_deref()
                            && node.find(|row| row.dom_role.as_deref() == Some("treeitem")).is_some()).is_some()
                    {
                        return Ok::<_, std::io::Error>(());
                    }
                }
            }).await??;
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires the locked Windows DSH installation"]
    fn locked_welcome_canvas_draws_dots_and_masked_lettering()
    -> Result<(), Box<dyn std::error::Error>> {
        let (commands, frames) = ReactClient::Workspace.open::<ProtocolEnvelope>()?;
        let mut snapshot = json!({
            "canNavigate":true, "selected":null, "expanded":{}, "archivedFilter":"default", "statuses":[],
            "sessions":{"phase":"ready", "ids":[], "byId":{}, "projectionsBySession":{}},
            "workspaces":{"phase":"ready", "state":"ready", "items":[], "pinnedSessionIds":[], "archivedSessionIds":[]},
            "composerWorkspace":{"session":null, "enabled":true}, "emptyHero":true,
        });
        commands.send_blocking(json!({"kind":"show", "serial":1, "snapshot":snapshot}))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        runtime.block_on(async {
            let next = || async {
                match tokio::time::timeout(Duration::from_secs(8), frames.recv()).await??? {
                    ProtocolEnvelope { frame: ProtocolFrame::Error { text }, .. } => Err(std::io::Error::other(text).into()),
                    envelope => Ok::<_, Box<dyn std::error::Error>>(envelope.frame),
                }
            };
            let (frame, canvas) = loop {
                if let ProtocolFrame::Frame { tree: Some(tree), .. } = next().await?
                    && let Some(frame) = tree.find(|node| node.seat.as_deref() == Some("conversation.hero.frame"))
                {
                    let canvas = frame.find(|node| node.seat.as_deref() == Some("conversation.hero.canvas"))
                        .ok_or("missing original canvas")?;
                    break (frame.id, canvas.id);
                }
            };
            let layout = |reduce| json!({"kind":"canvasLayout", "serial":1, "id":canvas, "width":960, "height":600,
                "scale":1, "active":true, "reducedMotion":reduce});
            let click = |button| json!({"kind":"event", "event":"click", "serial":1, "id":frame,
                "detail":{"button":button}});
            commands.send(layout(true)).await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            commands.send(click(0)).await?;
            commands.send(layout(false)).await?;
            commands.send(click(2)).await?;
            let quiet = tokio::time::timeout(Duration::from_millis(150), async {
                loop {
                    match next().await? {
                        ProtocolFrame::Invoke(invoke)
                            if invoke.service == "workspace"
                                && (invoke.method == "canvasAsset"
                                    || (invoke.method == "canvasFrame" && !invoke.params["frame"].is_null())) =>
                        {
                            return Ok::<_, Box<dyn std::error::Error>>(());
                        }
                        _ => {}
                    }
                }
            }).await;
            assert!(quiet.is_err(), "reduced motion and a secondary click must not start playback");
            snapshot["workspaces"]["items"] = json!([
                {"workspaceId":"fixture", "title":"Workspace refresh", "path":"C:/fixture", "sessionIds":[]}
            ]);
            commands.send(json!({"kind":"update", "serial":1, "snapshot":snapshot})).await?;
            loop {
                if let ProtocolFrame::Frame { tree: Some(tree), .. } = next().await?
                    && tree.find(|node| node.text.as_deref() == Some("Workspace refresh")).is_some()
                {
                    assert!(tree.find(|node| node.id == canvas && node.seat.as_deref() == Some("conversation.hero.canvas")).is_some());
                    break;
                }
            }
            commands.send(click(0)).await?;
            let (request, bytes) = loop {
                if let ProtocolFrame::Invoke(invoke) = next().await?
                    && invoke.service == "workspace" && invoke.method == "canvasAsset"
                {
                    let id = invoke.params["id"].as_u64().unwrap() as u32;
                    let request = invoke.request.unwrap();
                    let bytes = invoke.params["bytes"].as_str().unwrap().to_owned();
                    assert_eq!(id, canvas);
                    break (request, bytes);
                }
            };
            let decoded = decode_canvas_asset(bytes).ok_or("the locked original atlas did not decode")?;
            let mut rasterizer = CanvasRasterizer::default();
            commands.send(RequestReceipt::new(1, request).message(decoded)).await?;
            loop {
                let frame = next().await.map_err(|error| format!("waiting for visible dots: {error}"))?;
                if let ProtocolFrame::Invoke(invoke) = frame
                    && invoke.service == "workspace" && invoke.method == "canvasFrame"
                    && let Some(frame) = serde_json::from_value::<Option<CanvasFrame>>(invoke.params["frame"].clone())?
                {
                    let id = invoke.params["id"].as_u64().unwrap() as u32;
                    assert_eq!(id, canvas);
                    if frame.has_mask() {
                        return Err("first playback must draw the original dots".into());
                    }
                    if rasterizer.rasterize(frame).ok_or("dot frame did not rasterize")?.visible_pixels() != 0 {
                        break;
                    }
                }
            }
            commands.send(layout(true)).await?;
            loop {
                let frame = next().await.map_err(|error| format!("waiting for reduced motion to clear the canvas: {error}"))?;
                if let ProtocolFrame::Invoke(invoke) = frame
                    && invoke.service == "workspace" && invoke.method == "canvasFrame"
                    && invoke.params["frame"].is_null()
                {
                    break;
                }
            }
            commands.send(layout(false)).await?;
            commands.send(click(0)).await?;
            let started = Instant::now();
            loop {
                let frame = next().await.map_err(|error| format!("waiting for masked lettering: {error}"))?;
                if let ProtocolFrame::Invoke(invoke) = frame
                    && invoke.service == "workspace" && invoke.method == "canvasFrame"
                    && let Some(frame) = serde_json::from_value::<Option<CanvasFrame>>(invoke.params["frame"].clone())?
                {
                    let id = invoke.params["id"].as_u64().unwrap() as u32;
                    assert_eq!(id, canvas);
                    assert!(frame.has_mask(), "second playback must draw the original masked lettering");
                    let raster_started = Instant::now();
                    if rasterizer.rasterize(frame).ok_or("lettering frame did not rasterize")?.visible_pixels() != 0 {
                        eprintln!("First visible lettering frame after {:?}, rasterization {:?}", started.elapsed(), raster_started.elapsed());
                        break;
                    }
                }
            }
            snapshot["emptyHero"] = false.into();
            snapshot["selected"] = "history".into();
            commands.send(json!({"kind":"update", "serial":1, "snapshot":snapshot})).await?;
            loop {
                if let ProtocolFrame::Frame { tree: Some(tree), .. } = next().await?
                    && tree.find(|node| node.seat.as_deref() == Some("conversation.hero.canvas")).is_none()
                {
                    break;
                }
            }
            commands.send(click(0)).await?;
            let quiet = tokio::time::timeout(Duration::from_millis(150), async {
                loop {
                    if let ProtocolFrame::Invoke(invoke) = next().await?
                        && invoke.service == "workspace"
                        && matches!(invoke.method.as_str(), "canvasAsset" | "canvasFrame")
                    {
                        return Ok::<_, Box<dyn std::error::Error>>(());
                    }
                }
            }).await;
            assert!(quiet.is_err(), "the departed canvas must release its timers and event handlers");
            Ok(())
        })
    }
}

impl Conversation {
    pub(super) fn can_host_workspace_dialog(&self) -> bool {
        self.react_workspace.client.error.is_none()
    }

    pub(super) fn next_workspace_ticket(&mut self) -> u64 {
        self.react_workspace.ticket += 1;
        self.react_workspace.ticket
    }

    fn workspace_dialog_snapshot(&self, selected: Option<&TurnScope>) -> Value {
        if let Some(archive) = self
            .archive_confirm
            .as_ref()
            .filter(|dialog| Some(&dialog.scope) == selected)
        {
            return json!({"kind":"archive", "sessionId":archive.scope.1, "ticket":archive.ticket,
                "displayTitle":self.display_title(&archive.scope.1), "activity":archive.activity});
        }
        if let Some(rename) = self
            .title_editor
            .as_ref()
            .filter(|dialog| Some(&dialog.scope) == selected)
        {
            return json!({"kind":"rename", "sessionId":rename.scope.1, "ticket":rename.ticket, "currentTitle":rename.title});
        }
        Value::Null
    }

    fn archive_notice_snapshot(&self) -> Option<Value> {
        let notice = self.archive_notice.as_ref()?;
        if self.archive_pending.contains(&notice.scope)
            || self.schedule_stop_pending
            || !self.workspace_state.flags(&notice.scope.1).archived
        {
            return None;
        }
        Some(
            json!({ "sessionId":notice.scope.1, "seq":notice.seq, "message":notice.warning,
            "tone":notice.warning.as_ref().map(|_| "warning"),
            "kind":if notice.stopped { "stoppedAndArchived" } else { "archived" } }),
        )
    }

    fn workspace_sidebar_snapshot(&self) -> Value {
        let selected = self.selected_scope();
        let paths = self.workspace_paths();
        let mut ids = Vec::new();
        let mut by_id = serde_json::Map::new();
        let mut memberships = HashMap::<PathBuf, Vec<String>>::new();
        let mut statuses = Vec::new();
        let mut pinned = Vec::new();
        let mut archived = Vec::new();
        let mut append = |path: &PathBuf, id: &str, date: u64, blank: bool| {
            let scope = (path.clone(), id.to_owned());
            let flags = self.workspace_state.flags(id);
            let selected = selected.as_ref().is_some_and(|value| value == &scope);
            let running = self.navigation_turn_status(&scope);
            let pending = match running {
                Some(TurnStatus::AwaitingApproval) => Some("approval"),
                Some(TurnStatus::AwaitingPlanReview) => Some("plan-review"),
                Some(TurnStatus::AwaitingAnswer) => Some("question"),
                _ => None,
            };
            let status = json!({"running":matches!(running, Some(TurnStatus::Running | TurnStatus::Stopping)),
                "completionUnread":matches!(running, Some(TurnStatus::Completed)),
                "pendingInteraction":pending.map(|kind| json!({"kind":kind}))});
            statuses.push(json!([id, status]));
            if flags.pinned {
                pinned.push((self.workspace_state.pin_position(id), id.to_owned()));
            }
            if flags.archived {
                archived.push(id.to_owned());
            }
            ids.push(id.to_owned());
            by_id.insert(
                id.into(),
                json!({"id":id, "cwd":path, "title":self.display_title(id),
                "updatedAt":date, "blank":blank, "archived":flags.archived,
                "retainedBy":{"mainView":u8::from(selected)}}),
            );
            if let Some(workspace) = paths
                .iter()
                .find(|workspace| same_workspace(path, workspace))
            {
                memberships
                    .entry(workspace.clone())
                    .or_default()
                    .push(id.to_owned());
            }
        };
        let visible: std::collections::HashSet<_> = self
            .sessions
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        for entry in &self.sessions {
            append(&entry.workspace, &entry.id, entry.created_at, false);
        }
        for (path, id) in self.background_turns.keys() {
            if !visible.contains(id.as_str()) {
                append(path, id, 0, false);
            }
        }
        if let Some((path, id)) = &selected
            && !visible.contains(id.as_str())
            && !self
                .background_turns
                .contains_key(&(path.clone(), id.clone()))
        {
            append(path, id, 0, !self.turn_started);
        }
        pinned.sort_by_key(|(position, _)| *position);
        let items: Vec<_> = paths.iter().map(|path| json!({"workspaceId":path, "path":path,
            "title":self.workspace_title(path), "sessionIds":memberships.get(path).cloned().unwrap_or_default()})).collect();
        let expanded: serde_json::Map<_, _> = paths
            .iter()
            .map(|path| {
                (
                    path.to_string_lossy().into_owned(),
                    self.workspace_expanded(path).into(),
                )
            })
            .collect();
        let filter = match self.archive_filter {
            ArchiveFilter::Hide => "default",
            ArchiveFilter::Include => "show",
            ArchiveFilter::Only => "only",
        };
        json!({"canNavigate":self.can_change_selection(), "selected":selected.as_ref().map(|scope| &scope.1),
            "settingsGeneration":self.settings_generation(),
            "manager":self.manager_panel_open().then_some(self.panel_generation),
            "profileRevision":self.react_workspace.profile_revision,
            "disabledClients":self.ui_preferences.disabled_clients.names(),
            "schedule":{
                "revision":self.schedule_revision,
                "main":self.schedule_panel_open().then_some(self.panel_generation),
                "task":self.current_schedule_task().map(|id| json!({"sessionId":selected.as_ref().map(|scope| &scope.1),"id":id})),
                "session":selected.as_ref().filter(|_| !self.is_blank_conversation() && !self.is_archived()).map(|scope| &scope.1),
            },
            "jobSession":selected.as_ref().filter(|_|self.turn_started || self.messages.len() > 0).map(|scope| &scope.1),
            "subagentCatalog":selected.as_ref().and_then(|scope| self.workspace_subagent_snapshot(scope)),
            "emptyHero":self.is_blank_conversation(),
            "sidebarNavigation":{
                "width":self.left_sidebar_width(),
                "collapsed":self.react_workspace.left_sidebar.collapsed(),
                "start":self.can_change_selection(), "plugins":self.can_navigate(), "schedules":self.can_change_selection(),
                "active":match self.embedded_plugin_page {
                    Some(PluginsPage::Manager) => Some("plugins"),
                    Some(PluginsPage::Schedules) => Some("schedules"),
                    _ => None,
                },
            },
            "sidebarSettings":{
                "enabled":self.can_change_selection(),
                "open":self.embedded_plugin_page == Some(PluginsPage::Settings),
            },
            "cordisPanel":self.data_home.is_ok(),
            "sidebarCorner":self.sidebar_corner_scope().map(|(_, session)| json!({
                "session":session,
                "enabled":self.can_open_session_plugins(),
                "expanded":self.embedded_sidebar_open || self.child_panel.is_some() || self.document_fullscreen().is_some(),
            })),
            "sessionHeader":selected.as_ref().map(|scope| {
                let open = self.trajectory_is_open(scope);
                let blank = self.is_blank_conversation();
                let tabs = !blank && (open
                    || (!self.is_archived()
                        && (self.turn_started
                            || self.sessions.iter().any(|entry| {
                                entry.workspace == scope.0 && entry.id == scope.1
                            }))));
                json!({
                    "session":scope.1,
                    "hideChrome":blank,
                    "view":if open { "trajectory" } else { "chat" },
                    "tabs":tabs,
                    "trajectoryEnabled":open || self.can_open_session_plugins(),
                })
            }),
            "sessionTitle":selected.as_ref().filter(|_| !self.is_blank_conversation()).map(|(workspace, session)| json!({
                "session":session,
                "title":self.title_for(session).map(str::to_owned).unwrap_or_else(|| {
                    let base = folder_label(workspace);
                    if base.is_empty() { self.display_title(session).to_owned() } else { base }
                }),
                "rename":self.can_rename_title(),
            })),
            "sessionHeaderMenu":self.session_header_menu_snapshot(),
            "composerWorkspace":(!self.agent_preset_locked).then(|| json!({
                "session":self.session.as_ref().ok(), "enabled":self.can_change_selection(),
            })),
            "dialog":self.workspace_dialog_snapshot(selected.as_ref()),
            "archiveNotice":self.archive_notice_snapshot(),
            "workspaceView":self.react_workspace.view_preferences,
            "expanded":expanded, "archivedFilter":filter, "statuses":statuses,
            "appOpen":self.workspace_open.snapshot(self.workspace_open_scope().is_some() || !paths.is_empty()),
            "sessions":{"ids":ids, "byId":by_id, "phase":"ready", "projectionsBySession":{}},
            "workspaces":{"items":items, "phase":"ready", "state":"ready", "archivedSessionIds":archived,
                "pinnedSessionIds":pinned.into_iter().map(|(_, id)| id).collect::<Vec<_>>()}})
    }

    fn defer_focus(
        window: &Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Window, &mut gpui::App) + 'static,
    ) {
        // Run after AppRoot::render's same-frame reclaim-focus window.defer in flush_effects().
        window.defer(cx, move |window, cx| {
            window.defer(cx, apply);
        });
    }

    pub(super) fn sync_react_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = &mut self.react_workspace;
        workspace.shortcut_home = self.data_home.as_ref().ok().cloned();
        #[cfg(windows)]
        if !workspace.shortcut_keyboard_attached {
            workspace.shortcut_keyboard_attached = shortcuts::windows_keyboard::attach(window);
        }
        workspace.shortcut_activation.get_or_insert_with(|| {
            cx.observe_window_activation(window, |this, window, _| {
                let client = &mut this.react_workspace;
                if !window.is_window_active() {
                    client.left_sidebar.drag_offset = None;
                    client.shortcut_keys.clear();
                }
            })
        });
        let vp = window.viewport_size();
        let vp_key = (f32::from(vp.width).round(), f32::from(vp.height).round());
        if workspace.tree.is_some() && workspace.last_viewport != Some(vp_key) {
            workspace.last_viewport = Some(vp_key);
            workspace.send(json!({
                "kind": "viewport",
                "viewportWidth": vp_key.0,
                "viewportHeight": vp_key.1,
            }));
        }
        workspace.left_sidebar.resize(vp.width.into());
        if workspace.left_sidebar.collapsed()
            && workspace.snapshot["sidebarNavigation"]["collapsed"] != true
        {
            if workspace.left_sidebar_scope.contains_focused(window, cx) {
                window.focus(&workspace.left_sidebar_toggle);
            }
            if workspace.drag.take().is_some() {
                cx.stop_active_drag(window);
            }
        }
        if self.closing || self.react_workspace.client.error.is_some() {
            self.retire_workspace_selection(None, None);
            self.react_workspace.canvas.retire(window);
            return;
        }
        let selected = self.selected_scope();
        let dark = cx.theme().mode.is_dark();
        let reloading = self.react_workspace.dark != Some(dark);
        let keep = selected.as_ref().filter(|_| !reloading);
        self.retire_workspace_selection(
            keep,
            keep.filter(|_| self.turn_started || self.messages.len() > 0),
        );
        if self
            .title_editor
            .as_ref()
            .is_some_and(|dialog| Some(&dialog.scope) != selected.as_ref())
        {
            self.title_editor = None;
        }
        if self
            .archive_confirm
            .as_ref()
            .is_some_and(|dialog| Some(&dialog.scope) != selected.as_ref())
        {
            self.archive_confirm = None;
        }
        if self.react_workspace.tree.is_some() {
            self.prepare_workspace_applications(cx);
        }
        let fast_hash = if reloading
            || self.react_workspace.tree.is_none()
            || self.react_workspace.drag.is_some()
            || self.title_editor.is_some()
            || self.archive_confirm.is_some()
            || self.archive_notice.is_some()
            || self.embedded_sidebar_open
            || self.child_panel.is_some()
            || self.workspace_panel.is_some()
            || self.react_workspace.subagent_projections.is_some()
            || self.schedule_task.is_some()
        {
            None
        } else {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            dark.hash(&mut hasher);
            selected.hash(&mut hasher);
            self.can_change_selection().hash(&mut hasher);
            self.can_navigate().hash(&mut hasher);
            self.can_open_session_plugins().hash(&mut hasher);
            self.can_rename_title().hash(&mut hasher);
            self.is_archived().hash(&mut hasher);
            self.is_blank_conversation().hash(&mut hasher);
            self.turn_started.hash(&mut hasher);
            self.messages.len().hash(&mut hasher);
            self.agent_preset_locked.hash(&mut hasher);
            self.settings_generation().hash(&mut hasher);
            self.panel_generation.hash(&mut hasher);
            self.react_workspace.profile_revision.hash(&mut hasher);
            self.schedule_revision.hash(&mut hasher);
            self.manager_panel_open().hash(&mut hasher);
            self.schedule_panel_open().hash(&mut hasher);
            self.embedded_plugin_page
                .as_ref()
                .map(std::mem::discriminant)
                .hash(&mut hasher);
            self.react_workspace.view_preferences.hash(&mut hasher);
            std::mem::discriminant(&self.archive_filter).hash(&mut hasher);
            self.left_sidebar_width().to_bits().hash(&mut hasher);
            self.react_workspace
                .left_sidebar
                .collapsed()
                .hash(&mut hasher);
            self.data_home.is_ok().hash(&mut hasher);
            self.session.as_ref().ok().hash(&mut hasher);
            self.ui_preferences
                .disabled_clients
                .names()
                .hash(&mut hasher);
            if let Some(scope) = &selected {
                self.trajectory_is_open(scope).hash(&mut hasher);
                self.title_for(&scope.1).hash(&mut hasher);
            }
            let paths = self.workspace_paths();
            paths.len().hash(&mut hasher);
            for path in &paths {
                path.hash(&mut hasher);
                self.workspace_title(path).hash(&mut hasher);
                self.workspace_expanded(path).hash(&mut hasher);
            }
            self.sessions.len().hash(&mut hasher);
            for entry in &self.sessions {
                entry.id.hash(&mut hasher);
                entry.workspace.hash(&mut hasher);
                entry.created_at.hash(&mut hasher);
                self.display_title(&entry.id).hash(&mut hasher);
                let flags = self.workspace_state.flags(&entry.id);
                flags.pinned.hash(&mut hasher);
                flags.archived.hash(&mut hasher);
                self.workspace_state
                    .pin_position(&entry.id)
                    .hash(&mut hasher);
                std::mem::discriminant(
                    &self.navigation_turn_status(&(entry.workspace.clone(), entry.id.clone())),
                )
                .hash(&mut hasher);
            }
            self.background_turns.len().hash(&mut hasher);
            for scope in self.background_turns.keys() {
                scope.hash(&mut hasher);
                std::mem::discriminant(&self.navigation_turn_status(scope)).hash(&mut hasher);
            }
            if let Some(scope) = &selected {
                std::mem::discriminant(&self.navigation_turn_status(scope)).hash(&mut hasher);
            }
            self.hash_right_sidebar_document(&mut hasher);
            self.workspace_open.hash_snapshot(
                self.workspace_open_scope().is_some() || !paths.is_empty(),
                &mut hasher,
            );
            Some(hasher.finish())
        };
        let skip_snapshot = fast_hash.is_some()
            && self.react_workspace.last_sync_hash == fast_hash
            && self.react_workspace.client.worker.is_some()
            && self.react_workspace.client.error.is_none();
        if !skip_snapshot {
            let mut snapshot = self.workspace_sidebar_snapshot();
            snapshot["dark"] = json!(dark);
            if let Some(right) = self
                .right_sidebar_child_snapshot()
                .or_else(|| self.right_sidebar_document_snapshot())
                .or_else(|| self.right_sidebar_workspace_snapshot(cx))
            {
                snapshot["rightSidebar"] = right;
            } else {
                snapshot["rightSidebar"] = json!({ "open": false });
            }
            let client = &mut self.react_workspace;
            client.last_sync_hash = fast_hash;
            if reloading
                || snapshot["manager"] != client.snapshot["manager"]
                || snapshot["settingsGeneration"] != client.snapshot["settingsGeneration"]
            {
                client.panel_reads.clear();
                client.login_generation = None;
                client.profile_watch = None;
                client.manager = None;
            }
            if let Some(drag) = client.drag.take_if(|_| !cx.has_active_drag()) {
                client.row_drag_event(drag.source, "dragEnd", px(0.), &[]);
            }
            if reloading {
                client.restore_dialog_focus |= client.shortcut_origin.is_some();
                client.shortcut_keys.clear();
                client.dark = Some(dark);
                client.client.serial += 1;
                client.snapshot = snapshot;
                client.tree = None;
                client.tree_patch.clear();
                client.menu_scrolls.bind(None, &client.anchors);
                client.canvas.clear();
                client.picked_workspace = None;
                client.schedule_read = None;
                client.requested_focus = None;
                client.drag = None;
                client.cancel_search();
                client.show();
            } else if client.snapshot != snapshot {
                if snapshot["emptyHero"] != true
                    || snapshot["selected"] != client.snapshot["selected"]
                {
                    client.canvas.clear();
                }
                client.snapshot = snapshot;
                client.send(json!({"kind":"update", "snapshot":client.snapshot}));
            }
        }
        let client = &mut self.react_workspace;
        client.canvas.retire(window);
        if let Some(id) = client.requested_focus.take() {
            let rename = client.rename_input.id == Some(id);
            let focus = if rename {
                Some(
                    client
                        .rename_input
                        .state
                        .read(cx)
                        .focus_handle_ref()
                        .clone(),
                )
            } else if let Some(field) = client.panel_inputs.get(&id) {
                Some(field.state.read(cx).focus_handle_ref().clone())
            } else if client.shortcut_input.id == Some(id) {
                Some(
                    client
                        .shortcut_input
                        .state
                        .read(cx)
                        .focus_handle_ref()
                        .clone(),
                )
            } else if client
                .portal_dialog(SHORTCUT_REFERENCE_SEAT)
                .is_some_and(|dialog| dialog.id == id)
            {
                Some(client.shortcut_scope.clone())
            } else if client.input.id == Some(id) {
                Some(client.input.state.read(cx).focus_handle_ref().clone())
            } else {
                client.focus.get(&id).cloned()
            };
            if let Some(focus) = focus {
                if let Some(dialog) = client.dialog() {
                    let owner = cx.weak_entity();
                    let dialog_id = dialog.id;
                    let serial = client.client.serial;
                    Self::defer_focus(window, cx, move |window, cx| {
                        if owner
                            .read_with(cx, |this, _| {
                                this.react_workspace.client.serial == serial
                                    && this
                                        .react_workspace
                                        .dialog()
                                        .is_some_and(|dialog| dialog.id == dialog_id)
                            })
                            .unwrap_or(false)
                        {
                            FloatingPanel::focus(window, &focus);
                            if rename {
                                window.dispatch_action(
                                    Box::new(rok_ui::components::input::SelectAll),
                                    cx,
                                );
                            }
                        }
                    });
                } else {
                    let target = client.menu_scrolls.target(id);
                    Self::defer_focus(window, cx, move |window, _| {
                        FloatingPanel::focus(window, &focus);
                        if let Some((scroll, bounds)) = target
                            && let Some(bounds) = bounds.get()
                        {
                            reveal_scroll_target(&scroll, bounds, window);
                        }
                    });
                }
            }
        } else if std::mem::take(&mut client.restore_dialog_focus) {
            let focus = client
                .shortcut_origin
                .take()
                .unwrap_or_else(|| self.composer.read(cx).focus_handle_ref().clone());
            Self::defer_focus(window, cx, move |window, _| window.focus(&focus));
        } else if std::mem::take(&mut client.restore_settings_focus)
            && self.embedded_plugin_page == Some(PluginsPage::Settings)
        {
            let focus = self.settings_focus.clone();
            Self::defer_focus(window, cx, move |window, _| window.focus(&focus));
        }
        if let Some(id) = client.reveal
            && let Some(row) = client.rows.get(&id).cloned()
        {
            client.reveal = None;
            let scroll = client.scroller.clone();
            window.on_next_frame(move |window, _| {
                if let Some(bounds) = row.get() {
                    reveal_scroll_target(&scroll, bounds, window);
                }
            });
        }
        HostedClient::ensure_started(
            self,
            ReactClient::Workspace,
            "工作区界面已退出",
            |this| &mut this.react_workspace.client,
            cx,
            |this, _| this.react_workspace.show(),
            |this, envelope, cx| {
                this.apply_workspace_frame(envelope, cx);
                true
            },
            |this, cx| {
                let error = this
                    .react_workspace
                    .client
                    .error
                    .clone()
                    .unwrap_or_else(|| "工作区界面已退出".into());
                this.workspace_client_failed(error, cx);
            },
        );
    }

    fn workspace_client_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.retire_workspace_selection(None, None);
        eprintln!("DSHR workspace UI: {error}");
        self.react_workspace.client.error = Some(error);
        self.react_workspace.tree = None;
        self.react_workspace.tree_patch.clear();
        super::react_host::prune_hover_sources(cx, "react-workspace", None);
        self.react_workspace.shortcut_keys.clear();
        self.react_workspace.canvas.clear();
        self.react_workspace.cancel_search();
        let rename = self.title_editor.take().is_some();
        if self.archive_confirm.take().is_some() || rename {
            self.status = Some("工作区弹窗无法显示。".into());
        }
        if !self.closing
            && let Some(delay) = self.react_workspace.client.next_recovery_delay()
        {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |this, cx| {
                    if !this.closing && this.react_workspace.client.error.is_some() {
                        this.react_workspace.client.error = None;
                        this.react_workspace.client.worker = None;
                        this.react_workspace.dark = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn retry_workspace_client(&mut self, cx: &mut Context<Self>) {
        self.react_workspace.client.reset_for_retry();
        self.react_workspace.dark = None;
        cx.notify();
    }

    fn apply_workspace_tree(&mut self, tree: Option<std::sync::Arc<Node>>, cx: &mut Context<Self>) {
        let client = &mut self.react_workspace;
        let previous_canvas = client.canvas_id();
        let previous_dialog = client.dialog().map(|dialog| dialog.id);
        let previous_shortcuts = client.portal_dialog(SHORTCUT_REFERENCE_SEAT).is_some();
        let previous_settings_dialog = client.portal_dialog("workspace.settings").is_some();
        let mut previous = std::mem::take(&mut client.focus);
        let mut anchors = std::mem::take(&mut client.anchors);
        let mut rows = std::mem::take(&mut client.rows);
        if let Some(root) = &tree {
            root.visit(&mut |node| {
                if node.focusable() {
                    let focus = if node.native_slot.as_deref() == Some(LEFT_SIDEBAR_TOGGLE) {
                        client.left_sidebar_toggle.clone()
                    } else {
                        previous
                            .remove(&node.id)
                            .unwrap_or_else(|| cx.focus_handle())
                    };
                    client.focus.insert(node.id, focus);
                }
                if let Some(anchor) = node.style.anchor_name.as_ref() {
                    client
                        .anchors
                        .insert(anchor.clone(), anchors.remove(anchor).unwrap_or_default());
                }
                if node.dom_role.as_deref() == Some("treeitem") || node.row_drag.is_some() {
                    client
                        .rows
                        .insert(node.id, rows.remove(&node.id).unwrap_or_default());
                }
            });
        }
        client.menu_scrolls.bind(tree.as_deref(), &client.anchors);
        client.tree = tree;
        client.flush_quota_notice();
        super::react_host::prune_hover_sources(cx, "react-workspace", client.tree.as_deref());
        let mut geometries = std::mem::take(&mut client.geometries);
        if let Some(root) = client.tree.as_ref() {
            root.visit(&mut |node| {
                if node.measure {
                    client
                        .geometries
                        .insert(node.id, geometries.remove(&node.id).unwrap_or_default());
                }
            });
        }
        let mut fields = std::mem::take(&mut client.panel_inputs);
        let mut scrolls = std::mem::take(&mut client.panel_scrolls);
        let mut documents = std::mem::take(&mut client.panel_documents);
        let mut icons = std::mem::take(&mut client.panel_icons);
        let mut panel_roots = Vec::new();
        if let Some(root) = client.tree.as_ref() {
            root.visit(&mut |node| {
                if matches!(
                    node.seat.as_deref(),
                    Some("workspace.main" | "workspace.settings" | "sidebar.right")
                ) {
                    panel_roots.push(node);
                }
            });
        }
        for panel in panel_roots {
            panel.visit(&mut |node| {
                let id = node.id;
                if node.style.scroll {
                    client
                        .panel_scrolls
                        .insert(id, scrolls.remove(&id).unwrap_or_default());
                }
                if let Some(source) = &node.markdown
                    && let Some(manager) = &client.manager
                {
                    let entry = documents
                        .remove(&id)
                        .filter(|(text, _)| text == source)
                        .unwrap_or_else(|| (source.clone(), manager.renderer()));
                    client.panel_documents.insert(id, entry);
                }
                if let Some(image) = &node.image {
                    let existing = icons
                        .remove(&id)
                        .filter(|(source, _)| *source == image.source);
                    if let Some(icon) = existing.or_else(|| {
                        super::react_presented_files::application_icon(&image.source)
                            .map(|icon| (image.source.clone(), gpui::ImageSource::Image(icon)))
                    }) {
                        client.panel_icons.insert(id, icon);
                    }
                }
                let Some(input) = &node.input else { return };
                let mut field = fields
                    .remove(&id)
                    .filter(|field| field.masked == input.masked)
                    .unwrap_or_else(|| {
                        let field = TextField::with_mask(input.multiline, input.masked, cx);
                        cx.subscribe(&field.state, move |this, _, event, _| {
                            let client = &mut this.react_workspace;
                            match event {
                                InputEvent::Changed(value) => {
                                    if let Some(id) = client
                                        .panel_inputs
                                        .get_mut(&id)
                                        .and_then(|field| field.edited(value))
                                    {
                                        client.event(id, "change", json!({"value":value.as_ref()}));
                                    }
                                }
                                InputEvent::Submitted(_) => {
                                    if client.panel_inputs.contains_key(&id) {
                                        client.event(id, "key", json!({"key":"Enter"}));
                                    }
                                }
                            }
                        })
                        .detach();
                        field
                    });
                if field.bind(Some((id, input)), cx).is_some() {
                    client.requested_focus = Some(id);
                }
                client.panel_inputs.insert(id, field);
            });
        }
        if client.canvas_id() != previous_canvas {
            client.canvas.clear();
        }
        let field = client
            .tree
            .as_ref()
            .and_then(|root| {
                root.find(|node| {
                    node.input.is_some()
                        && !client.panel_inputs.contains_key(&node.id)
                        && !matches!(
                            node.native_slot.as_deref(),
                            Some("session-rename" | SHORTCUT_SEARCH)
                        )
                })
            })
            .and_then(|node| node.input.as_ref().map(|field| (node.id, field)));
        if let Some(id) = client.input.bind(field, cx) {
            client.requested_focus = Some(id);
        }
        let rename = client
            .tree
            .as_ref()
            .and_then(|root| {
                root.find(|node| node.native_slot.as_deref() == Some("session-rename"))
            })
            .and_then(|node| node.input.as_ref().map(|field| (node.id, field)));
        if let Some(id) = client.rename_input.bind(rename, cx) {
            client.requested_focus = Some(id);
        } else if let Some(dialog) = client.dialog()
            && previous_dialog != Some(dialog.id)
        {
            client.requested_focus = dialog
                .find(|node| {
                    node.native_slot.as_deref() == Some("modal-autofocus")
                        || node.input.as_ref().is_some_and(|input| input.auto_focus)
                })
                .or_else(|| dialog.find(Node::focusable))
                .map(|node| node.id);
        }
        if previous_shortcuts && client.portal_dialog(SHORTCUT_REFERENCE_SEAT).is_none() {
            client.requested_focus = None;
            client.restore_dialog_focus = true;
        }
        if previous_settings_dialog
            && client.portal_dialog("workspace.settings").is_none()
            && self.embedded_plugin_page == Some(PluginsPage::Settings)
        {
            client.requested_focus = None;
            client.restore_settings_focus = true;
        }
        let field = client
            .tree
            .as_ref()
            .and_then(|root| root.find(|node| node.native_slot.as_deref() == Some(SHORTCUT_SEARCH)))
            .and_then(|node| node.input.as_ref().map(|field| (node.id, field)));
        if let Some(id) = client.shortcut_input.bind(field, cx) {
            client.requested_focus = Some(id);
        }
        cx.notify();
    }

    fn apply_workspace_frame(&mut self, envelope: ProtocolEnvelope, cx: &mut Context<Self>) {
        if !envelope.matches(self.react_workspace.client.serial) || self.closing {
            return;
        }
        let client = &mut self.react_workspace;
        match envelope.frame {
            ProtocolFrame::Frame { tree, .. } => {
                client.client.note_healthy();
                client.tree_patch.clear();
                self.apply_workspace_tree(tree.map(|node| std::sync::Arc::new(*node)), cx);
            }
            ProtocolFrame::Patch {
                root,
                reset,
                upsert,
                remove,
            } => {
                client.client.note_healthy();
                let tree = client.tree_patch.apply(root, reset, upsert, remove);
                self.apply_workspace_tree(tree, cx);
            }
            ProtocolFrame::Focus { id: Some(id) } => {
                if client
                    .dialog()
                    .is_none_or(|dialog| dialog.find(|node| node.id == id).is_some())
                {
                    client.requested_focus = Some(id);
                    cx.notify();
                }
            }
            ProtocolFrame::Scroll { id, .. } => {
                client.reveal = Some(id);
                cx.notify();
            }
            ProtocolFrame::Cancel { request } => {
                client.panel_reads.remove(&request);
                if client.search.as_ref().is_some_and(|(id, _)| *id == request) {
                    client.cancel_search();
                }
            }
            ProtocolFrame::Invoke(invoke) if invoke.service == "workspace" => {
                match invoke.method.as_str() {
                    "action" => {
                        let mut params = invoke.params;
                        if let (Some(request), Some(object)) =
                            (invoke.request, params.as_object_mut())
                        {
                            object.insert("request".into(), request.into());
                        }
                        if let Ok(action) = serde_json::from_value::<SidebarAction>(params) {
                            self.run_workspace_sidebar_action(action, cx);
                        }
                    }
                    "shortcutBindings" => {
                        if let Ok(bindings) = serde_json::from_value::<Vec<ShortcutBinding>>(
                            invoke.params["bindings"].clone(),
                        ) {
                            client.shortcut_keys.bindings = Some(bindings);
                            cx.notify();
                        }
                    }
                    "search" => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(query) = invoke.params["query"].as_str().map(str::to_owned) else {
                            return;
                        };
                        let receipt = client.receipt(request);
                        client.cancel_search();
                        let cancel = Cancellation::default();
                        client.search = Some((request, cancel.clone()));
                        let result = self.workspace_content_search(&query, cancel.clone(), cx);
                        cx.spawn(async move |owner, cx| {
                            let result = result.await;
                            if cancel.is_cancelled() {
                                return;
                            }
                            let _ = owner.update(cx, |this, _| {
                                this.finish_workspace_request(receipt, |client| {
                                    if !client.search.as_ref().is_some_and(|(id, _)| *id == request)
                                    {
                                        return None;
                                    }
                                    client.search = None;
                                    Some(result.map_or_else(
                                        |_| json!({"ok":false}),
                                        |mut reply| {
                                            reply["ok"] = true.into();
                                            reply
                                        },
                                    ))
                                });
                            });
                        })
                        .detach();
                    }
                    "canvasAsset" => {
                        let Some(request) = invoke.request else {
                            return;
                        };
                        let Some(id) = invoke.params["id"]
                            .as_u64()
                            .and_then(|value| u32::try_from(value).ok())
                        else {
                            return;
                        };
                        let Some(bytes) = invoke.params["bytes"].as_str().map(str::to_owned) else {
                            return;
                        };
                        if !client.owns_canvas(id) {
                            client.reply(request, Value::Null);
                            return;
                        }
                        let receipt = client.receipt(request);
                        let decode = cx
                            .background_executor()
                            .spawn(async move { decode_canvas_asset(bytes) });
                        cx.spawn(async move |owner, cx| {
                            let result = decode.await;
                            let _ = owner.update(cx, |this, _| {
                                this.finish_workspace_request(receipt, |workspace| {
                                    workspace
                                        .owns_canvas(id)
                                        .then(|| result.unwrap_or(Value::Null))
                                });
                            });
                        })
                        .detach();
                    }
                    "canvasFrame" => {
                        let Some(id) = invoke.params["id"]
                            .as_u64()
                            .and_then(|value| u32::try_from(value).ok())
                        else {
                            return;
                        };
                        let Ok(frame) = serde_json::from_value::<Option<CanvasFrame>>(
                            invoke.params["frame"].clone(),
                        ) else {
                            return;
                        };
                        if client.owns_canvas(id) {
                            if let Some(frame) = frame {
                                client.canvas.stage(frame);
                                self.rasterize_workspace_canvas(cx);
                            } else {
                                client.canvas.clear();
                                cx.notify();
                            }
                        }
                    }
                    _ => {}
                }
            }
            ProtocolFrame::External { url } => {
                if let Some(link) = super::markdown_view::external_link(&url) {
                    cx.open_url(link.as_str());
                }
            }
            ProtocolFrame::Copy { text } => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            ProtocolFrame::Error { text } => self.workspace_client_failed(text, cx),
            _ => {}
        }
    }

    fn rasterize_workspace_canvas(&mut self, cx: &mut Context<Self>) {
        let Some((generation, frame, mut rasterizer)) = self.react_workspace.canvas.begin() else {
            return;
        };
        let raster = cx.background_executor().spawn(async move {
            let image = rasterizer.rasterize(frame);
            (image, rasterizer)
        });
        cx.spawn(async move |owner, cx| {
            let (image, rasterizer) = raster.await;
            let _ = owner.update(cx, |this, cx| {
                if this
                    .react_workspace
                    .canvas
                    .finish(generation, image, rasterizer)
                {
                    cx.notify();
                }
                this.rasterize_workspace_canvas(cx);
            });
        })
        .detach();
    }

    fn workspace_sidebar_scope(&self, id: &str) -> Option<TurnScope> {
        self.sessions
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| (entry.workspace.clone(), entry.id.clone()))
            .or_else(|| {
                self.background_turns
                    .keys()
                    .find(|scope| scope.1 == id)
                    .cloned()
            })
    }

    fn run_workspace_sidebar_action(&mut self, action: SidebarAction, cx: &mut Context<Self>) {
        match action {
            SidebarAction::Filter { filter } => {
                let filter = match filter.as_str() {
                    "default" => ArchiveFilter::Hide,
                    "show" => ArchiveFilter::Include,
                    "only" => ArchiveFilter::Only,
                    _ => return,
                };
                self.set_archive_filter(filter, cx);
            }
            SidebarAction::ExpandGroup { id, expanded } => {
                if let Some(path) = self
                    .workspace_paths()
                    .into_iter()
                    .find(|path| path.to_string_lossy() == id)
                {
                    self.set_workspace_expanded(&path, expanded, cx);
                }
            }
            SidebarAction::LaunchApp { request, path, app } => {
                let serial = self.react_workspace.client.serial;
                let (reply, result) = async_channel::bounded(1);
                if self.can_change_selection() {
                    self.launch_workspace_application(&path, app, reply, cx);
                } else {
                    drop(reply);
                }
                cx.spawn(async move |owner, cx| {
                    let ok = result.recv().await.unwrap_or(false);
                    let _ = owner.update(cx, |this, _| {
                        this.react_workspace
                            .client
                            .reply(serial, request, json!({"ok": ok}));
                    });
                })
                .detach();
            }
            SidebarAction::RememberApp { app } => self.remember_workspace_application(app, cx),
            SidebarAction::RenameWorkspace { id, title, request } => {
                self.rename_workspace_folder(&id, title, request, cx);
            }
            SidebarAction::DeleteWorkspace { id, request } => {
                self.delete_workspace_folder(&id, request, cx);
            }
            SidebarAction::ArchiveAllWorkspaceSessions { id, request } => {
                self.archive_all_workspace_sessions(&id, request, cx);
            }
            SidebarAction::SaveView { request, view } => {
                self.save_workspace_view(request, view, cx)
            }
            SidebarAction::DismissArchiveNotice { id, seq } => {
                if self
                    .archive_notice
                    .as_ref()
                    .is_some_and(|notice| notice.scope.1 == id && notice.seq == seq)
                {
                    self.archive_notice = None;
                    cx.notify();
                }
            }
            SidebarAction::ShowArchivedFromNotice { id, seq } => {
                if self
                    .archive_notice
                    .as_ref()
                    .is_some_and(|notice| notice.scope.1 == id && notice.seq == seq)
                {
                    self.archive_notice = None;
                    self.set_archive_filter(ArchiveFilter::Include, cx);
                    cx.notify();
                }
            }
            SidebarAction::PickComposerDirectory { session, request } => {
                self.pick_composer_directory(session, request, cx);
            }
            SidebarAction::SelectComposerWorkspace {
                session,
                id,
                request,
            } => {
                let error = self.select_composer_workspace(session, &id, cx).err();
                self.react_workspace.reply(request, json!({"error":error}));
            }
            SidebarAction::ReadSubagentCatalog { session, request } => {
                self.refresh_subagent_catalog(&session, request, cx)
            }
            SidebarAction::OpenCatalogChild {
                session,
                parent,
                child,
                mode,
                aside,
            } => {
                self.open_catalog_child(&session, parent, child, &mode, aside, cx);
            }
            SidebarAction::JobCommand {
                session,
                request,
                command,
            } => self.run_hosted_job_command(&session, request, command, cx),
            SidebarAction::PanelRequest {
                request,
                generation,
                service,
                method,
                input,
            } if service == "settings" => {
                let Some((home, (_, settings))) = self
                    .data_home
                    .as_ref()
                    .ok()
                    .cloned()
                    .zip(self.react_workspace.settings.clone())
                    .filter(|_| self.settings_generation() == Some(generation))
                else {
                    self.react_workspace.reply(
                        request,
                        json!({"ok":false,"error":{"message":"设置页面已关闭。"}}),
                    );
                    return;
                };
                if method == "accountTasks" {
                    // Unknown background and delegated providers warrant a sign-out warning.
                    let active = (self.turn_completion.is_some()
                        && self.current_model().provider == "deepseek-account")
                        || !self.background_turns.is_empty()
                        || self.child_turns.has_running_children();
                    self.react_workspace
                        .reply(request, json!({"ok":true, "value":active}));
                    return;
                }
                let watch = method == "account" && input["operation"] == "watch";
                let cancellable =
                    watch || (method == "models" && input["operation"] == "discoverModels");
                if method == "account" && input["operation"] == "startSignIn" {
                    self.react_workspace.login_generation = Some(generation);
                }
                let initialize = method == "initializeDefaultModel";
                let credential_change = method == "models"
                    && matches!(input["operation"].as_str(), Some("set" | "unset"));
                let account_sign_out = method == "account" && input["operation"] == "signOut";
                let preset_change = method == "mutate"
                    && matches!(
                        input["ns"].as_str(),
                        Some("agent-preset-registry" | "ui-settings")
                    );
                let preset_only = method == "mutate" && input["ns"] == "agent-preset-registry";
                let receipt = self.react_workspace.receipt(request);
                let stop = cancellable.then(|| {
                    let (cancel, stop) = tokio::sync::oneshot::channel();
                    self.react_workspace.panel_reads.insert(request, cancel);
                    stop
                });
                let work = cx.background_executor().spawn(async move {
                    let write = method == "mutate";
                    let result = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .and_then(|runtime| {
                            runtime.block_on(async {
                                let task = settings.request(&home, method, input);
                                let Some(stop) = stop else {
                                    return task.await;
                                };
                                tokio::select! {
                                    biased;
                                    _ = stop => Err(std::io::ErrorKind::Interrupted.into()),
                                    result = task => result,
                                }
                            })
                        })
                        .unwrap_or_else(|error| {
                            let message = if error.kind() == std::io::ErrorKind::WouldBlock {
                                "设置已变化，请重新检查后再保存。"
                            } else {
                                "无法读取或保存设置。"
                            };
                            json!({"ok":false,"error":{"message":message}})
                        });
                    let preferences = (write && !preset_only && result["ok"] == true)
                        .then(|| crate::ui_preferences::UiPreferences::load(&home).ok())
                        .flatten();
                    (result, preferences)
                });
                cx.spawn(async move |owner, cx| {
                    let (mut result, preferences) = work.await;
                    let _ = owner.update(cx, |this, cx| {
                        // Changing the default must not reapply the system theme
                        // and remount the settings window on its first tab.
                        if preset_change && result["ok"] == true {
                            this.refresh_preset_menu();
                            this.refresh_react_input();
                            cx.notify();
                        }
                        if let Some(preferences) = preferences {
                            this.apply_ui_preferences(preferences, cx);
                        }
                        let current = this.settings_generation() == Some(generation);
                        if current && watch && this.react_workspace.login_generation == Some(generation) {
                            let attempt = &result["value"]["state"]["attempt"];
                            if attempt["phase"] == "waiting-browser"
                                && let Some(url) = attempt["authorizeUrl"].as_str().and_then(super::markdown_view::external_link)
                                && url.scheme() == "https" && url.path() == "/dsh/authorize"
                            {
                                this.react_workspace.login_generation = None;
                                cx.open_url(url.as_str());
                            }
                        }
                        if current && initialize && result["ok"] == true
                            && let Ok(model) = serde_json::from_value::<dshr_agent_core::SessionModel>(result["value"].clone())
                            && let Ok(home) = &this.data_home
                        {
                            if crate::model_preferences::remember(home, &model).is_ok() {
                                this.default_model = model;
                                this.load_provider_models(true, cx);
                                cx.notify();
                            } else {
                                result = json!({"ok":false,"error":{"message":"无法保存默认模型。"}});
                            }
                        } else if result["ok"] == true
                            && (credential_change
                                || account_sign_out
                                || (current
                                    && watch
                                    && result["value"]["state"]["attempt"]["phase"] == "succeeded"))
                            && this.ui_preferences.model_client
                        {
                            this.load_provider_models(true, cx);
                        }
                        this.finish_workspace_request(receipt, |client| {
                            client.panel_reads.remove(&request);
                            Some(if current { result } else { json!({"ok":false}) })
                        });
                    });
                }).detach();
            }
            SidebarAction::PanelRequest {
                request,
                generation,
                service,
                method,
                input,
            } if service == "pluginManager" => {
                let Ok(home) = self.data_home.as_ref().cloned() else {
                    self.react_workspace.reply(request, json!({"ok":false}));
                    return;
                };
                if !self.manager_panel_open() || generation != self.panel_generation {
                    self.react_workspace.reply(request, json!({"ok":false}));
                    return;
                }
                let client = &mut self.react_workspace;
                let receipt = client.receipt(request);
                let manager = client.manager.get_or_insert_default().clone();
                if client.profile_watch.is_none() {
                    let observer = manager.clone();
                    let serial = client.client.serial;
                    client.profile_watch = Some(cx.spawn(async move |owner, cx| {
                        loop {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(750))
                                .await;
                            let source = observer.clone();
                            let changed = cx
                                .background_executor()
                                .spawn(async move { source.profile_changed() })
                                .await;
                            if changed
                                && !owner
                                    .update(cx, |this, cx| {
                                        if !this.manager_panel_open()
                                            || this.panel_generation != generation
                                            || this.react_workspace.client.serial != serial
                                        {
                                            return false;
                                        }
                                        this.react_workspace.profile_revision += 1;
                                        cx.notify();
                                        true
                                    })
                                    .unwrap_or(false)
                            {
                                break;
                            }
                        }
                    }));
                }
                // Drop only reads. A configuration commit already admitted by
                // Core must finish even if the panel disappears.
                #[cfg(test)]
                let registry = method == "registries";
                let stop = matches!(method.as_str(), "registries" | "inspect" | "listVersions")
                    .then(|| {
                        let (cancel, stop) = tokio::sync::oneshot::channel();
                        client.panel_reads.insert(request, cancel);
                        stop
                    });
                let work = cx.background_executor().spawn(async move {
                    tokio::runtime::Builder::new_current_thread().enable_all().build()
                        .and_then(|runtime| runtime.block_on(async {
                            let task = manager.request(&home, method, input);
                            let Some(stop) = stop else { return task.await; };
                            tokio::select! {
                                biased;
                                _ = stop => Err(std::io::ErrorKind::Interrupted.into()),
                                result = task => result,
                            }
                        }))
                        .unwrap_or_else(|error| json!({"ok":false,"error":{"code":"unavailable","message":error.to_string()}}))
                });
                cx.spawn(async move |owner, cx| {
                    let result = work.await;
                    let _ = owner.update(cx, |this, _| {
                        let current =
                            this.manager_panel_open() && generation == this.panel_generation;
                        this.finish_workspace_request(receipt, |client| {
                            client.panel_reads.remove(&request);
                            #[cfg(test)]
                            if current && registry {
                                client.registry_reply = Some(result.clone());
                            }
                            Some(if current { result } else { json!({"ok":false}) })
                        });
                    });
                })
                .detach();
            }
            SidebarAction::PanelRequest {
                request,
                generation,
                service,
                method,
                input,
            } => {
                let allowed = self.schedule_panel_open()
                    && generation == self.panel_generation
                    && service == "schedule"
                    && (self.schedule_task.is_none()
                        || self.current_schedule_task().is_some_and(|task| {
                            method == "deliveryLimits"
                                || matches!(method.as_str(), "edit" | "run" | "history")
                                    && input["id"] == task
                        }));
                let Some(channel) = allowed.then(|| self.schedule_service(cx)).flatten() else {
                    self.react_workspace.reply(request, json!({"ok":false}));
                    return;
                };
                let receipt = self.react_workspace.receipt(request);
                let work = cx.background_executor().spawn(async move {
                    channel.request(
                        json!({"operation":"panel","method":method,"input":input}),
                        Some(std::time::Duration::from_secs(30)),
                        &Cancellation::default(),
                    )
                });
                cx.spawn(async move |owner, cx| {
                    let result = work.await.unwrap_or_else(|_| json!({"ok":false}));
                    let _ = owner.update(cx, |this, _| {
                        let current =
                            this.schedule_panel_open() && generation == this.panel_generation;
                        this.finish_workspace_request(receipt, |_| {
                            Some(if current { result } else { json!({"ok":false}) })
                        });
                    });
                })
                .detach();
            }
            SidebarAction::OpenScheduledSession(target)
                if self.schedule_panel_open()
                    && target.generation == self.panel_generation
                    && target.valid() =>
            {
                self.open_scheduled_session("desktop", target.id, cx)
            }
            SidebarAction::StartScheduleConversation(draft)
                if self.schedule_panel_open()
                    && draft.generation == self.panel_generation
                    && draft.valid() =>
            {
                self.start_schedule_conversation("desktop", draft.prompt, cx);
                if self.schedule_panel_open() {
                    self.dismiss_plugin_panel(cx);
                }
            }
            SidebarAction::ClosePanel { id, generation }
                if id == "settings" && self.settings_generation() == Some(generation) =>
            {
                self.close_hosted_desktop_settings(cx);
            }
            SidebarAction::ClosePanel { id, generation }
                if generation == self.panel_generation
                    && self.current_schedule_task() == Some(id.as_str()) =>
            {
                self.dismiss_plugin_panel(cx)
            }
            SidebarAction::ReadScheduleCatalog { request } => {
                self.run_hosted_schedule_request(request, None, cx)
            }
            SidebarAction::CordisPanel {
                request,
                selection,
                command,
            } => {
                self.run_cordis_panel_request(request, selection, command, cx);
            }
            SidebarAction::DeleteScheduleTask {
                request,
                session,
                task,
            } => {
                self.run_hosted_schedule_request(request, Some((session, task)), cx);
            }
            SidebarAction::OpenScheduleTask { session, task } => {
                if let Some(scope) = self.hosted_schedule_task_scope(&session, &task) {
                    self.open_schedule_task(scope, task, cx);
                }
            }
            SidebarAction::ExpandSidebar { session } => {
                if !self.embedded_sidebar_open
                    && self.child_panel.is_none()
                    && self.document_fullscreen().is_none()
                    && self
                        .sidebar_corner_scope()
                        .is_some_and(|(_, id)| id == session)
                {
                    if self.open_embedded_sidebar(cx)
                        && let Some(panel) = self.workspace_panel.as_mut()
                    {
                        panel.initial_guide = true;
                        cx.notify();
                    }
                }
            }
            SidebarAction::SessionHeaderAction { session, action } => {
                self.run_session_header_action(&session, action, cx)
            }
            SidebarAction::SelectTranscriptView { session, view } => {
                if let Some(scope) = self.selected_scope()
                    && scope.1 == session
                {
                    let open = self.trajectory_is_open(&scope);
                    let want_open = view == "trajectory";
                    if open != want_open && (open || self.can_open_session_plugins()) {
                        self.toggle_trajectory(scope, None, cx);
                    }
                }
            }
            SidebarAction::WorkspaceFiles {
                request,
                action,
                _session: _,
                folder,
                query,
                include_hidden,
                excluded_paths,
            } => {
                let receipt = self.react_workspace.receipt(request);
                let home = self.data_home.as_ref().ok().cloned();
                let root = self.selected_scope().map(|(ws, _)| ws);
                let folder = folder.map(PathBuf::from).unwrap_or_default();
                if action == "list"
                    && let (Some(home), Some(root)) = (home.clone(), root.clone())
                {
                    let bg = cx.background_spawn(async move {
                        super::workspace_panel::list_files(&home, &root, &folder)
                    });
                    cx.spawn(async move |owner, cx| {
                        let result = bg.await;
                        let _ = owner.update(cx, |this, _| {
                            let reply = match result {
                                Ok(entries) => json!({
                                    "ok": true,
                                    "entries": entries.into_iter().map(|(name, dir)| json!({ "name": name, "dir": dir })).collect::<Vec<_>>(),
                                }),
                                Err(error) => {
                                    let code = match error.kind() {
                                        std::io::ErrorKind::PermissionDenied => "workspace-file/outside-workspace",
                                        std::io::ErrorKind::NotFound => "workspace-file/not-found",
                                        _ => "io",
                                    };
                                    json!({ "ok": false, "error": { "code": code, "message": error.to_string() } })
                                }
                            };
                            this.finish_workspace_request(receipt, |_| Some(reply));
                        });
                    })
                    .detach();
                } else if action == "search"
                    && let (Some(home), Some(root)) = (home, root)
                {
                    let query = query.unwrap_or_default();
                    let bg = cx.background_spawn(async move {
                        super::workspace_panel::search_files(
                            &home,
                            &root,
                            &query,
                            include_hidden,
                            &excluded_paths,
                        )
                    });
                    cx.spawn(async move |owner, cx| {
                        let result = bg.await;
                        let _ = owner.update(cx, |this, _| {
                            let reply = match result {
                                Ok((matches, truncated)) => json!({
                                    "ok": true,
                                    "matches": matches.into_iter().map(|(path, dir)| json!({
                                        "path": path,
                                        "type": if dir { "directory" } else { "file" },
                                    })).collect::<Vec<_>>(),
                                    "truncated": truncated,
                                    "incomplete": false,
                                }),
                                Err(error) => {
                                    let code = match error.kind() {
                                        std::io::ErrorKind::PermissionDenied => "workspace-file/outside-workspace",
                                        std::io::ErrorKind::NotFound => "workspace-file/not-found",
                                        _ => "io",
                                    };
                                    json!({ "ok": false, "error": { "code": code, "message": error.to_string() } })
                                }
                            };
                            this.finish_workspace_request(receipt, |_| Some(reply));
                        });
                    })
                    .detach();
                } else {
                    self.finish_workspace_request(receipt, |_| Some(json!({ "ok": true, "entries": [], "matches": [], "truncated": false, "incomplete": false })));
                }
            }
            SidebarAction::RightSidebarLayout {
                open,
                active_kind,
                fullscreen,
            } => {
                if !open {
                    self.embedded_sidebar.update(cx, |v, _| v.hide(false));
                    self.child_panel = None;
                    self.close_documents(cx);
                    self.hide_workspace_panel();
                    cx.notify();
                    return;
                }
                if let Some(full) = fullscreen {
                    self.embedded_sidebar_fullscreen = full;
                    if let Some(panel) = self.child_panel.as_mut() {
                        panel.full = full;
                    }
                    if self.document_fullscreen().is_some() {
                        self.set_document_fullscreen(full);
                    }
                }
                if let Some(kind) = active_kind.as_deref() {
                    match kind {
                        "files" => {
                            if let Some(scope) = self.selected_scope() {
                                self.child_panel = None;
                                self.close_documents(cx);
                                self.show_folder(scope, Default::default(), cx);
                            }
                        }
                        "terminal" => {
                            self.child_panel = None;
                            self.close_documents(cx);
                            if self.workspace_panel.is_none() {
                                self.open_embedded_sidebar(cx);
                            }
                            self.terminal_action_current(
                                dshr_agent_core::manual_terminal::Action::Open,
                                cx,
                            );
                        }
                        "browser" => {
                            self.child_panel = None;
                            self.close_documents(cx);
                            if self.workspace_panel.is_none() {
                                self.open_embedded_sidebar(cx);
                            }
                            self.open_browser_mode(cx);
                        }
                        "guide" => {
                            self.show_guide_mode(cx);
                        }
                        "clearDocument" => {
                            self.close_documents(cx);
                        }
                        _ => {}
                    }
                }
                cx.notify();
            }
            SidebarAction::TerminalShells {
                request,
                _session: _,
            } => {
                let receipt = self.react_workspace.receipt(request);
                match self.discover_terminal_shells(cx) {
                    Ok(Some(shells)) => {
                        self.finish_workspace_request(receipt, |_| {
                            Some(json!({ "ok": true, "shells": shells }))
                        });
                    }
                    Ok(None) => {
                        self.react_workspace.pending_terminal_shells.push(receipt);
                    }
                    Err(error) => {
                        self.finish_workspace_request(receipt, |_| {
                            Some(json!({ "ok": false, "error": error }))
                        });
                    }
                }
            }
            SidebarAction::RightSidebarTerminal {
                action: op,
                id,
                path,
                name,
            } => {
                use dshr_agent_core::manual_terminal::Action;
                match op.as_str() {
                    "create" => self.create_terminal_from_sidebar(path, cx),
                    "select" => {
                        if let Some(id) = id {
                            self.terminal_action_current(Action::Select(id), cx);
                        }
                    }
                    "rename" => {
                        if let Some(name) = name {
                            self.terminal_action_current(Action::Rename(name), cx);
                        }
                    }
                    "close" => self.terminal_action_current(Action::Close, cx),
                    _ => {}
                }
            }
            SidebarAction::RightSidebarBrowser {
                action: op,
                url,
                direction,
            } => match op.as_str() {
                "navigate" => {
                    if let Some(raw) = url {
                        self.navigate_browser_url(&raw, cx);
                    }
                }
                "history" => {
                    self.embedded_sidebar
                        .update(cx, |v, _| v.history(direction.unwrap_or(0)));
                }
                _ => {}
            },
            SidebarAction::RightSidebarSubagent { action } => {
                if action == "stop" {
                    self.stop_active_child(cx);
                }
            }
            SidebarAction::RightSidebarFile { name, dir } => {
                self.open_workspace_entry(&name, dir, cx);
            }
            SidebarAction::ToggleLeftSidebar => self.toggle_left_sidebar(cx),
            _ if !self.can_change_selection() => {}
            SidebarAction::OpenDesktopSettings => self.open_hosted_desktop_settings(cx),
            SidebarAction::StartSidebarSession => self.new_session(cx),
            SidebarAction::StartSidebarDraft {
                session,
                preset,
                prompt,
                append,
            } if self.selected_scope().as_ref().map(|(_, id)| id) == session.as_ref() => {
                self.start_sidebar_draft(preset, prompt, append, cx);
            }
            SidebarAction::SelectSidebarPanel { id } => match id.as_str() {
                "plugins" if self.can_navigate() => self.open_plugins(PluginsPage::Manager, cx),
                "schedules" => self.open_plugins(PluginsPage::Schedules, cx),
                _ => {}
            },
            SidebarAction::InsertWorkspace { id, before } => {
                self.insert_workspace_before(&id, before.as_deref(), cx)
            }
            SidebarAction::ChooseWorkspace => self.choose_workspace(cx),
            SidebarAction::NewSession { id } => {
                if let Some(path) = self
                    .workspace_paths()
                    .into_iter()
                    .find(|path| path.to_string_lossy() == id)
                {
                    self.create_workspace_session(path, cx);
                }
            }
            SidebarAction::OpenSession { id } => {
                if let Some((path, id)) = self.workspace_sidebar_scope(&id) {
                    self.open_session(path, id, cx);
                }
            }
            SidebarAction::ArchivedNotice => {
                self.status = Some("请先取消归档。".into());
                cx.notify();
            }
            SidebarAction::Pin { id } => {
                self.workspace_sidebar_mutation(&id, WorkspaceAction::Pin, cx)
            }
            SidebarAction::Unpin { id } => {
                self.workspace_sidebar_mutation(&id, WorkspaceAction::Unpin, cx)
            }
            SidebarAction::Unarchive { id } => {
                self.workspace_sidebar_mutation(&id, WorkspaceAction::Unarchive, cx)
            }
            SidebarAction::UndoArchiveNotice { id, seq } => {
                if let Some(notice) = self
                    .archive_notice
                    .as_ref()
                    .filter(|notice| notice.scope.1 == id && notice.seq == seq)
                {
                    let (path, id) = notice.scope.clone();
                    self.update_workspace_session(
                        &path,
                        &id,
                        WorkspaceAction::Unarchive,
                        false,
                        cx,
                    );
                }
            }
            SidebarAction::Archive { id } => {
                if self.session.as_ref().is_ok_and(|current| current == &id) {
                    self.request_archive(false, cx);
                } else {
                    self.workspace_sidebar_mutation(&id, WorkspaceAction::Archive, cx);
                }
            }
            SidebarAction::Rename { id }
                if self.session.as_ref().is_ok_and(|current| current == &id) =>
            {
                self.begin_title_edit(cx)
            }
            SidebarAction::SubmitRename {
                id,
                ticket,
                request,
                title,
            } => {
                let reply = self.workspace_dialog_reply(request);
                if let Some(scope) = self
                    .title_editor
                    .as_ref()
                    .filter(|dialog| dialog.scope.1 == id && dialog.ticket == ticket)
                    .map(|dialog| dialog.scope.clone())
                {
                    self.save_hosted_title(scope, title, reply, cx);
                } else {
                    reply(Some("当前会话无法重命名。".into()));
                }
            }
            SidebarAction::ConfirmArchive {
                id,
                ticket,
                request,
            } => {
                let reply = self.workspace_dialog_reply(request);
                if self.archive_confirm.as_ref().is_some_and(|dialog| {
                    dialog.scope.1 == id
                        && dialog.ticket == ticket
                        && self.is_turn_scope(&dialog.scope)
                }) {
                    self.begin_archive(
                        true,
                        Some(ArchiveReply::Workspace(Box::new(move |result| {
                            let error = match result {
                                ActionResult::WorkspaceChanged(flags) if flags.archived => None,
                                ActionResult::Busy => Some("会话操作仍在进行。".into()),
                                _ => Some("无法归档当前会话。".into()),
                            };
                            reply(error);
                        }))),
                        cx,
                    );
                } else {
                    reply(Some("无法归档当前会话。".into()));
                }
            }
            SidebarAction::DismissDialog { id, ticket } => {
                let matches = |scope: &TurnScope, current| scope.1 == id && current == ticket;
                if !self.loading
                    && self
                        .title_editor
                        .as_ref()
                        .is_some_and(|dialog| matches(&dialog.scope, dialog.ticket))
                {
                    self.title_editor = None;
                } else if !self.schedule_stop_pending
                    && self
                        .archive_confirm
                        .as_ref()
                        .is_some_and(|dialog| matches(&dialog.scope, dialog.ticket))
                {
                    self.archive_confirm = None;
                } else {
                    return;
                }
                self.react_workspace.restore_dialog_focus = true;
                cx.notify();
            }
            SidebarAction::Fork { id }
                if self.session.as_ref().is_ok_and(|current| current == &id) =>
            {
                self.fork_current_session(cx)
            }
            SidebarAction::Copy { id } if self.workspace_sidebar_scope(&id).is_some() => {
                cx.write_to_clipboard(ClipboardItem::new_string(id));
            }
            _ => {}
        }
    }

    fn find_workspace_path(&self, id: &str) -> Option<PathBuf> {
        self.workspace_paths()
            .into_iter()
            .find(|path| path.to_string_lossy() == id)
    }

    fn rename_workspace_folder(
        &mut self,
        id: &str,
        title: String,
        request: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_selection() {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"当前无法修改工作区。"}));
            return;
        }
        let Some(path) = self.find_workspace_path(id) else {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"未找到工作区。"}));
            return;
        };
        let result = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| WorkspaceFolders::rename(home, &path, title));
        match result {
            Ok(folders) => {
                self.workspace_folders = folders;
                self.react_workspace.reply(request, json!({"ok":true}));
                cx.notify();
            }
            Err(error) => {
                self.react_workspace
                    .reply(request, json!({"ok":false, "error":error.to_string()}));
            }
        }
    }

    fn delete_workspace_folder(&mut self, id: &str, request: u64, cx: &mut Context<Self>) {
        if !self.can_change_selection() {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"当前无法修改工作区。"}));
            return;
        }
        let Some(path) = self.find_workspace_path(id) else {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"未找到工作区。"}));
            return;
        };
        let result = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| WorkspaceFolders::remove(home, &path));
        match result {
            Ok(folders) => {
                self.workspace_folders = folders;
                self.react_workspace.reply(request, json!({"ok":true}));
                cx.notify();
            }
            Err(error) => {
                self.react_workspace
                    .reply(request, json!({"ok":false, "error":error.to_string()}));
            }
        }
    }

    fn archive_all_workspace_sessions(&mut self, id: &str, request: u64, cx: &mut Context<Self>) {
        if !self.can_change_selection() {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"当前无法修改工作区。"}));
            return;
        }
        let Some(path) = self.find_workspace_path(id) else {
            self.react_workspace
                .reply(request, json!({"ok":false, "error":"未找到工作区。"}));
            return;
        };
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for sid in self
            .sessions
            .iter()
            .filter(|entry| same_workspace(&entry.workspace, &path))
            .map(|entry| entry.id.as_str())
            .chain(
                self.background_turns
                    .keys()
                    .filter(|(workspace, _)| same_workspace(workspace, &path))
                    .map(|(_, sid)| sid.as_str()),
            )
            .chain(
                self.selected_scope()
                    .filter(|(workspace, _)| {
                        same_workspace(workspace, &path) && !self.is_blank_conversation()
                    })
                    .map(|(_, sid)| sid)
                    .as_deref(),
            )
        {
            if !self.workspace_state.flags(sid).archived && seen.insert(sid.to_owned()) {
                ids.push(sid.to_owned());
            }
        }
        let active: Vec<String> = ids
            .iter()
            .filter(|sid| {
                let scope = (path.clone(), (*sid).clone());
                !self.archive_activity(&scope).is_empty() || self.archive_pending.contains(&scope)
            })
            .cloned()
            .collect();
        if !active.is_empty() {
            self.react_workspace.reply(
                request,
                json!({"ok":false, "code":"workspace/sessions-active", "sessions":active}),
            );
            return;
        }
        let result = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| WorkspaceState::archive_many(home, &ids));
        match result {
            Ok((state, archived)) => {
                if !archived.is_empty() {
                    if state.revision() >= self.workspace_state.revision() {
                        self.workspace_state = state;
                    }
                    if self.selected_scope().is_some_and(|(workspace, sid)| {
                        same_workspace(&workspace, &path)
                            && archived.iter().any(|entry| entry == &sid)
                    }) {
                        self.new_session_in(Some(path), cx);
                    }
                }
                self.react_workspace
                    .reply(request, json!({"ok":true, "archived":archived}));
                cx.notify();
            }
            Err(error) => {
                self.react_workspace
                    .reply(request, json!({"ok":false, "error":error.to_string()}));
            }
        }
    }

    fn sidebar_corner_scope(&self) -> Option<TurnScope> {
        let scope = self.selected_scope()?;
        (!self.workspace_state.flags(&scope.1).archived).then_some(scope)
    }

    fn composer_workspace_owner(&self, session: &Option<String>) -> bool {
        !self.agent_preset_locked && self.session.as_ref().ok() == session.as_ref()
    }

    fn hosted_schedule_task_scope(&self, session: &str, task: &str) -> Option<TurnScope> {
        self.selected_scope().filter(|scope| {
            scope.1 == session
                && !self.is_archived()
                && self.react_workspace.schedule_records.iter().any(|record| {
                    record["id"] == task
                        && record["status"] == "active"
                        && schedule_task_involves(record, session)
                })
        })
    }

    fn finish_workspace_request(
        &mut self,
        receipt: RequestReceipt,
        finish: impl FnOnce(&mut ReactWorkspace) -> Option<Value>,
    ) -> bool {
        let client = &mut self.react_workspace;
        if self.closing || client.client.error.is_some() || !receipt.matches(client.client.serial) {
            return false;
        }
        let Some(result) = finish(client) else {
            return false;
        };
        client.send(receipt.message(result))
    }

    pub(super) fn flush_terminal_shells(&mut self, result: Result<Vec<Value>, String>) {
        let pending = std::mem::take(&mut self.react_workspace.pending_terminal_shells);
        if pending.is_empty() {
            return;
        }
        let payload = match result {
            Ok(shells) => json!({ "ok": true, "shells": shells }),
            Err(error) => json!({ "ok": false, "error": error }),
        };
        for receipt in pending {
            self.finish_workspace_request(receipt, |_| Some(payload.clone()));
        }
    }

    fn run_hosted_schedule_request(
        &mut self,
        request: u64,
        deletion: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if deletion
            .as_ref()
            .is_some_and(|(session, task)| self.hosted_schedule_task_scope(session, task).is_none())
        {
            self.react_workspace.reply(request, json!({"ok":false}));
            return;
        }
        let read = deletion.is_none();
        // Header and sidebar rows subscribe to active reminders only. The
        // manager and transcript must still see paused and ended records.
        use super::session_schedule::CatalogScope;
        let scope = if self.schedule_panel_open() {
            CatalogScope::All
        } else {
            CatalogScope::Active
        };
        let Some(task) = self.request_hosted_schedule(scope, deletion, cx) else {
            self.react_workspace.reply(request, json!({"ok":false}));
            return;
        };
        let receipt = self.react_workspace.receipt(request);
        if read {
            self.react_workspace.schedule_read = Some(receipt);
        }
        cx.spawn(async move |owner, cx| {
            let result = task.await.unwrap_or_else(|| json!({"ok":false}));
            let _ = owner.update(cx, |this, _| {
                this.finish_workspace_request(receipt, |client| {
                    if read && client.schedule_read == Some(receipt) {
                        client.schedule_read = None;
                        if result["ok"] == true
                            && let Some(records) = result["value"].as_array()
                        {
                            client.schedule_records.clone_from(records);
                        }
                    }
                    Some(result)
                });
            });
        })
        .detach();
    }

    fn run_cordis_panel_request(
        &mut self,
        request: u64,
        selection: Option<String>,
        command: CordisPanelCommand,
        cx: &mut Context<Self>,
    ) {
        if self.react_workspace.left_sidebar.collapsed()
            || (!matches!(command, CordisPanelCommand::Inventory)
                && self.selected_scope().map(|(_, id)| id) != selection)
        {
            self.react_workspace
                .reply(request, cordis_unavailable("Cordis 面板的会话已切换。"));
            return;
        }
        let Some(task) = self.request_cordis_panel(command, cx) else {
            self.react_workspace
                .reply(request, cordis_unavailable("Cordis Host 暂不可用。"));
            return;
        };
        let receipt = self.react_workspace.receipt(request);
        cx.spawn(async move |owner, cx| {
            let result = task
                .await
                .unwrap_or_else(|| cordis_unavailable("Cordis Host 请求未完成。"));
            let _ = owner.update(cx, |this, _| {
                this.finish_workspace_request(receipt, |_| Some(result));
            });
        })
        .detach();
    }

    fn retire_workspace_selection(
        &mut self,
        keep: Option<&TurnScope>,
        job_session: Option<&TurnScope>,
    ) {
        let client = &mut self.react_workspace;
        if let Some((_, _, cancel)) = client
            .subagent_request
            .take_if(|(scope, _, _)| Some(&*scope) != keep)
        {
            cancel.cancel();
        }
        client
            .subagent_projections
            .take_if(|(scope, _)| Some(&*scope) != keep);
        client.job_streams.retain(|stream, scope| {
            if Some(&*scope) == job_session {
                return true;
            }
            let _ = self.child_turns.submit_job_command(
                &scope.0,
                &scope.1,
                DesktopJobCommand::Close {
                    stream: stream.clone(),
                },
                |_| {},
            );
            false
        });
    }

    fn run_hosted_job_command(
        &mut self,
        session: &str,
        request: u64,
        command: DesktopJobCommand,
        cx: &mut Context<Self>,
    ) {
        let selected = self.selected_scope().filter(|scope| scope.1 == session);
        let may_kill = !self.is_archived();
        let client = &mut self.react_workspace;
        let mut opened = None;
        let scope = match &command {
            DesktopJobCommand::List { stream } | DesktopJobCommand::Follow { stream, .. } => {
                selected.filter(|scope| {
                    if client
                        .job_streams
                        .get(stream)
                        .is_some_and(|owner| owner != scope)
                    {
                        return false;
                    }
                    client.job_streams.insert(stream.clone(), scope.clone());
                    opened = Some(stream.clone());
                    true
                })
            }
            DesktopJobCommand::Next { stream } => {
                selected.filter(|scope| client.job_streams.get(stream) == Some(scope))
            }
            DesktopJobCommand::Close { stream } => {
                if client
                    .job_streams
                    .get(stream)
                    .is_some_and(|scope| scope.1 == session)
                {
                    client.job_streams.remove(stream)
                } else {
                    None
                }
            }
            DesktopJobCommand::Kill { .. } => selected.filter(|_| may_kill),
        };
        let result = move |client: &ReactWorkspace, job: Option<Value>| {
            client.reply(request, json!({"job":job}));
        };
        let Some(scope) = scope else {
            result(&self.react_workspace, None);
            return;
        };
        let (reply, receiver) = tokio::sync::oneshot::channel();
        let children = self.child_turns.clone();
        let receipt = client.receipt(request);
        if children
            .submit_job_command(&scope.0, &scope.1, command, move |result| {
                let _ = reply.send(result);
            })
            .is_err()
        {
            if let Some(stream) = opened {
                client.job_streams.remove(&stream);
            }
            result(client, None);
            return;
        }
        cx.spawn(async move |owner, cx| {
            let job = match receiver.await {
                Ok(ActionResult::Job(job)) => job,
                _ => None,
            };
            let retained = owner
                .update(cx, |this, _| {
                    if !this.is_turn_scope(&scope) {
                        return false;
                    }
                    this.finish_workspace_request(receipt, |client| {
                        opened
                            .as_ref()
                            .is_none_or(|stream| client.job_streams.get(stream) == Some(&scope))
                            .then(|| json!({"job":job}))
                    })
                })
                .unwrap_or(false);
            if !retained && let Some(stream) = opened {
                let _ = children.submit_job_command(
                    &scope.0,
                    &scope.1,
                    DesktopJobCommand::Close { stream },
                    |_| {},
                );
            }
        })
        .detach();
    }

    fn workspace_subagent_snapshot(&self, scope: &TurnScope) -> Option<Value> {
        let children: Vec<_> = self
            .messages
            .subagents()
            .iter()
            .map(|entry| entry.catalog_row())
            .collect();
        let projection = self
            .react_workspace
            .subagent_projections
            .as_ref()
            .filter(|(owner, _)| owner == scope)
            .map(|(_, value)| value);
        if children.is_empty() && !self.messages.has_team_board() && projection.is_none() {
            return None;
        }
        let nested = projection
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|values| values.values())
            .filter_map(|snapshot| snapshot["values"]["subagentCatalog"].as_array())
            .flatten();
        let mut running: Vec<_> = nested
            .chain(children.iter())
            .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
            .filter(|id| {
                self.child_turns
                    .running_count(&scope.0, &scope.1, std::iter::once(id.as_str()))
                    != 0
            })
            .collect();
        running.sort_unstable();
        running.dedup();
        let team = self.messages.hosted_team_board();
        Some(
            json!({"session":scope.1, "enabled":self.can_open_session_plugins(),
            "entries":children, "running":running, "projections":projection, "team":team}),
        )
    }

    fn refresh_subagent_catalog(&mut self, session: &str, request: u64, cx: &mut Context<Self>) {
        let Some(scope) = self
            .selected_scope()
            .filter(|scope| scope.1 == session && self.can_open_session_plugins())
        else {
            self.react_workspace.reply(request, Value::Bool(false));
            return;
        };
        let Ok(store) = self.store() else {
            self.react_workspace.reply(request, Value::Bool(false));
            return;
        };
        let receipt = self.react_workspace.receipt(request);
        let cancel = Cancellation::default();
        if let Some((_, replaced, previous)) =
            self.react_workspace
                .subagent_request
                .replace((scope.clone(), receipt, cancel.clone()))
        {
            previous.cancel();
            self.finish_workspace_request(replaced, |_| Some(Value::Bool(false)));
        }
        let target = scope.clone();
        let work = cx
            .background_executor()
            .spawn(async move { catalog_projections(&store, &target.0, &target.1, &cancel).ok() });
        cx.spawn(async move |owner, cx| {
            let projections = work.await;
            let _ = owner.update(cx, |this, cx| {
                if !this.is_turn_scope(&scope) {
                    return;
                }
                if this.finish_workspace_request(receipt, |client| {
                    if !client
                        .subagent_request
                        .as_ref()
                        .is_some_and(|(_, pending, _)| *pending == receipt)
                    {
                        return None;
                    }
                    client.subagent_request = None;
                    let ok = projections.is_some();
                    if let Some(projections) = projections {
                        client.subagent_projections = Some((scope, projections));
                    }
                    Some(Value::Bool(ok))
                }) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_catalog_child(
        &mut self,
        session: &str,
        parent: String,
        child: String,
        mode: &str,
        aside: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.selected_scope().filter(|scope| scope.1 == session) else {
            return;
        };
        let recorded = self
            .react_workspace
            .subagent_projections
            .as_ref()
            .filter(|(owner, _)| owner == &scope)
            .and_then(|(_, projections)| {
                projections[&parent]["values"]["subagentCatalog"].as_array()
            })
            .and_then(|entries| entries.iter().find(|entry| entry["id"] == child))
            .and_then(|entry| entry["mode"].as_str())
            .or_else(|| {
                (parent == session)
                    .then(|| {
                        self.messages
                            .subagents()
                            .iter()
                            .find(|entry| entry.id == child)
                            .and_then(|entry| entry.sidebar_mode)
                    })
                    .flatten()
            });
        let mode = match recorded.filter(|recorded| *recorded == mode) {
            Some("continuable") => "continuable",
            Some("one-shot") => "one-shot",
            Some("unknown") => "unknown",
            _ => return,
        };
        self.show_child(&scope, parent, child, mode, !aside, cx);
    }

    fn select_composer_workspace(
        &mut self,
        session: Option<String>,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let unavailable = "当前无法选择工作区。";
        if !self.composer_workspace_owner(&session) || !self.can_change_selection() {
            return Err(unavailable.into());
        }
        let picked = self
            .react_workspace
            .picked_workspace
            .take_if(|(owner, path)| *owner == session && path.to_string_lossy() == id);
        let path = picked
            .map(|(_, path)| path)
            .or_else(|| {
                self.workspace_paths()
                    .into_iter()
                    .find(|path| path.to_string_lossy() == id)
            })
            .ok_or(unavailable)?;
        if self
            .workspace
            .as_ref()
            .is_ok_and(|current| same_workspace(current, &path))
        {
            return Ok(());
        }
        self.create_workspace_session(path, cx);
        if self.session.as_ref().ok() == session.as_ref() {
            return Err(unavailable.into());
        }
        Ok(())
    }

    fn pick_composer_directory(
        &mut self,
        session: Option<String>,
        request: u64,
        cx: &mut Context<Self>,
    ) {
        let serial = self.react_workspace.client.serial;
        if !self.composer_workspace_owner(&session) || !self.can_change_selection() {
            self.react_workspace
                .reply(request, json!({"error":"当前无法选择工作区。"}));
            return;
        }
        self.react_workspace.picked_workspace = None;
        self.prompt_workspace_directory(cx, move |this, selection, _| {
            if this.react_workspace.client.serial != serial {
                return;
            }
            let selection = if this.composer_workspace_owner(&session) {
                selection
            } else {
                Ok(None)
            };
            let client = &mut this.react_workspace;
            let (path, error) = match selection {
                Ok(Some(path)) if path.is_dir() => {
                    client.picked_workspace = Some((session, path.clone()));
                    (Some(path), None)
                }
                Ok(Some(path)) => (None, Some(format!("工作区不可用：{}", path.display()))),
                Ok(None) => (None, None),
                Err(error) => (None, Some(error)),
            };
            client.reply(request, json!({"path":path, "error":error}));
        });
    }

    fn workspace_dialog_reply(&self, request: u64) -> impl FnOnce(Option<String>) + use<> {
        let client = &self.react_workspace;
        let serial = client.client.serial;
        let worker = client.client.worker.clone();
        move |error| {
            if let Some(worker) = worker {
                let _ = worker.try_send(json!({"kind":"dialogResult", "serial":serial, "request":request, "error":error}));
            }
        }
    }

    fn insert_workspace_before(&mut self, id: &str, before: Option<&str>, cx: &mut Context<Self>) {
        let paths = self.workspace_paths();
        let lookup = |id: &str| {
            paths
                .iter()
                .find(|path| path.to_string_lossy() == id)
                .map(PathBuf::as_path)
        };
        let Some(source) = lookup(id) else {
            return;
        };
        let anchor = match before {
            Some(id) => match lookup(id) {
                Some(path) => Some(path),
                None => return,
            },
            None => None,
        };
        match self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)
            .and_then(|home| WorkspaceFolders::insert_before(home, &paths, source, anchor))
        {
            Ok(folders) => self.workspace_folders = folders,
            Err(error) => self.status = Some(format!("无法保存工作区顺序：{error}")),
        }
        cx.notify();
    }

    fn save_workspace_view(
        &mut self,
        request: u64,
        mut view: WorkspaceView,
        cx: &mut Context<Self>,
    ) {
        const FLAT: &str = "__flat_session_order__";
        let client = &mut self.react_workspace;
        let items = client.snapshot["workspaces"]["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let sessions = &client.snapshot["sessions"]["byId"];
        view.session_order_by_account.retain(|account, order| {
            let members = items
                .iter()
                .find(|item| item["workspaceId"].as_str() == Some(account))
                .and_then(|item| item["sessionIds"].as_array());
            let mut seen = std::collections::HashSet::new();
            order.retain(|id| {
                sessions.get(id).is_some()
                    && seen.insert(id.clone())
                    && match account.as_str() {
                        FLAT => true,
                        "" => !items
                            .iter()
                            .filter_map(|item| item["sessionIds"].as_array())
                            .any(|ids| ids.iter().any(|entry| entry == id)),
                        _ => members.is_some_and(|ids| ids.iter().any(|entry| entry == id)),
                    }
            });
            account.is_empty() || account == FLAT || members.is_some()
        });
        let saved = if client.view_preferences == view {
            Ok(())
        } else {
            self.data_home
                .as_ref()
                .map_err(super::copy_io_error)
                .and_then(|home| SidebarPreferences::save_view(home, view.clone()))
        };
        match saved {
            Ok(()) => client.view_preferences = view,
            Err(error) => self.status = Some(format!("无法保存会话视图：{error}")),
        }
        client.send(
            json!({"kind":"workspaceViewResult", "request":request,"view":client.view_preferences}),
        );
        cx.notify();
    }

    fn workspace_sidebar_mutation(
        &mut self,
        id: &str,
        action: WorkspaceAction,
        cx: &mut Context<Self>,
    ) {
        if let Some((path, id)) = self.workspace_sidebar_scope(id)
            && matches!(
                self.update_workspace_session(&path, &id, action, false, cx),
                crate::compatibility_turns::ActionResult::WorkspaceActive(_)
            )
        {
            self.status = Some("会话仍在运行，请打开后确认归档。".into());
            cx.notify();
        }
    }

    fn start_sidebar_drag(&mut self, id: u32) {
        if !self.can_change_selection() {
            return;
        }
        let client = &mut self.react_workspace;
        let Some(row) = client
            .tree
            .as_ref()
            .and_then(|tree| tree.find(|node| node.id == id))
            .and_then(|node| node.row_drag.as_ref())
            .filter(|row| row.source)
        else {
            return;
        };
        let target_kind = if row.kind == RowDragKind::Workspace {
            RowDragKind::Group
        } else {
            RowDragKind::Session
        };
        client.drag = Some(SidebarDrag {
            source: id,
            target_kind,
            hover: Vec::new(),
        });
        client.row_drag_event(id, "dragStart", px(0.), &[]);
    }

    pub(super) fn move_sidebar_drag(&mut self, drag: &HostedRowDrag, cursor: Point<Pixels>) {
        let client = &mut self.react_workspace;
        let Some(active) = client
            .drag
            .as_ref()
            .filter(|active| drag.serial == client.client.serial && active.source == drag.id)
        else {
            return;
        };
        let targets = client.row_drag_targets(cursor, active.target_kind);
        let marker: Vec<_> = targets
            .iter()
            .map(|(id, bounds)| (*id, cursor.y >= bounds.center().y))
            .collect();
        if active.hover != marker {
            if let Some(active) = client.drag.as_mut() {
                active.hover = marker;
            }
            if let Some((id, _)) = targets.last() {
                client.row_drag_event(*id, "dragOver", cursor.y, &targets);
            }
        }
    }

    pub(super) fn drop_sidebar_drag(&mut self, drag: &HostedRowDrag, cursor: Point<Pixels>) {
        let client = &mut self.react_workspace;
        let Some(active) = client
            .drag
            .take_if(|active| drag.serial == client.client.serial && active.source == drag.id)
        else {
            return;
        };
        let targets = client.row_drag_targets(cursor, active.target_kind);
        if let Some((id, _)) = targets.last() {
            client.row_drag_event(*id, "drop", cursor.y, &targets);
        }
        client.row_drag_event(active.source, "dragEnd", cursor.y, &[]);
    }

    pub(super) fn cancel_sidebar_drag(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.react_workspace.drag.take().is_none() {
            return false;
        }
        self.react_workspace
            .send(json!({"kind":"cancelSidebarDrag"}));
        cx.stop_active_drag(window);
        cx.stop_propagation();
        true
    }

    pub(super) fn left_sidebar_width(&self) -> f32 {
        self.react_workspace.left_sidebar.width()
    }

    pub(super) fn left_sidebar_grip(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        use gpui::{DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
        let owner = cx.weak_entity();
        let dragging = move |cx: &gpui::App| {
            owner.upgrade().filter(|view| {
                view.read(cx)
                    .react_workspace
                    .left_sidebar
                    .drag_offset
                    .is_some()
            })
        };
        div()
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(6.))
            .occlude()
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.react_workspace.left_sidebar.drag_offset =
                        Some(event.position.x - px(this.left_sidebar_width()));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            // 预先注册窗口捕获，确保按下与释放在同一帧或指针离开分隔线时也能结束拖动。
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        let moving = dragging.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let Some(view) = moving(cx) else { return };
                            view.update(cx, |this, cx| {
                                let sidebar = &mut this.react_workspace.left_sidebar;
                                if event.pressed_button == Some(MouseButton::Left) {
                                    sidebar.drag_to(event.position.x);
                                } else {
                                    sidebar.drag_offset = None;
                                }
                                cx.stop_propagation();
                                cx.notify();
                            });
                        });
                        let release = dragging.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase != DispatchPhase::Capture || event.button != MouseButton::Left
                            {
                                return;
                            }
                            let Some(view) = release(cx) else { return };
                            view.update(cx, |this, cx| {
                                let sidebar = &mut this.react_workspace.left_sidebar;
                                sidebar.drag_to(event.position.x);
                                sidebar.drag_offset = None;
                                cx.stop_propagation();
                                cx.notify();
                            });
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
    }

    pub(super) fn handle_sidebar_search_escape(
        &self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let client = &self.react_workspace;
        if let Some(id) = client.input.id
            && client
                .input
                .state
                .read(cx)
                .focus_handle_ref()
                .is_focused(window)
            && event.keystroke.key == "escape"
            && !composing(&client.input.state, window, cx)
            && let Some(key) = Key::from_event(event)
        {
            client.event(id, "key", key.fields());
            return true;
        }
        false
    }

    pub(super) fn react_sidebar_navigation(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let Some(node) = self.left_sidebar_seat(LEFT_SIDEBAR_NAVIGATION) else {
            let error = self.react_workspace.client.error.as_deref()?;
            let summary = error.lines().next().unwrap_or(error);
            let colors = &cx.theme().colors;
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(format!("工作区界面加载失败 · {summary}"))
                    .child(
                        div()
                            .id("retry-workspace-client")
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(colors.border)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.retry_workspace_client(cx);
                            }))
                            .child("重新加载界面"),
                    )
                    .into_any_element(),
            );
        };
        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.render_workspace_surface(node, false, None, true, cx))
                .into_any_element(),
        )
    }

    fn left_sidebar_seat(&self, seat: &str) -> Option<&Node> {
        self.react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(seat))
    }

    pub(super) fn react_sidebar_titlebar_controls(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if let Some(caption) = self.left_sidebar_seat(LEFT_SIDEBAR_CAPTION) {
            return Some(self.render_workspace_node(caption, false, cx));
        }
        let toggle = self
            .left_sidebar_seat(LEFT_SIDEBAR_NAVIGATION)?
            .find(|node| node.native_slot.as_deref() == Some(LEFT_SIDEBAR_TOGGLE))?;
        Some(self.render_workspace_node(toggle, false, cx))
    }

    pub(super) fn left_sidebar_collapsed(&self) -> bool {
        self.react_workspace.left_sidebar.collapsed()
    }

    fn can_toggle_left_sidebar(&self) -> bool {
        !self.closing
            && self.title_editor.is_none()
            && self.archive_confirm.is_none()
            && self.markdown_image_preview.is_none()
            && !self.hosted_feedback_visible()
            && !self.input_control_dialog_visible()
            && self.react_workspace.dialog().is_none()
            && self.embedded_plugin_page != Some(PluginsPage::Settings)
            && (self.left_sidebar_seat(LEFT_SIDEBAR_NAVIGATION).is_some()
                || self.left_sidebar_seat(LEFT_SIDEBAR_CAPTION).is_some())
    }

    fn toggle_left_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.can_toggle_left_sidebar() {
            let sidebar = &mut self.react_workspace.left_sidebar;
            sidebar.set_collapsed(!sidebar.collapsed());
            cx.notify();
        }
    }

    pub(super) fn reveal_left_sidebar(&mut self, cx: &mut Context<Self>) {
        let sidebar = &mut self.react_workspace.left_sidebar;
        if sidebar.collapsed() {
            sidebar.set_collapsed(false);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(super) fn set_left_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.react_workspace.left_sidebar.set_collapsed(collapsed);
        cx.notify();
    }

    pub(super) fn shortcuts_managed(&self) -> bool {
        self.react_workspace.shortcut_keys.bindings.is_some()
    }

    pub(super) fn shortcut_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = KeyboardKey::new(&event.keystroke);
        if key.alt_graph
            || key.composing
            || self.closing
            || self.title_editor.is_some()
            || self.archive_confirm.is_some()
            || self.markdown_image_preview.is_some()
            || self.floating_file_visible()
            || self.hosted_feedback_visible()
            || self.input_control_dialog_visible()
            || self.embedded_plugin_page.is_some()
        {
            self.react_workspace.shortcut_keys.clear();
            return false;
        }
        let Some((command, blocked)) = self.react_workspace.shortcut_keys.key_down(&key) else {
            return false;
        };
        let client = &self.react_workspace;
        if composing(&self.composer, window, cx)
            || composing(&client.input.state, window, cx)
            || composing(&client.shortcut_input.state, window, cx)
            || self.tool_card_text_composing(window, cx)
        {
            self.react_workspace.shortcut_keys.clear();
            return false;
        }
        if client.dialog().is_some_and(|active| {
            !matches!(command, ShortcutCommand::Reference)
                || client
                    .portal_dialog(SHORTCUT_REFERENCE_SEAT)
                    .is_none_or(|dialog| dialog.id != active.id)
        }) {
            return false;
        }
        if !blocked && !event.is_held {
            match command {
                ShortcutCommand::Reference => {
                    if client.tree.is_none() || !client.send(json!({"kind":"shortcutReference"})) {
                        return false;
                    }
                    if client.portal_dialog(SHORTCUT_REFERENCE_SEAT).is_none()
                        && client.shortcut_origin.is_none()
                    {
                        self.react_workspace.shortcut_origin = window.focused(cx);
                    }
                }
                ShortcutCommand::Sidebar => {
                    if !self.can_toggle_left_sidebar() {
                        return false;
                    }
                    if client.left_sidebar_scope.contains_focused(window, cx) {
                        window.focus(&client.left_sidebar_toggle);
                    }
                    self.toggle_left_sidebar(cx);
                }
                ShortcutCommand::Search => self.open_session_search(cx),
                ShortcutCommand::Rename => self.begin_title_edit(cx),
                ShortcutCommand::Fork => self.fork_current_session(cx),
                ShortcutCommand::Archive => self.request_archive(false, cx),
                ShortcutCommand::OpenWorkspace => self.open_workspace_in_app(cx),
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn shortcut_key_up(
        &mut self,
        event: &gpui::KeyUpEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.react_workspace
            .shortcut_keys
            .key_up(&KeyboardKey::new(&event.keystroke));
    }

    fn sidebar_settings_node(&self) -> Option<&Node> {
        self.react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("sidebar.settings"))
    }

    pub(super) fn request_sidebar_settings_focus(&mut self) -> bool {
        let Some(id) = self
            .sidebar_settings_node()
            .and_then(|node| node.find(Node::focusable))
            .map(|node| node.id)
        else {
            return false;
        };
        self.react_workspace.requested_focus = Some(id);
        true
    }

    pub(super) fn react_session_header(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.session.as_ref().ok()?;
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(SESSION_HEADER_SEAT))?;
        Some(self.render_workspace_node(node, false, cx))
    }

    pub(super) fn react_session_panel_aside(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(SESSION_PANEL_ASIDE_SEAT))?;
        Some(self.render_workspace_node(node, false, cx))
    }

    pub(super) fn react_settings_panel(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("workspace.settings"))?;
        Some(self.render_workspace_node(node, false, cx))
    }

    pub(super) fn react_main_panel(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("workspace.main"))?;
        Some(self.render_workspace_node(node, false, cx))
    }

    pub(super) fn react_composer_workspace_picker(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some(COMPOSER_WORKSPACE_SEAT))?;
        Some(self.render_workspace_node(node, false, cx))
    }

    pub(super) fn react_conversation_welcome(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let node = self
            .react_workspace
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("conversation.hero.welcome"))?;
        Some(
            div()
                // Retain the welcome area's height beneath the preset popover.
                .when(self.agent_preset_popup_open(), |headline| {
                    headline.opacity(0.)
                })
                .child(self.render_workspace_node(node, false, cx))
                .into_any_element(),
        )
    }

    pub(super) fn react_conversation_background(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let client = &self.react_workspace;
        let id = client.canvas_id()?;
        let frame = client
            .tree
            .as_ref()?
            .find(|node| node.seat.as_deref() == Some("conversation.hero.frame"))?
            .id;
        let worker = client.client.worker.clone()?;
        Some(
            div()
                .id("conversation-hero-background")
                .absolute()
                .inset_0()
                .child(
                    client
                        .canvas
                        .layer(worker, client.client.serial, id, reduced_motion()),
                )
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, _| {
                    if !event.standard_click()
                        || event.mouse_position().is_none()
                        || !this.is_blank_conversation()
                        || !this.react_workspace.owns_canvas(id)
                        || this.agent_preset_popup_open()
                        || this.react_workspace.dialog().is_some()
                    {
                        return;
                    }
                    this.react_workspace
                        .event(frame, "click", json!({"detail":{"button":0}}));
                }))
                .into_any_element(),
        )
    }

    pub(super) fn react_workspace_portals(
        &self,
        viewport: gpui::Size<Pixels>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let client = &self.react_workspace;
        let mut items = Vec::new();
        if let Some(root) = &client.tree {
            root.visit(&mut |node| {
                if node.portal
                    // DSH-ADAPT[plugin-preview] 嵌入插件页打开时跳过 hover-card 预览，避免子窗口遮挡后仅露出左边。
                    && !(self.embedded_plugin_page.is_some()
                        && node.style.position_anchor.as_deref().is_some_and(|name| name.starts_with("hover-card:")))
                    && let Some(anchor) = node
                        .style
                        .position_anchor
                        .as_ref()
                        .and_then(|name| client.anchors.get(name))
                    && let Some(portal) = anchored_portal_at(
                        &cx.entity(),
                        anchor.clone(),
                        self.render_workspace_surface(node, true, Some(viewport), false, cx),
                        if node.style.position_above {
                            PortalPlacement::Above
                        } else if node.style.position_right {
                            PortalPlacement::Right
                        } else {
                            PortalPlacement::Below
                        },
                        |this| {
                            this.react_workspace.send(json!({"kind":"outside"}));
                        },
                    )
                {
                    items.push(portal);
                }
            });
        }
        if let Some(dialog) = client.dialog() {
            let overlay = modal_overlay(self.render_workspace_node(dialog, true, cx));
            if client
                .portal_dialog(SHORTCUT_REFERENCE_SEAT)
                .is_some_and(|shortcuts| shortcuts.id == dialog.id)
            {
                let focus = &client.shortcut_scope;
                items.push(
                    deferred(
                        rok_ui::components::interaction::trap_focus(
                            overlay.id("shortcut-reference"),
                            focus,
                        )
                        .track_focus(focus)
                        .tab_group(),
                    )
                    .with_priority(6)
                    .into_any_element(),
                );
            } else {
                items.push(deferred(overlay).with_priority(6).into_any_element());
            }
        }
        let toasts = ["workspace-notice", "schedule.notice", "chat.quota-notice"]
            .into_iter()
            .filter_map(|seat| {
                client
                    .tree
                    .as_ref()?
                    .find(|node| node.seat.as_deref() == Some(seat))?
                    .find(|node| node.portal && node.dom_role.as_deref() == Some("alert"))
            })
            .map(|node| self.render_workspace_node(node, true, cx))
            .collect::<Vec<_>>();
        if !toasts.is_empty() {
            items.push(
                deferred(
                    div()
                        .absolute()
                        .top(px(40.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w(relative(0.94))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children(toasts),
                        ),
                )
                .with_priority(7)
                .into_any_element(),
            );
        }
        items
    }

    pub(super) fn react_workspace_dialog_key(
        &self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let client = &self.react_workspace;
        let Some(key) = Key::from_event(event) else {
            return false;
        };
        if !matches!(key.key, "Escape" | "Tab") {
            return false;
        }
        let target = if let Some(dialog) = client.dialog() {
            let composing_any = (client.rename_input.id.is_some()
                && composing(&client.rename_input.state, window, cx))
                || (client.shortcut_input.id.is_some()
                    && composing(&client.shortcut_input.state, window, cx))
                || client
                    .panel_inputs
                    .values()
                    .any(|field| composing(&field.state, window, cx));
            if key.key != "Escape" || composing_any {
                return false;
            }
            Some(dialog.id)
        } else {
            if composing(&self.composer, window, cx) {
                return false;
            }
            client.tree.as_ref().and_then(|root| {
                root.anchored_menu_key_target(&key, |node| {
                    client
                        .focus
                        .get(&node.id)
                        .is_some_and(|handle| handle.is_focused(window))
                })
            })
        };
        let Some(target) = target else {
            return false;
        };
        client.event(target, "key", key.fields());
        cx.stop_propagation();
        true
    }

    fn render_workspace_node(&self, node: &Node, portal: bool, cx: &Context<Self>) -> AnyElement {
        self.render_workspace_surface(node, portal, None, false, cx)
    }

    pub(super) fn react_right_sidebar(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let node = self.left_sidebar_seat("sidebar.right")?;
        let full = self
            .child_panel
            .as_ref()
            .map(|p| p.full)
            .or_else(|| self.document_fullscreen())
            .unwrap_or(self.embedded_sidebar_fullscreen);
        let viewport = self.react_workspace.last_viewport.map_or(1280., |(w, _)| w);
        let width = (viewport * 0.45).clamp(300., (viewport * 0.7).max(300.));
        Some(
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .when(full, |d| d.flex_1())
                .when(!full, |d| d.w(px(width)).flex_shrink_0())
                .child(self.render_workspace_surface(node, false, None, true, cx)),
        )
    }

    pub(super) fn hosted_browser_slot_mounted(&self) -> bool {
        self.react_workspace.tree.as_ref().is_some_and(|root| {
            root.find(|node| {
                node.native_slot
                    .as_deref()
                    .is_some_and(|slot| slot.starts_with("sidebar-browser"))
            })
            .is_some()
        })
    }

    #[cfg(test)]
    pub(super) fn workspace_tree_ready(&self) -> bool {
        self.react_workspace.tree.is_some()
    }

    #[cfg(test)]
    pub(super) fn find_hosted_browser_input(&self) -> Option<(u32, String)> {
        self.react_workspace.tree.as_ref().and_then(|root| {
            root.find(|node| {
                node.input.as_ref().is_some_and(|i| {
                    i.placeholder == "输入 HTTP(S) 地址"
                        || node.label.as_deref() == Some("输入 HTTP(S) 地址")
                })
            })
            .map(|node| {
                (
                    node.id,
                    node.input
                        .as_ref()
                        .map(|i| i.value.clone())
                        .unwrap_or_default(),
                )
            })
        })
    }

    #[cfg(test)]
    pub(super) fn send_workspace_event_for_test(&self, id: u32, event: &str, fields: Value) {
        self.react_workspace.event(id, event, fields);
    }

    #[cfg(test)]
    pub(super) fn browser_loading_placeholder_visible(&self) -> bool {
        self.react_workspace.tree.as_ref().is_some_and(|root| {
            root.find(|node| node.seat.as_deref() == Some("sidebar.right"))
                .is_some_and(|right| {
                    right
                        .find(|node| node.text.as_deref() == Some("正在打开…"))
                        .is_some()
                })
        })
    }

    #[cfg(test)]
    pub(super) fn browser_input_ancestor_ids(&self, target_id: u32) -> Vec<(u32, String)> {
        fn describe(node: &Node, prefix: &str) -> String {
            format!(
                "{prefix}seat={:?} slot={:?} role={:?} label={:?} children={} {}",
                node.seat,
                node.native_slot,
                node.dom_role,
                node.label,
                node.children.len(),
                node.style.debug_layout_summary()
            )
        }
        fn walk<'a>(node: &'a Node, target_id: u32, path: &mut Vec<&'a Node>) -> bool {
            path.push(node);
            if node.id == target_id {
                return true;
            }
            for child in &node.children {
                if walk(child, target_id, path) {
                    return true;
                }
            }
            path.pop();
            false
        }
        let mut raw_path = Vec::new();
        let mut out = Vec::new();
        if let Some(root) = self.react_workspace.tree.as_ref() {
            let start = root
                .find(|node| node.seat.as_deref() == Some("sidebar.right"))
                .unwrap_or(root);
            walk(start, target_id, &mut raw_path);
            for node in &raw_path {
                out.push((node.id, describe(node, "")));
            }
            // Also include all direct children of `<form>` (grandparent of input) and `.bZwPEG_root` (great-grandparent).
            if raw_path.len() >= 3 {
                let form = raw_path[raw_path.len() - 3];
                for child in &form.children {
                    if !out.iter().any(|(id, _)| *id == child.id) {
                        out.push((child.id, describe(child, "form-child ")));
                    }
                }
            }
            if raw_path.len() >= 4 {
                let browser_root = raw_path[raw_path.len() - 4];
                for child in &browser_root.children {
                    if !out.iter().any(|(id, _)| *id == child.id) {
                        out.push((child.id, describe(child, "root-child ")));
                    }
                    for grand in &child.children {
                        if grand.native_slot.as_deref() == Some("sidebar-browser")
                            && !out.iter().any(|(id, _)| *id == grand.id)
                        {
                            out.push((grand.id, describe(grand, "viewport ")));
                        }
                    }
                }
            }
        }
        out
    }

    #[cfg(test)]
    pub(super) fn probe_input_field_bounds(
        &mut self,
        id: u32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        let is_new = !self.react_workspace.input_field_probes.contains_key(&id);
        let probe = self
            .react_workspace
            .input_field_probes
            .entry(id)
            .or_default()
            .clone();
        if is_new {
            cx.notify();
        }
        probe.get()
    }

    #[cfg(test)]
    pub(super) fn probe_node_bounds(
        &mut self,
        id: u32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        let is_new = !self.react_workspace.layout_probes.contains_key(&id);
        let probe = self
            .react_workspace
            .layout_probes
            .entry(id)
            .or_default()
            .clone();
        if is_new {
            cx.notify();
        }
        probe.get()
    }

    fn render_workspace_surface(
        &self,
        node: &Node,
        portal: bool,
        viewport: Option<gpui::Size<Pixels>>,
        omit_toggle: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let client = &self.react_workspace;
        let serial = client.client.serial;
        Surface {
            namespace: "react-workspace",
            show_portals: portal,
            inline_text: false,
            omit_native_slot: if omit_toggle {
                Some(LEFT_SIDEBAR_TOGGLE)
            } else if !self.has_agent_label() {
                Some("session-header-agent-label")
            } else {
                None
            },
            markdown: None,
            present: &|node| {
                let anchor = node
                    .style
                    .anchor_name
                    .as_ref()
                    .and_then(|name| client.anchors.get(name))
                    .cloned()
                    .or_else(|| client.menu_scrolls.bounds(node.id))
                    .or_else(|| client.rows.get(&node.id).cloned());
                #[cfg(test)]
                let anchor = anchor.or_else(|| client.layout_probes.get(&node.id).cloned());
                let native = match node.native_slot.as_deref() {
                    Some("sidebar-terminal") => self.render_terminal_leaf(node.id, cx),
                    Some("sidebar-browser") => Some(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .h_full()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .child(self.embedded_sidebar.clone())
                            .into_any_element(),
                    ),
                    Some("sidebar-subagent") => self.render_child_transcript_leaf(cx),
                    Some("sidebar-document" | "sidebar-review") => {
                        self.render_document_leaf(node.id, cx)
                    }
                    Some("session-header-agent-label") => self
                        .input_control_seat(super::react_input::InputControlSeat::AgentLabel, cx)
                        .map(IntoElement::into_any_element),
                    _ => None,
                };
                Presentation {
                    native,
                    viewport,
                    pointer_serial: serial,
                    bubble_mouse_down: true,
                    geometry: node
                        .measure
                        .then(|| {
                            Some((
                                client.geometries.get(&node.id)?,
                                client.client.worker.clone()?,
                                serial,
                            ))
                        })
                        .flatten(),
                    row_drag: (!portal && node.row_drag.as_ref().is_some_and(|row| row.source))
                        .then_some(serial),
                    input: client
                        .panel_inputs
                        .get(&node.id)
                        .into_iter()
                        .chain([&client.input, &client.rename_input, &client.shortcut_input])
                        .find(|input| input.id == Some(node.id))
                        .map(|input| &input.state),
                    markdown: client.panel_documents.get(&node.id).map(|(_, renderer)| {
                        super::react_host::MarkdownPresentation {
                            renderer,
                            resources: None,
                            font_size: 14.,
                            quote_transcript: false,
                        }
                    }),
                    image: client
                        .panel_icons
                        .get(&node.id)
                        .map(|(_, icon)| icon.clone())
                        .or_else(|| {
                            node.image.as_ref().and_then(|image| {
                                self.workspace_open
                                    .app_icon(&image.source)
                                    .or_else(|| super::react_host::decode_data_image(&image.source))
                            })
                        }),
                    anchor,
                    #[cfg(test)]
                    hover_probe: client.hover_probes.get(&node.id).cloned(),
                    #[cfg(test)]
                    input_field_probe: client.input_field_probes.get(&node.id).cloned(),
                    scroll: node.style.scroll.then_some(Scroll {
                        handle: if portal {
                            client
                                .menu_scrolls
                                .handle(node.id)
                                .or_else(|| client.panel_scrolls.get(&node.id))
                        } else {
                            client
                                .panel_scrolls
                                .get(&node.id)
                                .or(Some(&client.scroller))
                        },
                        max_height: None,
                        shrink: true,
                    }),
                    ..Presentation::control(client.focus.get(&node.id), FocusStyle::Ring)
                }
            },
            on_event: Rc::new(move |this, id, event, window, cx| {
                let client = &mut this.react_workspace;
                if client.client.serial != serial {
                    return;
                }
                match event {
                    Event::MouseDown(detail) => {
                        client.event(id, "mouseDown", json!({"detail":detail}))
                    }
                    Event::ContextMenu(_) => {
                        if let Some(handle) = client.focus.get(&id) {
                            window.focus(handle);
                            client.event(id, "focus", Value::Null);
                        }
                        client.event(id, "contextMenu", Value::Null);
                    }
                    Event::Pointer("pointerEnter") => client.event(
                        id,
                        "pointerEnter",
                        json!({"reducedMotion":reduced_motion()}),
                    ),
                    Event::Pointer(event) => client.event(id, event, Value::Null),
                    Event::PointerPosition(event, position, down) => client.event(
                        id,
                        event,
                        json!({
                            "detail": {
                                "clientX": f32::from(position.x),
                                "clientY": f32::from(position.y),
                                "buttons": u8::from(down),
                            }
                        }),
                    ),
                    Event::RowDragStart => this.start_sidebar_drag(id),
                    event => {
                        let keys = [
                            "Enter",
                            " ",
                            "Escape",
                            "ArrowDown",
                            "ArrowUp",
                            "ArrowLeft",
                            "ArrowRight",
                            "Home",
                            "End",
                        ];
                        if let Some((name, fields)) = event.control_message(&keys) {
                            client.event(id, name, fields);
                            if matches!(event, Event::Click | Event::Key(_)) {
                                cx.stop_propagation();
                            }
                        }
                    }
                }
            }),
        }
        .render(node, cx)
    }
}
