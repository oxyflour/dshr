#[cfg(test)]
use std::time::Duration;
use std::{ops::Range, path::PathBuf, rc::Rc};

use dshr_agent_core::SessionModel;
use gpui::{
    AnyElement, Context, Div, EntityInputHandler, ScrollHandle, Window, div, prelude::*, px,
};
use rok_ui::prelude::ActiveTheme;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Conversation, TurnScope,
    composer_references::{DraftReference, ReferenceKind},
    react_host::{Event, Node, Presentation, ReactClient, Scroll, Surface, anchored_portal},
    react_protocol::{HostedClient, ProtocolEnvelope, ProtocolFrame, ServiceInvoke},
};
use crate::ui_preferences::ReferencePreferences;

#[path = "input_core.rs"]
mod input_core;

#[path = "react_controls.rs"]
mod react_controls;

pub(super) use react_controls::InputControlSeat;
use react_controls::{ControlTrees, Controls};

#[derive(PartialEq)]
struct Selection {
    disabled_clients: crate::ui_preferences::DisabledClients,
    scope: TurnScope,
    directory: Option<PathBuf>,
    preset: Option<String>,
    locked: bool,
    commands: bool,
    skills: bool,
    references: ReferencePreferences,
    team_client: bool,
    models: bool,
    permissions: bool,
    agent_preset: bool,
    dark: bool,
}

#[derive(PartialEq)]
struct Draft {
    text: String,
    caret: usize,
    frozen: bool,
    children: Vec<String>,
}

pub(super) struct ReactInput {
    pub(super) client: HostedClient,
    selection: Option<Selection>,
    controls_serial: u64,
    revision: u64,
    height: f32,
    draft: Option<Draft>,
    ready: bool,
    open: bool,
    tree: Option<Node>,
    scrollbar: ScrollHandle,
    highlight: Option<(u32, usize)>,
    request: u64,
    enter: Option<Enter>,
    accepted_edit: Option<u64>,
    toggle_commands: bool,
    controls: Controls,
    projection: Option<ControlProjection>,
    last_container_width: Option<i32>,
}

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ControlProjection {
    model: SessionModel,
    permission: Option<String>,
    locked: bool,
    permission_locked: bool,
    blank: bool,
    agent_preset: Option<String>,
    agent_preset_locked: bool,
    agent_preset_editable: bool,
    coding_tools: bool,
    team_enabled: Option<bool>,
    model_used: bool,
}

struct Enter {
    request: u64,
    revision: u64,
    accelerated: bool,
}

#[derive(Deserialize)]
struct InputFrameExtra {
    revision: u64,
    open: bool,
    #[serde(flatten)]
    controls: ControlTrees,
    #[serde(default)]
    popup: bool,
}

#[derive(Deserialize)]
struct ControlParams {
    method: String,
    args: Value,
}

#[derive(Deserialize)]
struct KeyParams {
    revision: u64,
    request: u64,
    result: String,
}

#[derive(Deserialize)]
struct EditParams {
    revision: u64,
    start: usize,
    end: usize,
    event: String,
    text: Option<String>,
    reference: Option<Reference>,
}

#[derive(Deserialize)]
struct FileParams {
    revision: u64,
}

#[derive(Deserialize)]
struct RunParams {
    revision: u64,
    line: String,
}

#[derive(Deserialize)]
struct NoticeParams {
    text: String,
}

#[derive(Deserialize)]
struct Reference {
    appearance: String,
    label: String,
    #[serde(rename = "ref")]
    mention: String,
}

impl Reference {
    fn into_draft(self) -> Option<DraftReference> {
        let kind = match self.appearance.as_str() {
            "file" => ReferenceKind::File(self.mention.strip_prefix('@')?.trim_matches('"').into()),
            "folder" => ReferenceKind::Folder,
            "session" => ReferenceKind::Session,
            _ => return None,
        };
        Some(DraftReference {
            label: self.label,
            mention: self.mention,
            kind,
        })
    }
}

impl ReactInput {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        Self {
            client: HostedClient::default(),
            selection: None,
            controls_serial: 0,
            revision: 0,
            height: 0.,
            draft: None,
            ready: false,
            open: false,
            tree: None,
            scrollbar: ScrollHandle::new(),
            highlight: None,
            request: 0,
            enter: None,
            accepted_edit: None,
            toggle_commands: false,
            controls: Controls::new(cx),
            projection: None,
            last_container_width: None,
        }
    }

    fn is_current(&self, this: &Conversation) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| this.is_turn_scope(&selection.scope))
    }

    fn hide(&mut self) {
        self.client.hide();
        self.selection = None;
        self.client.bump_serial();
        self.controls_serial = 0;
        self.draft = None;
        self.ready = false;
        self.open = false;
        self.tree = None;
        self.enter = None;
        self.accepted_edit = None;
        self.toggle_commands = false;
        self.highlight = None;
        self.scrollbar = ScrollHandle::new();
        self.controls.clear();
        self.projection = None;
        self.last_container_width = None;
    }

    fn begin_switch(&mut self) {
        self.selection = None;
        self.client.bump_serial();
        self.draft = None;
        self.ready = false;
        self.open = false;
        self.tree = None;
        self.enter = None;
        self.accepted_edit = None;
        self.toggle_commands = false;
        self.highlight = None;
        self.scrollbar = ScrollHandle::new();
        self.controls.dismiss_popups();
        self.projection = None;
        self.last_container_width = None;
    }

    fn show(&self, height: f32, catalog: Value, presets: Value, home: Option<&PathBuf>) {
        if let Some(selection) = &self.selection {
            self.client.send_scoped(json!({
                "kind": "show", "session": selection.scope.1,
                "referenceScope":{"home":home,"workspace":selection.scope.0,"current":selection.directory,
                    "preset":selection.preset, "locked":selection.locked},
                "dark": selection.dark,
                "containerWidth": self.last_container_width,
                "teamClient": selection.team_client, "presets": presets,
                "disabledClients": selection.disabled_clients.names(),
                "catalog": catalog,
                "height": height, "commands": selection.commands,
                "skills": selection.skills,
                "references": selection.references.ui,
                "files": selection.references.files, "sessions": selection.references.sessions,
                "models": selection.models, "permissions": selection.permissions,
                "agentPreset": selection.agent_preset,
                "controls": self.projection,
            }));
            self.track();
        }
    }

    fn track(&self) {
        let Some(draft) = &self.draft else { return };
        if self.selection.is_some() {
            self.client.send_scoped(json!({
                "kind": "track", "revision": self.revision,
                "draft": draft.text, "caret": draft.caret, "frozen": draft.frozen, "children": draft.children,
            }));
        }
    }

    fn key(&self, key: &str, request: u64) {
        self.client.send_scoped(json!({
            "kind": "key", "revision": self.revision, "key": key, "request": request,
        }));
    }
}

impl Conversation {
    pub(super) fn place_composer_overlay(
        &self,
        overlay: Div,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let anchor = self.react_composer.input_anchor.clone();
        let width = anchor.get()?.size.width;
        let serial = self.react_input.client.serial;
        let surface = div()
            .w(width)
            .bg(cx.theme().colors.popover)
            .rounded(px(10.))
            .child(overlay);
        anchored_portal(
            &cx.entity(),
            anchor,
            surface.into_any_element(),
            move |this| {
                let client = &this.react_input;
                if client.client.serial == serial {
                    client
                        .client
                        .send(json!({"kind":"outside", "serial":serial}));
                }
            },
        )
    }

    pub(super) fn request_composer_command_menu(&mut self, cx: &mut Context<Self>) {
        if self.ui_preferences.command_menu && self.react_input.client.error.is_none() {
            self.react_input.toggle_commands = true;
        } else {
            self.choose_attachments(cx);
        }
    }

    pub(super) fn refresh_react_input(&mut self) {
        self.react_input.hide();
    }

    pub(super) fn refresh_input_catalogs(&self) {
        let client = &self.react_input;
        client.client.send_scoped(json!({"kind": "catalogChanged"}));
    }

    fn show_react_input(&mut self, cx: &mut Context<Self>) {
        let menu = &self.preset_menu;
        let presets = menu
            .options
            .iter()
            .map(|(id, name)| {
                json!({
                    "id":id, "name":name, "isDefault":menu.default_preset.as_ref() == Some(id),
                })
            })
            .collect();
        let catalog = self.build_model_catalog();
        self.react_input.show(
            self.react_input.height,
            catalog,
            Value::Array(presets),
            self.data_home.as_ref().ok(),
        );
        if self
            .react_input
            .selection
            .as_ref()
            .is_some_and(|s| s.models)
        {
            self.load_provider_models(false, cx);
        }
    }

    fn connect_react_input(&mut self, height: f32, cx: &mut Context<Self>) {
        self.react_input.height = height;
        if self.react_input.client.worker.is_some() {
            self.show_react_input(cx);
            return;
        }
        HostedClient::ensure_started(
            self,
            ReactClient::Input,
            "原版输入 Client 已退出。",
            |this| &mut this.react_input.client,
            cx,
            |this, cx| this.show_react_input(cx),
            |this, envelope, cx| {
                this.react_input_frame(envelope, cx);
                true
            },
            |this, _| {
                let client = &mut this.react_input;
                client.open = false;
                client.tree = None;
                client.controls.clear();
                client.controls_serial = 0;
                client.enter = None;
                if client.selection.is_none() {
                    client.client.error = None;
                }
            },
        );
    }

    pub(super) fn react_input_panel(
        &mut self,
        enabled: bool,
        editing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.loading && self.react_input.selection.is_none() {
            return None;
        }
        let input = self.composer.read(cx);
        let text = input.text().to_string();
        let references = self.ui_preferences.references;
        let commands = self.ui_preferences.command_menu;
        let skills = self.ui_preferences.skill_client;
        let archived = self.is_archived();
        let models = !archived && self.ui_preferences.model_client;
        let permissions = !archived && self.ui_preferences.permission_client;
        let agent_preset =
            self.ui_preferences.agent_preset_client && (!archived || self.agent_preset_locked);
        let toggle_commands = self.react_input.toggle_commands && commands;
        let relevant = ((commands || skills) && text.contains('/'))
            || (references.ui && text.contains('@'))
            || self.react_input.open
            || toggle_commands;
        if !relevant
            && !models
            && !permissions
            && !agent_preset
            && self.react_input.client.error.is_some()
        {
            self.refresh_react_input();
        }
        let focused = input.focus_handle_ref().is_focused(window);
        let can_track =
            enabled && relevant && (focused || toggle_commands) && !self.attachments.choosing;
        let scope = self.selected_scope().filter(|scope| {
            agent_preset
                || (!archived
                    && (models
                        || permissions
                        || can_track
                        || self
                            .react_input
                            .selection
                            .as_ref()
                            .is_some_and(|selection| &selection.scope == scope)))
        });
        let Some(scope) = scope else {
            if self.react_input.selection.is_some() {
                self.refresh_react_input();
            }
            return None;
        };
        let (caret, frozen) = self.composer.update(cx, |input, cx| {
            let selection = input.selected_text_range(false, window, cx);
            let frozen = !can_track
                || input.marked_text_range(window, cx).is_some()
                || selection
                    .as_ref()
                    .is_none_or(|selection| !selection.range.is_empty());
            (
                selection.map_or(0, |selection| selection.range.start),
                frozen,
            )
        });
        let draft = Draft {
            text,
            caret,
            frozen,
            children: self
                .messages
                .subagents()
                .iter()
                .map(|child| child.id.clone())
                .collect(),
        };
        let selection = Selection {
            disabled_clients: self.ui_preferences.disabled_clients,
            scope,
            directory: self.working_directory.clone(),
            preset: self.command_preset().map(str::to_owned),
            locked: self.agent_preset_locked,
            commands,
            skills,
            references,
            team_client: self.ui_preferences.team_client,
            models,
            permissions,
            agent_preset,
            dark: cx.theme().mode.is_dark(),
        };
        let changed = self.react_input.selection.as_ref() != Some(&selection);
        let height = (f32::from(window.viewport_size().height) / 2. - 45.).clamp(125., 400.);
        let container_width = self.center_column_width(window).round() as i32;
        if changed {
            let keep_triggers = self.react_input.client.worker.is_some()
                && self.react_input.selection.as_ref().is_some_and(|old| {
                    old.dark == selection.dark
                        && old.models == selection.models
                        && old.permissions == selection.permissions
                        && old.agent_preset == selection.agent_preset
                });
            if keep_triggers {
                self.react_input.begin_switch();
            } else {
                self.refresh_react_input();
            }
            self.react_input.selection = Some(selection);
            self.react_input.toggle_commands = toggle_commands;
        }
        let stopping = self
            .cancellation
            .as_ref()
            .is_some_and(dshr_agent_core::Cancellation::is_cancelled);
        let projection = ControlProjection {
            model: self.current_model().clone(),
            permission: self
                .permission
                .as_ref()
                .map(|state| state.current_value.clone()),
            locked: !editing,
            permission_locked: archived || !self.can_change_selection() || stopping,
            blank: !self.turn_started,
            agent_preset: self.command_preset().map(str::to_owned),
            agent_preset_locked: self.agent_preset_locked,
            agent_preset_editable: !archived && !self.agent_preset_locked && editing,
            coding_tools: self.preset_menu.coding_tools,
            team_enabled: self
                .preset_menu
                .team_default(self.command_preset(), self.agent_preset_locked)
                .map(|default| self.messages.team_enabled(default)),
            model_used: !self.messages.outline.entries().is_empty(),
        };
        let client = &mut self.react_input;
        if client.last_container_width != Some(container_width) {
            client.last_container_width = Some(container_width);
            if !changed {
                client.client.send_scoped(json!({
                    "kind": "viewport",
                    "containerWidth": container_width,
                }));
            }
        }
        if client.projection.as_ref() != Some(&projection) {
            client.projection = Some(projection);
            if !changed {
                client
                    .client
                    .send_scoped(json!({"kind": "controls", "controls": client.projection}));
            }
        }
        if client.draft.as_ref() != Some(&draft) {
            client.revision += 1;
            client.draft = Some(draft);
            client.enter = None;
            client.track();
        }
        if toggle_commands
            && client.ready
            && !frozen
            && client
                .client
                .send_scoped(json!({"kind":"toggleCommands", "revision":client.revision}))
        {
            client.toggle_commands = false;
        }
        if changed {
            self.connect_react_input(height, cx);
        }
        let client = &self.react_input;
        if frozen && !client.controls.command_popup && client.client.error.is_none() {
            return None;
        }
        if let Some(tree) = &client.tree {
            let tree = if client.controls.command_popup {
                self.render_input_control(tree, true, cx)
            } else {
                self.render_react_input(tree, cx)
            };
            return Some(div().w_full().child(tree));
        }
        client.client.error.as_ref().map(|error| {
            div()
                .text_sm()
                .child(format!("无法加载原版输入菜单：{error}"))
        })
    }

    pub(super) fn react_input_menu_open(&self) -> bool {
        self.react_input.open
    }

    pub(super) fn react_input_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.react_input.open
            && self.composer.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_none()
            })
        {
            self.react_input.key(key, 0);
            cx.stop_propagation();
        }
    }

    pub(super) fn react_input_enter(&mut self, accelerated: bool) -> bool {
        let client = &mut self.react_input;
        let starting = !client.ready
            && client.client.error.is_none()
            && client
                .draft
                .as_ref()
                .is_some_and(|draft| draft.text.trim_start().starts_with('/'));
        if !client.open && !starting {
            return false;
        }
        if client.enter.is_none() {
            client.request += 1;
            client.enter = Some(Enter {
                request: client.request,
                revision: client.revision,
                accelerated,
            });
            if client.ready {
                client.key("enter", client.request);
            }
        }
        true
    }

    fn react_input_frame(&mut self, envelope: ProtocolEnvelope, cx: &mut Context<Self>) {
        let serial = self.react_input.client.serial;
        if !envelope.matches(serial) || self.react_input.selection.is_none() {
            return;
        }
        if !self.react_input.is_current(self) {
            return;
        }
        match envelope.frame {
            ProtocolFrame::Frame { tree, extra } => {
                let Ok(InputFrameExtra {
                    revision,
                    open,
                    controls,
                    popup,
                }) = serde_json::from_value(Value::Object(extra))
                else {
                    return;
                };
                let client = &mut self.react_input;
                if revision != client.revision {
                    return;
                }
                if !client.ready {
                    client.ready = true;
                    if let Some(enter) = &client.enter {
                        client.key("enter", enter.request);
                    }
                }
                client.open = open;
                let highlight = tree.as_deref().and_then(selected_row);
                if highlight != client.highlight {
                    if let Some((_, index)) = highlight {
                        client.scrollbar.scroll_to_item(index);
                    }
                    client.highlight = highlight;
                }
                client.controls.apply(controls, popup, tree.as_deref(), cx);
                client.controls_serial = client.client.serial;
                client.tree = tree.map(|node| *node);
                cx.notify();
                self.apply_input_control_focus(cx);
            }
            ProtocolFrame::Invoke(invoke) if invoke.service == "input" => {
                self.react_input_invoke(serial, invoke, cx);
            }
            ProtocolFrame::Error { text } => {
                let client = &mut self.react_input;
                client.enter = None;
                client.client.error = Some(text);
                cx.notify();
            }
            ProtocolFrame::Focus { id: Some(id) } => {
                self.react_input.controls.request_focus(id);
                self.apply_input_control_focus(cx);
                cx.notify();
            }
            ProtocolFrame::Scroll { id, .. } => {
                let client = &mut self.react_input;
                client.controls.request_scroll(id, client.tree.as_ref());
                cx.notify();
            }
            ProtocolFrame::Invoke(_)
            | ProtocolFrame::Patch { .. }
            | ProtocolFrame::Card { .. }
            | ProtocolFrame::Focus { id: None }
            | ProtocolFrame::Copy { .. }
            | ProtocolFrame::External { .. }
            | ProtocolFrame::Cancel { .. } => {}
        }
    }

    fn react_input_invoke(&mut self, serial: u64, invoke: ServiceInvoke, cx: &mut Context<Self>) {
        match invoke.method.as_str() {
            "providers" => self.load_provider_models(false, cx),
            "control" => {
                let Some(request) = invoke.request else {
                    return;
                };
                let Ok(ControlParams { method, args }) = serde_json::from_value(invoke.params)
                else {
                    return;
                };
                self.input_control(request, &method, args, cx);
            }
            "key" => {
                let Ok(KeyParams {
                    revision,
                    request,
                    result,
                }) = serde_json::from_value(invoke.params)
                else {
                    return;
                };
                let client = &mut self.react_input;
                if client
                    .enter
                    .as_ref()
                    .is_some_and(|enter| enter.revision == revision && enter.request == request)
                {
                    let enter = client.enter.take().expect("matched input request");
                    if result == "pass" && self.react_input_draft_current(revision, cx) {
                        self.send(enter.accelerated, cx);
                    }
                }
            }
            "edit" => {
                let Ok(EditParams {
                    revision,
                    start,
                    end,
                    event,
                    text,
                    reference,
                }) = serde_json::from_value(invoke.params)
                else {
                    return;
                };
                let Some(window) = self.main_window else {
                    return;
                };
                let view = cx.weak_entity();
                cx.defer(move |app| {
                    let _ = window.update(app, |_, window, app| {
                        let _ = view.update(app, |this, cx| {
                            if this.react_input.client.serial == serial
                                && this.react_input_draft_current(revision, cx)
                            {
                                this.apply_react_edit(
                                    revision,
                                    start..end,
                                    &event,
                                    text,
                                    reference,
                                    window,
                                    cx,
                                );
                            }
                        });
                    });
                });
            }
            "file" => {
                let Ok(FileParams { revision }) = serde_json::from_value(invoke.params) else {
                    return;
                };
                self.after_react_edit(serial, revision, None, cx);
            }
            "run" => {
                let Some(request) = invoke.request else {
                    return;
                };
                let Ok(RunParams { revision, line }) = serde_json::from_value(invoke.params) else {
                    return;
                };
                self.after_react_edit(serial, revision, Some((request, line)), cx);
            }
            "notice" => {
                let Ok(NoticeParams { text }) = serde_json::from_value(invoke.params) else {
                    return;
                };
                self.status = Some(text);
                cx.notify();
            }
            "focusComposer" => {
                self.focus_input(self.composer.read(cx).focus_handle_ref().clone(), cx);
            }
            _ => {}
        }
    }

    fn apply_input_control_focus(&mut self, cx: &mut Context<Self>) {
        let Some(focus) = self.react_input.controls.take_focus(cx) else {
            return;
        };
        if self.react_input.controls.dialog_id().is_some() {
            self.react_input.controls.dialog_focus.set(focus);
        } else {
            self.focus_input(focus, cx);
        }
    }

    fn focus_input(&self, focus: gpui::FocusHandle, cx: &mut Context<Self>) {
        let Some(window) = self.main_window else {
            return;
        };
        let view = cx.weak_entity();
        let serial = self.react_input.client.serial;
        cx.defer(move |app| {
            let _ = window.update(app, |_, window, app| {
                let _ = view.update(app, |this, _| {
                    if this.react_input.client.serial == serial && this.react_input.is_current(this)
                    {
                        window.focus(&focus);
                    }
                });
            });
        });
    }

    fn react_input_draft_current(&self, revision: u64, cx: &Context<Self>) -> bool {
        let client = &self.react_input;
        client.revision == revision
            && client
                .selection
                .as_ref()
                .is_some_and(|selection| self.is_turn_scope(&selection.scope))
            && client.draft.as_ref().is_some_and(|draft| {
                !draft.frozen && self.composer.read(cx).text().as_ref() == draft.text
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_react_edit(
        &mut self,
        revision: u64,
        range: Range<usize>,
        event: &str,
        text: Option<String>,
        reference: Option<Reference>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.composer.read(cx);
        if !input.focus_handle_ref().is_focused(window) {
            return;
        }
        let valid = self.composer.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_none()
                && input
                    .selected_text_range(false, window, cx)
                    .is_some_and(|selection| {
                        selection.range.is_empty()
                            && self
                                .react_input
                                .draft
                                .as_ref()
                                .is_some_and(|draft| selection.range.start == draft.caret)
                    })
        });
        let draft = self.composer_draft(cx);
        if !valid || range.start > range.end || draft.intersects(range.clone()) {
            return;
        }
        let Some(bytes) = draft.byte_range(range.clone()) else {
            return;
        };
        match event {
            "slash/input-insert-reference" => {
                let Some(reference) = reference.and_then(Reference::into_draft) else {
                    return;
                };
                let separator = draft.text()[bytes.end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace);
                self.insert_draft_reference(range, reference, separator, window, cx);
            }
            "slash/input-insert-text"
            | "slash/input-begin-command"
            | "slash/input-consume-token" => {
                self.composer.update(cx, |input, cx| {
                    input.replace_text_in_range(
                        Some(range),
                        text.as_deref().unwrap_or_default(),
                        window,
                        cx,
                    );
                });
            }
            _ => return,
        }
        self.react_input.accepted_edit = Some(revision);
        cx.notify();
    }

    fn after_react_edit(
        &mut self,
        serial: u64,
        revision: u64,
        command: Option<(u64, String)>,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        cx.defer(move |app| {
            let _ = view.update(app, |this, cx| {
                let scope = this.selected_scope();
                let client = &mut this.react_input;
                if client.client.serial != serial
                    || client.selection.as_ref().map(|selection| &selection.scope) != scope.as_ref()
                {
                    return;
                }
                let accepted = client.accepted_edit.take() == Some(revision);
                if let Some((request, line)) = command {
                    client
                        .client
                        .reply(serial, request, json!({ "allowed": accepted }));
                    if accepted && line == "/export" {
                        match this.submit_attachments("") {
                            Ok(parts) => this.send_export_command("/export", "", parts, cx),
                            Err(error) => {
                                this.status = Some(error.to_string());
                                cx.notify();
                            }
                        }
                    }
                } else if accepted {
                    this.choose_attachments(cx);
                }
            });
        });
    }

    fn render_react_input(&self, node: &Node, cx: &Context<Self>) -> AnyElement {
        let client = &self.react_input;
        let serial = client.client.serial;
        let revision = client.revision;
        Surface {
            namespace: "react-input",
            show_portals: true,
            inline_text: false,
            omit_native_slot: None,
            markdown: None,
            present: &|node| Presentation {
                scroll: node.style.scroll.then_some(Scroll {
                    handle: Some(&client.scrollbar),
                    max_height: None,
                    shrink: true,
                }),
                ..Presentation::default()
            },
            on_event: Rc::new(move |this, id, event, _, _| match event {
                Event::MouseDown(_) => this.react_input_pointer(serial, revision, id, "mouseDown"),
                Event::MouseMove => this.react_input_pointer(serial, revision, id, "mouseMove"),
                _ => {}
            }),
        }
        .render(node, cx)
    }

    fn react_input_pointer(&self, serial: u64, revision: u64, id: u32, event: &str) {
        let client = &self.react_input;
        if serial == client.client.serial && revision == client.revision && client.open {
            client.client.send(json!({
                "kind": "pointer", "serial": serial, "revision": revision, "id": id, "event": event,
            }));
        }
    }
}

fn selected_row(node: &Node) -> Option<(u32, usize)> {
    if node.style.scroll {
        return node
            .children
            .iter()
            .enumerate()
            .find(|(_, child)| child.selected)
            .map(|(index, child)| (child.id, index));
    }
    node.children.iter().find_map(|child| selected_row(child))
}

#[cfg(test)]
pub(crate) fn assert_native_input_menu_geometry(
    home: &std::path::Path,
    workspace: &std::path::Path,
) -> std::io::Result<()> {
    use std::{cell::Cell, collections::HashMap, io, time::Duration};

    use gpui::{App, AppContext, Entity, Render, WindowOptions, prelude::*, px};

    use super::react_host::{Geometry, ReactClient, hidden_window_size};

    struct Sample {
        name: &'static str,
        dark: bool,
        root: Node,
        rows: Vec<u32>,
        icon: Option<(u32, u32)>,
    }

    struct SelectorSample {
        seat: InputControlSeat,
        name: &'static str,
        dark: bool,
        serial: u64,
        trigger: u32,
        popup: u32,
        style: Value,
        opened: ControlTrees,
        closed: ControlTrees,
    }

    struct Fixture {
        conversation: Entity<Conversation>,
        sample: Option<Sample>,
        selector: Option<(InputControlSeat, bool)>,
        markers: HashMap<u32, Geometry>,
        measurements: async_channel::Sender<Value>,
    }

    impl Render for Fixture {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if let Some((seat, at_edge)) = self.selector {
                let viewport = window.viewport_size();
                let left = match (at_edge, seat) {
                    (true, InputControlSeat::Model) => px(16.),
                    (true, _) => viewport.width - px(168.),
                    (false, _) => viewport.width * 0.5,
                };
                let control = self
                    .conversation
                    .update(cx, |this, cx| this.input_control_seat(seat, cx));
                return div().size_full().relative().child(
                    div()
                        .absolute()
                        .bottom(px(28.))
                        .left(left)
                        .flex()
                        .children(control),
                );
            }
            let Some(sample) = self.sample.as_ref() else {
                return div();
            };
            let surface = Surface {
                namespace: "hosted-input-layout",
                show_portals: true,
                inline_text: false,
                omit_native_slot: None,
                markdown: None,
                present: &|node| Presentation {
                    scroll: node.style.scroll.then_some(Scroll {
                        handle: None,
                        max_height: Some(320.),
                        shrink: false,
                    }),
                    geometry: self
                        .markers
                        .get(&node.id)
                        .map(|marker| (marker, self.measurements.clone(), 1)),
                    ..Presentation::default()
                },
                on_event: Rc::new(|_, _, _, _, _| {}),
            };
            div()
                .w(px(420.))
                .flex()
                .flex_col()
                .items_start()
                .p_4()
                .child(surface.render_on(&sample.root, &self.conversation, cx))
        }
    }

    fn sample(name: &'static str, dark: bool, tree: &Value, click: bool) -> io::Result<Sample> {
        let root: Node = serde_json::from_value(tree.clone())?;
        let mut rows = Vec::new();
        let mut icon = None;
        root.visit(&mut |node| {
            let is_row = if click {
                node.handles("click")
            } else {
                node.handles("mouseDown")
                    && !node
                        .children
                        .iter()
                        .any(|child| child.find(|node| node.handles("mouseDown")).is_some())
            };
            let Some(label) = node
                .find(|child| {
                    child
                        .text
                        .as_deref()
                        .is_some_and(|text| !text.trim().is_empty())
                })
                .filter(|_| is_row)
            else {
                return;
            };
            rows.push(node.id);
            if icon.is_none()
                && let Some(svg) = node.find(Node::has_svg)
            {
                icon = Some((svg.id, label.id));
            }
        });
        Ok(Sample {
            name,
            dark,
            root,
            rows,
            icon,
        })
    }

    fn portal(tree: &Value) -> Option<&Value> {
        if tree["portal"] == true {
            return Some(tree);
        }
        tree["children"].as_array()?.iter().find_map(portal)
    }

    let (worker, frames) = ReactClient::Input.open::<Value>()?;
    let send = |message| worker.try_send(message).map_err(io::Error::other);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut last_frame = String::new();
    let (samples, selectors) = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut samples = Vec::new();
            let mut selectors = Vec::new();
            let next = |serial, revision| {
                let frames = &frames;
                let send = &send;
                async move {
                    loop {
                        let frame = frames.recv().await.map_err(io::Error::other)??;
                        if frame["kind"] == "connect" && frame["serial"] == serial {
                            return Err(io::Error::other("reference requested a session Host"));
                        }
                        if frame["kind"] == "invoke"
                            && frame["service"] == "input"
                            && frame["method"] == "control"
                            && frame["serial"] == serial
                        {
                            let value = input_core::fixture_commit(home, workspace, &frame["params"])?;
                            send(json!({"kind":"reply","serial":serial,"request":frame["request"],"result":{"ok":true,"value":value}}))?;
                            continue;
                        }
                        if frame["kind"] == "error" { return Err(io::Error::other(frame.to_string())); }
                        if frame["kind"] == "frame" && frame["serial"] == serial && frame["revision"] == revision { return Ok(frame); }
                    }
                }
            };
            for (serial, dark) in [(1, false), (2, true)] {
                send(json!({"kind":"show","serial":serial,"session":"selected","height":320,
                    "referenceScope":{"home":home,"workspace":workspace},
                    "catalog":crate::compatibility_host::native_model_catalog(&SessionModel::native_default()),
                    "dark":dark,"commands":true,"references":true,"files":true,"sessions":false,
                    "models":true,"permissions":true,"controls":{"model":dshr_agent_core::SessionModel::native_default(),
                        "permission":"workspace-write","locked":false,"blank":false,"teamEnabled":false,"modelUsed":true}}))?;
                last_frame = format!("pre-connection controls, dark={dark}");
                let local = loop {
                    let frame = next(serial, 0).await?;
                    if !frame["model"].is_null() && !frame["permission"].is_null() { break frame; }
                };
                // Commit a real menu selection before connecting slash services.
                if dark {
                    let trigger = sample("permission", dark, &local["permission"], true)?;
                    let id = trigger.rows[0];
                    send(json!({"kind":"seat","serial":serial,"id":id,"event":"click"}))?;
                    loop {
                        let frame = next(serial, 0).await?;
                        let Some(tree) = portal(&frame["permission"]) else { continue };
                        let menu: Node = serde_json::from_value(tree.clone())?;
                        let option = menu.find(|node| node.dom_role.as_deref() == Some("menuitemradio")
                            && node.find(|child| child.text.as_deref() == Some("仅可查看")).is_some()).unwrap();
                        send(json!({"kind":"seat","serial":serial,"id":option.id,"event":"click"}))?;
                        break;
                    }
                }
                if dark {
                    last_frame = "permission commit without connection".into();
                    loop {
                        let frame = next(serial, 0).await?;
                        if portal(&frame["permission"]).is_none() && frame["permission"].to_string().contains("仅可查看") { break; }
                    }
                }
                for (revision, draft, name) in [(1, "@", "reference"), (2, "/", "slash")] {
                    send(json!({"kind":"track","serial":serial,"revision":revision,"draft":draft,"caret":1,"children":[]}))?;
                    last_frame = format!("{name}, dark={dark}");
                    loop {
                        let frame = next(serial, revision).await?;
                        if frame["open"] != true || frame["tree"].is_null() { continue; }
                        let menu = sample(name, dark, &frame["tree"], false)?;
                        if menu.rows.len() >= 2 && (draft == "/" || menu.icon.is_some()) {
                            samples.push(menu);
                            break;
                        }
                    }
                }
                send(json!({"kind":"track","serial":serial,"revision":3,"draft":"","caret":0,"children":[]}))?;
                last_frame = format!("controls, dark={dark}");
                let mut frame = loop {
                    let frame = next(serial, 3).await?;
                    if ["model", "permission"].iter().all(|seat| !frame[*seat].is_null()) { break frame; }
                };
                for (seat, name, drill) in [
                    ("model", "model menu", None),
                    ("model", "model choices", Some("模型")),
                    ("model", "reasoning choices", Some("推理等级")),
                    ("permission", "permission menu", None),
                ] {
                    let trigger = sample(seat, dark, &frame[seat], true)?;
                    let id = *trigger.rows.first().ok_or_else(|| io::Error::other(format!("missing {seat} trigger")))?;
                    samples.push(trigger);
                    send(json!({"kind":"seat","serial":serial,"id":id,"event":"click"}))?;
                    last_frame = format!("{name}, dark={dark}");
                    let mut drill = drill;
                    let (opened, popup) = loop {
                        let open = next(serial, 3).await?;
                        if let Some(tree) = portal(&open[seat]) {
                            let root: Node = serde_json::from_value(tree.clone())?;
                            if let Some(label) = drill.take() {
                                let cell = root.find(|node| node.handles("click")
                                    && node.find(|text| text.text.as_deref() == Some(label)).is_some()).expect(label);
                                send(json!({"kind":"seat","serial":serial,"id":cell.id,"event":"click"}))?;
                                continue;
                            }
                            if name.ends_with("choices") && root.find(|node| node.dom_role.as_deref() == Some("menuitemradio")).is_none() {
                                continue;
                            }
                            let tree = tree.clone();
                            break (open, tree);
                        }
                    };
                    let menu = sample(name, dark, &popup, true)?;
                    if menu.icon.is_none() {
                        let mut text = Vec::new();
                        menu.root.visit(&mut |node| text.extend(node.text.as_deref()));
                        return Err(io::Error::other(format!("{name}, dark={dark}: no SVG in its options {text:?}")));
                    }
                    let popup_id = menu.root.id;
                    if name.ends_with("choices") {
                        send(json!({"kind":"seat","serial":serial,"id":id,"event":"click"}))?;
                    } else {
                        samples.push(menu);
                        send(json!({"kind":"seat","serial":serial,"id":popup["id"],"event":"key","key":"Escape"}))?;
                    }
                    last_frame = format!("Esc in {name}, dark={dark}");
                    frame = loop {
                        let closed = next(serial, 3).await?;
                        if portal(&closed[seat]).is_none() { break closed; }
                    };
                    selectors.push(SelectorSample {
                        seat: if seat == "model" { InputControlSeat::Model } else { InputControlSeat::Permission },
                        name, dark, serial, trigger: id, popup: popup_id, style: popup["style"].clone(),
                        opened: serde_json::from_value(opened)?, closed: serde_json::from_value(frame.clone())?,
                    });
                }
            }
            Ok::<_, io::Error>((samples, selectors))
        }).await
    }).map_err(|_| io::Error::other(format!("Timed out collecting real input menus. Last frame {last_frame}")))??;
    drop(worker);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Ok(frame) = frames.recv().await {
                frame?;
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(io::Error::other)?
    })?;

    let profile = tempfile::tempdir()?;
    let directory = workspace.to_owned();
    let complete = Rc::new(Cell::new(false));
    let marked_complete = complete.clone();
    gpui::Application::new().with_assets(rok_ui::prelude::Assets).run(move |app: &mut App| {
        rok_ui::init(app);
        let (measurements, received) = async_channel::unbounded();
        let bounds = gpui::Bounds::new(gpui::point(px(24.), px(24.)), gpui::size(px(960.), px(640.)));
        let window = app.open_window(WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)), show: false, focus: false, ..Default::default()
        }, |_, app| {
            let conversation = app.new(|cx| Conversation::with_location(Ok(profile.path().to_owned()), Ok(directory), cx));
            app.new(|_| Fixture { conversation, sample: None, selector: None, markers: HashMap::new(), measurements })
        }).expect("hidden GPUI window");
        let owner: gpui::AnyWindowHandle = window.into();
        let resize = owner.update(app, |_, window, _| hidden_window_size(window, bounds.size)).unwrap();
        let verify = move |app: &mut App| {
            for sample in samples {
                let name = sample.name;
                let dark = sample.dark;
                let rows = sample.rows.clone();
                let icon = sample.icon;
                if app.theme().mode.is_dark() != dark { rok_ui::prelude::Theme::toggle_mode(app); }
                window.update(app, |fixture, _, cx| {
                    fixture.markers.clear();
                    for id in rows.iter().copied().chain(icon.into_iter().flat_map(|(svg, label)| [svg, label])) {
                        fixture.markers.insert(id, Geometry::default());
                    }
                    fixture.sample = Some(sample);
                    cx.notify();
                }).unwrap();
                owner.update(app, |_, window, app| {
                    assert!(!window.is_window_active(), "the layout-test window gained focus");
                    window.draw(app).clear();
                }).unwrap();
                let mut bounds = HashMap::new();
                while let Ok(message) = received.try_recv() {
                    bounds.insert(message["id"].as_u64().unwrap() as u32, message);
                }
                let metrics = |id| bounds.get(&id).unwrap_or_else(|| panic!("{name}: missing GPUI geometry for node {id}"));
                let number = |node: &Value, key| node[key].as_f64().unwrap();
                let height = |id| number(metrics(id), "viewportHeight");
                assert!(!rows.is_empty(), "{name}, dark={dark}: missing menu rows");
                if matches!(name, "model" | "permission") {
                    assert!((height(rows[0]) - 28.).abs() <= 1., "{name} trigger height: {bounds:?}");
                } else if name.ends_with(" menu") {
                    assert!(rows.iter().all(|id| height(*id) >= 32.), "{name} has a cramped option: {bounds:?}");
                } else {
                    assert!(rows.windows(2).all(|pair| {
                        let bottom = number(metrics(pair[0]), "y") + height(pair[0]);
                        number(metrics(pair[1]), "y") >= bottom - 1.
                    }),
                        "{name} row order: {bounds:?}");
                    assert!(rows.iter().all(|id| (height(*id) - height(rows[0])).abs() <= 1.),
                        "{name} row height: {bounds:?}");
                }
                if name != "slash" {
                    let (svg, label) = icon.unwrap_or_else(|| panic!("{name}: missing native icon"));
                    let center = |id| number(metrics(id), "y") + height(id) / 2.;
                    assert!(height(svg) >= 12. && number(metrics(svg), "viewport") >= 12., "{name} icon size: {bounds:?}");
                    assert!((center(svg) - center(label)).abs() <= 2., "{name} icon alignment: {bounds:?}");
                }
            }
            for selector in selectors {
                let model = matches!(selector.seat, InputControlSeat::Model);
                let name = selector.name;
                let panel = selector.opened.roots().find_map(|root| root.find(|node| node.portal)).unwrap();
                let fill = panel.find(|node| node.style.background_color.is_some()).unwrap();
                assert_eq!(fill.style.background_color.unwrap() & 255, 255, "{name} needs an opaque surface");
                let mut probes = HashMap::new();
                let mut rows = Vec::new();
                let mut labels = Vec::new();
                // The team option is a div containing two buttons. Checking
                // clickable rows alone misses its separately laid out label.
                let team = (name == "model menu").then(|| {
                    let row = panel.find(|node| node.children.iter().any(|child|
                        child.dom_role.as_deref() == Some("switch"))).expect("team toggle row");
                    let label = row.find(|child| child.text.as_deref() == Some("启用智能体团队协作"))
                        .expect("team label");
                    let info = row.find(|child| child.children.iter().any(|item| item.has_svg()))
                        .expect("team info button");
                    let toggle = row.find(|child| child.dom_role.as_deref() == Some("switch")).unwrap();
                    let ids = [row.id, label.id, info.id, toggle.id];
                    for id in ids {
                        probes.insert(id, super::react_host::PopupAnchor::default());
                    }
                    ids
                });
                panel.visit(&mut |row| {
                    if name == "model choices" && let Some(text) = &row.text {
                        labels.push((row.id, text.clone()));
                        probes.insert(row.id, super::react_host::PopupAnchor::default());
                    }
                    if !row.handles("click") { return; }
                    let mut items = Vec::new();
                    row.visit(&mut |child| {
                        if child.text.is_some() || child.has_svg() {
                            items.push(child.id);
                            probes.insert(child.id, super::react_host::PopupAnchor::default());
                        }
                    });
                    if !items.is_empty() {
                        probes.insert(row.id, super::react_host::PopupAnchor::default());
                        rows.push((row.id, items));
                    }
                });
                assert!(!rows.is_empty());
                if app.theme().mode.is_dark() != selector.dark { rok_ui::prelude::Theme::toggle_mode(app); }
                let (events, received_events) = async_channel::unbounded();
                window.update(app, |fixture, _, cx| {
                    let measurements = fixture.measurements.clone();
                    fixture.conversation.update(cx, |this, cx| {
                        this.react_input.selection = Some(Selection {
                            disabled_clients: Default::default(),
                            scope: this.selected_scope().unwrap(), directory: None, preset: None, locked:false, commands: true, skills: false,
                            references: this.ui_preferences.references, team_client: true, models: true, permissions: true, agent_preset: false,
                            dark: selector.dark,
                        });
                        this.react_input.client.serial = selector.serial;
                        this.react_input.controls_serial = selector.serial;
                        this.react_input.client.worker = Some(events);
                        this.react_input.controls.geometry_probe = Some((selector.popup, Geometry::default(), measurements));
                        this.react_input.controls.menu_bounds = probes.clone();
                        this.react_input.controls.apply(selector.opened, false, None, cx);
                    });
                }).unwrap();
                for at_edge in [false, true] {
                    window.update(app, |fixture, _, cx| {
                        fixture.selector = Some((selector.seat, at_edge));
                        cx.notify();
                    }).unwrap();
                    while received.try_recv().is_ok() {}
                    for _ in 0..2 {
                        owner.update(app, |_, window, app| {
                            assert!(!window.is_window_active());
                            window.refresh();
                            window.draw(app).clear();
                        }).unwrap();
                    }
                    let mut popup = None;
                    while let Ok(message) = received.try_recv() { popup = Some(message); }
                    let popup = popup.unwrap_or_else(|| panic!("{name}, dark={}: missing anchored geometry", selector.dark));
                    let value = |key| px(popup[key].as_f64().unwrap() as f32);
                    let (anchor, viewport) = window.update(app, |fixture, window, cx| {
                        let anchor = fixture.conversation.read(cx).react_input.controls.anchors[selector.seat as usize].get().unwrap();
                        (anchor, window.viewport_size())
                    }).unwrap();
                    let left = value("x");
                    let right = left + value("viewport");
                    let bottom = value("y") + value("viewportHeight");
                    if name == "model choices" {
                        assert!(labels.len() >= 3, "provider and both models required: {labels:?}");
                        let mut below = value("y");
                        for (id, label) in &labels {
                            let bounds = probes[id].get().unwrap();
                            assert!(bounds.size.width >= px(label.chars().count() as f32 * 5.)
                                && bounds.size.height >= px(15.) && bounds.top() >= below - px(1.)
                                && bounds.bottom() <= bottom && bounds.left() >= left && bounds.right() <= right,
                                "model label {label} clipped or overlapping: {bounds:?} after {below:?} in {popup}");
                            below = bounds.bottom();
                        }
                    }
                    let mut previous_bottom = value("y");
                    for (id, items) in &rows {
                        let row = probes[id].get().unwrap();
                        assert!(row.top() >= previous_bottom - px(1.), "{name} overlaps previous row ending at {previous_bottom:?}: {row:?}");
                        previous_bottom = row.bottom();
                        assert!((row.size.height - px(34.)).abs() <= px(1.)
                            && (row.size.width - value("viewport") + px(8.)).abs() <= px(1.),
                            "{name} option must fill one row: {row:?} in {popup}");
                        let mut end = row.left();
                        for item in items {
                            let bounds = probes[item].get().unwrap();
                            assert!(bounds.left() >= end - px(1.) && bounds.right() <= row.right() + px(1.)
                                && bounds.size.height <= px(21.) && bounds.size.width > px(0.)
                                && (bounds.center().y - row.center().y).abs() <= px(1.),
                                "{name} item {item} out of alignment: {bounds:?} in {row:?}");
                            end = bounds.right();
                        }
                    }
                    if let Some(ids) = team {
                        let [row, label, info, toggle] = ids.map(|id| probes[&id].get().unwrap());
                        eprintln!("team option bounds: {row:?}, {label:?}, {info:?}, {toggle:?}");
                        assert!(row.top() >= previous_bottom - px(1.) && row.bottom() <= bottom
                            && (row.size.height - px(34.)).abs() <= px(1.)
                            && label.size.width >= px(116.) && label.size.height <= px(21.)
                            && label.left() >= row.left() && label.right() <= info.left()
                            && info.right() <= toggle.left() && toggle.right() <= row.right()
                            && [label, info, toggle].iter().all(|item|
                                (item.center().y - row.center().y).abs() <= px(1.)),
                            "team layout: {row:?}, {label:?}, {info:?}, {toggle:?}");
                    }
                    assert!(value("viewportHeight") >= px(32.) && left >= px(11.) && right <= viewport.width - px(11.),
                        "{name} popup escapes viewport: {popup}, anchor {anchor:?}, viewport {viewport:?}, edge {at_edge}, style {}", selector.style);
                    assert!(bottom <= anchor.top() - px(3.), "{name} popup overlaps its trigger: {popup}");
                    if !at_edge {
                        let delta = if model { right - anchor.right() } else { left - anchor.left() };
                        assert!(f32::from(delta).abs() <= 2., "{name} popup lost its alignment: {popup}, anchor {anchor:?}");
                    }
                }
                window.update(app, |fixture, window, cx| {
                    fixture.conversation.update(cx, |this, cx| {
                        this.react_input.controls.request_focus(selector.popup);
                        let focus = this.react_input.controls.take_focus(cx).expect("menu retains keyboard focus on its trigger");
                        window.focus(&focus);
                        let event = gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("escape").unwrap(), is_held: false };
                        this.input_control_keyboard(&event, window, cx);
                        let key = loop {
                            let event = received_events.try_recv().expect("native Escape forwarded");
                            if event["event"] == "key" { break event; }
                        };
                        assert_eq!(key, json!({"kind":"seat","serial":selector.serial,"id":selector.popup,"event":"key",
                            "key":"Escape","shift":false,"composing":false}));
                        this.react_input.controls.apply(selector.closed, false, None, cx);
                        this.react_input.controls.request_focus(selector.trigger);
                        assert!(this.react_input.controls.take_focus(cx).unwrap().is_focused(window));
                    });
                }).unwrap();
            }
            marked_complete.set(true);
            app.quit();
        };
        app.spawn(async move |cx| {
            resize().expect("size the hidden test window");
            cx.update(verify).unwrap();
        }).detach();
    });
    assert!(complete.get(), "hidden GPUI layout did not complete");
    Ok(())
}

#[test]
#[ignore = "requires the locked Windows Desktop archive"]
fn installed_slash_menu_without_host() -> std::io::Result<()> {
    use std::{fs, io};
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    let skill = workspace.join(".agents/skills/local-menu-test");
    fs::create_dir_all(&skill)?;
    fs::create_dir(workspace.join(".git"))?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: local-menu-test\ndescription: Test slash invocation.\ndisable-model-invocation: true\n---\nTest.\n",
    )?;
    let (worker, frames) = ReactClient::Input.open::<Value>()?;
    let send = |message| worker.try_send(message).map_err(io::Error::other);
    send(
        json!({"kind":"show","serial":1,"session":"blank","height":320,
        "referenceScope":{"home":home,"workspace":workspace,"preset":"standard"},
        "dark":false,"commands":true,"skills":true,"controls":{"blank":true}}),
    )?;
    send(json!({"kind":"track","serial":1,"revision":1,"draft":"/","caret":1,"children":[]}))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), async {
                let mut command = false;
                let mut skill = false;
                loop {
                    let frame = frames.recv().await.map_err(io::Error::other)??;
                    match frame["kind"].as_str() {
                        Some("connect" | "error") => {
                            return Err(io::Error::other(frame.to_string()));
                        }
                        Some("frame") if frame["open"] == true => {
                            let tree = frame["tree"].to_string();
                            command |= tree.contains("permission");
                            skill |= tree.contains("local-menu-test");
                            if command && skill {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                Ok::<_, io::Error>(())
            })
            .await?
        })?;
    assert!(!home.join("desktop-subagents.json").exists());
    assert!(!home.join("sessions").exists());
    Ok(())
}
