use std::{rc::Rc, time::Duration};

use gpui::{AnyElement, Context, KeyDownEvent, Task, Window, div, prelude::*};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde_json::{Value, json};

use super::{
    Conversation, TurnScope,
    composer_attachments::thumbnail_path,
    markdown_view::Markdown,
    react_host::{
        Event, Focus, FocusStyle, Keyboard, Presentation, ReactClient, Scroll, Surface, TextField,
        composing,
    },
    react_protocol::{HostedClient, HostedSurfaceState, ProtocolEnvelope, ProtocolFrame},
};

const PAGE_SIZE: usize = 200;

struct Active {
    scope: TurnScope,
    client: HostedClient,
    surface: HostedSurfaceState,
    first: usize,
    end: usize,
    loaded: bool,
    older: bool,
    _feed: Option<Task<()>>,
}

impl Active {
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
        self.client.send_scoped(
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
                active.client.event(
                    active.client.serial,
                    id,
                    "change",
                    json!({ "value": value.as_ref() }),
                );
            }
        })
        .detach();
        Self {
            serial: 0,
            active: None,
            input,
            markdown: Markdown::default(),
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
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.trajectory_is_open(&scope) {
            if let Some(window) = window {
                self.return_from_trajectory(window, cx);
            } else {
                self.close_trajectory(cx);
                if let Some(handle) = self.main_window
                    && self.composer_enabled()
                {
                    cx.spawn(async move |owner, cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            let _ = owner.read_with(cx, |this, cx| {
                                if this.composer_enabled() {
                                    window.focus(this.composer.read(cx).focus_handle_ref());
                                }
                            });
                        });
                    })
                    .detach();
                }
            }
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
            client: HostedClient {
                serial,
                ..HostedClient::default()
            },
            surface: HostedSurfaceState::default(),
            first: 0,
            end: 0,
            loaded: false,
            older: false,
            _feed: None,
        });
        let startup =
            cx.background_spawn(async { ReactClient::Trajectory.open::<ProtocolEnvelope>() });
        let dark = cx.theme().mode.is_dark();
        cx.spawn(async move |owner, cx| {
            let startup = startup.await;
            let frames = owner.update(cx, |this, cx| {
                let active = this
                    .react_trajectory
                    .active
                    .as_mut()
                    .filter(|active| active.client.serial == serial)?;
                let (store, (worker, frames)) =
                    match store.and_then(|store| startup.map(|worker| (store, worker))) {
                        Ok(parts) => parts,
                        Err(error) => {
                            active.client.error = Some(error.to_string());
                            cx.notify();
                            return None;
                        }
                    };
                active.client.worker = Some(worker);
                active
                    .client
                    .send_scoped(json!({ "kind": "show", "session": scope.1, "dark": dark }));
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
                                .filter(|active| active.client.serial == serial)
                            else {
                                return false;
                            };
                            match history {
                                Ok(history) => active.read(history.events()),
                                Err(error)
                                    if error.kind() == std::io::ErrorKind::NotFound
                                        && !active.loaded => {}
                                Err(error) => {
                                    active.client.error = Some(error.to_string());
                                    active.surface.clear();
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
                        .filter(|active| active.client.serial == serial)
                    else {
                        return false;
                    };
                    match reply {
                        Ok(envelope) if envelope.matches(serial) => {
                            this.apply_trajectory_frame(envelope.frame, cx);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            active.client.error = Some(error.to_string());
                            active.surface.clear();
                            active.client.worker = None;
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
                    .filter(|active| active.client.serial == serial)
                {
                    active
                        .client
                        .error
                        .get_or_insert_with(|| "原版轨迹组件已退出".into());
                    active.surface.clear();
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
        self.react_trajectory
            .active
            .as_ref()?
            .surface
            .tree
            .as_ref()?;
        self.react_trajectory.input.id?;
        Some(&self.react_trajectory.input.state)
    }

    #[cfg(all(test, windows))]
    pub(super) fn rendered_trajectory_record(&self, text: &str) -> bool {
        self.react_trajectory
            .active
            .as_ref()
            .and_then(|active| active.surface.tree.as_ref())
            .is_some_and(|tree| {
                tree.find(|node| node.text.as_deref() == Some(text))
                    .is_some()
            })
    }

    fn apply_trajectory_frame(&mut self, frame: ProtocolFrame, cx: &mut Context<Self>) {
        let client = &mut self.react_trajectory;
        let Some(active) = &mut client.active else {
            return;
        };
        let Some(frame) = active.surface.apply_standard_primitive(frame, cx) else {
            return;
        };
        match frame {
            ProtocolFrame::Frame { tree, .. } if active.client.error.is_none() => {
                active
                    .surface
                    .set_tree_with_input(tree.map(|node| *node), &mut client.input, cx);
                cx.notify();
            }
            ProtocolFrame::Invoke(invoke)
                if (invoke.service.as_str(), invoke.method.as_str())
                    == ("trajectory", "loadOlder") =>
            {
                active.older = true;
            }
            ProtocolFrame::Error { text } => {
                active.client.error = Some(text);
                active.surface.clear();
                active.client.worker = None;
                active._feed = None;
                cx.notify();
            }
            _ => {}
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
        let serial = active.client.serial;
        let focused_input = client.input.state.read(cx).focus_handle_ref().clone();
        active.surface.sync_controls(
            &focused_input,
            |node| {
                !node.disabled
                    && (node.focusable() || node.input.is_some() || node.handles("keyDown"))
            },
            true,
            window,
            cx,
            move |this, id, event| {
                if let Some(active) = &this.react_trajectory.active
                    && active.client.serial == serial
                {
                    active.client.event(serial, id, event, Value::Null);
                }
            },
        );
        active.surface.flush_requested_focus(true, window, cx);
        let content = if let Some(tree) = &active.surface.tree {
            let surface = &active.surface;
            Surface {
                namespace: "react-trajectory", show_portals: true, inline_text: false, omit_native_slot: None,
                markdown: Some(&client.markdown),
                present: &|node| {
                    let control = surface.controls.get(&node.id).filter(|_| node.input.is_none());
                    Presentation {
                        focus: control.map(|control| Focus { handle: &control.handle, index: None, style: FocusStyle::Ring }),
                        keyboard: if control.is_some() { Keyboard::Bubble } else { Keyboard::None },
                        scroll: surface.scroll.get(&node.id).map(|handle| Scroll {
                            handle: Some(handle), max_height: None, shrink: true,
                        }),
                        pointer_serial: serial,
                        geometry: surface.measures.get(&node.id).zip(active.client.worker.as_ref())
                            .map(|(geometry, worker)| (geometry, worker.clone(), serial)),
                        input: node.input.as_ref().map(|_| &client.input.state),
                        image: node.image.as_ref().and_then(|image| image.source.strip_prefix("dshr-tool-image:"))
                            .and_then(|id| thumbnail_path(home?, id)).map(Into::into),
                        ..Default::default()
                    }
                },
                on_event: Rc::new(move |this, id, event, _, cx| {
                    let client = &mut this.react_trajectory;
                    let Some(active) = client.active.as_mut().filter(|active| active.client.serial == serial) else { return };
                    match event {
                        Event::Click => {
                            active.client.event(serial, id, "click", Value::Null);
                            // The shared DOM bridge bubbles from this target.
                            cx.stop_propagation();
                        }
                        Event::Pointer(event) => active.client.event(serial, id, event, Value::Null),
                        Event::PointerPosition(event, point, down) => {
                            if down || event == "pointerMove" { cx.stop_propagation(); }
                            active.client.event(serial, id, event, json!({
                                "detail": { "clientX": f32::from(point.x), "clientY": f32::from(point.y), "buttons": u8::from(down) },
                            }));
                        }
                        Event::Key(key) => active.client.event(serial, id, "key", key.fields()),
                        _ => {}
                    }
                }),
            }.render(tree, cx)
        } else if let Some(error) = active.client.error.as_ref() {
            div()
                .p_3()
                .text_sm()
                .child(format!("轨迹无法打开（{error}）"))
                .into_any_element()
        } else {
            div().into_any_element()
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
