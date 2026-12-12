use super::{Conversation, TurnScope, next_hosted_text_id, react_file_menu::workspace_read};
use dshr_agent_core::{
    Cancellation,
    manual_terminal::{self, Action, Request, Selection, Update},
    win_file,
};
use gpui::{Context, Div, Entity, FocusHandle, Keystroke, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Input, InputState};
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
    _search: gpui::Subscription,
    observer: Option<gpui::Task<()>>,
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
    let base = win_file::physical_directory(root)?;
    let parent = win_file::relative::Parent::open(&base, folder, false)?;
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
                        if let Some(terminal) = this
                            .workspace_panel
                            .as_mut()
                            .filter(|p| p.ticket == owner.generation)
                            .and_then(|p| p.terminal.as_mut())
                        {
                            terminal.update(event);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            if let Ok(Err(error)) = task.await {
                let _ = view.update(cx, |this, cx| {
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
            let panel = self.workspace_panel.as_mut().unwrap();
            self.embedded_sidebar.update(cx, |v, _| v.hide(false));
            panel.observer = None;
            panel.catalog = None;
            panel.web = false;
            panel.terminal = Some(Terminal {
                focus: cx.focus_handle(),
                parser: vt100::Parser::default(),
                tabs: vec![],
                shells: vec![],
                current: None,
                writable: false,
                error: None,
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
    pub(super) fn workspace_view(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self
            .workspace_panel
            .as_ref()
            .filter(|p| self.is_turn_scope(&p.scope))?;
        let colors = &cx.theme().colors;
        let ticket = p.ticket;
        let full = self.embedded_sidebar_fullscreen;
        let mut pane =
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .border_l_1()
                .border_color(colors.border)
                .bg(colors.background)
                .when(full, |d| d.flex_1())
                .when(!full, |d| d.w(px(500.)).flex_shrink_0())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .p_2()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(Button::new("panel-files").small().label("文件").on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(p) =
                                    this.workspace_panel.as_ref().filter(|p| p.ticket == ticket)
                                {
                                    this.show_folder(p.scope.clone(), p.folder.clone(), cx)
                                }
                            }),
                        ))
                        .child(
                            Button::new("panel-terminal")
                                .small()
                                .label("终端")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.terminal_action(ticket, Action::Open, cx)
                                })),
                        )
                        .child(Button::new("panel-web").small().label("浏览器").on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(owner) =
                                    this.terminal_selection().filter(|o| o.generation == ticket)
                                {
                                    if let Some(service) = &this.terminal_service {
                                        let _ =
                                            service.requests.try_send(Request(owner, Action::Hide));
                                    }
                                    let p = this.workspace_panel.as_mut().unwrap();
                                    p.observer = None;
                                    p.terminal = None;
                                    p.catalog = None;
                                    p.web = true;
                                    p.browsing = false;
                                    p.error = None;
                                    p.search = cx
                                        .new(|cx| InputState::new(cx).with_placeholder("https://"));
                                    this.embedded_sidebar.update(cx, |v, _| v.hide(false));
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(Button::new("panel-catalog").small().label("插件").on_click(
                            cx.listener(move |this, _, _, cx| this.show_session_catalog(cx)),
                        ))
                        .child(div().flex_1())
                        .child(
                            Button::new("panel-mode")
                                .ghost()
                                .small()
                                .label(if full { "停靠" } else { "展开" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.embedded_sidebar_fullscreen = !full;
                                    if this
                                        .workspace_panel
                                        .as_ref()
                                        .is_some_and(|p| p.terminal.is_some())
                                    {
                                        this.terminal_action(
                                            ticket,
                                            Action::Resize(if full { 60 } else { 100 }, 28),
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("panel-dismiss")
                                .ghost()
                                .small()
                                .label("关闭")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.embedded_sidebar.update(cx, |v, _| v.hide(false));
                                    this.hide_workspace_panel();
                                    cx.notify();
                                })),
                        ),
                );
        if let Some(rows) = &p.catalog {
            let query = p.search.read(cx).text().to_lowercase();
            let title = self
                .agent_preset
                .as_ref()
                .map(|(_, name)| name.as_str())
                .unwrap_or("默认预设");
            return Some(
                pane.child(div().p_2().child(format!("会话插件 · {title}")))
                    .child(div().p_2().child(Input::new(&p.search)))
                    .children(p.error.clone().map(|e| div().p_2().child(e)))
                    .child(
                        div()
                            .id("session-plugin-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(
                                rows.iter()
                                    .filter(|s| s.to_lowercase().contains(&query))
                                    .map(|s| div().px_3().py_1().text_sm().child(s.clone())),
                            ),
                    )
                    .child(
                        Button::new("panel-manager")
                            .small()
                            .label("管理插件")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_plugins(
                                    crate::compatibility_host::PluginsPage::Manager,
                                    cx,
                                )
                            })),
                    ),
            );
        }
        if p.web {
            return Some(
                pane.child(
                    div()
                        .flex()
                        .gap_1()
                        .p_2()
                        .children([("后退", -1), ("前进", 1), ("刷新", 0)].into_iter().map(
                            |(label, d)| {
                                Button::new(label).small().ghost().label(label).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.embedded_sidebar.read(cx).history(d)
                                    }),
                                )
                            },
                        ))
                        .child(div().flex_1().child(Input::new(&p.search)))
                        .child(
                            Button::new("browse")
                                .small()
                                .label("打开")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(p) = this
                                        .workspace_panel
                                        .as_mut()
                                        .filter(|p| p.web && p.ticket == ticket)
                                    {
                                        if let Some(url) =
                                            url::Url::parse(p.search.read(cx).text().trim())
                                                .ok()
                                                .filter(crate::web_compat::external)
                                        {
                                            p.browsing = true;
                                            p.error = None;
                                            this.embedded_sidebar
                                                .update(cx, |v, cx| v.navigate(url, cx));
                                        } else {
                                            p.error =
                                                Some("请输入完整的 HTTP 或 HTTPS 地址".into());
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .children(p.error.clone().map(|e| div().p_2().child(e)))
                .when(p.browsing, |d| {
                    d.child(div().flex_1().child(self.embedded_sidebar.clone()))
                }),
            );
        }
        if let Some(t) = &p.terminal {
            let focus = t.focus.clone();
            pane = pane
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .p_2()
                        .child(
                            Button::new("default-shell")
                                .small()
                                .label("新建终端")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.terminal_action(ticket, Action::Create(None), cx)
                                })),
                        )
                        .children(t.shells.iter().enumerate().map(|(i, (path, name))| {
                            let path = path.clone();
                            Button::new(("shell", i))
                                .small()
                                .ghost()
                                .label(name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.terminal_action(
                                        ticket,
                                        Action::Create(Some(path.clone())),
                                        cx,
                                    )
                                }))
                        })),
                )
                .child(div().flex().flex_wrap().gap_1().px_2().children(
                    t.tabs.iter().enumerate().map(|(i, (id, name))| {
                        let selected = t.current.as_ref() == Some(id);
                        let id = id.clone();
                        Button::new(("terminal-tab", i))
                            .small()
                            .when(!selected, |b| b.ghost())
                            .label(name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.terminal_action(ticket, Action::Select(id.clone()), cx)
                            }))
                    }),
                ))
                .children(t.error.clone().map(|e| div().p_2().child(e)));
            if t.current.is_some() {
                let screen = t.parser.screen();
                let (rows, cols) = screen.size();
                let cursor = screen.cursor_position();
                let lines = screen.rows(0, cols).enumerate().map(|(i, line)| {
                    let mut row = div().h(px(18.)).whitespace_nowrap().child(line);
                    if i == cursor.0 as usize && !screen.hide_cursor() {
                        row = row.relative().child(
                            div()
                                .absolute()
                                .left(px(cursor.1 as f32 * 7.7))
                                .w(px(2.))
                                .h(px(17.))
                                .bg(gpui::rgb(0x93c5fd)),
                        );
                    }
                    row
                });
                pane = pane
                    .child(
                        div()
                            .flex()
                            .p_2()
                            .gap_1()
                            .child(div().flex_1().child(Input::new(&p.search)))
                            .child(
                                Button::new("rename-terminal")
                                    .small()
                                    .label("改名")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = &this.workspace_panel {
                                            let title = p.search.read(cx).text().to_string();
                                            this.terminal_action(ticket, Action::Rename(title), cx)
                                        }
                                    })),
                            )
                            .child(
                                Button::new("close-terminal")
                                    .small()
                                    .label("结束")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.terminal_action(ticket, Action::Close, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-screen")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_scroll()
                            .p_2()
                            .bg(gpui::rgb(0x111827))
                            .text_color(gpui::rgb(0xe5e7eb))
                            .font_family("Consolas")
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .track_focus(&t.focus)
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                                window.focus(&focus)
                            })
                            .on_key_down(cx.listener(
                                move |this, event: &gpui::KeyDownEvent, _, cx| {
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
                                },
                            ))
                            .child(
                                div()
                                    .w(px(cols as f32 * 7.8))
                                    .h(px(rows as f32 * 18.))
                                    .children(lines),
                            ),
                    );
            }
        } else {
            let query = p.search.read(cx).text().to_lowercase();
            let files = div()
                .id(("workspace-files", ticket))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(
                    p.files
                        .iter()
                        .enumerate()
                        .filter(|(_, (name, _))| name.to_lowercase().contains(&query))
                        .map(|(i, (name, dir))| {
                            let path = p.folder.join(name);
                            let is_dir = *dir;
                            div()
                                .id(("workspace-entry", i))
                                .px_3()
                                .py_1()
                                .cursor_pointer()
                                .text_sm()
                                .hover(|s| s.bg(gpui::rgba(0x80808022)))
                                .child(if is_dir {
                                    format!("▸  {name}")
                                } else {
                                    format!("    {name}")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(p) = this
                                        .workspace_panel
                                        .as_ref()
                                        .filter(|p| p.ticket == ticket)
                                    else {
                                        return;
                                    };
                                    let scope = p.scope.clone();
                                    if is_dir {
                                        this.show_folder(scope, path.clone(), cx)
                                    } else if let Some(file) =
                                        scope.0.join(&path).to_str().and_then(|s| {
                                            crate::file_preview::FilePreview::new(s.into(), None)
                                        })
                                    {
                                        this.open_workspace_sidebar(&scope, file, cx);
                                    }
                                }))
                        }),
                );
            pane = pane
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .p_2()
                        .when(p.folder.parent().is_some(), |d| {
                            d.child(
                                Button::new("parent")
                                    .small()
                                    .ghost()
                                    .label("上一级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = this
                                            .workspace_panel
                                            .as_ref()
                                            .filter(|p| p.ticket == ticket)
                                            && let Some(parent) = p.folder.parent()
                                        {
                                            this.show_folder(p.scope.clone(), parent.to_owned(), cx)
                                        }
                                    })),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .child(p.scope.0.join(&p.folder).display().to_string()),
                        ),
                )
                .child(div().px_2().pb_2().child(Input::new(&p.search)))
                .children(p.error.clone().map(|e| div().p_2().child(e)))
                .child(files);
        }
        Some(pane)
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
