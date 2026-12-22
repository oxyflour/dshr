use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
};

use async_channel::{Receiver, Sender};
use base64::{Engine, engine::general_purpose::STANDARD};
use dshr_embedded_node::{NodeUiConfig, NodeUiRuntime, ReadAssetHandler};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::compatibility_host::desktop_installation;
use crate::react_archive as archive;

#[path = "react_input_services.rs"]
mod input_services;

const UI_SCRIPT: &str = include_str!("../compat/react-libnode.bundle.cjs");
const SYNTAX_SCRIPT: &str = concat!(
    include_str!("../../plugin-host/src/syntax-projection.js"),
    "\n",
    include_str!("../compat/libnode-syntax.js")
);
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

type ClientMap = Arc<Mutex<HashMap<u32, Sender<String>>>>;

struct SharedRuntime {
    runtime: NodeUiRuntime,
    clients: ClientMap,
    next_id: AtomicU32,
}

static UI_RUNTIME: OnceLock<Mutex<Option<Arc<SharedRuntime>>>> = OnceLock::new();
static SYNTAX_RUNTIME: OnceLock<Mutex<Option<Arc<SharedRuntime>>>> = OnceLock::new();

fn open_archive_reader() -> io::Result<ReadAssetHandler> {
    let executable = desktop_installation()?;
    let path = if executable
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("app.asar"))
    {
        executable
    } else {
        executable
            .parent()
            .ok_or_else(|| io::Error::other("无效的 DSH 安装目录"))?
            .join("resources/app.asar")
    };
    let archive = archive::Archive::open_shared(&path)?;
    Ok(Arc::new(
        move |rel_path: &str, digest: &str, base64: bool| {
            let mut guard = archive
                .lock()
                .map_err(|_| io::Error::other("ASAR reader lock poisoned"))?;
            let bytes = guard.read(rel_path, digest)?;
            if base64 {
                Ok(STANDARD.encode(bytes))
            } else {
                String::from_utf8(bytes).map_err(io::Error::other)
            }
        },
    ))
}

fn runtime_thread_name(syntax: bool) -> &'static str {
    if syntax {
        "dshr-node-syntax"
    } else {
        "dshr-node-ui"
    }
}

static UI_PREWARM_STARTED: AtomicBool = AtomicBool::new(false);

pub(super) fn prewarm_ui_runtime() {
    if UI_PREWARM_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = thread::Builder::new()
        .name("dshr-node-ui-prewarm".into())
        .spawn(|| {
            let _ = ensure_runtime(false);
        });
}

fn ensure_runtime(syntax: bool) -> io::Result<Arc<SharedRuntime>> {
    let slot = if syntax {
        SYNTAX_RUNTIME.get_or_init(|| Mutex::new(None))
    } else {
        UI_RUNTIME.get_or_init(|| Mutex::new(None))
    };
    let mut guard = slot
        .lock()
        .map_err(|_| io::Error::other("libnode runtime lock poisoned"))?;
    if let Some(existing) = guard.as_ref() {
        return Ok(Arc::clone(existing));
    }
    let read_asset = open_archive_reader()?;
    let clients: ClientMap = Arc::new(Mutex::new(HashMap::new()));
    let emit_clients = Arc::clone(&clients);
    let runtime = NodeUiRuntime::start(NodeUiConfig {
        bootstrap_js: if syntax { SYNTAX_SCRIPT } else { UI_SCRIPT }.into(),
        read_asset: Some(read_asset),
        on_emit: Arc::new(move |id, text| {
            let sender = emit_clients
                .lock()
                .ok()
                .and_then(|map| map.get(&id).cloned());
            if let Some(tx) = sender {
                let _ = tx.try_send(text);
            }
        }),
        on_log: Arc::new(|text| eprintln!("React: {text}")),
        thread_name: runtime_thread_name(syntax).into(),
    })?;
    let shared = Arc::new(SharedRuntime {
        runtime,
        clients,
        next_id: AtomicU32::new(1),
    });
    *guard = Some(Arc::clone(&shared));
    Ok(shared)
}

fn prepare_command(mode: &str, services: &mut input_services::Services, message: &mut Value) {
    if mode == "input" {
        services.prepare(message);
    }
    if mode == "workspace"
        && message["kind"] == "show"
        && let Some(home) = message["shortcutHome"].as_str()
    {
        let path = std::path::Path::new(home).join("keybindings.json");
        message["shortcutHome"] = match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::json!({"raw": raw}),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(_) => serde_json::json!({"failed": true}),
        };
    }
}

pub(super) fn open<T: DeserializeOwned + Send + 'static>(
    mode: &'static str,
) -> io::Result<(Sender<Value>, Receiver<io::Result<T>>)> {
    let syntax = mode == "syntax";
    let shared = ensure_runtime(syntax)?;
    let client_id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let (emit_tx, emit_rx) = async_channel::unbounded::<String>();
    {
        let mut map = shared
            .clients
            .lock()
            .map_err(|_| io::Error::other("libnode client table poisoned"))?;
        map.insert(client_id, emit_tx);
    }
    if !syntax {
        let open_msg = json!({ "op": "open", "mode": mode }).to_string();
        if let Err(err) = shared.runtime.post_message(client_id, &open_msg) {
            if let Ok(mut map) = shared.clients.lock() {
                map.remove(&client_id);
            }
            return Err(err);
        }
    }

    let (commands, input) = async_channel::unbounded::<Value>();
    let (output, frames) = async_channel::bounded::<io::Result<T>>(32);
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    thread::Builder::new()
        .name(format!("dshr-node-mux-{mode}"))
        .spawn(move || {
            let local = tokio::task::LocalSet::new();
            local.block_on(&executor, async move {
                let mut services = input_services::Services::default();
                let is_frame = |text: &str| text.starts_with("{\"kind\":\"frame\",");
                loop {
                    enum Event {
                        Command(Option<Value>),
                        Emit(Option<String>),
                        ServiceReply(Value),
                    }
                    let event = tokio::select! {
                        biased;
                        msg = input.recv() => Event::Command(msg.ok()),
                        reply = services.reply(), if mode == "input" => Event::ServiceReply(reply),
                        raw = emit_rx.recv() => Event::Emit(raw.ok()),
                    };
                    match event {
                        Event::Command(Some(mut value)) => {
                            prepare_command(mode, &mut services, &mut value);
                            let envelope = json!({ "op": "msg", "data": value }).to_string();
                            if shared.runtime.post_message(client_id, &envelope).is_err() {
                                break;
                            }
                        }
                        Event::ServiceReply(mut reply) => {
                            prepare_command(mode, &mut services, &mut reply);
                            let envelope = json!({ "op": "msg", "data": reply }).to_string();
                            if shared.runtime.post_message(client_id, &envelope).is_err() {
                                break;
                            }
                        }
                        Event::Command(None) => {
                            break;
                        }
                        Event::Emit(Some(first)) => {
                            let mut batch = vec![first];
                            while let Ok(next) = emit_rx.try_recv() {
                                batch.push(next);
                                if batch.len() >= 64 {
                                    break;
                                }
                            }
                            for (index, frame) in batch.iter().enumerate() {
                                if is_frame(frame)
                                    && batch.get(index + 1).is_some_and(|next| is_frame(next))
                                {
                                    continue;
                                }
                                if frame.len() > MAX_FRAME_BYTES {
                                    let _ = output
                                        .send(Err(io::Error::other("React Client 响应过大")))
                                        .await;
                                    break;
                                }
                                let parsed: io::Result<T> = (|| {
                                    if mode == "input" {
                                        let Some(message) =
                                            services.dispatch(serde_json::from_str(frame)?)?
                                        else {
                                            return Err(io::Error::from(
                                                io::ErrorKind::Interrupted,
                                            ));
                                        };
                                        Ok(serde_json::from_value(message)?)
                                    } else {
                                        Ok(serde_json::from_str(frame)?)
                                    }
                                })();
                                match parsed {
                                    Ok(item) => {
                                        if output.send(Ok(item)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                                        continue;
                                    }
                                    Err(err) => {
                                        let _ = output.send(Err(err)).await;
                                        break;
                                    }
                                }
                            }
                            if output.is_closed() {
                                break;
                            }
                        }
                        Event::Emit(None) => break,
                    }
                }
                if !syntax {
                    let close_msg = json!({ "op": "close" }).to_string();
                    let _ = shared.runtime.post_message(client_id, &close_msg);
                }
                if let Ok(mut map) = shared.clients.lock() {
                    map.remove(&client_id);
                }
            });
        })?;
    Ok((commands, frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    use super::super::ReactClient;

    // Test-only transport for running the same Node interaction cases against the product implementation.
    #[test]
    #[ignore = "stdin fixture for embedded React parity"]
    fn embedded_client_fixture() {
        use std::io::{BufRead, IsTerminal};
        if io::stdin().is_terminal() {
            return;
        }
        let Some(Ok(mode)) = io::stdin().lock().lines().next() else {
            return;
        };
        let (tx, rx) = if mode == "cordis" {
            open::<Value>("cordis").unwrap()
        } else {
            let client = match mode.as_str() {
                "tools" => ReactClient::Tools,
                "workspace" => ReactClient::Workspace,
                "trajectory" => ReactClient::Trajectory,
                "approval" => ReactClient::Approval,
                "composer" => ReactClient::Composer,
                "questions" => ReactClient::Questions,
                _ => panic!("unknown fixture"),
            };
            client.open::<Value>().unwrap()
        };
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                if tx
                    .send_blocking(serde_json::from_str(&line.unwrap()).unwrap())
                    .is_err()
                {
                    break;
                }
            }
        });
        while let Ok(frame) = rx.recv_blocking() {
            println!("DSHR_FRAME {}", frame.unwrap());
        }
    }

    fn next(frames: &Receiver<io::Result<Value>>, kind: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match frames.try_recv() {
                Ok(Ok(frame)) if frame["kind"] == kind => return frame,
                Ok(Ok(frame)) => assert_ne!(frame["kind"], "error", "{frame}"),
                Ok(Err(error)) => panic!("{error}"),
                Err(async_channel::TryRecvError::Empty) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5))
                }
                _ => panic!("no {kind} from embedded Client"),
            }
        }
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_input_opens_permission_menu_before_host() {
        let (tx, frames) = ReactClient::Input.open::<Value>().unwrap();
        let model = dshr_agent_core::SessionModel::native_default();
        let show = |serial, session| {
            json!({"kind":"show","serial":serial,"session":session,
            "catalog":crate::compatibility_host::native_model_catalog(&model),
            "commands":true,"skills":true,"references":true,"models":true,"permissions":true,
            "agentPreset":true,"height":320,"controls":{"model":model,"permission":"workspace-write",
            "locked":false,"blank":true,"agentPresetEditable":true,"teamEnabled":false}})
        };
        let started = Instant::now();
        tx.send_blocking(show(1, "old")).unwrap();
        tx.send_blocking(show(2, "new")).unwrap();
        tx.send_blocking(json!({"kind":"connection","serial":1,"url":"http://127.0.0.1:1/"}))
            .unwrap();
        tx.send_blocking(
            json!({"kind":"track","serial":2,"revision":1,"draft":"","caret":0,"children":[]}),
        )
        .unwrap();
        let trigger = loop {
            let frame = next(&frames, "frame");
            if frame["serial"] == 2
                && frame["revision"] == 1
                && frame["model"].to_string().contains("Flash")
                && let Some(id) = button(&frame["permission"], "工作区内修改")
            {
                break id;
            }
        };
        eprintln!("input ready without Host after {:?}", started.elapsed());
        tx.send_blocking(json!({"kind":"seat","serial":2,"id":trigger,"event":"click"}))
            .unwrap();
        loop {
            let frame = next(&frames, "frame");
            assert_eq!(frame["serial"], 2);
            if frame["permission"].to_string().contains("仅可查看") {
                break;
            }
        }
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_input_updates_fallback_label_on_catalog_refresh() {
        let (tx, frames) = ReactClient::Input.open::<Value>().unwrap();
        let custom = dshr_agent_core::SessionModel {
            provider: "custom-api".into(),
            model: "custom-model".into(),
            reasoning_effort: None,
        };
        let native_only = crate::compatibility_host::native_model_catalog(
            &dshr_agent_core::SessionModel::native_default(),
        );
        tx.send_blocking(json!({
            "kind":"show","serial":1,"session":"custom-session",
            "catalog": native_only,
            "commands":true,"skills":false,"references":false,"models":true,"permissions":true,
            "agentPreset":false,"height":320,
            "controls":{"model":custom,"permission":"workspace-write","locked":false,"blank":true}
        }))
        .unwrap();
        tx.send_blocking(
            json!({"kind":"track","serial":1,"revision":1,"draft":"","caret":0,"children":[]}),
        )
        .unwrap();
        loop {
            let frame = next(&frames, "frame");
            if frame["serial"] == 1 && frame["model"].to_string().contains("请选择模型") {
                break;
            }
        }
        let mut merged = native_only;
        merged["routableProviders"]
            .as_array_mut()
            .unwrap()
            .push(json!("custom-api"));
        merged["groups"].as_array_mut().unwrap().push(json!({
            "id": "custom-api",
            "name": "Custom API",
            "models": [{"id": "custom-model", "name": "Custom Model"}]
        }));
        tx.send_blocking(json!({"kind":"catalog","serial":1,"catalog":merged}))
            .unwrap();
        loop {
            let frame = next(&frames, "frame");
            if frame["serial"] == 1 && frame["model"].to_string().contains("Custom Model") {
                break;
            }
        }
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_all_clients_survive_guest_timeout_and_window_close() {
        let start = |mode: ReactClient, mut show: Value| {
            let (sender, frames) = mode.open::<Value>().unwrap();
            show["kind"] = json!("show");
            show["serial"] = json!(1);
            sender.send_blocking(show).unwrap();
            (sender, frames)
        };
        let workspace = start(
            ReactClient::Workspace,
            json!({"snapshot":{
                "canNavigate":true,"expanded":{},"archivedFilter":"default","statuses":[],
                "sessions":{"phase":"ready","ids":[],"byId":{},"projectionsBySession":{}},
                "workspaces":{"phase":"ready","state":"ready","items":[],"pinnedSessionIds":[],"archivedSessionIds":[]}
            }}),
        );
        let tools = start(
            ReactClient::Tools,
            json!({"session":"a","workspace":"C:/fixture"}),
        );
        tools.0.send_blocking(json!({"kind":"upsert","serial":1,"card":{"key":"user:1","content":[{"type":"text","text":"scope-a"}]}})).unwrap();
        let trajectory = start(ReactClient::Trajectory, json!({"session":"a"}));
        let questions = start(
            ReactClient::Questions,
            json!({"session":"a","request":{"callId":"question","keyed":true,
            "questions":[{"id":"pick","question":"Pick","options":[{"label":"Alpha"},{"label":"Beta"}]}]}}),
        );
        let composer = start(
            ReactClient::Composer,
            json!({"session":"a","snapshot":{"bar":{"enabled":true,
            "draft":"draft-a","busyEnter":"queue"},"attachments":[],"uploads":{}}}),
        );
        let model = dshr_agent_core::SessionModel::native_default();
        let input = start(
            ReactClient::Input,
            json!({"session":"a","models":true,"permissions":true,
            "catalog":crate::compatibility_host::native_model_catalog(&model),
            "controls":{"model":model,"permission":"read-only"}}),
        );
        let approval = |session| {
            start(
                ReactClient::Approval,
                json!({"session":session,"tool":"write","reason":"test"}),
            )
        };
        let first = approval("a");
        let second = approval("b");
        for frames in [
            &workspace.1,
            &trajectory.1,
            &questions.1,
            &composer.1,
            &input.1,
            &first.1,
        ] {
            assert_eq!(next(frames, "frame")["serial"], 1);
        }
        while next(&tools.1, "card")["key"] != "user:1" {}
        let reject = button(&next(&second.1, "frame")["tree"], "拒绝").unwrap();
        drop(first);
        let (guest, events) = open::<Value>("cordis").unwrap();
        guest.send_blocking(json!({"kind":"load","id":1,"half":{"agentId":"a","pluginId":"test",
            "packageId":"p","pluginRunId":"r","name":"Timeout","code":"await Promise.resolve(); for (;;) {}"}})).unwrap();
        assert!(
            next(&events, "runtimeError")["text"]
                .as_str()
                .unwrap()
                .contains("timed out")
        );
        drop(guest);
        second
            .0
            .send_blocking(json!({"kind":"event","event":"click","serial":1,"element":reject}))
            .unwrap();
        let decision = next(&second.1, "invoke");
        assert_eq!(decision["service"], "approval");
        assert_eq!(decision["method"], "decision");
        assert_eq!(decision["params"]["decision"], "rejected");
    }

    fn button(node: &Value, text: &str) -> Option<u64> {
        if (node["tag"] == "button" || node["role"] == "button") && node.to_string().contains(text)
        {
            return node["id"].as_u64();
        }
        node["children"]
            .as_array()?
            .iter()
            .find_map(|child| button(child, text))
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_decisions_are_scoped_and_timers_run() {
        let (a, approval) = ReactClient::Approval.open::<Value>().unwrap();
        let (b, questions) = ReactClient::Questions.open::<Value>().unwrap();
        let show = |serial| json!({"kind":"show","serial":serial,"session":"s","tool":"write","reason":"test"});
        a.send_blocking(show(1)).unwrap();
        let old = next(&approval, "frame");
        let allow = button(&old["tree"], "允许一次").unwrap();
        a.send_blocking(show(2)).unwrap();
        let new = next(&approval, "frame");
        let reject = button(&new["tree"], "拒绝").unwrap();
        a.send_blocking(json!({"kind":"event","event":"click","serial":1,"element":allow}))
            .unwrap();
        a.send_blocking(json!({"kind":"event","event":"click","serial":2,"element":reject}))
            .unwrap();
        let decision = next(&approval, "invoke");
        assert_eq!(decision["service"], "approval");
        assert_eq!(decision["method"], "decision");
        assert_eq!(decision["params"]["decision"], "rejected");
        assert_eq!(decision["serial"], 2);
        let mut ask = json!({"kind":"show","serial":1,"session":"q","request":{
            "callId":"question","keyed":true,"questions":[{"id":"first","question":"Pick","multiSelect":true,
            "options":[{"label":"Alpha"},{"label":"Beta"}]}]}});
        b.send_blocking(ask.clone()).unwrap();
        let first = next(&questions, "frame");
        let alpha = button(&first["tree"], "Alpha").unwrap();
        b.send_blocking(json!({"kind":"event","serial":1,"event":"click","id":alpha}))
            .unwrap();
        let draft = next(&questions, "invoke");
        assert_eq!(draft["service"], "questions");
        assert_eq!(draft["method"], "draft");
        assert_eq!(
            draft["params"]["progress"]["drafts"][0]["selected"][0],
            "Alpha"
        );
        drop(a);
        ask["serial"] = json!(2);
        ask["request"]["remainingMs"] = json!(100);
        b.send_blocking(ask).unwrap();
        let expired = next(&questions, "invoke");
        assert_eq!(expired["service"], "questions");
        assert_eq!(expired["method"], "expire");
        assert_eq!(expired["serial"], 2);
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_question_reopens_without_accepting_old_clicks() {
        let (tx, frames) = ReactClient::Questions.open::<Value>().unwrap();
        let show = |serial| {
            json!({"kind":"show","serial":serial,"session":"q","request":{
            "callId":"same","keyed":true,"questions":[{"id":"color","question":"Which color?",
            "options":[{"label":"Red","description":"Red color"},{"label":"Blue","description":"Blue color"}]}]}})
        };
        tx.send_blocking(show(1)).unwrap();
        let old = next(&frames, "frame");
        let red = button(&old["tree"], "Red").unwrap();
        tx.send_blocking(json!({"kind":"hide"})).unwrap();
        tx.send_blocking(show(3)).unwrap();
        let restored = loop {
            let frame = next(&frames, "frame");
            if frame["serial"] == 3 {
                break frame;
            }
        };
        let blue = button(&restored["tree"], "Blue").unwrap();
        for (serial, id) in [(1, red), (3, blue)] {
            tx.send_blocking(json!({"kind":"event","serial":serial,"event":"click","id":id}))
                .unwrap();
        }
        let draft = next(&frames, "invoke");
        assert_eq!(draft["service"], "questions");
        assert_eq!(draft["method"], "draft");
        assert_eq!(draft["serial"], 3);
        assert_eq!(
            draft["params"]["progress"]["drafts"][0]["selected"],
            json!(["Blue"])
        );
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_ui_composer_shows_real_input_bar() {
        let (sender, frames) = ReactClient::Composer.open::<Value>().unwrap();
        sender
            .send_blocking(json!({"kind":"show","serial":1,"session":"s",
        "snapshot":{"bar":{"enabled":true,"acceptsFiles":true,"draft":"test","busyEnter":"queue"},
        "attachments":[],"uploads":{}}}))
            .unwrap();
        let frame = next(&frames, "frame");
        let send = button(&frame["tree"], "发送消息").unwrap();
        sender
            .send_blocking(json!({"kind":"event","event":"click","serial":1,"id":send}))
            .unwrap();
        let action = next(&frames, "invoke");
        assert_eq!(action["service"], "composer");
        assert_eq!(action["method"], "barAction");
        assert_eq!(action["params"]["operation"], "submit");
        assert_eq!(action["params"]["draft"], "test");
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_tools_repeated_session_switches_do_not_oom() {
        let (sender, frames) = ReactClient::Tools.open::<Value>().unwrap();
        for serial in 1..=30u64 {
            sender
                .send_blocking(json!({
                    "kind": "show",
                    "serial": serial,
                    "session": format!("s{serial}"),
                    "workspace": "C:/fixture",
                    "referenceUi": true,
                    "skillUi": true,
                    "maskCredentials": true,
                    "messageQuotes": true
                }))
                .unwrap();
            sender
                .send_blocking(json!({
                    "kind": "upsert",
                    "serial": serial,
                    "card": {
                        "key": "user:1",
                        "content": [{"type": "text", "text": "请检查 README.md"}],
                        "facts": {"skillNames": ["demo"]}
                    }
                }))
                .unwrap();
            loop {
                let frame = next(&frames, "card");
                if frame["serial"] == serial && frame["key"] == "user:1" {
                    break;
                }
            }
        }
    }

    #[test]
    #[ignore = "requires the locked Desktop archive"]
    fn embedded_tools_handles_card_over_one_mib() {
        let (sender, frames) = ReactClient::Tools.open::<Value>().unwrap();
        let big = "a".repeat(1_250_000);
        sender
            .send_blocking(json!({
                "kind": "show",
                "serial": 1,
                "session": "s-large",
                "workspace": "C:/fixture",
                "referenceUi": false,
                "skillUi": false,
                "maskCredentials": false,
                "messageQuotes": false
            }))
            .unwrap();
        sender
            .send_blocking(json!({
                "kind": "upsert",
                "serial": 1,
                "card": {
                    "key": "user:large",
                    "content": [{"type": "text", "text": big}],
                    "facts": {}
                }
            }))
            .unwrap();
        let large_frame = loop {
            let frame = next(&frames, "card");
            if frame["serial"] == 1 && frame["key"] == "user:large" {
                break frame;
            }
        };
        assert_eq!(large_frame["key"], "user:large");
        sender
            .send_blocking(json!({
                "kind": "upsert",
                "serial": 1,
                "card": {
                    "key": "user:small",
                    "content": [{"type": "text", "text": "still alive"}],
                    "facts": {}
                }
            }))
            .unwrap();
        loop {
            let frame = next(&frames, "card");
            if frame["serial"] == 1 && frame["key"] == "user:small" {
                break;
            }
        }
    }

    #[test]
    fn syntax_and_ui_launch_on_distinct_threads() {
        assert_ne!(runtime_thread_name(false), runtime_thread_name(true));
        assert_eq!(runtime_thread_name(false), "dshr-node-ui");
        assert_eq!(runtime_thread_name(true), "dshr-node-syntax");
    }
}
