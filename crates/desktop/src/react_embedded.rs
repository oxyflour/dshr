use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender};
use rquickjs::{CatchResultExt, Context, Ctx, Function, Runtime};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::compatibility_host::desktop_installation;

use crate::react_archive as archive;
#[path = "react_embedded_cordis.rs"]
mod cordis;
#[path = "react_input_services.rs"]
mod input_services;
#[path = "react_embedded_web.rs"]
mod web;

const SCRIPT: &str = include_str!("../compat/react-embedded.bundle.js");
const IDLE_GC_DELAY: Duration = Duration::from_millis(500);
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
type Launch = Box<dyn FnOnce(Runtime, Rc<Cell<Instant>>) + Send>;
static UI: Mutex<Option<Sender<Launch>>> = Mutex::new(None);
static SYNTAX: Mutex<Option<Sender<Launch>>> = Mutex::new(None);

fn launch_on(
    slot: &'static Mutex<Option<Sender<Launch>>>,
    thread_name: &'static str,
    task: Launch,
) -> io::Result<()> {
    let mut slot = slot
        .lock()
        .map_err(|_| io::Error::other(format!("{thread_name} 线程不可用")))?;
    if slot.as_ref().is_none_or(Sender::is_closed) {
        let (tx, rx) = async_channel::unbounded::<Launch>();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        thread::Builder::new()
            .name(thread_name.into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let Ok(runtime) = Runtime::new() else { return };
                runtime.set_max_stack_size(4 * 1024 * 1024);
                runtime.set_memory_limit(512 * 1024 * 1024);
                let deadline = Rc::new(Cell::new(Instant::now()));
                let limit = deadline.clone();
                runtime
                    .set_interrupt_handler(Some(Box::new(move || Instant::now() >= limit.get())));
                tokio::task::LocalSet::new().block_on(&executor, async {
                    while let Ok(open) = rx.recv().await {
                        open(runtime.clone(), deadline.clone());
                    }
                });
            })?;
        *slot = Some(tx);
    }
    slot.as_ref()
        .unwrap()
        .try_send(task)
        .map_err(|_| io::Error::other(format!("{thread_name} 线程已关闭")))
}

fn launch(mode: &str, task: Launch) -> io::Result<()> {
    if mode == "syntax" {
        launch_on(&SYNTAX, "dshr-js-syntax", task)
    } else {
        launch_on(&UI, "dshr-js-ui", task)
    }
}

pub(super) fn open<T: DeserializeOwned + Send + 'static>(
    mode: &'static str,
) -> io::Result<(Sender<Value>, Receiver<io::Result<T>>)> {
    let (commands, input) = async_channel::unbounded();
    let (output, frames) = async_channel::bounded(32);
    launch(
        mode,
        Box::new(move |runtime, deadline| {
            tokio::task::spawn_local(async move {
                if let Err(error) = serve(&runtime, deadline, mode, input, &output).await {
                    let _ = output.send(Err(error)).await;
                }
                runtime.run_gc();
            });
        }),
    )?;
    Ok((commands, frames))
}

fn js_error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("内嵌 React Client 失败：{e}"))
}

fn setup(
    ctx: &Ctx<'_>,
    mode: &str,
    mut archive: archive::Archive<'static>,
    frames: Rc<RefCell<Vec<String>>>,
) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    web::install(ctx)?;
    let read = move |path: &str, digest: &str| archive.read(path, digest);
    let binary = Rc::new(RefCell::new(read));
    let archive = binary.clone();
    globals.set(
        "dshrAsset",
        Function::new(ctx.clone(), move |path: String, digest: String| {
            use base64::{Engine, engine::general_purpose::STANDARD};
            binary.borrow_mut()(&path, &digest)
                .map(|bytes| STANDARD.encode(bytes))
                .map_err(|e| rquickjs::Error::new_into_js_message("ASAR", "bytes", e.to_string()))
        })?,
    )?;
    globals.set("dshrMode", mode)?;
    let started = Instant::now();
    globals.set(
        "dshrNow",
        Function::new(ctx.clone(), move || {
            started.elapsed().as_secs_f64() * 1000.0
        })?,
    )?;

    globals.set(
        "dshrRead",
        Function::new(ctx.clone(), move |path: String, digest: String| {
            archive.borrow_mut()(&path, &digest)
                .and_then(|bytes| String::from_utf8(bytes).map_err(io::Error::other))
                .map_err(|e| rquickjs::Error::new_into_js_message("ASAR", "String", e.to_string()))
        })?,
    )?;
    globals.set(
        "dshrRandom",
        Function::new(ctx.clone(), |len: usize| {
            if len > 65536 {
                return Err(rquickjs::Error::new_into_js("bytes", "Uint8Array"));
            }
            let mut bytes = vec![0; len];
            getrandom::fill(&mut bytes)
                .map_err(|_| rquickjs::Error::new_into_js("random", "bytes"))?;
            Ok(serde_json::Value::from(bytes).to_string())
        })?,
    )?;
    globals.set(
        "dshrLog",
        Function::new(ctx.clone(), |text: String| eprintln!("React: {text}"))?,
    )?;
    globals.set(
        "dshrEmit",
        Function::new(ctx.clone(), move |text: String| {
            frames.borrow_mut().push(text)
        })?,
    )?;
    if mode == "syntax" {
        ctx.eval::<(), _>(concat!(
            include_str!("../../plugin-host/src/syntax-projection.js"),
            "\n",
            include_str!("../compat/embedded-syntax.js")
        ))
    } else {
        ctx.eval::<(), _>(SCRIPT)
    }
}

async fn serve<T: DeserializeOwned>(
    runtime: &Runtime,
    deadline: Rc<Cell<Instant>>,
    mode: &str,
    input: Receiver<Value>,
    output: &Sender<io::Result<T>>,
) -> io::Result<()> {
    let executable = desktop_installation()?;
    let path = executable
        .parent()
        .ok_or_else(|| io::Error::other("无效的 DSH 安装目录"))?
        .join("resources/app.asar");
    let archive = archive::Archive::open(&path)?;
    let context = Context::full(runtime).map_err(js_error)?;
    let mut bridge = cordis::Bridge::new();
    if matches!(mode, "tools" | "cordis") {
        context.with(|ctx| bridge.install(&ctx).map_err(js_error))?;
    }
    let pending = Rc::new(RefCell::new(Vec::new()));
    let arm = || deadline.set(Instant::now() + Duration::from_secs(5));
    arm();
    context.with(|ctx| {
        setup(&ctx, mode, archive, pending.clone())
            .catch(&ctx)
            .map_err(js_error)
    })?;
    enum Wake {
        Command(Value),
        Guest(u32, String),
        Tick,
        IdleGc,
        Close,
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
                Ok(raw) => serde_json::json!({"raw":raw}),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
                Err(_) => serde_json::json!({"failed":true}),
            };
        }
    }

    let mut services = input_services::Services::default();
    let mut wake = Wake::Tick;
    let mut gc_pending = false;
    let is_switch = |message: &Value| matches!(message["kind"].as_str(), Some("show" | "hide"));
    loop {
        if let Wake::Command(message) = &mut wake {
            prepare_command(mode, &mut services, message);
            gc_pending |= is_switch(message);
        }
        arm();
        if matches!(wake, Wake::IdleGc) {
            runtime.run_gc();
            gc_pending = false;
        }
        let wait = context.with(|ctx| -> io::Result<i32> {
            let globals = ctx.globals();
            let mut call = || -> rquickjs::Result<()> {
                match &wake {
                    Wake::Command(value) => {
                        let receive = globals.get::<_, Function>("dshrReceive")?;
                        receive.call::<_, ()>((value.to_string(),))?;
                        for _ in 0..64 {
                            let Ok(mut next) = input.try_recv() else {
                                break;
                            };
                            gc_pending |= is_switch(&next);
                            prepare_command(mode, &mut services, &mut next);
                            receive.call::<_, ()>((next.to_string(),))?;
                        }
                        Ok(())
                    }
                    Wake::Guest(id, data) => globals
                        .get::<_, Function>("dshrGuestReply")?
                        .call((*id, data.as_str())),
                    Wake::Tick => globals.get::<_, Function>("dshrTick")?.call(()),
                    Wake::IdleGc => Ok(()),
                    Wake::Close => globals.get::<_, Function>("dshrClose")?.call(()),
                }
            };
            call().catch(&ctx).map_err(js_error)?;
            ctx.drain_jobs().map_err(js_error)?;
            globals
                .get::<_, Function>("dshrWait")
                .map_err(js_error)?
                .call(())
                .catch(&ctx)
                .map_err(js_error)
        })?;
        if matches!(wake, Wake::Close) {
            return Ok(());
        }
        let frames = std::mem::take(&mut *pending.borrow_mut());
        let is_frame = |text: &str| text.starts_with("{\"kind\":\"frame\",");
        for (index, frame) in frames.iter().enumerate() {
            if is_frame(frame) && frames.get(index + 1).is_some_and(|next| is_frame(next)) {
                continue;
            }
            if frame.len() > MAX_FRAME_BYTES {
                return Err(io::Error::other("React Client 响应过大"));
            }
            let value = if mode == "input" {
                let Some(message) = services.dispatch(serde_json::from_str(frame)?)? else {
                    continue;
                };
                serde_json::from_value(message)?
            } else {
                serde_json::from_str(frame)?
            };
            if output.send(Ok(value)).await.is_err() {
                return Ok(());
            }
        }
        let mut reply = None;
        while let Some(command) = bridge.next() {
            if let Some((id, data)) = bridge.execute(runtime, &deadline, command) {
                reply = Some(Wake::Guest(id, data));
                break;
            }
        }
        if let Some(reply) = reply {
            wake = reply;
            continue;
        }
        let receive = async {
            tokio::select! {
                biased;
                frame = input.recv() => frame.map(Wake::Command).unwrap_or(Wake::Close),
                reply = services.reply(), if mode == "input" => Wake::Command(reply),
            }
        };
        wake = if wait < 0 {
            if gc_pending {
                futures_lite::future::or(receive, async {
                    tokio::time::sleep(IDLE_GC_DELAY).await;
                    Wake::IdleGc
                })
                .await
            } else {
                receive.await
            }
        } else if wait == 0 {
            tokio::task::yield_now().await;
            Wake::Tick
        } else if gc_pending && (wait as u64) >= IDLE_GC_DELAY.as_millis() as u64 {
            futures_lite::future::or(receive, async {
                tokio::time::sleep(IDLE_GC_DELAY).await;
                Wake::IdleGc
            })
            .await
        } else {
            futures_lite::future::or(receive, async {
                tokio::time::sleep(Duration::from_millis(wait as u64)).await;
                Wake::Tick
            })
            .await
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        assert_eq!(draft["params"]["progress"]["drafts"][0]["selected"], json!(["Blue"]));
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
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();
        let (syntax_tx, syntax_rx) = std::sync::mpsc::channel();
        launch(
            "tools",
            Box::new(move |_, _| {
                let current = std::thread::current();
                let _ = ui_tx.send((current.id(), current.name().unwrap_or_default().to_owned()));
            }),
        )
        .unwrap();
        launch(
            "syntax",
            Box::new(move |_, _| {
                let current = std::thread::current();
                let _ =
                    syntax_tx.send((current.id(), current.name().unwrap_or_default().to_owned()));
            }),
        )
        .unwrap();
        let (ui_id, ui_name) = ui_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (syntax_id, syntax_name) = syntax_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(ui_id, syntax_id);
        assert_eq!(ui_name, "dshr-js-ui");
        assert_eq!(syntax_name, "dshr-js-syntax");
    }
}
