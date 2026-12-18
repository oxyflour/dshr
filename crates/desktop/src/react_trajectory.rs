use std::{collections::HashMap, rc::Rc, time::Duration};

use async_channel::Sender;
use gpui::{
    AnyElement, ClipboardItem, Context, FocusHandle, KeyDownEvent, ScrollHandle, Subscription,
    Task, Window, div, prelude::*,
};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Conversation, TurnScope,
    composer_attachments::thumbnail_path,
    markdown_view::Markdown,
    react_host::{
        Event, FloatingPanel, Focus, FocusStyle, Geometry, HorizontalRequest, Keyboard, Node,
        Presentation, ReactClient, Scroll, Surface, TextField, composing,
    },
};

const PAGE_SIZE: usize = 200;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
enum Frame {
    Frame {
        tree: Option<Box<Node>>,
    },
    LoadOlder,
    Scroll {
        id: u32,
        horizontal: Option<HorizontalRequest>,
    },
    Focus {
        id: u32,
    },
    Copy {
        text: String,
    },
    External {
        url: String,
    },
    Error {
        text: String,
    },
}

#[derive(Deserialize)]
struct Reply {
    serial: Option<u64>,
    #[serde(flatten)]
    frame: Frame,
}

struct Control {
    focus: FocusHandle,
    _events: [Subscription; 2],
}

struct Active {
    scope: TurnScope,
    serial: u64,
    worker: Option<Sender<Value>>,
    first: usize,
    end: usize,
    loaded: bool,
    older: bool,
    tree: Option<Node>,
    error: Option<String>,
    controls: HashMap<u32, Control>,
    scroll: HashMap<u32, ScrollHandle>,
    measures: HashMap<u32, Geometry>,
    input_focus: Option<u32>,
    _feed: Option<Task<()>>,
}

impl Active {
    fn send(&self, mut message: Value) {
        if let Some(worker) = &self.worker {
            message["serial"] = self.serial.into();
            let _ = worker.try_send(message);
        }
    }

    fn event(&self, id: u32, event: &str, mut fields: Value) {
        fields["kind"] = "event".into();
        fields["id"] = id.into();
        fields["event"] = event.into();
        self.send(fields);
    }

    fn read(&mut self, entries: &[Value]) {
        let end = entries.len();
        let (first, last, change) = if !self.loaded || self.end > end {
            self.loaded = true;
            self.first = page_start(entries, end);
            self.end = end;
            (self.first, end, "replace")
        } else if std::mem::take(&mut self.older) {
            let old = self.first;
            self.first = page_start(entries, old);
            (self.first, old, "prepend")
        } else if end > self.end {
            (std::mem::replace(&mut self.end, end), end, "append")
        } else {
            return;
        };
        self.send(
            json!({ "kind": "history", "change": change, "events": &entries[first..last],
            "hasMore": self.first > 0 }),
        );
    }
}

fn page_start(entries: &[Value], end: usize) -> usize {
    let start = end.saturating_sub(PAGE_SIZE);
    if start == 0 {
        return start;
    }
    // Keep the leading turn's request and tool associations in the window.
    entries[..=start]
        .iter()
        .rposition(|event| event["type"] == "turn/start")
        .unwrap_or(start)
}

pub(super) struct ReactTrajectory {
    serial: u64,
    active: Option<Active>,
    input: TextField,
    markdown: Markdown,
    #[cfg(all(test, windows))]
    pub(super) button_bounds: super::react_host::PopupAnchor,
}

impl ReactTrajectory {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let input = TextField::new(false, cx);
        cx.subscribe(&input.state, |this, _, event, _| {
            let client = &mut this.react_trajectory;
            if let Some(active) = &client.active
                && let InputEvent::Changed(value) = event
                && let Some(id) = client.input.edited(value)
            {
                active.event(id, "change", json!({ "value": value.as_ref() }));
            }
        })
        .detach();
        Self {
            serial: 0,
            active: None,
            input,
            markdown: Markdown::default(),
            #[cfg(all(test, windows))]
            button_bounds: Default::default(),
        }
    }
}

impl Conversation {
    pub(super) fn trajectory_is_open(&self, scope: &TurnScope) -> bool {
        self.react_trajectory
            .active
            .as_ref()
            .is_some_and(|active| &active.scope == scope)
    }

    pub(super) fn toggle_trajectory(
        &mut self,
        scope: TurnScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.trajectory_is_open(&scope) {
            self.return_from_trajectory(window, cx);
            return;
        }
        if !self.is_turn_scope(&scope) || !self.can_open_session_plugins() || self.is_archived() {
            return;
        }
        let store = self.store();
        let client = &mut self.react_trajectory;
        client.serial += 1;
        let serial = client.serial;
        client.input.bind(None, cx);
        client.active = Some(Active {
            scope: scope.clone(),
            serial,
            worker: None,
            first: 0,
            end: 0,
            loaded: false,
            older: false,
            tree: None,
            error: None,
            controls: HashMap::new(),
            scroll: HashMap::new(),
            measures: HashMap::new(),
            input_focus: None,
            _feed: None,
        });
        let startup = cx.background_spawn(async { ReactClient::Trajectory.open::<Reply>() });
        let dark = cx.theme().mode.is_dark();
        cx.spawn(async move |owner, cx| {
            let startup = startup.await;
            let frames = owner.update(cx, |this, cx| {
                let active = this
                    .react_trajectory
                    .active
                    .as_mut()
                    .filter(|active| active.serial == serial)?;
                let (store, (worker, frames)) =
                    match store.and_then(|store| startup.map(|worker| (store, worker))) {
                        Ok(parts) => parts,
                        Err(error) => {
                            active.error = Some(error.to_string());
                            cx.notify();
                            return None;
                        }
                    };
                active.worker = Some(worker);
                active.send(json!({ "kind": "show", "session": scope.1, "dark": dark }));
                let background = cx.background_executor().clone();
                active._feed = Some(cx.spawn(async move |owner, cx| {
                    loop {
                        let store = store.clone();
                        let (workspace, id) = scope.clone();
                        let history = background
                            .spawn(async move { store.committed_log(&workspace, &id) })
                            .await;
                        let active = owner.update(cx, |this, cx| {
                            let Some(active) = this
                                .react_trajectory
                                .active
                                .as_mut()
                                .filter(|active| active.serial == serial)
                            else {
                                return false;
                            };
                            match history {
                                Ok(history) => active.read(history.events()),
                                Err(error)
                                    if error.kind() == std::io::ErrorKind::NotFound
                                        && !active.loaded => {}
                                Err(error) => {
                                    active.error = Some(error.to_string());
                                    active.tree = None;
                                    cx.notify();
                                    return false;
                                }
                            }
                            true
                        });
                        if !matches!(active, Ok(true)) {
                            break;
                        }
                        background.timer(Duration::from_millis(500)).await;
                    }
                }));
                Some(frames)
            });
            let Ok(Some(frames)) = frames else { return };
            while let Ok(reply) = frames.recv().await {
                let open = owner.update(cx, |this, cx| {
                    let Some(active) = this
                        .react_trajectory
                        .active
                        .as_mut()
                        .filter(|active| active.serial == serial)
                    else {
                        return false;
                    };
                    match reply {
                        Ok(Reply {
                            serial: reply_serial,
                            frame,
                        }) if reply_serial.is_none_or(|id| id == serial) => {
                            this.apply_trajectory_frame(frame, cx);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            active.error = Some(error.to_string());
                            active.tree = None;
                            active.worker = None;
                            active._feed = None;
                            cx.notify();
                            return false;
                        }
                    }
                    true
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
            }
            let _ = owner.update(cx, |this, cx| {
                if let Some(active) = this
                    .react_trajectory
                    .active
                    .as_mut()
                    .filter(|active| active.serial == serial)
                {
                    active
                        .error
                        .get_or_insert_with(|| "原版轨迹组件已退出".into());
                    active.tree = None;
                    active._feed = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn close_trajectory(&mut self, cx: &mut Context<Self>) {
        self.react_trajectory.active = None;
        self.react_trajectory.input.bind(None, cx);
        cx.notify();
    }

    fn return_from_trajectory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_trajectory(cx);
        if self.composer_enabled() {
            window.focus(self.composer.read(cx).focus_handle_ref());
        }
    }

    pub(super) fn trajectory_panel_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "escape"
            || !self
                .react_trajectory
                .active
                .as_ref()
                .is_some_and(|active| self.is_turn_scope(&active.scope))
            || self.embedded_plugin_page.is_some()
            || self.markdown_image_preview.is_some()
            || composing(&self.react_trajectory.input.state, window, cx)
            || composing(&self.composer, window, cx)
        {
            return;
        }
        self.return_from_trajectory(window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    #[cfg(all(test, windows))]
    pub(super) fn rendered_trajectory_search(
        &self,
    ) -> Option<&gpui::Entity<rok_ui::prelude::InputState>> {
        self.react_trajectory.active.as_ref()?.tree.as_ref()?;
        self.react_trajectory.input.id?;
        Some(&self.react_trajectory.input.state)
    }

    #[cfg(all(test, windows))]
    pub(super) fn rendered_trajectory_record(&self, text: &str) -> bool {
        self.react_trajectory
            .active
            .as_ref()
            .and_then(|active| active.tree.as_ref())
            .is_some_and(|tree| {
                tree.find(|node| node.text.as_deref() == Some(text))
                    .is_some()
            })
    }

    fn apply_trajectory_frame(&mut self, frame: Frame, cx: &mut Context<Self>) {
        let client = &mut self.react_trajectory;
        let Some(active) = &mut client.active else {
            return;
        };
        match frame {
            Frame::Frame { tree } if active.error.is_none() => {
                let tree = tree.map(|node| *node);
                let input = tree
                    .as_ref()
                    .and_then(|tree| tree.find(|node| node.input.is_some()))
                    .and_then(|node| node.input.as_ref().map(|input| (node.id, input)));
                let focus = client.input.bind(input, cx);
                active.input_focus = focus.or(active.input_focus);
                active.tree = tree;
                cx.notify();
            }
            Frame::Frame { .. } => {}
            Frame::LoadOlder => active.older = true,
            Frame::Scroll { id, horizontal } => {
                if let Some((handle, request)) = active.scroll.get(&id).zip(horizontal) {
                    handle.set_offset(request.document_offset(handle.offset()));
                    cx.notify();
                }
            }
            Frame::Focus { id } => {
                active.input_focus = Some(id);
                cx.notify();
            }
            Frame::Copy { text } => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Frame::External { url } => {
                if let Ok(url) = url::Url::parse(&url)
                    && matches!(url.scheme(), "http" | "https")
                {
                    cx.open_url(url.as_str());
                }
            }
            Frame::Error { text } => {
                active.error = Some(text);
                active.tree = None;
                active.worker = None;
                active._feed = None;
                cx.notify();
            }
        }
    }

    pub(super) fn trajectory_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let scope = &self.react_trajectory.active.as_ref()?.scope;
        if !self.is_turn_scope(scope) || self.is_archived() || self.closing {
            self.close_trajectory(cx);
            return None;
        }
        let home = self.data_home.as_ref().ok();
        let client = &mut self.react_trajectory;
        let active = client.active.as_mut()?;
        let serial = active.serial;
        let focused_input = client.input.state.read(cx).focus_handle_ref().clone();
        let mut current = Vec::new();
        if let Some(tree) = &active.tree {
            tree.visit(&mut |node| {
                current.push(node.id);
                if node.measure {
                    active.measures.entry(node.id).or_default();
                }
                if node.style.scroll && node.input.is_none() {
                    active.scroll.entry(node.id).or_default();
                }
                if !node.disabled
                    && (node.focusable() || node.input.is_some() || node.handles("keyDown"))
                {
                    active.controls.entry(node.id).or_insert_with(|| {
                        let id = node.id;
                        let focus = if node.input.is_some() {
                            focused_input.clone()
                        } else {
                            cx.focus_handle()
                        };
                        let gained = cx.on_focus(&focus, window, move |this, _, _| {
                            if let Some(active) = &this.react_trajectory.active
                                && active.serial == serial
                            {
                                active.event(id, "focus", Value::Null);
                            }
                        });
                        let lost = cx.on_blur(&focus, window, move |this, _, _| {
                            if let Some(active) = &this.react_trajectory.active
                                && active.serial == serial
                            {
                                active.event(id, "blur", Value::Null);
                            }
                        });
                        Control {
                            focus,
                            _events: [gained, lost],
                        }
                    });
                }
            });
        }
        active.controls.retain(|id, _| current.contains(id));
        active.scroll.retain(|id, _| current.contains(id));
        active.measures.retain(|id, _| current.contains(id));
        if let Some(control) = active
            .input_focus
            .take()
            .and_then(|id| active.controls.get(&id))
        {
            let focus = control.focus.clone();
            window.defer(cx, move |window, _| FloatingPanel::focus(window, &focus));
        }
        let content = if let Some(tree) = &active.tree {
            Surface {
                namespace: "react-trajectory", show_portals: true, inline_text: false, omit_native_slot: None,
                markdown: Some(&client.markdown),
                present: &|node| {
                    let control = active.controls.get(&node.id).filter(|_| node.input.is_none());
                    Presentation {
                        focus: control.map(|control| Focus { handle: &control.focus, index: None, style: FocusStyle::Ring }),
                        keyboard: if control.is_some() { Keyboard::Bubble } else { Keyboard::None },
                        scroll: active.scroll.get(&node.id).map(|handle| Scroll {
                            handle: Some(handle), max_height: None, shrink: true,
                        }),
                        pointer_serial: serial,
                        geometry: active.measures.get(&node.id).zip(active.worker.as_ref())
                            .map(|(geometry, worker)| (geometry, worker.clone(), serial)),
                        input: node.input.as_ref().map(|_| &client.input.state),
                        image: node.image.as_ref().and_then(|image| image.source.strip_prefix("dshr-tool-image:"))
                            .and_then(|id| thumbnail_path(home?, id)).map(Into::into),
                        ..Default::default()
                    }
                },
                on_event: Rc::new(move |this, id, event, _, cx| {
                    let client = &mut this.react_trajectory;
                    let Some(active) = client.active.as_mut().filter(|active| active.serial == serial) else { return };
                    match event {
                        Event::Click => {
                            active.event(id, "click", Value::Null);
                            // The shared DOM bridge bubbles from this target.
                            cx.stop_propagation();
                        }
                        Event::Pointer(event) => active.event(id, event, Value::Null),
                        Event::PointerPosition(event, point, down) => {
                            if down || event == "pointerMove" { cx.stop_propagation(); }
                            active.event(id, event, json!({
                                "detail": { "clientX": f32::from(point.x), "clientY": f32::from(point.y), "buttons": u8::from(down) },
                            }));
                        }
                        Event::Key(key) => active.event(id, "key", key.fields()),
                        _ => {}
                    }
                }),
            }.render(tree, cx)
        } else {
            let label = active.error.as_ref().map_or_else(
                || "正在加载轨迹…".into(),
                |error| format!("轨迹无法打开（{error}）"),
            );
            div().p_3().text_sm().child(label).into_any_element()
        };
        Some(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .relative()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(content)
                .into_any_element(),
        )
    }
}
