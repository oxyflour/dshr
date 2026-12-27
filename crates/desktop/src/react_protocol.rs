use std::collections::HashMap;

use async_channel::Sender;
use gpui::{
    App, ClipboardItem, Context, FocusHandle, ScrollHandle, Subscription, Window, point, px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Conversation,
    react_host::{
        FloatingPanel, Geometry, HorizontalRequest, Node, ReactClient, TextField, request_reply,
    },
};

#[derive(Deserialize)]
pub(super) struct ProtocolEnvelope {
    pub(super) serial: Option<u64>,
    #[serde(flatten)]
    pub(super) frame: ProtocolFrame,
}

impl ProtocolEnvelope {
    pub(super) fn matches(&self, serial: u64) -> bool {
        self.serial.is_none_or(|id| id == serial)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
pub(super) enum ProtocolFrame {
    Frame {
        tree: Option<Box<Node>>,
        #[serde(flatten)]
        extra: serde_json::Map<String, Value>,
    },
    Patch {
        root: Option<u32>,
        #[serde(default)]
        reset: bool,
        #[serde(default)]
        upsert: Vec<Node>,
        #[serde(default)]
        remove: Vec<u32>,
    },
    Card {
        key: String,
        tree: Box<Node>,
    },
    Focus {
        id: Option<u32>,
    },
    Scroll {
        id: u32,
        horizontal: Option<HorizontalRequest>,
    },
    Copy {
        text: String,
    },
    External {
        url: String,
    },
    Invoke(ServiceInvoke),
    Cancel {
        request: u64,
    },
    Error {
        text: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ServiceInvoke {
    pub(super) request: Option<u64>,
    pub(super) service: String,
    pub(super) method: String,
    #[serde(default)]
    pub(super) params: Value,
}

#[derive(Default)]
pub(super) struct HostedClient {
    pub(super) worker: Option<Sender<Value>>,
    pub(super) starting: bool,
    pub(super) serial: u64,
    pub(super) error: Option<String>,
    pub(super) recovery_attempts: u8,
    pub(super) last_failure: Option<std::time::Instant>,
}

impl HostedClient {
    pub(super) const MAX_AUTO_RECOVERIES: u8 = 2;

    pub(super) fn bump_serial(&mut self) -> u64 {
        self.serial += 1;
        self.error = None;
        self.serial
    }

    pub(super) fn note_healthy(&mut self) {
        self.recovery_attempts = 0;
        self.last_failure = None;
    }

    pub(super) fn next_recovery_delay(&mut self) -> Option<std::time::Duration> {
        if self
            .last_failure
            .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(30))
        {
            self.recovery_attempts = 0;
        }
        if self.recovery_attempts >= Self::MAX_AUTO_RECOVERIES {
            return None;
        }
        self.recovery_attempts += 1;
        self.last_failure = Some(std::time::Instant::now());
        Some(std::time::Duration::from_millis(
            300 * u64::from(self.recovery_attempts),
        ))
    }

    pub(super) fn reset_for_retry(&mut self) {
        self.worker = None;
        self.starting = false;
        self.error = None;
        self.recovery_attempts = 0;
        self.last_failure = None;
        self.serial += 1;
    }

    pub(super) fn send(&self, message: Value) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.try_send(message).is_ok())
    }

    pub(super) fn send_scoped(&self, mut message: Value) -> bool {
        if let Some(object) = message.as_object_mut() {
            object.insert("serial".into(), self.serial.into());
        }
        self.send(message)
    }

    pub(super) fn hide(&self) {
        self.send(json!({ "kind": "hide" }));
    }

    pub(super) fn event(&self, serial: u64, id: u32, event: &str, fields: Value) {
        if serial != self.serial {
            return;
        }
        let mut message = json!({ "kind": "event", "serial": serial, "id": id, "event": event });
        if let (Some(target), Some(extra)) = (message.as_object_mut(), fields.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        self.send(message);
    }

    pub(super) fn reply(&self, serial: u64, request: u64, result: Value) {
        if serial == self.serial {
            self.send(request_reply(serial, request, result));
        }
    }

    pub(super) fn ensure_started(
        this: &mut Conversation,
        mode: ReactClient,
        exit_error: &'static str,
        access: fn(&mut Conversation) -> &mut HostedClient,
        cx: &mut Context<Conversation>,
        on_ready: impl Fn(&mut Conversation, &mut Context<Conversation>) + 'static,
        on_frame: impl Fn(&mut Conversation, ProtocolEnvelope, &mut Context<Conversation>) -> bool
        + 'static,
        on_exit: impl Fn(&mut Conversation, &mut Context<Conversation>) + 'static,
    ) {
        Self::ensure_started_batched(
            this,
            mode,
            1,
            exit_error,
            access,
            cx,
            on_ready,
            move |this, batch, cx| {
                batch
                    .into_iter()
                    .all(|envelope| on_frame(this, envelope, cx))
            },
            on_exit,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ensure_started_batched(
        this: &mut Conversation,
        mode: ReactClient,
        max_batch: usize,
        exit_error: &'static str,
        access: fn(&mut Conversation) -> &mut HostedClient,
        cx: &mut Context<Conversation>,
        on_ready: impl Fn(&mut Conversation, &mut Context<Conversation>) + 'static,
        on_batch: impl Fn(&mut Conversation, Vec<ProtocolEnvelope>, &mut Context<Conversation>) -> bool
        + 'static,
        on_exit: impl Fn(&mut Conversation, &mut Context<Conversation>) + 'static,
    ) {
        let client = access(this);
        if client.worker.is_some() || client.starting {
            return;
        }
        client.starting = true;
        let start = cx
            .background_executor()
            .spawn(async move { mode.open::<ProtocolEnvelope>() });
        cx.spawn(async move |view, cx| {
            let result = start.await;
            let channel = view.update(cx, |this, cx| {
                let client = access(this);
                client.starting = false;
                let channel = match result {
                    Ok((worker, frames)) => {
                        client.worker = Some(worker);
                        on_ready(this, cx);
                        Some(frames)
                    }
                    Err(error) => {
                        client.error = Some(error.to_string());
                        None
                    }
                };
                cx.notify();
                channel
            });
            if let Ok(Some(frames)) = channel {
                let limit = max_batch.max(1);
                while let Ok(first) = frames.recv().await {
                    let mut batch = Vec::new();
                    let mut stream_error = None;
                    match first {
                        Ok(envelope) => batch.push(envelope),
                        Err(error) => stream_error = Some(error.to_string()),
                    }
                    if stream_error.is_none() {
                        while batch.len() < limit {
                            match frames.try_recv() {
                                Ok(Ok(next)) => batch.push(next),
                                Ok(Err(error)) => {
                                    stream_error = Some(error.to_string());
                                    break;
                                }
                                Err(async_channel::TryRecvError::Empty) => break,
                                Err(async_channel::TryRecvError::Closed) => {
                                    stream_error = Some(exit_error.into());
                                    break;
                                }
                            }
                        }
                    }
                    let keep_going = if batch.is_empty() {
                        true
                    } else {
                        view.update(cx, |this, cx| on_batch(this, batch, cx))
                            .unwrap_or(false)
                    };
                    if let Some(error) = stream_error {
                        let _ = view.update(cx, |this, _| {
                            access(this).error = Some(error);
                        });
                        break;
                    }
                    if !keep_going {
                        break;
                    }
                }
                let _ = view.update(cx, |this, cx| {
                    on_exit(this, cx);
                    let client = access(this);
                    client.worker = None;
                    client.error.get_or_insert_with(|| exit_error.into());
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub(super) struct FocusControl {
    pub(super) handle: FocusHandle,
    _subscriptions: [Subscription; 2],
}

#[derive(Default)]
pub(super) struct HostedSurfaceState {
    pub(super) tree: Option<Node>,
    pub(super) controls: HashMap<u32, FocusControl>,
    pub(super) focus: HashMap<u32, FocusHandle>,
    pub(super) focus_order: Vec<u32>,
    pub(super) scroll: HashMap<u32, ScrollHandle>,
    pub(super) measures: HashMap<u32, Geometry>,
    pub(super) requested_focus: Option<u32>,
}

impl HostedSurfaceState {
    pub(super) fn clear(&mut self) {
        self.tree = None;
        self.controls.clear();
        self.focus.clear();
        self.focus_order.clear();
        self.scroll.clear();
        self.measures.clear();
        self.requested_focus = None;
    }

    pub(super) fn set_tree_with_focus_order(&mut self, tree: Option<Node>, cx: &App) {
        self.focus_order.clear();
        if let Some(node) = &tree {
            self.add_focus(node, cx);
        }
        self.tree = tree;
    }

    fn add_focus(&mut self, node: &Node, cx: &App) {
        if node.focusable() {
            self.focus
                .entry(node.id)
                .or_insert_with(|| cx.focus_handle());
            self.focus_order.push(node.id);
        }
        for child in &node.children {
            self.add_focus(child, cx);
        }
    }

    pub(super) fn set_tree_with_input(
        &mut self,
        tree: Option<Node>,
        input: &mut TextField,
        cx: &mut Context<Conversation>,
    ) {
        let field = tree
            .as_ref()
            .and_then(|node| node.find(|child| child.input.is_some()))
            .and_then(|node| node.input.as_ref().map(|spec| (node.id, spec)));
        if let Some(id) = input.bind(field, cx) {
            self.requested_focus = Some(id);
        }
        self.tree = tree;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync_controls(
        &mut self,
        input_focus: &FocusHandle,
        is_control: impl Fn(&Node) -> bool,
        track_measures: bool,
        window: &mut Window,
        cx: &mut Context<Conversation>,
        on_focus_event: impl Fn(&mut Conversation, u32, &'static str) + Clone + 'static,
    ) {
        let mut live_controls = Vec::new();
        let mut live_scroll = Vec::new();
        let mut live_measures = Vec::new();
        if let Some(tree) = &self.tree {
            tree.visit(&mut |node| {
                if track_measures && node.measure {
                    live_measures.push(node.id);
                    self.measures.entry(node.id).or_default();
                }
                if node.style.scroll && node.input.is_none() {
                    live_scroll.push(node.id);
                    self.scroll.entry(node.id).or_default();
                }
                if is_control(node) {
                    live_controls.push(node.id);
                    self.controls.entry(node.id).or_insert_with(|| {
                        let id = node.id;
                        let handle = if node.input.is_some() {
                            input_focus.clone()
                        } else {
                            cx.focus_handle()
                        };
                        let focus_cb = on_focus_event.clone();
                        let blur_cb = on_focus_event.clone();
                        let gained = cx.on_focus(&handle, window, move |this, _, _| {
                            focus_cb(this, id, "focus");
                        });
                        let lost = cx.on_blur(&handle, window, move |this, _, _| {
                            blur_cb(this, id, "blur");
                        });
                        FocusControl {
                            handle,
                            _subscriptions: [gained, lost],
                        }
                    });
                }
            });
        }
        self.controls.retain(|id, _| live_controls.contains(id));
        self.scroll.retain(|id, _| live_scroll.contains(id));
        if track_measures {
            self.measures.retain(|id, _| live_measures.contains(id));
        }
    }

    pub(super) fn flush_requested_focus(
        &mut self,
        floating: bool,
        window: &mut Window,
        cx: &mut Context<Conversation>,
    ) {
        if let Some(control) = self
            .requested_focus
            .take()
            .and_then(|id| self.controls.get(&id))
        {
            let focus = control.handle.clone();
            window.defer(cx, move |window, _| {
                if floating {
                    FloatingPanel::focus(window, &focus);
                } else {
                    window.focus(&focus);
                }
            });
        }
    }

    pub(super) fn apply_standard_primitive(
        &mut self,
        frame: ProtocolFrame,
        cx: &mut Context<Conversation>,
    ) -> Option<ProtocolFrame> {
        match frame {
            ProtocolFrame::Copy { text } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                None
            }
            ProtocolFrame::External { url } => {
                if let Ok(url) = url::Url::parse(&url)
                    && matches!(url.scheme(), "http" | "https")
                {
                    cx.open_url(url.as_str());
                }
                None
            }
            ProtocolFrame::Focus { id } => {
                if let Some(id) = id {
                    self.requested_focus = Some(id);
                    cx.notify();
                }
                None
            }
            ProtocolFrame::Scroll { id, horizontal } => {
                if let Some(handle) = self.scroll.get(&id) {
                    let offset = horizontal
                        .map(|request| request.document_offset(handle.offset()))
                        .unwrap_or_else(|| point(px(0.), px(0.)));
                    handle.set_offset(offset);
                    cx.notify();
                }
                None
            }
            other => Some(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_canonical_protocol_envelopes_and_matches_serial() {
        let cases = [
            json!({ "kind": "frame", "serial": 2, "tree": null }),
            json!({ "kind": "patch", "serial": 2, "root": 1, "reset": false, "upsert": [], "remove": [3] }),
            json!({ "kind": "card", "serial": 2, "key": "user:1", "tree": { "id": 1, "children": [], "events": [] } }),
            json!({ "kind": "focus", "serial": 2 }),
            json!({ "kind": "focus", "serial": 2, "id": 7 }),
            json!({ "kind": "scroll", "serial": 2, "id": 9 }),
            json!({ "kind": "scroll", "serial": 2, "id": 9, "horizontal": { "left": 12.0, "end": false } }),
            json!({ "kind": "copy", "serial": 2, "text": "hello" }),
            json!({ "kind": "external", "serial": 2, "url": "https://example.invalid" }),
            json!({ "kind": "invoke", "serial": 2, "service": "approval", "method": "decision", "params": { "decision": "rejected" } }),
            json!({ "kind": "invoke", "serial": 2, "request": 42, "service": "questions", "method": "answer", "params": { "answers": [] } }),
            json!({ "kind": "cancel", "serial": 2, "request": 42 }),
            json!({ "kind": "error", "serial": 2, "text": "boom" }),
        ];
        for raw in cases {
            let envelope: ProtocolEnvelope = serde_json::from_value(raw).unwrap();
            assert!(envelope.matches(2));
            assert!(!envelope.matches(3));
        }
        let unscoped: ProtocolEnvelope =
            serde_json::from_value(json!({ "kind": "error", "text": "global" })).unwrap();
        assert!(unscoped.matches(1));
        assert!(unscoped.matches(99));

        let plain: ProtocolEnvelope =
            serde_json::from_value(json!({ "kind": "frame", "serial": 2, "tree": null })).unwrap();
        match plain.frame {
            ProtocolFrame::Frame { tree, extra } => {
                assert!(tree.is_none());
                assert!(extra.is_empty());
            }
            _ => panic!("expected frame"),
        }

        let input_frame: ProtocolEnvelope = serde_json::from_value(json!({
            "kind": "frame",
            "serial": 4,
            "revision": 7,
            "open": true,
            "popup": false,
            "tree": null,
            "model": null,
            "permission": null,
            "agentPreset": null,
            "agentLabel": null,
            "teamDialog": null,
        }))
        .unwrap();
        assert!(input_frame.matches(4));
        match input_frame.frame {
            ProtocolFrame::Frame { tree, extra } => {
                assert!(tree.is_none());
                assert_eq!(extra.get("revision").and_then(Value::as_u64), Some(7));
                assert_eq!(extra.get("open").and_then(Value::as_bool), Some(true));
                assert_eq!(extra.get("popup").and_then(Value::as_bool), Some(false));
                assert!(extra.contains_key("model"));
                assert!(extra.contains_key("permission"));
            }
            _ => panic!("expected frame"),
        }

        for raw in [
            json!({ "kind": "invoke", "serial": 4, "service": "composer", "method": "barAction", "params": { "operation": "submit", "draft": "hi" } }),
            json!({ "kind": "invoke", "serial": 4, "request": 11, "service": "composer", "method": "queue", "params": { "id": "q1", "action": { "kind": "remove" } } }),
            json!({ "kind": "invoke", "serial": 4, "request": 12, "service": "input", "method": "control", "params": { "method": "commands/execute", "args": {} } }),
            json!({ "kind": "invoke", "serial": 4, "service": "input", "method": "providers", "params": {} }),
        ] {
            let envelope: ProtocolEnvelope = serde_json::from_value(raw).unwrap();
            assert!(envelope.matches(4));
            assert!(matches!(envelope.frame, ProtocolFrame::Invoke(_)));
        }
    }

    #[test]
    fn hosted_client_drops_stale_serial_events_and_replies() {
        let (tx, rx) = async_channel::unbounded();
        let mut client = HostedClient {
            worker: Some(tx),
            serial: 5,
            ..HostedClient::default()
        };
        client.event(4, 1, "click", Value::Null);
        client.reply(4, 10, json!({ "accepted": true }));
        assert!(rx.try_recv().is_err());

        client.event(5, 1, "keyDown", json!({ "key": "Enter" }));
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({ "kind": "event", "serial": 5, "id": 1, "event": "keyDown", "key": "Enter" })
        );

        client.reply(5, 10, json!({ "accepted": true }));
        assert_eq!(
            rx.try_recv().unwrap(),
            json!({ "kind": "reply", "serial": 5, "request": 10, "result": { "accepted": true } })
        );

        assert_eq!(client.bump_serial(), 6);
        assert!(client.error.is_none());
    }

    #[test]
    fn hosted_client_recovery_backs_off_caps_retries_and_resets_when_healthy() {
        let mut client = HostedClient::default();
        assert_eq!(
            client.next_recovery_delay(),
            Some(std::time::Duration::from_millis(300))
        );
        assert_eq!(
            client.next_recovery_delay(),
            Some(std::time::Duration::from_millis(600))
        );
        assert_eq!(client.next_recovery_delay(), None);

        client.note_healthy();
        assert_eq!(
            client.next_recovery_delay(),
            Some(std::time::Duration::from_millis(300))
        );

        let before = client.serial;
        client.error = Some("boom".into());
        client.reset_for_retry();
        assert!(client.error.is_none());
        assert_eq!(client.serial, before + 1);
        assert_eq!(
            client.next_recovery_delay(),
            Some(std::time::Duration::from_millis(300))
        );
    }
}
