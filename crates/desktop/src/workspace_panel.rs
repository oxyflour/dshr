use super::{Conversation, TurnScope, next_hosted_text_id, react_file_menu::workspace_read};
use dshr_agent_core::{
    Cancellation,
    manual_terminal::{self, Action, Request, Selection, Update},
    win_file,
};
use gpui::{AnyElement, Context, Entity, FocusHandle, Keystroke, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, InputState};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::mpsc;

pub(super) struct TerminalService {
    requests: mpsc::Sender<Request>,
    pub(super) finished: async_channel::Receiver<()>,
}

struct Terminal {
    focus: FocusHandle,
    parser: vt100::Parser,
    tabs: Vec<(String, String)>,
    shells: Vec<(String, String)>,
    current: Option<String>,
    writable: bool,
    error: Option<String>,
    active: bool,
    needs_focus: bool,
    last_size: Option<(u16, u16)>,
    cell_metrics: Option<(f32, f32)>,
}

fn terminal_cursor_prefix(screen: &vt100::Screen, row: u16, col: u16) -> String {
    let mut prefix = String::new();
    for c in 0..col {
        if let Some(cell) = screen.cell(row, c) {
            if cell.is_wide_continuation() {
                continue;
            }
            let text = cell.contents();
            if text.is_empty() {
                prefix.push(' ');
            } else {
                prefix.push_str(&text);
            }
        } else {
            prefix.push(' ');
        }
    }
    prefix
}

fn terminal_font() -> gpui::Font {
    gpui::font("Consolas")
}

pub(super) struct Panel {
    pub(super) scope: TurnScope,
    ticket: u64,
    folder: PathBuf,
    files: Vec<(String, bool)>,
    error: Option<String>,
    search: Entity<InputState>,
    terminal: Option<Terminal>,
    pub(super) catalog: Option<Vec<String>>,
    web: bool,
    browsing: bool,
    pub(super) initial_guide: bool,
    _search: gpui::Subscription,
    observer: Option<gpui::Task<()>>,
}

impl Panel {
    pub(super) fn is_browsing(&self) -> bool {
        self.web && self.browsing
    }
}

pub(super) fn resolve_relative_folder(root: &Path, folder: &Path) -> io::Result<PathBuf> {
    if folder.as_os_str().is_empty() || folder == Path::new(".") {
        return Ok(PathBuf::new());
    }
    if folder.is_absolute() {
        let root_dir = win_file::physical_directory(root)?;
        let root_clean = win_file::unprefixed(&root_dir)?;
        let target_dir = win_file::physical_directory(folder)?;
        let target_clean = win_file::unprefixed(&target_dir)?;
        let rel = win_file::relative::relative(&root_clean, &target_clean)
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "目录位于工作区之外"))?;
        return Ok(rel);
    }
    Ok(folder.to_path_buf())
}

pub(super) fn list_files(
    home: &Path,
    root: &Path,
    folder: &Path,
) -> io::Result<Vec<(String, bool)>> {
    entries(home, root, folder)
}

fn entries(home: &Path, root: &Path, folder: &Path) -> io::Result<Vec<(String, bool)>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let cancel = Cancellation::default();
    let _lease = rt.block_on(workspace_read::authorize(
        home,
        workspace_read::Access::File,
        &cancel,
    ))?;
    let rel = resolve_relative_folder(root, folder)?;
    let base = win_file::physical_directory(root)?;
    let parent = win_file::relative::Parent::open(&base, &rel, false)?;
    let mut result = vec![];
    for entry in std::fs::read_dir(parent.location()?)? {
        let entry = entry?;
        use std::os::windows::fs::MetadataExt;
        let Ok(meta) = entry.metadata() else { continue };
        if meta.file_attributes() & 0x400 != 0 {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            result.push((name, meta.is_dir()));
        }
    }
    result.sort_by_cached_key(|(name, dir)| (!*dir, name.to_lowercase()));
    Ok(result)
}

pub(super) fn search_files_in_root(
    root: &Path,
    query: &str,
    include_hidden: bool,
    excluded_paths: &[String],
) -> io::Result<(Vec<(String, bool)>, bool)> {
    const MAX_MATCHES: usize = 200;
    const MAX_VISITED: usize = 8000;
    let needle = query.trim().to_lowercase();
    let base = win_file::physical_directory(root)?;
    let root_path = base;
    let excluded: Vec<String> = excluded_paths
        .iter()
        .map(|raw| {
            raw.trim()
                .trim_matches('/')
                .replace('\\', "/")
                .to_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect();
    let is_excluded = |rel: &str, name: &str| -> bool {
        let rel_l = rel.to_lowercase();
        let name_l = name.to_lowercase();
        excluded
            .iter()
            .any(|pat| name_l == *pat || rel_l == *pat || rel_l.starts_with(&format!("{pat}/")))
    };
    let mut stack = vec![(root_path, String::new())];
    let mut matches = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in read_dir.flatten() {
            use std::os::windows::fs::MetadataExt;
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.file_attributes() & 0x400 != 0 {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if is_excluded(&rel, &name) {
                continue;
            }
            children.push((entry.path(), name, rel, meta.is_dir()));
        }
        children.sort_by_cached_key(|(_, name, _, dir)| (!*dir, name.to_lowercase()));
        for (path, _name, rel, is_dir) in children {
            visited += 1;
            if visited > MAX_VISITED {
                truncated = true;
                return Ok((matches, truncated));
            }
            if needle.is_empty() || rel.to_lowercase().contains(&needle) {
                matches.push((rel.clone(), is_dir));
                if matches.len() >= MAX_MATCHES {
                    truncated = true;
                    return Ok((matches, truncated));
                }
            }
            if is_dir {
                stack.push((path, rel));
            }
        }
    }
    Ok((matches, truncated))
}

pub(super) fn normalize_browser_url(raw: &str) -> Result<url::Url, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入 HTTP 或 HTTPS 地址");
    }
    if trimmed.len() > 16384 {
        return Err("网址过长");
    }
    let has_scheme = trimmed.split_once(':').is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            && !rest.chars().next().is_some_and(|c| c.is_ascii_digit())
    });
    let candidate = if has_scheme {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed =
        url::Url::parse(&candidate).map_err(|_| "网址格式无效，请输入有效的 HTTP 或 HTTPS 地址")?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("不支持包含用户名或密码的网址");
    }
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("仅支持 HTTP 或 HTTPS 网页地址");
    }
    Ok(parsed)
}

pub(super) fn search_files(
    home: &Path,
    root: &Path,
    query: &str,
    include_hidden: bool,
    excluded_paths: &[String],
) -> io::Result<(Vec<(String, bool)>, bool)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let cancel = Cancellation::default();
    let _lease = rt.block_on(workspace_read::authorize(
        home,
        workspace_read::Access::File,
        &cancel,
    ))?;
    search_files_in_root(root, query, include_hidden, excluded_paths)
}

fn input(key: &Keystroke) -> Option<String> {
    let s = match key.key.as_str() {
        "enter" => "\r",
        "space" => " ",
        "backspace" => "\x7f",
        "tab" => "\t",
        "escape" => "\x1b",
        "up" => "\x1b[A",
        "down" => "\x1b[B",
        "right" => "\x1b[C",
        "left" => "\x1b[D",
        "delete" => "\x1b[3~",
        "home" => "\x1b[H",
        "end" => "\x1b[F",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        k if key.modifiers.control && k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => {
            return Some(char::from(k.as_bytes()[0] & 31).to_string());
        }
        _ => key.key_char.as_deref()?,
    };
    Some(if key.modifiers.alt {
        format!("\x1b{s}")
    } else {
        s.to_owned()
    })
}

impl Terminal {
    fn update(&mut self, update: Update) {
        match update {
            Update::Catalog {
                shells,
                tabs,
                selected,
            } => {
                self.shells = shells;
                self.tabs = tabs;
                if self.current != selected {
                    self.parser = vt100::Parser::default();
                    self.writable = false;
                    self.last_size = None;
                    if selected.is_some() {
                        self.needs_focus = true;
                    }
                }
                self.current = selected;
                self.error = None;
            }
            Update::Error(error) => self.error = Some(error),
            Update::Frame(frame) => match frame["type"].as_str() {
                Some("snapshot") => {
                    self.parser = vt100::Parser::new(
                        frame["rows"].as_u64().unwrap_or(24) as u16,
                        frame["cols"].as_u64().unwrap_or(80) as u16,
                        2000,
                    );
                    self.parser
                        .process(frame["screen"].as_str().unwrap_or_default().as_bytes());
                    self.writable = frame["writable"] == true;
                }
                Some("output") => self
                    .parser
                    .process(frame["data"].as_str().unwrap_or_default().as_bytes()),
                Some("resize") => self.parser.screen_mut().set_size(
                    frame["rows"].as_u64().unwrap_or(24) as u16,
                    frame["cols"].as_u64().unwrap_or(80) as u16,
                ),
                Some("exit") => {
                    self.writable = false;
                    self.error = Some("终端已退出".into());
                }
                Some("ack") if !frame["refusal"].is_null() => {
                    self.error = Some("终端拒绝了输入".into())
                }
                _ => {}
            },
        }
    }
}

impl Conversation {
    fn terminal_selection(&self) -> Option<Selection> {
        let panel = self.workspace_panel.as_ref()?;
        Some(Selection {
            session: panel.scope.1.clone(),
            workspace: panel.scope.0.clone(),
            current: self.working_directory.clone(),
            generation: panel.ticket,
        })
    }
    pub(super) fn hide_workspace_panel(&mut self) {
        if let (Some(owner), Some(service)) = (self.terminal_selection(), &self.terminal_service) {
            let _ = service.requests.try_send(Request(owner, Action::Hide));
        }
        self.workspace_panel = None;
        self.embedded_sidebar_open = false;
        self.embedded_sidebar_fullscreen = false;
    }
    pub(super) fn show_folder(
        &mut self,
        scope: TurnScope,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !self.is_turn_scope(&scope)
            || !self.can_open_session_plugins()
            || self.workspace_state.flags(&scope.1).archived
        {
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let full = self.embedded_sidebar_fullscreen;
        self.hide_workspace_panel();
        self.embedded_sidebar_open = true;
        self.embedded_sidebar_fullscreen = full;
        self.embedded_plugin_page = None;
        self.child_panel = None;
        self.close_documents(cx);
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        let ticket = next_hosted_text_id();
        let workspace = scope.0.clone();
        let path = folder.clone();
        let observer = cx.spawn(async move |view, cx| {
            loop {
                let args = (home.clone(), workspace.clone(), path.clone());
                let result = cx
                    .background_executor()
                    .spawn(async move { entries(&args.0, &args.1, &args.2) })
                    .await;
                if !view
                    .update(cx, |this, cx| {
                        let Some(panel) = this
                            .workspace_panel
                            .as_mut()
                            .filter(|p| p.ticket == ticket && p.terminal.is_none())
                        else {
                            return false;
                        };
                        let (files, error) = match result {
                            Ok(files) => (files, None),
                            Err(e) => (vec![], Some(e.to_string())),
                        };
                        if panel.files != files || panel.error != error {
                            panel.files = files;
                            panel.error = error;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        });
        let search = cx.new(|cx| InputState::new(cx).with_placeholder("筛选当前目录"));
        self.workspace_panel = Some(Panel {
            _search: cx.observe(&search, |_, _, cx| cx.notify()),
            web: false,
            browsing: false,
            initial_guide: false,
            catalog: None,
            scope,
            ticket,
            folder,
            files: vec![],
            search,
            error: None,
            terminal: None,
            observer: Some(observer),
        });
        cx.notify();
    }
    pub(super) fn show_session_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.selected_scope() else {
            return;
        };
        if !self.can_open_session_plugins() || self.workspace_state.flags(&scope.1).archived {
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        self.hide_workspace_panel();
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        self.child_panel = None;
        self.close_documents(cx);
        self.embedded_plugin_page = None;
        self.embedded_sidebar_open = true;
        let ticket = next_hosted_text_id();
        let preset = self.agent_preset.as_ref().map(|(id, _)| id.clone());
        let observer = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let exe = crate::compatibility_host::desktop_installation()?;
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        let profile = dshr_plugin_host::DesktopRegistrations::open(
                            dshr_agent_core::plugin_runtime(),
                            &exe,
                            &home,
                        )
                        .await?;
                        let inventory = profile.plugin_inventory().await?;
                        let selected = inventory["agentPresets"].as_array().and_then(|rows| {
                            rows.iter().find(|p| {
                                preset
                                    .as_ref()
                                    .map_or(p["isDefault"] == true, |id| p["id"] == *id)
                            })
                        });
                        let rows = selected
                            .and_then(|p| p["rows"].as_array())
                            .ok_or_else(|| io::Error::other("当前预设没有可用的插件清单"))?;
                        Ok::<_, io::Error>(
                            rows.iter()
                                .filter_map(|row| row["moduleName"].as_str().map(str::to_owned))
                                .collect::<Vec<_>>(),
                        )
                    })
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                if let Some(panel) = this
                    .workspace_panel
                    .as_mut()
                    .filter(|p| p.ticket == ticket && p.catalog.is_some())
                {
                    match result {
                        Ok(rows) => panel.catalog = Some(rows),
                        Err(error) => panel.error = Some(error.to_string()),
                    }
                    cx.notify();
                }
            });
        });
        let search = cx.new(|cx| InputState::new(cx).with_placeholder("筛选会话插件"));
        self.workspace_panel = Some(Panel {
            scope,
            ticket,
            folder: Default::default(),
            files: vec![],
            terminal: None,
            web: false,
            browsing: false,
            initial_guide: false,
            catalog: Some(vec![]),
            _search: cx.observe(&search, |_, _, cx| cx.notify()),
            search,
            error: None,
            observer: Some(observer),
        });
        cx.notify();
    }
    fn start_terminals(&mut self, cx: &mut Context<Self>) -> io::Result<()> {
        if self
            .terminal_service
            .as_ref()
            .is_some_and(|s| !s.requests.is_closed())
        {
            return Ok(());
        }
        let home = self
            .data_home
            .as_ref()
            .map_err(super::copy_io_error)?
            .clone();
        let exe = crate::compatibility_host::desktop_installation()?;
        let (requests, commands) = mpsc::channel(128);
        let (updates, mut events) = mpsc::channel(64);
        let (done, finished) = async_channel::bounded(1);
        let task = dshr_agent_core::plugin_runtime().dispatch_service(async move {
            let _done = done;
            manual_terminal::serve(&exe, &home, commands, updates).await
        })?;
        self.terminal_service = Some(TerminalService { requests, finished });
        cx.spawn(async move |view, cx| {
            while let Some((owner, event)) = events.recv().await {
                if view
                    .update(cx, |this, cx| {
                        if !this.is_turn_scope(&(owner.workspace, owner.session)) {
                            return;
                        }
                    if let Some(panel) = this
                        .workspace_panel
                        .as_mut()
                        .filter(|p| p.ticket == owner.generation)
                    {
                        if let Some(terminal) = panel.terminal.as_mut() {
                            let is_catalog = matches!(event, Update::Catalog { .. });
                            let is_error = matches!(event, Update::Error(_));
                            terminal.update(event);
                            if is_catalog {
                                let shells: Vec<serde_json::Value> = terminal
                                    .shells
                                    .iter()
                                    .map(|(path, name)| serde_json::json!({ "path": path, "name": name }))
                                    .collect();
                                this.flush_terminal_shells(Ok(shells));
                            } else if is_error {
                                let msg = terminal.error.clone().unwrap_or_else(|| "终端错误".into());
                                this.flush_terminal_shells(Err(msg));
                            }
                            cx.notify();
                        }
                    }
                    })
                    .is_err()
                {
                    return;
                }
            }
            if let Ok(Err(error)) = task.await {
                let _ = view.update(cx, |this, cx| {
                    this.flush_terminal_shells(Err(error.to_string()));
                    this.status = Some(error.to_string());
                    cx.notify()
                });
            }
        })
        .detach();
        Ok(())
    }
    fn terminal_action(&mut self, ticket: u64, action: Action, cx: &mut Context<Self>) {
        let Some(owner) = self.terminal_selection().filter(|s| s.generation == ticket) else {
            return;
        };
        if !self.is_turn_scope(&(owner.workspace.clone(), owner.session.clone()))
            || self.closing
            || self.workspace_state.flags(&owner.session).archived
        {
            return;
        }
        if matches!(action, Action::Open) {
            if let Err(error) = self.start_terminals(cx) {
                self.status = Some(error.to_string());
                cx.notify();
                return;
            }
            let Some(panel) = self.workspace_panel.as_mut() else {
                return;
            };
            self.embedded_sidebar.update(cx, |v, _| v.hide(false));
            panel.observer = None;
            panel.catalog = None;
            panel.web = false;
            panel.initial_guide = false;
            panel.terminal = Some(Terminal {
                focus: cx.focus_handle(),
                parser: vt100::Parser::default(),
                tabs: vec![],
                shells: vec![],
                current: None,
                writable: false,
                error: None,
                active: true,
                needs_focus: true,
                last_size: None,
                cell_metrics: None,
            });
            panel.search = cx.new(|cx| InputState::new(cx).with_placeholder("终端名称"));
        }
        if let Some(service) = &self.terminal_service
            && service.requests.try_send(Request(owner, action)).is_err()
        {
            self.status = Some("终端连接繁忙或已关闭".into());
        }
        cx.notify();
    }
    pub(super) fn open_browser_mode(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.terminal_selection() else {
            return;
        };
        if let Some(service) = &self.terminal_service {
            let _ = service.requests.try_send(Request(owner, Action::Hide));
        }
        let Some(p) = self.workspace_panel.as_mut() else {
            return;
        };
        p.observer = None;
        p.terminal = None;
        p.catalog = None;
        p.web = true;
        p.browsing = false;
        p.initial_guide = false;
        p.error = None;
        p.search = cx.new(|cx| InputState::new(cx).with_placeholder("https://"));
        self.embedded_sidebar.update(cx, |v, _| v.hide(false));
        cx.notify();
    }

    pub(super) fn show_guide_mode(&mut self, cx: &mut Context<Self>) {
        self.child_panel = None;
        self.close_documents(cx);
        if self.workspace_panel.is_none() && !self.open_embedded_sidebar(cx) {
            return;
        }
        if let Some(panel) = self.workspace_panel.as_mut() {
            panel.initial_guide = true;
            panel.web = false;
            if let Some(t) = panel.terminal.as_mut() {
                t.active = false;
            }
        }
        cx.notify();
    }

    pub(super) fn discover_terminal_shells(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Option<Vec<serde_json::Value>>, String> {
        if let Some(cached) = self
            .workspace_panel
            .as_ref()
            .and_then(|p| p.terminal.as_ref())
            .filter(|t| !t.shells.is_empty())
            .map(|t| {
                t.shells
                    .iter()
                    .map(|(path, name)| serde_json::json!({ "path": path, "name": name }))
                    .collect::<Vec<_>>()
            })
        {
            return Ok(Some(cached));
        }
        if self.workspace_panel.is_none() && !self.open_embedded_sidebar(cx) {
            return Err("无法打开工作区侧栏".into());
        }
        self.start_terminals(cx).map_err(|e| e.to_string())?;
        let Some(owner) = self.terminal_selection() else {
            return Err("当前会话不可用".into());
        };
        let Some(panel) = self.workspace_panel.as_mut() else {
            return Err("无法打开工作区侧栏".into());
        };
        if panel.terminal.is_none() {
            panel.terminal = Some(Terminal {
                focus: cx.focus_handle(),
                parser: vt100::Parser::default(),
                tabs: vec![],
                shells: vec![],
                current: None,
                writable: false,
                error: None,
                active: false,
                needs_focus: false,
                last_size: None,
                cell_metrics: None,
            });
        }
        if let Some(service) = &self.terminal_service {
            service
                .requests
                .try_send(Request(owner, Action::Open))
                .map_err(|_| "终端连接繁忙或已关闭".to_owned())?;
        }
        Ok(None)
    }

    pub(super) fn create_terminal_from_sidebar(
        &mut self,
        shell_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.child_panel = None;
        self.close_documents(cx);
        if self.workspace_panel.is_none() && !self.open_embedded_sidebar(cx) {
            return;
        }
        let Some(ticket) = self.workspace_panel.as_ref().map(|p| p.ticket) else {
            return;
        };
        let need_open = self
            .workspace_panel
            .as_ref()
            .and_then(|p| p.terminal.as_ref())
            .is_none();
        if need_open {
            self.terminal_action(ticket, Action::Open, cx);
        } else if let Some(panel) = self.workspace_panel.as_mut() {
            panel.observer = None;
            panel.catalog = None;
            panel.web = false;
            panel.initial_guide = false;
            if let Some(t) = panel.terminal.as_mut() {
                t.active = true;
                t.needs_focus = true;
            }
        }
        self.terminal_action(ticket, Action::Create(shell_path), cx);
    }

    pub(super) fn take_terminal_focus_request(&mut self) -> Option<FocusHandle> {
        let t = self.workspace_panel.as_mut()?.terminal.as_mut()?;
        if t.needs_focus && t.current.is_some() {
            t.needs_focus = false;
            Some(t.focus.clone())
        } else {
            None
        }
    }

    pub(super) fn right_sidebar_workspace_snapshot(
        &self,
        cx: &gpui::App,
    ) -> Option<serde_json::Value> {
        let p = self
            .workspace_panel
            .as_ref()
            .filter(|p| self.is_turn_scope(&p.scope))?;
        let active_kind = if p.web {
            "browser"
        } else if p.terminal.as_ref().is_some_and(|t| t.active) {
            "terminal"
        } else if p.initial_guide {
            "guide"
        } else {
            "files"
        };
        let terminal = p.terminal.as_ref().map(|t| {
            serde_json::json!({
                "current": t.current,
                "tabs": t.tabs.iter().map(|(id, name)| serde_json::json!({ "id": id, "name": name })).collect::<Vec<_>>(),
                "shells": t.shells.iter().map(|(path, name)| serde_json::json!({ "path": path, "name": name })).collect::<Vec<_>>(),
                "error": t.error,
            })
        });
        let browser = p.web.then(|| {
            serde_json::json!({
                "url": p.search.read(cx).text().to_string(),
                "browsing": p.browsing,
                "error": p.error.clone().or_else(|| self.embedded_sidebar.read(cx).error_text()),
            })
        });
        Some(serde_json::json!({
            "open": true,
            "session": p.scope.1,
            "fullscreen": self.embedded_sidebar_fullscreen,
            "activeKind": active_kind,
            "folder": p.folder.to_string_lossy(),
            "terminal": terminal,
            "browser": browser,
        }))
    }

    pub(super) fn render_terminal_leaf(
        &self,
        node_id: u32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let p = self
            .workspace_panel
            .as_ref()
            .filter(|p| self.is_turn_scope(&p.scope))?;
        let ticket = p.ticket;
        let t = p.terminal.as_ref()?;
        let wrap_probe = |el: AnyElement, label: &str| -> AnyElement {
            #[cfg(any(test, feature = "render-probe"))]
            {
                crate::conversation::bbox_probe::wrap(
                    el,
                    "region:sidebar.terminal",
                    "region",
                    label.to_owned(),
                    false,
                    "base",
                )
            }
            #[cfg(not(any(test, feature = "render-probe")))]
            {
                let _ = label;
                el
            }
        };
        let (term_bg, term_fg, term_muted, term_cursor) = {
            let colors = &cx.theme().colors;
            (
                colors.background,
                colors.foreground,
                colors.muted_foreground,
                colors.primary,
            )
        };
        if t.current.is_none() {
            let text = t
                .error
                .clone()
                .unwrap_or_else(|| "正在启动终端…".to_owned());
            let probe_label = t.error.as_deref().unwrap_or("终端 (启动中)");
            return Some(wrap_probe(
                div()
                    .id(("terminal-screen", node_id as usize))
                    .w_full()
                    .h_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(term_bg)
                    .text_color(term_muted)
                    .text_sm()
                    .child(text)
                    .into_any_element(),
                probe_label,
            ));
        }
        let focus = t.focus.clone();
        let screen = t.parser.screen();
        let (rows, cols) = screen.size();
        let cursor = screen.cursor_position();
        let (cell_w, line_h) = t.cell_metrics.unwrap_or((8.0, 18.0));
        let lines = screen.rows(0, cols).enumerate().map(|(i, line)| {
            let mut row = div().h(px(line_h)).whitespace_nowrap().child(line);
            if i == cursor.0 as usize && !screen.hide_cursor() {
                let prefix = terminal_cursor_prefix(screen, cursor.0, cursor.1);
                row = row.relative().child(
                    gpui::canvas(
                        move |_, window, _| {
                            if prefix.is_empty() {
                                return px(0.);
                            }
                            let run = gpui::TextRun {
                                len: prefix.len(),
                                font: terminal_font(),
                                color: term_fg,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            window
                                .text_system()
                                .shape_line(prefix.into(), px(14.), &[run], None)
                                .width
                        },
                        move |bounds, cursor_x, window, _| {
                            let cursor_h = (bounds.size.height - px(2.)).max(px(1.));
                            window.paint_quad(gpui::fill(
                                gpui::Bounds::new(
                                    gpui::point(
                                        bounds.origin.x + cursor_x,
                                        bounds.origin.y + px(1.),
                                    ),
                                    gpui::size(px(2.), cursor_h),
                                ),
                                term_cursor,
                            ));
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
            }
            row
        });
        let resize_owner = cx.entity().downgrade();
        let last_size = t.last_size;
        let prev_metrics = t.cell_metrics;
        let auto_focus = t.needs_focus.then(|| t.focus.clone());
        let focus_owner = cx.entity().downgrade();
        Some(wrap_probe(
            div()
                .id(("terminal-screen", node_id as usize))
                .w_full()
                .h_full()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .relative()
                .overflow_scroll()
                .p_2()
                .bg(term_bg)
                .text_color(term_fg)
                .font_family("Consolas")
                .text_size(px(14.))
                .line_height(px(line_h))
                .track_focus(&t.focus)
                .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                    window.focus(&focus)
                })
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    if let Some(data) = input(&event.keystroke) {
                        cx.stop_propagation();
                        if this
                            .workspace_panel
                            .as_ref()
                            .and_then(|p| p.terminal.as_ref())
                            .is_some_and(|t| t.writable)
                        {
                            this.terminal_action(ticket, Action::Input(data), cx);
                        }
                    }
                }))
                .child(
                    gpui::canvas(
                        move |bounds, window, _| {
                            const SAMPLE: &str = "0000000000000000";
                            let run = gpui::TextRun {
                                len: SAMPLE.len(),
                                font: terminal_font(),
                                color: term_fg,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                SAMPLE.into(),
                                px(14.),
                                &[run],
                                None,
                            );
                            let measured_cell_w =
                                (f32::from(shaped.width) / SAMPLE.len() as f32).max(1.0);
                            let measured_line_h = (f32::from(shaped.ascent)
                                + f32::from(shaped.descent))
                            .ceil()
                            .max(16.0);
                            let w = (f32::from(bounds.size.width) - 16.).max(0.);
                            let h = (f32::from(bounds.size.height) - 16.).max(0.);
                            let next_cols = ((w / measured_cell_w).floor() as u16).max(40);
                            let next_rows = ((h / measured_line_h).floor() as u16).max(12);
                            ((next_cols, next_rows), (measured_cell_w, measured_line_h))
                        },
                        move |_, (next, measured), window, cx| {
                            let auto_focus = auto_focus.clone();
                            let focus_owner = focus_owner.clone();
                            let resize_owner = resize_owner.clone();
                            let metrics_changed = prev_metrics.is_none_or(|(pw, ph)| {
                                (pw - measured.0).abs() > 0.05 || (ph - measured.1).abs() > 0.05
                            });
                            window.defer(cx, move |window, cx| {
                                if let Some(handle) = auto_focus.as_ref() {
                                    window.focus(handle);
                                    let _ = focus_owner.update(cx, |this, _| {
                                        let _ = this.take_terminal_focus_request();
                                    });
                                }
                                if last_size != Some(next) || metrics_changed {
                                    let _ = resize_owner.update(cx, |this, cx| {
                                        if let Some(p) = this
                                            .workspace_panel
                                            .as_mut()
                                            .filter(|p| p.ticket == ticket)
                                            && let Some(t) = p.terminal.as_mut()
                                        {
                                            let mut changed = false;
                                            if t.cell_metrics.is_none_or(|(pw, ph)| {
                                                (pw - measured.0).abs() > 0.05
                                                    || (ph - measured.1).abs() > 0.05
                                            }) {
                                                t.cell_metrics = Some(measured);
                                                changed = true;
                                            }
                                            if t.last_size != Some(next) {
                                                t.last_size = Some(next);
                                                if t.current.is_some() {
                                                    this.terminal_action(
                                                        ticket,
                                                        Action::Resize(next.0, next.1),
                                                        cx,
                                                    );
                                                }
                                                changed = true;
                                            }
                                            if changed {
                                                cx.notify();
                                            }
                                        }
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    div()
                        .w(px(cols as f32 * cell_w))
                        .h(px(rows as f32 * line_h))
                        .children(lines),
                )
                .into_any_element(),
            "终端",
        ))
    }

    pub(super) fn navigate_browser_url(&mut self, raw: &str, cx: &mut Context<Self>) {
        if self.workspace_panel.is_none() && !self.open_embedded_sidebar(cx) {
            return;
        }
        if let Some(p) = self.workspace_panel.as_ref()
            && !p.web
        {
            self.open_browser_mode(cx);
        }
        let Some(p) = self.workspace_panel.as_mut().filter(|p| p.web) else {
            return;
        };
        p.search
            .update(cx, |state, cx| state.set_text(raw.to_owned(), cx));
        match normalize_browser_url(raw) {
            Ok(url) => {
                p.browsing = true;
                p.error = None;
                self.embedded_sidebar
                    .update(cx, |v, cx| v.navigate(url, cx));
            }
            Err(message) => {
                p.error = Some(message.into());
                self.embedded_sidebar
                    .update(cx, |v, cx| v.set_error(message.into(), cx));
            }
        }
        cx.notify();
    }

    pub(super) fn terminal_action_current(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(ticket) = self.workspace_panel.as_ref().map(|p| p.ticket) {
            self.terminal_action(ticket, action, cx);
        }
    }

    pub(super) fn open_workspace_entry(
        &mut self,
        name: &str,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self
            .workspace_panel
            .as_ref()
            .map(|p| p.scope.clone())
            .or_else(|| self.selected_scope())
        else {
            return;
        };
        let current_folder = self
            .workspace_panel
            .as_ref()
            .map(|p| p.folder.clone())
            .unwrap_or_default();
        let candidate = PathBuf::from(name);
        let rel = if name == ".." {
            current_folder
                .parent()
                .map(Path::to_owned)
                .unwrap_or_default()
        } else if candidate.is_absolute() {
            match win_file::physical_directory(&scope.0).and_then(|base| {
                let root_clean = win_file::unprefixed(&base)?;
                let full_clean = win_file::resolve_file_path(&root_clean, &candidate)?;
                win_file::relative::relative(&root_clean, &full_clean).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::PermissionDenied, "outside workspace")
                })
            }) {
                Ok(rel) => rel,
                Err(_) => return,
            }
        } else if is_dir {
            current_folder.join(candidate)
        } else {
            let trimmed = name.trim_start_matches(['/', '\\']);
            if trimmed.contains('/') || trimmed.contains('\\') {
                PathBuf::from(trimmed)
            } else {
                current_folder.join(trimmed)
            }
        };
        if is_dir {
            self.show_folder(scope, rel, cx);
        } else if let Some(file) = scope
            .0
            .join(&rel)
            .to_str()
            .and_then(|s| crate::file_preview::FilePreview::new(s.into(), None))
        {
            self.open_workspace_sidebar(&scope, file, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relative_folder_handles_empty_absolute_and_escape() -> io::Result<()> {
        let root_dir = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let sub = root_dir.path().join("src").join("nested");
        std::fs::create_dir_all(&sub)?;

        assert_eq!(
            resolve_relative_folder(root_dir.path(), Path::new(""))?,
            PathBuf::new()
        );
        assert_eq!(
            resolve_relative_folder(root_dir.path(), Path::new("."))?,
            PathBuf::new()
        );
        assert_eq!(
            resolve_relative_folder(root_dir.path(), root_dir.path())?,
            PathBuf::new()
        );
        assert_eq!(
            resolve_relative_folder(root_dir.path(), &sub)?,
            PathBuf::from("src").join("nested")
        );
        assert_eq!(
            resolve_relative_folder(root_dir.path(), Path::new("src/nested"))?,
            PathBuf::from("src/nested")
        );
        let mixed = format!("{}/src/nested", root_dir.path().display());
        assert_eq!(
            resolve_relative_folder(root_dir.path(), Path::new(&mixed))?,
            PathBuf::from("src").join("nested")
        );
        let err = resolve_relative_folder(root_dir.path(), outside.path()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn normalize_browser_url_handles_bare_hosts_and_rejects_unsafe_inputs() {
        assert_eq!(
            normalize_browser_url("baidu.com").unwrap().as_str(),
            "https://baidu.com/"
        );
        assert_eq!(
            normalize_browser_url("http://127.0.0.1:8080/test")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8080/test"
        );
        assert_eq!(
            normalize_browser_url("127.0.0.1:8080").unwrap().as_str(),
            "https://127.0.0.1:8080/"
        );
        for bad in [
            "",
            "   ",
            "not a url",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:text/html,hi",
            "https://user:pass@example.com/",
        ] {
            assert!(normalize_browser_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn search_files_matches_substrings_and_respects_hidden_and_excludes() -> io::Result<()> {
        let root_dir = tempfile::tempdir()?;
        std::fs::create_dir_all(root_dir.path().join("src"))?;
        std::fs::create_dir_all(root_dir.path().join("node_modules/pkg"))?;
        std::fs::write(root_dir.path().join("README.md"), "hi")?;
        std::fs::write(root_dir.path().join("src/main.rs"), "fn main() {}")?;
        std::fs::write(root_dir.path().join(".secret.txt"), "hidden")?;
        std::fs::write(root_dir.path().join("node_modules/pkg/index.js"), "")?;

        let (found, truncated) =
            search_files_in_root(root_dir.path(), "main", false, &["node_modules".into()])?;
        assert!(!truncated);
        assert_eq!(found, vec![("src/main.rs".to_owned(), false)]);

        let (hidden_off, _) = search_files_in_root(root_dir.path(), "secret", false, &[])?;
        assert!(hidden_off.is_empty());

        let (hidden_on, _) = search_files_in_root(root_dir.path(), "secret", true, &[])?;
        assert_eq!(hidden_on, vec![(".secret.txt".to_owned(), false)]);

        let (excluded, _) =
            search_files_in_root(root_dir.path(), "index", false, &["node_modules".into()])?;
        assert!(excluded.is_empty());
        Ok(())
    }

    #[test]
    fn terminal_cursor_prefix_handles_ascii_spaces_and_cjk() {
        let mut parser = vt100::Parser::new(4, 24, 0);
        parser.process(b"ab  \xe4\xbd\xa0\xe5\xa5\xbdxy");
        let screen = parser.screen();
        assert_eq!(terminal_cursor_prefix(screen, 0, 0), "");
        assert_eq!(terminal_cursor_prefix(screen, 0, 2), "ab");
        assert_eq!(terminal_cursor_prefix(screen, 0, 4), "ab  ");
        assert_eq!(terminal_cursor_prefix(screen, 0, 6), "ab  你");
        assert_eq!(terminal_cursor_prefix(screen, 0, 8), "ab  你好");
        assert_eq!(terminal_cursor_prefix(screen, 0, 10), "ab  你好xy");
    }
}

#[cfg(test)]
pub(super) async fn exercise(
    window: gpui::WindowHandle<Conversation>,
    cx: &mut gpui::AsyncApp,
) -> io::Result<()> {
    use super::react_tool_cards::wait_for_main_window;
    window
        .update(cx, |this, _, cx| {
            this.open_plugins(crate::compatibility_host::PluginsPage::Session, cx);
        })
        .unwrap();
    wait_for_main_window(window, cx, "selected preset inventory", |this, _| {
        this.workspace_panel
            .as_ref()
            .and_then(|panel| panel.catalog.as_ref())
            .is_some_and(|rows| {
                rows.iter()
                    .any(|name| name.starts_with("@deepseek-ai/dsh-"))
            })
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            assert!(!this.embedded_sidebar.read(cx).started());
            this.hide_workspace_panel();
            assert!(this.open_embedded_sidebar(cx));
            assert!(this.terminal_service.is_none());
        })
        .unwrap();
    wait_for_main_window(window, cx, "workspace entries", |this, _| {
        this.workspace_panel
            .as_ref()
            .is_some_and(|p| p.files.iter().any(|(name, _)| name == "可见文件.txt"))
    })
    .await?;
    let ticket = window
        .update(cx, |this, _, cx| {
            let ticket = this.workspace_panel.as_ref().unwrap().ticket;
            this.terminal_action(ticket, Action::Open, cx);
            ticket
        })
        .unwrap();
    wait_for_main_window(window, cx, "shell discovery", |this, _| {
        this.workspace_panel
            .as_ref()
            .unwrap()
            .terminal
            .as_ref()
            .is_some_and(|t| !t.shells.is_empty())
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            let cmd = this
                .workspace_panel
                .as_ref()
                .unwrap()
                .terminal
                .as_ref()
                .unwrap()
                .shells
                .iter()
                .find(|(path, _)| path.to_lowercase().ends_with("cmd.exe"))
                .unwrap()
                .0
                .clone();
            this.terminal_action(ticket, Action::Create(Some(cmd)), cx);
        })
        .unwrap();
    wait_for_main_window(window, cx, "terminal snapshot", |this, _| {
        this.workspace_panel
            .as_ref()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .writable
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            this.terminal_action(
                ticket,
                Action::Input("echo gpui-%DSH_SESSION_ID%\r".into()),
                cx,
            );
        })
        .unwrap();
    let ready = |this: &Conversation, _: &gpui::Window| {
        this.workspace_panel
            .as_ref()
            .and_then(|p| p.terminal.as_ref())
            .is_some_and(|t| {
                t.writable
                    && t.parser
                        .screen()
                        .contents()
                        .contains(&format!("gpui-{}", this.selected_scope().unwrap().1))
            })
    };
    wait_for_main_window(window, cx, "terminal output", ready).await?;
    let (original, terminal_id) = window
        .update(cx, |this, _, cx| {
            let scope = this.selected_scope().unwrap();
            let id = this
                .workspace_panel
                .as_ref()
                .unwrap()
                .terminal
                .as_ref()
                .unwrap()
                .current
                .clone()
                .unwrap();
            this.open_session(scope.0.clone(), "schedule-neighbor".into(), cx);
            (scope, id)
        })
        .unwrap();
    wait_for_main_window(window, cx, "second session", |this, _| {
        this.selected_scope()
            .is_some_and(|s| s.1 == "schedule-neighbor")
            && this.workspace_panel.is_none()
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            assert!(this.open_embedded_sidebar(cx));
            let other = this.workspace_panel.as_ref().unwrap().ticket;
            this.terminal_action(other, Action::Open, cx);
        })
        .unwrap();
    wait_for_main_window(window, cx, "isolated terminal list", |this, _| {
        this.workspace_panel
            .as_ref()
            .and_then(|p| p.terminal.as_ref())
            .is_some_and(|t| !t.shells.is_empty() && t.tabs.is_empty())
    })
    .await?;
    window
        .update(cx, |this, _, cx| {
            this.open_session(original.0.clone(), original.1.clone(), cx)
        })
        .unwrap();
    wait_for_main_window(window, cx, "return to first", |this, _| {
        this.is_turn_scope(&original) && this.workspace_panel.is_none()
    })
    .await?;
    let reopened = window
        .update(cx, |this, _, cx| {
            this.hide_workspace_panel();
            assert!(this.open_embedded_sidebar(cx));
            let next = this.workspace_panel.as_ref().unwrap().ticket;
            assert_ne!(next, ticket);
            this.terminal_action(next, Action::Open, cx);
            this.terminal_action(ticket, Action::Close, cx);
            next
        })
        .unwrap();
    wait_for_main_window(window, cx, "retained terminal", ready).await?;
    window
        .update(cx, |this, _, cx| {
            assert_eq!(
                this.workspace_panel
                    .as_ref()
                    .unwrap()
                    .terminal
                    .as_ref()
                    .unwrap()
                    .current
                    .as_ref(),
                Some(&terminal_id)
            );
            this.terminal_action(reopened, Action::Close, cx);
        })
        .unwrap();
    wait_for_main_window(window, cx, "terminal closed", |this, _| {
        this.workspace_panel
            .as_ref()
            .unwrap()
            .terminal
            .as_ref()
            .unwrap()
            .tabs
            .is_empty()
    })
    .await?;
    let finished = window
        .update(cx, |this, _, cx| {
            assert!(!this.embedded_sidebar.read(cx).started());
            this.hide_workspace_panel();
            this.terminal_service.take().unwrap().finished
        })
        .unwrap();
    let _ = finished.recv().await;
    Ok(())
}

#[test]
#[ignore = "requires live Win32 GPUI window, libnode.dll, and system WebView2 Runtime"]
fn conversation_browser_navigate_invalid_and_local_url_e2e() {
    use std::sync::{Arc, atomic::Ordering};
    use std::time::{Duration, Instant};

    let dsh_exe = crate::compatibility_host::desktop_installation()
        .expect("DSHR_DESKTOP_DSH or installed DSH 0.3.0-rc.5 required for live browser E2E");
    assert!(
        dsh_exe.is_file(),
        "DSH executable does not exist: {}",
        dsh_exe.display()
    );

    let (url, hit, stop) = crate::web_compat::sidebar::tests::start_test_http_server_for_e2e();
    let hit_check = Arc::clone(&hit);
    let failed = Arc::new(std::sync::Mutex::new(None::<String>));
    let failed_out = Arc::clone(&failed);
    let temp = tempfile::tempdir().expect("temp data home");
    let home = temp.path().to_path_buf();
    let workspace = home.join("ws");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let script = home.join("script.json");
    std::fs::write(&script, r#"[{"text":["browser e2e"]}]"#).expect("write script");
    let outcome = dshr_agent_core::run_interactive_turn(
        dshr_agent_core::InteractiveTurn {
            data_dir: home.join("sessions"),
            workspace: workspace.clone(),
            dsh_home: home.clone(),
            session_id: "browser-e2e".into(),
            prompt: "hi".into(),
            submitted_prompt: None,
            model: None,
            default_model: None,
            default_permission: None,
            input: None,
            managed_provider_home: None,
            desktop_image_runtime: None,
            scripted_model: Some(script),
            allowed_tools: Default::default(),
        },
        &dshr_agent_core::Cancellation::default(),
        &mut |_| Ok(()),
        None,
    )
    .expect("seed browser e2e session");
    assert_eq!(outcome, dshr_agent_core::TurnOutcome::Completed);
    let sessions = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))
        .expect("open sessions")
        .list()
        .expect("list sessions");

    crate::desktop_application()
        .with_assets(crate::DesktopAssets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::centered(None, gpui::size(px(1280.), px(820.)), app);
            let window = app
                .open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |window, cx| {
                        cx.new(|cx| {
                            let mut view = Conversation::with_location(
                                Ok(home.clone()),
                                Ok(workspace.clone()),
                                cx,
                            );
                            view.main_window = Some(window.window_handle());
                            view.session = Ok("browser-e2e".into());
                            view.sessions = sessions;
                            view.agent_preset_locked = true;
                            view
                        })
                    },
                )
                .expect("open Conversation browser E2E window");

            let conv = window.entity(app).expect("conversation entity");
            let clock = app.background_executor().clone();
            let url_for_nav = url.clone();
            app.spawn(async move |cx| {
                let _ = conv.update(cx, |this, cx| {
                    if !this.open_embedded_sidebar(cx) {
                        *failed_out.lock().unwrap() =
                            Some("expected embedded sidebar to open".into());
                        return;
                    }
                    this.open_browser_mode(cx);
                });

                // Wait for real React workspace to mount `sidebar-browser` and its address input.
                let mount_deadline = Instant::now() + Duration::from_secs(20);
                let mut mounted_seen = false;
                let mut tree_ready = false;
                let mut panel_web = false;
                let mut input_id = None;
                let mut client_error = None;
                while Instant::now() < mount_deadline {
                    let (tree, web, mounted, input, err) = conv
                        .read_with(cx, |this, _| {
                            (
                                this.workspace_tree_ready(),
                                this.workspace_panel.as_ref().is_some_and(|p| p.web),
                                this.hosted_browser_slot_mounted(),
                                this.find_hosted_browser_input().map(|(id, _)| id),
                                this.react_workspace.client.error.clone(),
                            )
                        })
                        .unwrap_or((false, false, false, None, None));
                    tree_ready = tree;
                    panel_web = web;
                    if let Some(err) = err {
                        client_error = Some(err);
                        break;
                    }
                    if mounted {
                        mounted_seen = true;
                    }
                    if mounted && input.is_some() {
                        input_id = input;
                        break;
                    }
                    clock.timer(Duration::from_millis(50)).await;
                }

                if let Some(err) = client_error {
                    *failed_out.lock().unwrap() =
                        Some(format!("react_workspace failed to start: {err}"));
                } else if !mounted_seen || input_id.is_none() {
                    *failed_out.lock().unwrap() = Some(format!(
                        "Timed out waiting for sidebar-browser mount (tree_ready={tree_ready}, panel_web={panel_web}, mounted_seen={mounted_seen}, input_found={})",
                        input_id.is_some()
                    ));
                } else {
                    let input_id = input_id.unwrap();
                    // Assert BOTH the outer wrapper and the rendered `rok_ui::Input` fill the toolbar.
                    let probe_deadline = Instant::now() + Duration::from_secs(5);
                    let mut outer_width = 0.0_f32;
                    let mut field_width = 0.0_f32;
                    while Instant::now() < probe_deadline {
                        let (outer, field) = conv
                            .update(cx, |this, cx| {
                                let outer = this.probe_node_bounds(input_id, cx);
                                let field = this.probe_input_field_bounds(input_id, cx);
                                (outer, field)
                            })
                            .unwrap_or((None, None));
                        if let Some(bounds) = outer {
                            outer_width = f32::from(bounds.size.width);
                        }
                        if let Some(bounds) = field {
                            field_width = f32::from(bounds.size.width);
                        }
                        if outer.is_some() && field.is_some() {
                            break;
                        }
                        clock.timer(Duration::from_millis(25)).await;
                    }
                    eprintln!("browser address bar outer={outer_width}px field={field_width}px");
                    if outer_width < 200.0
                        || field_width < 200.0
                        || (outer_width - field_width).abs() > 2.0
                    {
                        let ancestors = conv
                            .read_with(cx, |this, _| this.browser_input_ancestor_ids(input_id))
                            .unwrap_or_default();
                        let ancestor_ids: Vec<u32> = ancestors.iter().map(|(id, _)| *id).collect();
                        let mut lines = Vec::new();
                        for _ in 0..15 {
                            let all_ready = conv
                                .update(cx, |this, cx| {
                                    let mut ready = true;
                                    for id in &ancestor_ids {
                                        if this.probe_node_bounds(*id, cx).is_none() {
                                            ready = false;
                                        }
                                    }
                                    ready
                                })
                                .unwrap_or(false);
                            if all_ready {
                                break;
                            }
                            clock.timer(Duration::from_millis(25)).await;
                        }
                        for (id, desc) in &ancestors {
                            let b = conv
                                .update(cx, |this, cx| this.probe_node_bounds(*id, cx))
                                .ok()
                                .flatten();
                            lines.push(format!("  [{id}] bounds={b:?} {desc}"));
                        }
                        let wv_bounds = conv
                            .read_with(cx, |this, cx| this.embedded_sidebar.read(cx).last_bounds())
                            .ok()
                            .flatten();
                        eprintln!(
                            "=== browser address bar outer={outer_width}px field={field_width}px ===\n{}\nSidebarWebView last_bounds={wv_bounds:?}",
                            lines.join("\n")
                        );
                        *failed_out.lock().unwrap() = Some(format!(
                            "Expected browser address bar outer & field width >= 200px and aligned, got outer={outer_width}px field={field_width}px"
                        ));
                    }

                    // 1) Back-to-back change + Enter without artificial sleep verifies flushSync.
                    if failed_out.lock().unwrap().is_none() {
                        let _ = conv.update(cx, |this, _| {
                            this.send_workspace_event_for_test(
                                input_id,
                                "change",
                                serde_json::json!({ "value": url_for_nav.as_str() }),
                            );
                            this.send_workspace_event_for_test(
                                input_id,
                                "key",
                                serde_json::json!({ "key": "Enter" }),
                            );
                        });

                        let deadline = Instant::now() + Duration::from_secs(20);
                        while Instant::now() < deadline {
                            if hit_check.load(Ordering::SeqCst) {
                                break;
                            }
                            let (err, panel_err, ws_err) = conv
                                .read_with(cx, |this, cx| {
                                    (
                                        this.embedded_sidebar.read(cx).error_text(),
                                        this.workspace_panel.as_ref().and_then(|p| p.error.clone()),
                                        this.react_workspace.client.error.clone(),
                                    )
                                })
                                .unwrap_or((None, None, None));
                            if let Some(err) = ws_err {
                                *failed_out.lock().unwrap() =
                                    Some(format!("react_workspace crashed on navigate: {err}"));
                                break;
                            }
                            if let Some(err) = err {
                                *failed_out.lock().unwrap() =
                                    Some(format!("SidebarWebView error: {err}"));
                                break;
                            }
                            if let Some(err) = panel_err {
                                *failed_out.lock().unwrap() = Some(format!("Panel error: {err}"));
                                break;
                            }
                            clock.timer(Duration::from_millis(50)).await;
                        }
                        if failed_out.lock().unwrap().is_none() && !hit_check.load(Ordering::SeqCst)
                        {
                            *failed_out.lock().unwrap() = Some(
                                "Timed out waiting for WebView2 HTTP request via React address bar"
                                    .into(),
                            );
                        }
                    }

                    // Wait for WebView2 to finish mounting and verify non-collapsed bounds + overlay cleared.
                    if failed_out.lock().unwrap().is_none() {
                        let layout_deadline = Instant::now() + Duration::from_secs(5);
                        let mut last_bounds = None;
                        let mut loaded = false;
                        let mut overlay_visible = true;
                        while Instant::now() < layout_deadline {
                            let (b, l, o) = conv
                                .read_with(cx, |this, cx| {
                                    let view = this.embedded_sidebar.read(cx);
                                    (
                                        view.last_bounds(),
                                        view.is_loaded(),
                                        this.browser_loading_placeholder_visible(),
                                    )
                                })
                                .unwrap_or((None, false, true));
                            last_bounds = b;
                            loaded = l;
                            overlay_visible = o;
                            if loaded
                                && !overlay_visible
                                && last_bounds.is_some_and(|b| b.width >= 200 && b.height >= 200)
                            {
                                break;
                            }
                            clock.timer(Duration::from_millis(50)).await;
                        }
                        if !loaded
                            || !last_bounds.is_some_and(|b| b.width >= 200 && b.height >= 200)
                        {
                            *failed_out.lock().unwrap() = Some(format!(
                                "WebView2 bounds collapsed or not loaded: loaded={loaded}, bounds={last_bounds:?}"
                            ));
                        } else if overlay_visible {
                            *failed_out.lock().unwrap() = Some(
                                "Loading overlay 正在打开… remained stuck after navigation".into(),
                            );
                        }
                    }
                }

                // 2) Submit invalid URL via real React input and verify localized error without crashing.
                if failed_out.lock().unwrap().is_none() {
                    let current_input = conv
                        .read_with(cx, |this, _| {
                            this.find_hosted_browser_input().map(|(id, _)| id)
                        })
                        .unwrap_or(None);
                    let Some(current_input) = current_input else {
                        *failed_out.lock().unwrap() =
                            Some("browser address input no longer mounted".into());
                        let _ = window.update(cx, |this, window, app| {
                            let _ = this.embedded_sidebar.update(app, |v, cx| v.shutdown(cx));
                            window.remove_window();
                            app.quit();
                        });
                        return;
                    };
                    let _ = conv.update(cx, |this, _| {
                        this.send_workspace_event_for_test(
                            current_input,
                            "change",
                            serde_json::json!({ "value": "javascript:alert(1)" }),
                        );
                    });
                    let echo_deadline = Instant::now() + Duration::from_secs(5);
                    let mut synced_id = None;
                    while Instant::now() < echo_deadline {
                        let current = conv
                            .read_with(cx, |this, _| this.find_hosted_browser_input())
                            .unwrap_or(None);
                        if let Some((id, val)) = current
                            && val == "javascript:alert(1)"
                        {
                            synced_id = Some(id);
                            break;
                        }
                        clock.timer(Duration::from_millis(25)).await;
                    }
                    let Some(submit_id) = synced_id else {
                        *failed_out.lock().unwrap() =
                            Some("browser address input did not echo invalid URL".into());
                        let _ = window.update(cx, |this, window, app| {
                            let _ = this.embedded_sidebar.update(app, |v, cx| v.shutdown(cx));
                            window.remove_window();
                            app.quit();
                        });
                        return;
                    };
                    let _ = conv.update(cx, |this, _| {
                        this.send_workspace_event_for_test(
                            submit_id,
                            "key",
                            serde_json::json!({ "key": "Enter" }),
                        );
                    });
                    let err_deadline = Instant::now() + Duration::from_secs(5);
                    let mut saw_error = false;
                    let mut last_err = None;
                    let mut last_panel_err = None;
                    let mut last_mounted = false;
                    while Instant::now() < err_deadline {
                        let (err, panel_err, mounted, ws_err) = conv
                            .read_with(cx, |this, cx| {
                                (
                                    this.embedded_sidebar.read(cx).error_text(),
                                    this.workspace_panel.as_ref().and_then(|p| p.error.clone()),
                                    this.hosted_browser_slot_mounted(),
                                    this.react_workspace.client.error.clone(),
                                )
                            })
                            .unwrap_or((None, None, false, None));
                        last_err = err.clone();
                        last_panel_err = panel_err;
                        last_mounted = mounted;
                        if let Some(ws_err) = ws_err {
                            *failed_out.lock().unwrap() = Some(format!(
                                "react_workspace crashed on invalid URL: {ws_err}"
                            ));
                            break;
                        }
                        if err
                            .as_deref()
                            .is_some_and(|msg| msg.contains("仅支持 HTTP 或 HTTPS"))
                            && mounted
                        {
                            saw_error = true;
                            break;
                        }
                        clock.timer(Duration::from_millis(50)).await;
                    }
                    if failed_out.lock().unwrap().is_none() && !saw_error {
                        *failed_out.lock().unwrap() = Some(format!(
                            "Expected localized error fallback after submitting javascript:alert(1) via React input (last_err={last_err:?}, last_panel_err={last_panel_err:?}, last_mounted={last_mounted})"
                        ));
                    }
                }

                // 3) Submit empty URL via direct Rust helper and verify error fallback.
                if failed_out.lock().unwrap().is_none() {
                    let _ = conv.update(cx, |this, cx| {
                        this.navigate_browser_url("   ", cx);
                        if this.embedded_sidebar.read(cx).error_text().is_none() {
                            *failed_out.lock().unwrap() =
                                Some("expected localized error for empty URL".into());
                        }
                    });
                }

                let _ = window.update(cx, |this, window, app| {
                    let _ = this.embedded_sidebar.update(app, |v, cx| v.shutdown(cx));
                    window.remove_window();
                    app.quit();
                });
            })
            .detach();
        });

    stop.store(true, Ordering::SeqCst);
    let err = failed.lock().unwrap().take();
    assert!(err.is_none(), "{err:?}");
    assert!(
        hit.load(Ordering::SeqCst),
        "WebView2 did not request test HTTP server via Conversation"
    );
}
