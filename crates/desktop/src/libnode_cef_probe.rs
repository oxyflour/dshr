use std::{
    ffi::c_void,
    io,
    num::NonZeroIsize,
    ptr::null_mut,
    sync::Arc,
    time::{Duration, Instant},
};

use dshr_embedded_node::{NodeUiConfig, NodeUiRuntime};
use kurogane::BrowserBounds;
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW,
};

struct HiddenHostWindow(*mut c_void);

impl HiddenHostWindow {
    fn create() -> io::Result<Self> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let title: Vec<u16> = "dshr-libnode-cef-probe\0".encode_utf16().collect();
        // SAFETY: built-in STATIC window class on the current thread, unshown.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                640,
                480,
                null_mut(),
                null_mut(),
                null_mut::<c_void>(),
                null_mut::<c_void>(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(hwnd.cast::<c_void>()))
    }
}

impl HasWindowHandle for HiddenHostWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        let raw = Win32WindowHandle::new(hwnd);
        // SAFETY: hwnd remains valid until Drop.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) })
    }
}

impl Drop for HiddenHostWindow {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: destroyed on the same thread after CEF closes.
            unsafe { DestroyWindow(self.0.cast()) };
            self.0 = null_mut();
        }
    }
}

const PROBE_JS: &str = r#"
const crypto = require('node:crypto');
const vm = require('node:vm');
const emit = (id, obj) => __dshrNativeEmit(id, JSON.stringify(obj));

const wasmBytes = new Uint8Array([
  0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
  0x01,0x0c,0x02,0x60,0x02,0x7f,0x7f,0x01,0x7f,0x60,0x01,0x7f,0x01,0x7f,
  0x03,0x03,0x02,0x00,0x01,
  0x05,0x03,0x01,0x00,0x01,
  0x07,0x0e,0x02,0x03,0x61,0x64,0x64,0x00,0x00,0x04,0x6c,0x6f,0x61,0x64,0x00,0x01,
  0x0a,0x11,0x02,
  0x07,0x00,0x20,0x00,0x20,0x01,0x6a,0x0b,
  0x07,0x00,0x20,0x00,0x28,0x02,0x00,0x0b,
]);

let wasmInstance = null;
const ready = WebAssembly.instantiate(wasmBytes).then(({ instance }) => {
  wasmInstance = instance;
  emit(0, { ready: true, node: process.version, v8: process.versions.v8 });
});

globalThis.__dshrDispatch = async (id, text) => {
  await ready;
  const req = JSON.parse(text);
  const sum = wasmInstance.exports.add(req.seq, 42);
  let trapCaught = false;
  try {
    wasmInstance.exports.load(131072);
  } catch (err) {
    trapCaught = err instanceof WebAssembly.RuntimeError;
  }
  let jsErrCaught = false;
  try {
    throw new TypeError('probe-' + req.seq);
  } catch (err) {
    jsErrCaught = err instanceof TypeError;
  }
  const alloc = [];
  for (let i = 0; i < 64; i++) alloc.push({ i, h: crypto.createHash('sha256').update(String(i)).digest('hex') });
  const vmVal = vm.runInNewContext('a + b', { a: req.seq, b: 1 });
  setTimeout(() => {
    emit(id, { seq: req.seq, sum, trapCaught, jsErrCaught, vmVal, allocLen: alloc.length });
  }, 5);
};
"#;

fn start_libnode() -> io::Result<(NodeUiRuntime, async_channel::Receiver<(u32, String)>)> {
    let (tx, rx) = async_channel::unbounded();
    let runtime = NodeUiRuntime::start(NodeUiConfig {
        bootstrap_js: PROBE_JS.into(),
        read_asset: None,
        on_emit: Arc::new(move |id, text| {
            let _ = tx.try_send((id, text));
        }),
        on_log: Arc::new(|text| eprintln!("libnode-probe: {text}")),
        thread_name: "dshr-node-cef-probe".into(),
    })?;
    let (_, first) = rx.recv_blocking().map_err(io::Error::other)?;
    let info: serde_json::Value = serde_json::from_str(&first).map_err(io::Error::other)?;
    eprintln!("libnode ready: {info}");
    Ok((runtime, rx))
}

fn check_single_trap(
    runtime: &NodeUiRuntime,
    rx: &async_channel::Receiver<(u32, String)>,
    label: &str,
) -> io::Result<()> {
    runtime.post_message(1, r#"{"seq":0}"#)?;
    let (_, reply) = rx.recv_blocking().map_err(io::Error::other)?;
    let value: serde_json::Value = serde_json::from_str(&reply).map_err(io::Error::other)?;
    if value["trapCaught"] != true || value["jsErrCaught"] != true {
        return Err(io::Error::other(format!(
            "{label} trap check failed: {value}"
        )));
    }
    Ok(())
}

pub(crate) fn run(reverse: bool) -> io::Result<()> {
    let order = if reverse { "cef-first" } else { "node-first" };
    let profile = tempfile::tempdir()?;
    let host = HiddenHostWindow::create()?;

    let (runtime, rx, cef) = if reverse {
        // VEH registration order 2: CEF initialized first, then libnode starts and traps.
        let cef = kurogane::App::url("about:blank")
            .profile_dir(profile.path())
            .start_embedded()
            .map_err(io::Error::other)?;
        let (runtime, rx) = start_libnode()?;
        check_single_trap(&runtime, &rx, "cef-first")?;
        (runtime, rx, cef)
    } else {
        // VEH registration order 1: libnode starts and traps first, then CEF initializes.
        let (runtime, rx) = start_libnode()?;
        check_single_trap(&runtime, &rx, "node-first")?;
        let cef = kurogane::App::url("about:blank")
            .profile_dir(profile.path())
            .start_embedded()
            .map_err(io::Error::other)?;
        (runtime, rx, cef)
    };

    let mut total_checks = 0u32;
    for cycle in 1..=3u32 {
        let browser = cef
            .create_child_browser(
                &host,
                BrowserBounds {
                    x: 0,
                    y: 0,
                    width: 640,
                    height: 480,
                },
                "data:text/html,<script>window.__x = 1 + 2;</script><h1>probe</h1>",
            )
            .map_err(io::Error::other)?;

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut next_post = Instant::now();
        let mut sent = 0u32;
        let mut received = 0u32;
        while Instant::now() < deadline {
            cef.pump();
            if Instant::now() >= next_post {
                sent += 1;
                total_checks += 1;
                runtime.post_message(cycle, &format!(r#"{{"seq":{total_checks}}}"#))?;
                next_post = Instant::now() + Duration::from_millis(50);
            }
            while let Ok((_, text)) = rx.try_recv() {
                let value: serde_json::Value =
                    serde_json::from_str(&text).map_err(io::Error::other)?;
                if value["trapCaught"] != true || value["jsErrCaught"] != true {
                    return Err(io::Error::other(format!(
                        "cycle {cycle} libnode check failed: {value}"
                    )));
                }
                received += 1;
            }
            std::thread::sleep(Duration::from_millis(16));
        }

        // Drain outstanding replies for this cycle.
        while received < sent {
            cef.pump();
            match rx.try_recv() {
                Ok((_, text)) => {
                    let value: serde_json::Value =
                        serde_json::from_str(&text).map_err(io::Error::other)?;
                    if value["trapCaught"] != true || value["jsErrCaught"] != true {
                        return Err(io::Error::other(format!(
                            "cycle {cycle} drain check failed: {value}"
                        )));
                    }
                    received += 1;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }

        browser.close(true);
        let close_deadline = Instant::now() + Duration::from_secs(3);
        while cef.handle().browser_count() > 0 && Instant::now() < close_deadline {
            cef.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!(
            "cycle {cycle}/3 ok: checks={received}, remaining_browsers={}",
            cef.handle().browser_count()
        );
    }

    cef.shutdown();
    drop(host);
    let code = runtime.shutdown()?;
    if code != 0 {
        return Err(io::Error::other(format!("libnode exited with {code}")));
    }
    println!("LIBNODE_CEF_COEXISTENCE_OK order={order} checks={total_checks}");
    Ok(())
}
