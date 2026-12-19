use std::{collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, Context, Div, FocusHandle, KeyDownEvent, MouseButton, ScrollHandle, Window,
    deferred, div, prelude::*, px,
};
use rok_ui::prelude::{ActiveTheme, InputEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::react_host::{
    AfterPaintFocus, Event, Focus, FocusStyle, Key, Keyboard, Node, PopupAnchor, PortalPlacement,
    Presentation, Scroll, Surface, TextField, anchored_layer, composing, modal_overlay,
    track_popup_anchor,
};
use super::Conversation;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ControlTrees {
    model: Option<Node>,
    permission: Option<Node>,
    agent_preset: Option<Node>,
    agent_label: Option<Node>,
    team_dialog: Option<Node>,
}

impl ControlTrees {
    pub(super) fn roots(&self) -> impl Iterator<Item = &Node> {
        [
            &self.model,
            &self.permission,
            &self.agent_preset,
            &self.agent_label,
        ]
        .into_iter()
        .flatten()
    }
}

#[derive(Clone, Copy)]
pub(in crate::conversation) enum InputControlSeat {
    Model,
    Permission,
    AgentPreset,
    AgentLabel,
}

pub(super) struct Controls {
    trees: ControlTrees,
    pub(super) anchors: [PopupAnchor; 4],
    #[cfg(test)]
    pub(super) geometry_probe: Option<(
        u32,
        super::super::react_host::Geometry,
        async_channel::Sender<Value>,
    )>,
    #[cfg(test)]
    pub(super) menu_bounds: HashMap<u32, PopupAnchor>,
    pub(super) command_popup: bool,
    focus: HashMap<u32, FocusHandle>,
    scroll: HashMap<u32, ScrollHandle>,
    search: TextField,
    requested_focus: Option<u32>,
    requested_scroll: Option<u32>,
    last_focus: Option<u32>,
    modal_return_seat: Option<InputControlSeat>,
    modal_focus: FocusHandle,
    pub(super) dialog_focus: AfterPaintFocus,
}

impl Controls {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let search = TextField::new(false, cx);
        cx.subscribe(&search.state, |this, _source, event, _cx| {
            if let InputEvent::Changed(value) = event
                && let Some(id) = this.react_input.controls.search.edited(value)
            {
                this.input_control_event(id, "change", json!({ "value": value.as_ref() }));
            }
        })
        .detach();
        Self {
            trees: ControlTrees::default(),
            anchors: Default::default(),
            #[cfg(test)]
            geometry_probe: None,
            #[cfg(test)]
            menu_bounds: HashMap::new(),
            command_popup: false,
            focus: HashMap::new(),
            scroll: HashMap::new(),
            search,
            requested_focus: None,
            requested_scroll: None,
            last_focus: None,
            modal_return_seat: None,
            modal_focus: cx.focus_handle(),
            dialog_focus: AfterPaintFocus::default(),
        }
    }

    pub(super) fn dismiss_popups(&mut self) {
        self.trees.team_dialog = None;
        self.command_popup = false;
        self.search.id = None;
        self.requested_focus = None;
        self.requested_scroll = None;
        self.last_focus = None;
        self.modal_return_seat = None;
        self.dialog_focus.clear();
        self.focus.clear();
        self.scroll.clear();
    }

    pub(super) fn clear(&mut self) {
        self.trees = ControlTrees::default();
        for anchor in &self.anchors {
            anchor.set(None);
        }
        self.command_popup = false;
        self.focus.clear();
        self.scroll.clear();
        self.search.id = None;
        self.requested_focus = None;
        self.requested_scroll = None;
        self.last_focus = None;
        self.modal_return_seat = None;
        self.dialog_focus.clear();
    }

    pub(super) fn apply(
        &mut self,
        trees: ControlTrees,
        command_popup: bool,
        overlay: Option<&Node>,
        cx: &mut Context<Conversation>,
    ) {
        let had_modal = self.trees.team_dialog.is_some();
        if !had_modal && trees.team_dialog.is_some() {
            self.modal_return_seat = self.last_focus.and_then(|id| {
                [
                    (InputControlSeat::Permission, &self.trees.permission),
                    (InputControlSeat::Model, &self.trees.model),
                    (InputControlSeat::AgentPreset, &self.trees.agent_preset),
                    (InputControlSeat::AgentLabel, &self.trees.agent_label),
                ]
                .into_iter()
                .find_map(|(seat, tree)| {
                    tree.as_ref()
                        .and_then(|root| root.find(|node| node.id == id))
                        .map(|_| seat)
                })
            });
        }
        self.command_popup = command_popup;
        self.trees = trees;
        let mut seen = Vec::new();
        let mut input = None;
        for node in self
            .trees
            .roots()
            .chain(self.trees.team_dialog.iter())
            .chain(overlay.filter(|_| command_popup))
        {
            node.visit(&mut |node| {
                seen.push(node.id);
                if let Some(field) = &node.input {
                    input = Some((node.id, field));
                } else if node.handles("click") && !node.disabled {
                    self.focus
                        .entry(node.id)
                        .or_insert_with(|| cx.focus_handle());
                }
                if node.style.scroll {
                    self.scroll.entry(node.id).or_default();
                }
            });
        }
        self.search.bind(input, cx);
        self.focus.retain(|id, _| seen.contains(id));
        self.scroll.retain(|id, _| seen.contains(id));
        if let Some(dialog) = &self.trees.team_dialog {
            if !had_modal {
                let first = dialog
                    .find(|node| node.native_slot.as_deref() == Some("modal-autofocus"))
                    .and_then(|node| self.focus.get(&node.id));
                self.dialog_focus
                    .set(first.unwrap_or(&self.modal_focus).clone());
            }
        } else if had_modal {
            self.dialog_focus.clear();
            let seat = self.modal_return_seat.take().and_then(|seat| match seat {
                InputControlSeat::Model => self.trees.model.as_ref(),
                InputControlSeat::Permission => self.trees.permission.as_ref(),
                InputControlSeat::AgentPreset => self.trees.agent_preset.as_ref(),
                InputControlSeat::AgentLabel => self.trees.agent_label.as_ref(),
            });
            if let Some(id) = seat
                .or(self.trees.model.as_ref())
                .and_then(|seat| seat.find(|node| self.focus.contains_key(&node.id)))
                .map(|node| node.id)
            {
                self.request_focus(id);
            }
        }
        self.flush_scroll(overlay);
    }

    pub(super) fn request_focus(&mut self, id: u32) {
        if self
            .trees
            .team_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.find(|node| node.id == id).is_none())
        {
            return;
        }
        self.requested_focus = Some(id);
        self.last_focus = Some(id);
    }

    pub(super) fn dialog_id(&self) -> Option<u32> {
        self.trees.team_dialog.as_ref().map(|dialog| dialog.id)
    }

    pub(super) fn take_focus(&mut self, cx: &Context<Conversation>) -> Option<FocusHandle> {
        let id = self.requested_focus?;
        let focus = if self.search.id == Some(id) {
            self.search.state.read(cx).focus_handle_ref().clone()
        } else if self
            .trees
            .team_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.find(|node| node.id == id).is_some())
        {
            self.focus.get(&id)?.clone()
        } else {
            // Deferred rows disappear on each pane transition. Keep native
            // keyboard dispatch on the seat while the Client moves row focus.
            let seat = self
                .trees
                .roots()
                .find(|seat| seat.find(|node| node.id == id).is_some())?;
            let anchor = seat.find(|node| self.focus.contains_key(&node.id))?;
            self.focus.get(&anchor.id)?.clone()
        };
        self.requested_focus = None;
        Some(focus)
    }

    pub(super) fn request_scroll(&mut self, id: u32, overlay: Option<&Node>) {
        self.requested_scroll = Some(id);
        self.flush_scroll(overlay);
    }

    fn flush_scroll(&mut self, overlay: Option<&Node>) {
        let Some(target) = self.requested_scroll else {
            return;
        };
        for root in self.trees.roots().chain(overlay) {
            if let Some((id, index)) = scroll_target(root, target)
                && let Some(scroll) = self.scroll.get(&id)
            {
                scroll.scroll_to_item(index);
                self.requested_scroll = None;
                return;
            }
        }
    }

    pub(super) fn popup_open(&self) -> bool {
        self.command_popup
            || self
                .trees
                .roots()
                .any(|node| node.find(|node| node.portal).is_some())
    }
}

impl Conversation {
    pub(in crate::conversation) fn agent_preset_popup_open(&self) -> bool {
        self.react_input.controls_serial == self.react_input.client.serial
            && self
                .react_input
                .controls
                .trees
                .agent_preset
                .as_ref()
                .is_some_and(|node| node.find(|node| node.portal).is_some())
    }

    pub(super) fn input_control_event(&self, id: u32, event: &str, fields: Value) {
        let client = &self.react_input;
        if !client.is_current(self) || client.controls_serial != client.client.serial {
            return;
        }
        let model = (event == "click" || event == "key")
            && client
                .controls
                .trees
                .model
                .as_ref()
                .is_some_and(|tree| tree.find(|node| node.id == id).is_some());
        let mut message =
            json!({"kind": "seat", "serial": client.client.serial, "id": id, "event": event});
        if model {
            message["modelTrigger"] = Value::Bool(true);
        }
        if let Some(fields) = fields.as_object() {
            message
                .as_object_mut()
                .expect("input event object")
                .extend(fields.clone());
        }
        client.client.send(message);
    }

    pub(in crate::conversation) fn input_control_dismiss(
        &self,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        (self.react_input.controls_serial == self.react_input.client.serial
            && self.react_input.controls.popup_open())
        .then(|| {
            deferred(
                div()
                    .id("input-controls-dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let client = &this.react_input;
                            client.client.send_scoped(json!({"kind": "outside"}));
                            window.focus(this.composer.read(cx).focus_handle_ref());
                            cx.stop_propagation();
                        }),
                    ),
            )
            .with_priority(2)
            .into_any_element()
        })
    }

    pub(in crate::conversation) fn input_control_dialog(
        &self,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.react_input.controls_serial != self.react_input.client.serial {
            return None;
        }
        let controls = &self.react_input.controls;
        let dialog = controls.trees.team_dialog.as_ref()?;
        let focus = &controls.modal_focus;
        let owner = cx.weak_entity();
        let serial = self.react_input.client.serial;
        let dialog_id = dialog.id;
        let overlay = modal_overlay(self.render_input_control(dialog, true, cx))
            .id("input-control-dialog")
            .child(controls.dialog_focus.after_paint(move |app| {
                owner
                    .read_with(app, |this, _| {
                        this.react_input.client.serial == serial
                            && this.react_input.controls.dialog_id() == Some(dialog_id)
                            && this.react_input.is_current(this)
                    })
                    .unwrap_or(false)
            }));
        Some(
            deferred(
                rok_ui::components::interaction::trap_focus(overlay, focus)
                    .track_focus(focus)
                    .tab_group(),
            )
            .with_priority(6)
            .into_any_element(),
        )
    }

    pub(in crate::conversation) fn input_control_dialog_visible(&self) -> bool {
        self.react_input.controls_serial == self.react_input.client.serial
            && self.react_input.controls.trees.team_dialog.is_some()
    }

    pub(in crate::conversation) fn input_control_seat(
        &self,
        seat: InputControlSeat,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let client = &self.react_input;
        let controls = &client.controls;
        let current = client.controls_serial == client.client.serial;
        let (node, label, width) = match seat {
            InputControlSeat::Model => (&controls.trees.model, Some("模型"), 315.),
            InputControlSeat::Permission => (&controls.trees.permission, Some("权限"), 160.),
            InputControlSeat::AgentPreset => (&controls.trees.agent_preset, Some("模式"), 350.),
            InputControlSeat::AgentLabel => (&controls.trees.agent_label, None, 180.),
        };
        if let Some(node) = node {
            let anchor = &controls.anchors[seat as usize];
            let popup = current
                .then(|| anchor.get().zip(node.find(|node| node.portal)))
                .flatten()
                .map(|(bounds, popup)| {
                    // DSH-ADAPT[input-popup] 所有输入控件弹层先定宽再计算百分比行宽，防止权限选项被挤窄。
                    // 模型菜单由内层面板绘制背景，其他弹层缺少底色时才补主题色。
                    let layer = popup
                        .sized_container(div(), width)
                        .w(px(width))
                        .when(
                            popup.style.background_color.is_none()
                                && !matches!(seat, InputControlSeat::Model),
                            |div| div.bg(cx.theme().colors.popover).shadow_md(),
                        )
                        .occlude()
                        .child(self.render_input_control(popup, true, cx));
                    #[cfg(test)]
                    let layer = if let Some((id, geometry, sender)) = &controls.geometry_probe
                        && *id == popup.id
                    {
                        layer.child(geometry.track(None, sender.clone(), client.client.serial, *id))
                    } else {
                        layer
                    };
                    let placement = if matches!(seat, InputControlSeat::Model) {
                        PortalPlacement::AboveRight
                    } else {
                        PortalPlacement::Above
                    };
                    deferred(anchored_layer(bounds, layer, placement, px(4.))).with_priority(3)
                });
            return Some(
                div()
                    .relative()
                    .child(track_popup_anchor(anchor.clone()))
                    .children(popup)
                    .child(self.render_input_control(node, false, cx)),
            );
        }
        label
            .filter(|_| {
                !client.ready
                    && self.selected_scope().is_some()
                    && (!matches!(seat, InputControlSeat::AgentPreset)
                        || self.ui_preferences.agent_preset_client)
            })
            .map(|label| {
                // DSH-ADAPT[input-placeholder] 客户端就绪前的占位标签（含“权限”）禁止收缩和换行。
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_sm()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(label)
            })
    }

    pub(super) fn render_input_control(
        &self,
        node: &Node,
        show_portals: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let controls = &self.react_input.controls;
        let popup_open =
            self.react_input.controls_serial == self.react_input.client.serial && controls.popup_open();
        let modal = controls
            .trees
            .team_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.id == node.id);
        Surface {
            namespace: "react-input-control",
            show_portals,
            inline_text: false,
            omit_native_slot: None,
            markdown: None,
            present: &|node| Presentation {
                focus: controls
                    .focus
                    .get(&node.id)
                    .filter(|_| !show_portals || modal)
                    .map(|handle| Focus {
                        handle,
                        index: None,
                        style: if modal {
                            FocusStyle::Ring
                        } else {
                            FocusStyle::Fill
                        },
                    }),
                scroll: controls.scroll.get(&node.id).map(|handle| Scroll {
                    handle: Some(handle),
                    max_height: Some(285.),
                    shrink: true,
                }),
                highlighted: popup_open
                    && show_portals
                    && controls.last_focus == Some(node.id)
                    && controls.focus.contains_key(&node.id),
                keyboard: if (modal || !popup_open) && controls.focus.contains_key(&node.id) {
                    Keyboard::Bubble
                } else {
                    Keyboard::None
                },
                input: node.input.as_ref().map(|_| &controls.search.state),
                #[cfg(test)]
                anchor: controls.menu_bounds.get(&node.id).cloned(),
                ..Default::default()
            },
            on_event: Rc::new(move |this, id, event, window, cx| match event {
                Event::Focus => this.react_input.controls.last_focus = Some(id),
                Event::Click => {
                    this.react_input.controls.last_focus = Some(id);
                    this.input_control_event(id, "click", Value::Null);
                }
                Event::MouseDown(detail) => {
                    this.input_control_event(id, "mouseDown", json!({"detail": detail}))
                }
                Event::MouseMove => this.input_control_event(id, "mouseMove", Value::Null),
                Event::Key(key) => this.input_control_key(id, key, popup_open, window, cx),
                Event::SubmitText
                | Event::RowDragStart
                | Event::Pointer(_)
                | Event::PointerPosition(..)
                | Event::ZoomWheel(..)
                | Event::ContextMenu(_) => {}
            }),
        }
        .render(node, cx)
    }

    pub(in crate::conversation) fn input_control_keyboard(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.react_input.controls_serial != self.react_input.client.serial {
            return;
        }
        let controls = &self.react_input.controls;
        if controls.trees.team_dialog.is_some() || !controls.popup_open() {
            return;
        }
        let search = &controls.search.state;
        let search_focused =
            controls.search.id.is_some() && search.read(cx).focus_handle_ref().is_focused(window);
        let id = if search_focused {
            if composing(search, window, cx) {
                return;
            }
            controls.search.id
        } else {
            controls.last_focus.or_else(|| {
                controls
                    .focus
                    .iter()
                    .find_map(|(&id, focus)| focus.is_focused(window).then_some(id))
            })
        };
        if let Some(id) = id
            && let Some(key) = Key::from_event(event)
        {
            self.input_control_key(id, key, true, window, cx);
        }
    }

    pub(in crate::conversation) fn input_control_dialog_key(
        &self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.react_input.controls_serial != self.react_input.client.serial {
            return false;
        }
        let Some(dialog) = &self.react_input.controls.trees.team_dialog else {
            return false;
        };
        let Some(key) = Key::from_event(event).filter(|key| key.key == "Escape") else {
            return false;
        };
        self.input_control_key(dialog.id, key, true, window, cx);
        true
    }

    fn input_control_key(
        &self,
        id: u32,
        event: Key,
        menu_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return;
        }
        let key = event.key;
        match key {
            "Enter" => {}
            " " if self.react_input.controls.search.id != Some(id) => {}
            "Escape" | "ArrowUp" | "ArrowDown" | "Tab" if menu_open => {}
            _ => return,
        }
        self.input_control_event(
            id,
            "key",
            json!({ "key": key, "shift": modifiers.shift, "composing": false }),
        );
        cx.stop_propagation();
        window.prevent_default();
    }

    #[cfg(test)]
    pub(in crate::conversation) fn find_model_control_button(
        &self,
        label: &str,
    ) -> Option<u32> {
        if self.react_input.controls_serial != self.react_input.client.serial {
            return None;
        }
        let root = self.react_input.controls.trees.model.as_ref()?;
        root.find(|node| {
            node.handles("click")
                && !node.disabled
                && node
                    .find(|child| child.text.as_deref().is_some_and(|t| t.contains(label)))
                    .is_some()
        })
        .map(|node| node.id)
    }

    #[cfg(test)]
    pub(in crate::conversation) fn find_permission_control_button(
        &self,
        label: &str,
    ) -> Option<u32> {
        if self.react_input.controls_serial != self.react_input.client.serial {
            return None;
        }
        let root = self.react_input.controls.trees.permission.as_ref()?;
        root.find(|node| {
            node.handles("click")
                && !node.disabled
                && node
                    .find(|child| child.text.as_deref().is_some_and(|t| t.contains(label)))
                    .is_some()
        })
        .map(|node| node.id)
    }

    #[cfg(test)]
    pub(in crate::conversation) fn trigger_input_control_click(&self, id: u32) {
        self.input_control_event(id, "click", Value::Null);
    }

    #[cfg(test)]
    pub(in crate::conversation) fn permission_popup_has_shadow(&self) -> bool {
        self.react_input
            .controls
            .trees
            .permission
            .as_ref()
            .and_then(|root| root.find(|node| node.portal))
            .is_some_and(|popup| popup.has_prominent_shadow())
    }

    #[cfg(test)]
    pub(in crate::conversation) fn dialog_has_shadow(&self) -> bool {
        self.react_input
            .controls
            .trees
            .team_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.has_prominent_shadow())
    }

    #[cfg(test)]
    pub(in crate::conversation) fn permission_debug_status(&self) -> String {
        let tree_texts = self
            .react_input
            .controls
            .trees
            .permission
            .as_ref()
            .map(|root| {
                let mut texts = Vec::new();
                root.visit(&mut |n| {
                    if let Some(t) = &n.text {
                        texts.push(t.clone());
                    }
                });
                texts.join("|")
            });
        format!(
            "scope={} error={:?} ready={} serial={}/{} perm_state={:?} perm_texts={:?} dialog={}",
            self.selected_scope().is_some(),
            self.react_input.client.error,
            self.react_input.ready,
            self.react_input.controls_serial,
            self.react_input.client.serial,
            self.permission.as_ref().map(|p| &p.current_value),
            tree_texts,
            self.react_input.controls.trees.team_dialog.is_some(),
        )
    }
}

fn scroll_target(node: &Node, target: u32) -> Option<(u32, usize)> {
    node.children
        .iter()
        .find_map(|child| scroll_target(child, target))
        .or_else(|| {
            node.style
                .scroll
                .then(|| {
                    node.children
                        .iter()
                        .position(|child| child.find(|child| child.id == target).is_some())
                        .map(|index| (node.id, index))
                })
                .flatten()
        })
}

#[cfg(test)]
#[path = "input_window_tests.rs"]
mod window_tests;
