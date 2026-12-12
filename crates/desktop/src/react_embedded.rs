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

#[path = "react_archive.rs"]
mod archive;
#[path = "react_input_services.rs"]
mod input_services;

const SCRIPT: &str = include_str!("../compat/react-embedded.bundle.js");
type Launch = Box<dyn FnOnce(Runtime, Rc<Cell<Instant>>) + Send>;
static UI: Mutex<Option<Sender<Launch>>> = Mutex::new(None);

fn launch(task: Launch) -> io::Result<()> {
    let mut slot = UI
        .lock()
        .map_err(|_| io::Error::other("JS UI 线程不可用"))?;
    if slot.as_ref().is_none_or(Sender::is_closed) {
        let (tx, rx) = async_channel::unbounded::<Launch>();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        thread::Builder::new()
            .name("dshr-js-ui".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let Ok(runtime) = Runtime::new() else { return };
                runtime.set_max_stack_size(4 * 1024 * 1024);
                runtime.set_memory_limit(256 * 1024 * 1024);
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
        .map_err(|_| io::Error::other("JS UI 线程已关闭"))
}

pub(super) fn open<T: DeserializeOwned + Send + 'static>(
    mode: &'static str,
) -> io::Result<(Sender<Value>, Receiver<io::Result<T>>)> {
    let (commands, input) = async_channel::unbounded();
    let (output, frames) = async_channel::bounded(32);
    launch(Box::new(move |runtime, deadline| {
        tokio::task::spawn_local(async move {
            if let Err(error) = serve(&runtime, deadline, mode, input, &output).await {
                let _ = output.send(Err(error)).await;
            }
            runtime.run_gc();
        });
    }))?;
    Ok((commands, frames))
}

fn js_error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("内嵌 React Client 失败：{e}"))
}

fn setup(
    ctx: &Ctx<'_>,
    mode: &str,
    archive: archive::Archive<'static>,
    frames: Rc<RefCell<Vec<String>>>,
) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let archive = RefCell::new(archive);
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
            archive
                .borrow_mut()
                .verified(&path, &digest)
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
    ctx.eval::<(), _>(SCRIPT)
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
        Tick,
        Close,
    }
    let mut services = input_services::Services::default();
    let mut wake = Wake::Tick;
    loop {
        if mode == "input"
            && let Wake::Command(message) = &mut wake
        {
            services.prepare(message);
        }
        arm();
        let wait = context.with(|ctx| -> io::Result<i32> {
            let globals = ctx.globals();
            let call = || -> rquickjs::Result<()> {
                match &wake {
                    Wake::Command(value) => globals
                        .get::<_, Function>("dshrReceive")?
                        .call((value.to_string(),)),
                    Wake::Tick => globals.get::<_, Function>("dshrTick")?.call(()),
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
        for frame in frames {
            if frame.len() > 1024 * 1024 {
                return Err(io::Error::other("React Client 响应过大"));
            }
            let value = if mode == "input" {
                let Some(message) = services.dispatch(serde_json::from_str(&frame)?)? else {
                    continue;
                };
                serde_json::from_value(message)?
            } else {
                serde_json::from_str(&frame)?
            };
            if output.send(Ok(value)).await.is_err() {
                return Ok(());
            }
        }
        let receive = async {
            tokio::select! {
                biased;
                frame = input.recv() => frame.map(Wake::Command).unwrap_or(Wake::Close),
                reply = services.reply(), if mode == "input" => Wake::Command(reply),
            }
        };
        wake = if wait < 0 {
            receive.await
        } else if wait == 0 {
            tokio::task::yield_now().await;
            Wake::Tick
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
            {
                if let Some(id) = button(&frame["permission"], "工作区内修改") {
                    break id;
                }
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
        let decision = next(&approval, "decision");
        assert_eq!(decision["decision"], "rejected");
        assert_eq!(decision["serial"], 2);
        let mut ask = json!({"kind":"show","serial":1,"session":"q","request":{
            "callId":"question","keyed":true,"questions":[{"id":"first","question":"Pick","multiSelect":true,
            "options":[{"label":"Alpha"},{"label":"Beta"}]}]}});
        b.send_blocking(ask.clone()).unwrap();
        let first = next(&questions, "frame");
        let alpha = button(&first["tree"], "Alpha").unwrap();
        b.send_blocking(json!({"kind":"event","serial":1,"event":"click","id":alpha}))
            .unwrap();
        assert_eq!(
            next(&questions, "draft")["progress"]["drafts"][0]["selected"][0],
            "Alpha"
        );
        drop(a);
        ask["serial"] = json!(2);
        ask["request"]["remainingMs"] = json!(100);
        b.send_blocking(ask).unwrap();
        assert_eq!(next(&questions, "expire")["serial"], 2);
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
        let action = next(&frames, "barAction");
        assert_eq!(action["operation"], "submit");
        assert_eq!(action["draft"], "test");
    }
}
