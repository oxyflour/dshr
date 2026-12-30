//! Docked reviews and files use the transcript's Client and selection lifetime.
//! Only the visible file subscribes to updates. Inactive tabs retain their
//! validated file coordinates and are reopened through the same read checks.
use super::*;

pub(super) struct DeferredPreview {
    pub(super) scope: TurnScope,
    pub(super) id: u64,
    pub(super) file: FilePreview,
    pub(super) absolute: PathBuf,
    pub(super) version: Option<String>,
    pub(super) address: String,
    pub(super) line: Option<u64>,
    pub(super) docked: bool,
}

#[derive(Default)]
pub(super) struct Dock {
    pub(super) pending: Option<(u64, Cancellation)>,
    pub(super) deferred_preview: Option<DeferredPreview>,
    pub(super) file: Option<DocumentPreview>,
    pub(super) tabs: Vec<FilePreview>,
    fullscreen: bool,
}

impl Dock {
    fn cancel(&mut self) {
        if let Some((_, cancel)) = self.pending.take() {
            cancel.cancel();
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct Pane {
    pub(super) source: String,
    pub(super) ticket: u64,
    pub(super) card: Option<Card>,
    seq: u64,
    turn: u64,
}

impl Conversation {
    pub(super) fn show_review(
        &mut self,
        source: String,
        seq: u64,
        turn: u64,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open_session_plugins()
            || self.embedded_plugin_page.is_some()
            || self
                .selected_scope()
                .is_none_or(|(_, id)| self.workspace_state.flags(&id).archived)
        {
            return;
        }
        let client = &mut self.react_tool_cards;
        client.review_ticket += 1;
        let ticket = client.review_ticket;
        if !client.send(
            json!({"kind":"showReview","serial":client.client.serial,"card":source,
            "ticket":ticket,"seq":seq,"turn":turn,"index":index}),
        ) {
            return;
        }
        client.review = Some(Pane {
            source,
            ticket,
            seq,
            turn,
            card: None,
        });
        self.hide_docked_file();
        self.child_panel = None;
        self.embedded_sidebar.update(cx, |view, _| view.hide(false));
        cx.notify();
    }

    pub(in crate::conversation) fn close_review(&mut self, cx: &mut Context<Self>) {
        let client = &mut self.react_tool_cards;
        if client.review.take().is_some() {
            client.send(json!({"kind":"closeReview","serial":client.client.serial}));
            cx.notify();
        }
    }

    pub(super) fn active_review(&self, ticket: u64, seq: u64) -> bool {
        self.embedded_plugin_page.is_none()
            && self.react_tool_cards.dock.file.is_none()
            && self
                .react_tool_cards
                .review
                .as_ref()
                .is_some_and(|pane| pane.ticket == ticket && pane.seq == seq)
    }

    pub(super) fn visible_review_card(&self) -> Option<&Card> {
        (self.embedded_plugin_page.is_none() && self.react_tool_cards.dock.file.is_none())
            .then_some(())?;
        self.react_tool_cards.review.as_ref()?.card.as_ref()
    }

    pub(in crate::conversation) fn document_fullscreen(&self) -> Option<bool> {
        let client = &self.react_tool_cards;
        (client.review.is_some() || client.dock.file.is_some()).then_some(client.dock.fullscreen)
    }

    pub(in crate::conversation) fn set_document_fullscreen(&mut self, fullscreen: bool) {
        self.react_tool_cards.dock.fullscreen = fullscreen;
    }

    pub(in crate::conversation) fn open_docked_file(
        &mut self,
        scope: &TurnScope,
        file: &FilePreview,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_state.flags(&scope.1).archived || self.embedded_plugin_page.is_some() {
            return;
        }
        let base = self.working_directory.as_ref().unwrap_or(&scope.0);
        let path = base.join(&file.path);
        let relative = path.strip_prefix(&scope.0).unwrap_or(&path);
        let Some(path) = relative.to_str() else {
            return;
        };
        self.select_document(scope, path, file.line, cx);
    }

    fn select_document(
        &mut self,
        scope: &TurnScope,
        path: &str,
        line: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
        const SEGMENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
            .remove(b'.')
            .remove(b'-')
            .remove(b'_')
            .remove(b':');
        let encode = |value: &str| utf8_percent_encode(value, SEGMENT).to_string();
        let address = format!(
            "dsh-resource://file/session/{}/{}",
            encode(&scope.1),
            path.split(['/', '\\'])
                .map(encode)
                .collect::<Vec<_>>()
                .join("/")
        );
        self.open_selected_preview(
            scope.clone(),
            self.react_tool_cards.client.serial,
            address,
            line,
            true,
            cx,
        );
    }

    pub(super) fn hide_docked_file(&mut self) {
        let client = &mut self.react_tool_cards;
        client.dock.cancel();
        if let Some(preview) = client.dock.file.take()
            && preview.native_markdown.is_none()
        {
            client.send(
                json!({"kind":"closeFilePreview","docked":true,"serial":client.client.serial}),
            );
        }
    }

    pub(in crate::conversation) fn close_documents(&mut self, cx: &mut Context<Self>) {
        self.hide_docked_file();
        self.react_tool_cards.dock = Dock::default();
        self.close_review(cx);
    }

    pub(super) fn close_docked_file(&mut self, cx: &mut Context<Self>) {
        self.hide_docked_file();
        self.react_tool_cards.dock.tabs.pop();
        if self.react_tool_cards.review.is_none() {
            if let Some(file) = self.react_tool_cards.dock.tabs.last().cloned()
                && let Some(scope) = self.selected_scope()
            {
                self.select_document(&scope, &file.path, file.line, cx);
            } else {
                self.dismiss_plugin_panel(cx);
            }
        }
        cx.notify();
    }

    pub(in crate::conversation) fn hash_right_sidebar_document(
        &self,
        state: &mut impl std::hash::Hasher,
    ) {
        use std::hash::Hash;
        let client = &self.react_tool_cards;
        self.document_fullscreen().hash(state);
        client
            .dock
            .file
            .as_ref()
            .map(|preview| preview.file.path.as_str())
            .hash(state);
        client.review.as_ref().map(|review| review.turn).hash(state);
    }

    pub(in crate::conversation) fn right_sidebar_document_snapshot(
        &self,
    ) -> Option<serde_json::Value> {
        let fullscreen = self.document_fullscreen()?;
        let client = &self.react_tool_cards;
        let scope = self.selected_scope()?;
        if let Some(preview) = &client.dock.file {
            let name = preview
                .file
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&preview.file.path)
                .to_owned();
            return Some(json!({
                "open": true,
                "session": scope.1,
                "fullscreen": fullscreen,
                "activeKind": "document",
                "document": { "title": name },
            }));
        }
        client.review.as_ref().map(|review| {
            json!({
                "open": true,
                "session": scope.1,
                "fullscreen": fullscreen,
                "activeKind": "review",
                "document": { "title": format!("第 {} 轮变更", review.turn) },
            })
        })
    }

    pub(in crate::conversation) fn render_document_leaf(
        &self,
        node_id: u32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let client = &self.react_tool_cards;
        let has_content = client.dock.file.is_some()
            || client.dock.pending.is_some()
            || client.dock.deferred_preview.is_some()
            || client.review.is_some()
            || self.status.is_some();
        if !has_content {
            return None;
        }
        let body = if let Some(preview) = &client.dock.file {
            if let Some(native) = &preview.native_markdown {
                Some(native.clone().into_any_element())
            } else {
                preview
                    .card
                    .as_ref()
                    .and_then(|card| {
                        let root = card.tree.children.first()?;
                        self.render_document(preview, card, root, None, node_id, cx)
                    })
                    .or_else(|| {
                        Some(
                            div()
                                .w_full()
                                .h_full()
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(cx.theme().colors.muted_foreground)
                                .child("正在加载文件…")
                                .into_any_element(),
                        )
                    })
            }
        } else if client.dock.pending.is_some() || client.dock.deferred_preview.is_some() {
            Some(
                div()
                    .w_full()
                    .h_full()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child("正在加载文件…")
                    .into_any_element(),
            )
        } else if let Some(card) = self.visible_review_card() {
            Some(render_node(
                card,
                &card.tree,
                false,
                self,
                &cx.entity(),
                cx,
                None,
            ))
        } else {
            self.status.as_ref().map(|message| {
                div()
                    .w_full()
                    .h_full()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(message.clone())
                    .into_any_element()
            })
        };
        #[cfg(any(test, feature = "render-probe"))]
        let probe_label: String = if let Some(native) = client
            .dock
            .file
            .as_ref()
            .and_then(|preview| preview.native_markdown.as_ref())
        {
            native.read(cx).probe_summary()
        } else if let Some(card) = client
            .dock
            .file
            .as_ref()
            .and_then(|preview| preview.card.as_ref())
        {
            let mut text = String::new();
            card.tree.visit(&mut |node| {
                if let Some(source) = node.text.as_deref() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(source);
                }
                if let Some(source) = node.markdown.as_deref() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(source);
                }
            });
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(160)
                .collect()
        } else if client.dock.file.is_some()
            || client.dock.pending.is_some()
            || client.dock.deferred_preview.is_some()
        {
            "正在加载文件…".to_owned()
        } else if self.visible_review_card().is_some() {
            "变更评审".to_owned()
        } else {
            self.status
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
        };
        let element = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .children(body)
            .into_any_element();
        #[cfg(any(test, feature = "render-probe"))]
        let element = crate::conversation::bbox_probe::wrap(
            element,
            "region:sidebar.document",
            "region",
            probe_label,
            false,
            "base",
        );
        Some(element)
    }

    pub(super) fn open_review_resource(
        &mut self,
        scope: TurnScope,
        ticket: u64,
        seq: u64,
        index: usize,
        address: String,
        cx: &mut Context<Self>,
    ) {
        if !self.active_review(ticket, seq) || !self.can_open_session_plugins() {
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        let Some(file) = FilePreview::session_resource(&address, &scope.1) else {
            return;
        };
        let target = scope.clone();
        let client = &mut self.react_tool_cards;
        let request = client.file_menu.next_request();
        let cancel = Cancellation::default();
        client.dock.cancel();
        client.dock.pending = Some((request, cancel.clone()));
        let read = cx.background_executor().spawn(async move {
            use super::super::react_file_menu::workspace_read::{Access, authorize};
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            let _lease = runtime
                .block_on(authorize(&home, Access::Changes, &cancel))
                .ok()?;
            cancel.check().ok()?;
            super::super::react_presented_files::changed_path(&home, &target, seq, index)
                .ok()
                .flatten()
        });
        cx.spawn(async move |owner, cx| {
            let path = read.await;
            let _ = owner.update(cx, |this, cx| {
                if this
                    .react_tool_cards
                    .dock
                    .pending
                    .take_if(|(id, _)| *id == request)
                    .is_none()
                    || !this.is_turn_scope(&scope)
                    || !this.active_review(ticket, seq)
                    || !this.can_open_session_plugins()
                {
                    return;
                }
                if !path.is_some_and(|path| scope.0.join(path) == scope.0.join(&file.path)) {
                    this.status = Some("未找到该变更文件。".into());
                    cx.notify();
                    return;
                }
                this.open_selected_preview(
                    scope,
                    this.react_tool_cards.client.serial,
                    address,
                    None,
                    true,
                    cx,
                );
            });
        })
        .detach();
    }
}

#[test]
#[ignore = "uses a locked Desktop installation and hidden GPUI window"]
fn installed_changes_review_without_host() -> std::io::Result<()> {
    use dshr_agent_core::{
        InteractiveSessions, InteractiveTurn, TurnOutcome, run_interactive_turn_with_preset,
    };
    use std::fs;
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    let store = InteractiveSessions::open(&home.join("sessions"))?;
    let id = "review-fixture";
    store.set_agent_preset(&workspace, id, "standard", false)?;
    store.set_permission(&workspace, id, "workspace-write")?;
    let script = home.join("review.json");
    fs::write(
        &script,
        serde_json::to_vec(&json!([
            {"calls":[{"name":"write","arguments":{"file_path":"result.txt","content":"review fixture text\n"}}]},
            {"text":["Done."]}
        ]))?,
    )?;
    let cancel = Cancellation::default();
    let children = crate::child_turns::ChildTurns::default();
    let mut lease = None;
    let outcome = run_interactive_turn_with_preset(
        InteractiveTurn {
            data_dir: home.join("sessions"),
            dsh_home: home.clone(),
            workspace: workspace.clone(),
            session_id: id.into(),
            prompt: "Create result.txt".into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: None,
            submitted_prompt: None,
            managed_provider_home: None,
            desktop_image_runtime: None,
            scripted_model: Some(script),
            allowed_tools: ["write".to_owned()].into(),
        },
        |recorded, _| {
            let catalog =
                crate::delegation_preferences::TurnCatalog::read(&home, recorded, &cancel)?;
            lease = Some(catalog.lease);
            Ok(children.bind_runtime(&workspace, id, catalog.runtime))
        },
        &cancel,
        &mut |_| Ok(()),
        None,
    )?;
    assert_eq!(outcome, TurnOutcome::Completed);
    drop(lease);
    let log = store.committed_log(&workspace, id)?;
    let seq = log
        .events()
        .iter()
        .find(|row| row["type"] == "workspace/changes")
        .expect("committed workspace review")["seq"]
        .as_u64()
        .unwrap();
    exercise_documents(home, workspace, store, id, Some(seq), false)
}

#[test]
#[ignore = "uses the locked document Client and a hidden GPUI window"]
fn installed_document_pages_without_host() -> std::io::Result<()> {
    document_fixture(false)
}

#[test]
#[ignore = "uses the locked Office Kit, packaged Python and a hidden GPUI window"]
fn installed_office_pages_without_host() -> std::io::Result<()> {
    document_fixture(true)
}

#[cfg(test)]
fn document_fixture(office: bool) -> std::io::Result<()> {
    use dshr_session_log::{Encoding, V4SessionWriter};
    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace)?;
    let store = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))?;
    let id = "document-fixture";
    let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
        "createdAt":1,"isSeeded":false,"delegationDepth":0});
    drop(V4SessionWriter::create(
        &home.join("sessions"),
        Encoding::Zstandard,
        &header,
        &[
            json!({"seq":0,"time":1,"type":"turn/start","data":{"turn":1}}),
            json!({"seq":1,"time":2,"type":"step/start","data":{"turn":1,"step":1}}),
            json!({"seq":2,"time":3,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
            "message":{"role":"assistant","id":"reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
            "content":[{"type":"text","text":"[Report](./nested/report.PDF)"}]}}}),
            json!({"seq":3,"time":4,"type":"step/end","data":{"turn":1,"step":1}}),
            json!({"seq":4,"time":5,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
        ],
    )?);
    if office {
        crate::compatibility_host::generate_office_fixture(&workspace.join("nested"))?;
    }
    exercise_documents(home, workspace, store, id, None, office)
}

#[cfg(test)]
fn exercise_documents(
    home: PathBuf,
    workspace: PathBuf,
    store: dshr_agent_core::InteractiveSessions,
    id: &'static str,
    review: Option<u64>,
    office: bool,
) -> std::io::Result<()> {
    use crate::conversation::{code_highlights::CodeHighlights, react_host::hidden_window_size};
    use gpui::{Bounds, WindowOptions, point, size};
    use std::{fs, io};
    let key = workspace_review_key(review.unwrap_or_default());
    fs::create_dir_all(workspace.join("nested"))?;
    fs::write(
        workspace.join("nested").join("笔记 #5.txt"),
        "first line\nsecond line\n",
    )?;
    fs::write(
        workspace.join("nested").join("report.PDF"),
        document_pages::fixture(),
    )?;
    let history = store.history(&workspace, id)?;
    let sessions = store.list()?;
    let (send, result) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1180.), px(780.)));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, app| {
                        app.new(|cx| {
                            let mut view =
                                Conversation::with_location(Ok(home), Ok(workspace.clone()), cx);
                            view.main_window = Some(window.window_handle());
                            view.sessions = sessions;
                            view.restore(workspace, id.into(), history, cx);
                            view
                        })
                    },
                )
                .unwrap();
            let resize = window
                .update(app, |_, window, _| hidden_window_size(window, bounds.size))
                .unwrap();
            app.spawn(async move |cx| {
                let checked = async {
                    resize()?;
                    let button = |tree: &Node, label: &str| {
                        tree.find(|n| {
                            n.handles("click")
                                && n.label.as_deref().is_some_and(|text| text.contains(label))
                        })
                        .map(|n| n.id)
                    };
                    let opener = |this: &Conversation| {
                        button(&this.react_tool_cards.cards.get(&key)?.tree, "result.txt")
                    };
                    wait_for_main_window(window, cx, "document Client ready", |this, _| {
                        this.react_tool_cards.client.worker.is_some()
                    })
                    .await?;
                    for _ in 0..if review.is_some() { 2 } else { 0 } {
                        wait_for_main_window(window, cx, "committed changed file", |this, _| {
                            opener(this).is_some()
                        })
                        .await?;
                        window
                            .update(cx, |this, _, _| {
                                this.react_tool_cards.card_event(
                                    opener(this).unwrap(),
                                    "click",
                                    json!({}),
                                )
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "review diff", |this, _| {
                            this.visible_review_card().is_some_and(|card| {
                                card.tree
                                    .find(|n| {
                                        n.text
                                            .as_deref()
                                            .is_some_and(|t| t.contains("review fixture text"))
                                    })
                                    .is_some()
                            })
                        })
                        .await?;
                        let (open, probe) = window
                            .update(cx, |this, _, cx| {
                                assert!(!this.embedded_sidebar.read(cx).started());
                                let card = this.visible_review_card().unwrap();
                                let open = button(&card.tree, "在侧边栏打开").unwrap();
                                let probe = this
                                    .react_tool_cards
                                    .layout_probes
                                    .entry(open)
                                    .or_default()
                                    .clone();
                                cx.notify();
                                (open, probe)
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "visible review controls", |_, _| {
                            probe.get().is_some_and(|bounds| {
                                bounds.size.width > px(0.)
                                    && bounds.left() >= px(690.)
                                    && bounds.right() <= px(1180.)
                                    && bounds.bottom() <= px(780.)
                            })
                        })
                        .await?;
                        window
                            .update(cx, |this, _, _| {
                                this.react_tool_cards.card_event(open, "click", json!({}))
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "review file preview", |this, _| {
                            this.react_tool_cards
                                .dock
                                .file
                                .as_ref()
                                .and_then(|file| file.card.as_ref())
                                .is_some_and(|card| {
                                    card.tree
                                        .find(|n| {
                                            n.text
                                                .as_deref()
                                                .is_some_and(|t| t.contains("review fixture text"))
                                        })
                                        .is_some()
                                })
                        })
                        .await?;
                        window
                            .update(cx, |this, _, cx| {
                                assert!(!this.embedded_sidebar.read(cx).started());
                                this.close_docked_file(cx);
                                assert!(this.visible_review_card().is_some());
                                this.close_review(cx);
                                assert!(this.visible_review_card().is_none());
                            })
                            .unwrap();
                    }
                    window
                        .update(cx, |this, _, cx| {
                            let scope = this.selected_scope().unwrap();
                            this.working_directory = Some(scope.0.join("nested"));
                            let file = FilePreview::new("笔记 #5.txt".into(), Some(2)).unwrap();
                            this.open_workspace_sidebar(&scope, file, cx);
                        })
                        .unwrap();
                    wait_for_main_window(window, cx, "docked document and line", |this, _| {
                        this.react_tool_cards
                            .dock
                            .file
                            .as_ref()
                            .is_some_and(|file| {
                                file.file.line == Some(2)
                                    && file.card.as_ref().is_some_and(|card| {
                                        card.tree
                                            .find(|n| {
                                                n.text
                                                    .as_deref()
                                                    .is_some_and(|t| t.contains("second line"))
                                            })
                                            .is_some()
                                    })
                            })
                    })
                    .await?;
                    window
                        .update(cx, |this, _, cx| {
                            let scope = this.selected_scope().unwrap();
                            this.open_workspace_sidebar(
                                &scope,
                                FilePreview::new("report.PDF".into(), None).unwrap(),
                                cx,
                            );
                        })
                        .unwrap();
                    let rendered = |this: &Conversation, page: &str| {
                        let file = this.react_tool_cards.dock.file.as_ref()?;
                        let tree = &file.card.as_ref()?.tree;
                        tree.find(|n| n.text.as_deref() == Some(page))?;
                        let image = tree.find(|node| node.image.is_some())?.image.as_ref()?;
                        file.images
                            .iter()
                            .find(|raster| raster.source == image.source)
                            .map(|raster| raster.display.size(0))
                    };
                    wait_for_main_window(window, cx, "first PDF page", |this, _| {
                        rendered(this, "1 / 2").is_some_and(|size| size.width.0 < size.height.0)
                    })
                    .await?;
                    window
                        .update(cx, |this, _, _| {
                            let active = this.react_tool_cards.dock.file.as_ref().unwrap();
                            let next =
                                button(&active.card.as_ref().unwrap().tree, "下一页").unwrap();
                            this.react_tool_cards.card_event(next, "click", json!({}));
                        })
                        .unwrap();
                    wait_for_main_window(window, cx, "second PDF page", |this, _| {
                        rendered(this, "2 / 2").is_some_and(|size| size.width.0 > size.height.0)
                    })
                    .await?;
                    if office {
                        window
                            .update(cx, |this, _, cx| {
                                let scope = this.selected_scope().unwrap();
                                this.open_workspace_sidebar(
                                    &scope,
                                    FilePreview::new("budget.xlsx".into(), None).unwrap(),
                                    cx,
                                );
                            })
                            .unwrap();
                        let has = |this: &Conversation, text: &str| {
                            this.react_tool_cards
                                .dock
                                .file
                                .as_ref()
                                .and_then(|file| file.card.as_ref())
                                .is_some_and(|card| {
                                    card.tree
                                        .find(|n| n.text.as_deref() == Some(text))
                                        .is_some()
                                })
                        };
                        wait_for_main_window(window, cx, "first worksheet", |this, _| {
                            has(this, "Office budget") && has(this, "42")
                        })
                        .await?;
                        window
                            .update(cx, |this, _, _| {
                                let active = this.react_tool_cards.dock.file.as_ref().unwrap();
                                let next =
                                    button(&active.card.as_ref().unwrap().tree, "下一工作表")
                                        .unwrap();
                                this.react_tool_cards.card_event(next, "click", json!({}));
                            })
                            .unwrap();
                        wait_for_main_window(window, cx, "second worksheet", |this, _| {
                            has(this, "Office totals") && has(this, "=1+2")
                        })
                        .await?;
                        for (name, landscape) in [("说明 #1.docx", false), ("brief.pptx", true)] {
                            window
                                .update(cx, |this, _, cx| {
                                    let scope = this.selected_scope().unwrap();
                                    this.open_workspace_sidebar(
                                        &scope,
                                        FilePreview::new(name.into(), None).unwrap(),
                                        cx,
                                    );
                                })
                                .unwrap();
                            wait_for_main_window(window, cx, "Office Kit page", |this, _| {
                                rendered(this, "1 / 1")
                                    .is_some_and(|size| (size.width.0 > size.height.0) == landscape)
                            })
                            .await?;
                        }
                    }
                    window
                        .update(cx, |this, _, cx| {
                            assert!(!this.embedded_sidebar.read(cx).started());
                            assert!(!this.floating_file_visible());
                            let docked = this.react_tool_cards.dock.file.as_ref().unwrap().id;
                            this.open_plugins(PluginsPage::Manager, cx);
                            assert!(this.manager_panel_open());
                            this.dismiss_plugin_panel(cx);
                            assert_eq!(
                                this.react_tool_cards.dock.file.as_ref().unwrap().id,
                                docked
                            );
                            assert!(!this.embedded_sidebar.read(cx).started());
                            this.new_session(cx);
                        })
                        .unwrap();
                    wait_for_main_window(
                        window,
                        cx,
                        "document released on session switch",
                        |this, _| {
                            this.document_fullscreen().is_none()
                                && this.react_tool_cards.dock.tabs.is_empty()
                        },
                    )
                    .await?;
                    Ok::<_, io::Error>(())
                }
                .await;
                let _ = send.send(checked);
                cx.update(|app| app.quit()).unwrap();
            })
            .detach();
        });
    result.recv().map_err(io::Error::other)?
}

#[test]
#[ignore = "uses the locked document Client and a hidden GPUI window"]
fn installed_docked_markdown_preview_layout() -> std::io::Result<()> {
    use crate::conversation::{code_highlights::CodeHighlights, react_host::hidden_window_size};
    use dshr_session_log::{Encoding, V4SessionWriter};
    use gpui::{Bounds, WindowOptions, point, size};
    use std::{fs, io};

    let root = tempfile::tempdir()?;
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace)?;
    fs::write(
        workspace.join("README.md"),
        "# History Workspace\n\nSample parity file.\n",
    )?;
    let store = dshr_agent_core::InteractiveSessions::open(&home.join("sessions"))?;
    let id = "md-fixture";
    let header = json!({"type":"session","version":4,"id":id,"cwd":workspace,
        "createdAt":1,"isSeeded":false,"delegationDepth":0});
    drop(V4SessionWriter::create(
        &home.join("sessions"),
        Encoding::Zstandard,
        &header,
        &[
            json!({"seq":0,"time":1,"type":"turn/start","data":{"turn":1}}),
            json!({"seq":1,"time":2,"type":"step/start","data":{"turn":1,"step":1}}),
            json!({"seq":2,"time":3,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],
            "message":{"role":"assistant","id":"reply","source":{"kind":"model","provider":"scripted","model":"fixture"},
            "content":[{"type":"text","text":"Ready"}]}}}),
            json!({"seq":3,"time":4,"type":"step/end","data":{"turn":1,"step":1}}),
            json!({"seq":4,"time":5,"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
        ],
    )?);
    let history = store.history(&workspace, id)?;
    let sessions = store.list()?;
    let (send, result) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(760.)));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, app| {
                        app.new(|cx| {
                            let mut view =
                                Conversation::with_location(Ok(home), Ok(workspace.clone()), cx);
                            view.main_window = Some(window.window_handle());
                            view.sessions = sessions;
                            view.restore(workspace, id.into(), history, cx);
                            view
                        })
                    },
                )
                .unwrap();
            let resize = window
                .update(app, |_, window, _| hidden_window_size(window, bounds.size))
                .unwrap();
            app.spawn(async move |cx| {
                let checked = async {
                    resize()?;
                    wait_for_main_window(window, cx, "session scope ready", |this, _| {
                        this.selected_scope().is_some()
                    })
                    .await?;
                    window
                        .update(cx, |this, _, cx| {
                            let scope = this.selected_scope().unwrap();
                            this.open_workspace_sidebar(
                                &scope,
                                FilePreview::new("README.md".into(), None).unwrap(),
                                cx,
                            );
                        })
                        .unwrap();
                    let md_deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
                    let handle: gpui::AnyWindowHandle = window.into();
                    loop {
                        handle
                            .update(cx, |_, window, app| {
                                window.refresh();
                                window.draw(app).clear();
                            })
                            .unwrap();
                        let ready = window
                            .update(cx, |this, _, app| {
                                this.react_tool_cards
                                    .dock
                                    .file
                                    .as_ref()
                                    .and_then(|file| file.native_markdown.as_ref())
                                    .is_some_and(|view| view.read(app).is_ready())
                            })
                            .unwrap();
                        if ready {
                            break;
                        }
                        if std::time::Instant::now() >= md_deadline {
                            return Err(io::Error::other(
                                "timed out waiting for native README.md markdown preview",
                            ));
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(20))
                            .await;
                    }
                    window
                        .update(cx, |this, _, _| {
                            let file = this.react_tool_cards.dock.file.as_ref().unwrap();
                            assert!(
                                file.card.is_none(),
                                "docked markdown preview must bypass ReactClient::Tools"
                            );
                        })
                        .unwrap();
                    let _ = crate::conversation::markdown_view::take_test_text_layouts();
                    window
                        .update(cx, |this, _, cx| {
                            let view = this
                                .react_tool_cards
                                .dock
                                .file
                                .as_ref()
                                .unwrap()
                                .native_markdown
                                .as_ref()
                                .unwrap()
                                .clone();
                            view.update(cx, |_, cx| cx.notify());
                        })
                        .unwrap();
                    let captured = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                    let captured_wait = captured.clone();
                    wait_for_main_window(window, cx, "text layouts captured", move |_, _| {
                        let layouts =
                            crate::conversation::markdown_view::take_test_text_layouts();
                        if !layouts.is_empty() {
                            captured_wait.borrow_mut().extend(layouts);
                        }
                        let guard = captured_wait.borrow();
                        let has_heading = guard
                            .iter()
                            .any(|(label, _)| label.contains("History Workspace"));
                        let has_body = guard
                            .iter()
                            .any(|(label, _)| label.contains("Sample parity"));
                        has_heading && has_body
                    })
                    .await?;
                    for (label, layout) in captured.borrow().iter() {
                        let bounds = layout.bounds();
                        let wrap_width = layout.wrap_width();
                        let wraps = layout.wrap_count();
                        let p0 = layout.position_for_index(0);
                        let p6 = layout.position_for_index(6);
                        if !(bounds.size.width > px(100.) && bounds.size.height < px(60.)) {
                            return Err(io::Error::other(format!(
                                "markdown text layout collapsed for {label:?}: {bounds:?}"
                            )));
                        }
                        if wraps != Some(0) {
                            return Err(io::Error::other(format!(
                                "markdown text layout wrapped unexpectedly for {label:?}: wraps={wraps:?} wrap_width={wrap_width:?}"
                            )));
                        }
                        match (p0, p6) {
                            (Some(p0), Some(p6)) if p0.y == p6.y => {}
                            other => {
                                return Err(io::Error::other(format!(
                                    "markdown text layout wrapped vertically for {label:?}: {other:?}"
                                )));
                            }
                        }
                    }
                    Ok::<_, io::Error>(())
                }
                .await;
                let _ = send.send(checked);
                cx.update(|app| app.quit()).unwrap();
            })
            .detach();
        });
    result.recv().map_err(io::Error::other)?
}
