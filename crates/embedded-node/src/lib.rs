//! Embedded Node.js (libnode.dll, Node 24 ABI) runtime bridge for the Windows desktop spike.

#[cfg(windows)]
mod win {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        io, slice,
        sync::{Arc, Mutex},
        thread::{self, JoinHandle},
    };

    use async_channel::{Receiver, Sender};

    type EmitFn = unsafe extern "C" fn(*mut c_void, u32, *const c_char, usize);
    type ReadFn = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        usize,
        *const c_char,
        usize,
        c_int,
        *mut *mut c_char,
        *mut usize,
    ) -> c_int;
    type FreeBufFn = unsafe extern "C" fn(*mut c_char, usize);
    type LogFn = unsafe extern "C" fn(*mut c_void, *const c_char, usize);
    type ReadyFn = unsafe extern "C" fn(*mut c_void);

    unsafe extern "C" {
        fn dshr_node_free_string(ptr: *mut c_char, len: usize);
        fn dshr_node_init(out_error: *mut *mut c_char, out_error_len: *mut usize) -> c_int;
        fn dshr_node_create_handle(
            user_data: *mut c_void,
            emit: EmitFn,
            read: ReadFn,
            free_buf: FreeBufFn,
            log: LogFn,
        ) -> *mut c_void;
        fn dshr_node_destroy_handle(handle: *mut c_void);
        fn dshr_node_post_message(
            handle: *mut c_void,
            kind: u32,
            client_id: u32,
            utf8: *const c_char,
            len: usize,
        ) -> c_int;
        fn dshr_node_run_loop(
            handle: *mut c_void,
            bootstrap_utf8: *const c_char,
            bootstrap_len: usize,
            on_ready: ReadyFn,
            on_ready_data: *mut c_void,
            out_error: *mut *mut c_char,
            out_error_len: *mut usize,
        ) -> c_int;
        fn dshr_node_run_worker(argc: c_int, argv: *mut *mut c_char) -> c_int;
    }

    pub type ReadAssetHandler =
        Arc<dyn Fn(&str, &str, bool) -> io::Result<String> + Send + Sync + 'static>;
    pub type EmitHandler = Arc<dyn Fn(u32, String) + Send + Sync + 'static>;
    pub type LogHandler = Arc<dyn Fn(String) + Send + Sync + 'static>;

    struct CallbackBox {
        emit: EmitHandler,
        read: Option<ReadAssetHandler>,
        log: LogHandler,
    }

    unsafe extern "C" fn on_emit(
        user_data: *mut c_void,
        client_id: u32,
        utf8: *const c_char,
        len: usize,
    ) {
        if user_data.is_null() || utf8.is_null() {
            return;
        }
        // SAFETY: user_data points to a live CallbackBox owned by the thread until loop exit.
        let cb = unsafe { &*(user_data as *const CallbackBox) };
        let bytes = unsafe { slice::from_raw_parts(utf8.cast::<u8>(), len) };
        let text = String::from_utf8_lossy(bytes).into_owned();
        (cb.emit)(client_id, text);
    }

    unsafe extern "C" fn on_log(user_data: *mut c_void, utf8: *const c_char, len: usize) {
        if user_data.is_null() || utf8.is_null() {
            return;
        }
        // SAFETY: user_data points to a live CallbackBox owned by the thread until loop exit.
        let cb = unsafe { &*(user_data as *const CallbackBox) };
        let bytes = unsafe { slice::from_raw_parts(utf8.cast::<u8>(), len) };
        let text = String::from_utf8_lossy(bytes).into_owned();
        (cb.log)(text);
    }

    unsafe extern "C" fn on_read(
        user_data: *mut c_void,
        path_utf8: *const c_char,
        path_len: usize,
        digest_utf8: *const c_char,
        digest_len: usize,
        base64: c_int,
        out_ptr: *mut *mut c_char,
        out_len: *mut usize,
    ) -> c_int {
        // SAFETY: user_data points to a live CallbackBox owned by the thread until loop exit.
        let cb = unsafe { &*(user_data as *const CallbackBox) };
        let path_bytes = if path_utf8.is_null() {
            &[]
        } else {
            unsafe { slice::from_raw_parts(path_utf8.cast::<u8>(), path_len) }
        };
        let digest_bytes = if digest_utf8.is_null() {
            &[]
        } else {
            unsafe { slice::from_raw_parts(digest_utf8.cast::<u8>(), digest_len) }
        };
        let path = String::from_utf8_lossy(path_bytes);
        let digest = String::from_utf8_lossy(digest_bytes);
        let result = match &cb.read {
            Some(handler) => handler(&path, &digest, base64 != 0),
            None => Err(io::Error::other("asset reader unavailable")),
        };
        let (code, body) = match result {
            Ok(data) => (0, data),
            Err(err) => (1, err.to_string()),
        };
        let boxed = body.into_bytes().into_boxed_slice();
        let len = boxed.len();
        let ptr = Box::into_raw(boxed) as *mut c_char;
        unsafe {
            *out_ptr = ptr;
            *out_len = len;
        }
        code
    }

    unsafe extern "C" fn free_rust_buf(ptr: *mut c_char, len: usize) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: allocated by Box::into_raw from a Box<[u8]> of length `len` in on_read.
        unsafe {
            let slice = slice::from_raw_parts_mut(ptr.cast::<u8>(), len);
            drop(Box::from_raw(slice as *mut [u8]));
        }
    }

    unsafe extern "C" fn on_ready(data: *mut c_void) {
        if data.is_null() {
            return;
        }
        // SAFETY: data points to a boxed Sender<()> leaked for this one-shot notification.
        let tx = unsafe { Box::from_raw(data as *mut Sender<()>) };
        let _ = tx.try_send(());
    }

    fn take_c_error(ptr: *mut c_char, len: usize) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: allocated by bridge.cpp with new char[len].
        let bytes = unsafe { slice::from_raw_parts(ptr.cast::<u8>(), len) };
        let msg = String::from_utf8_lossy(bytes).into_owned();
        unsafe { dshr_node_free_string(ptr, len) };
        msg
    }

    #[derive(Clone, Copy)]
    struct RawHandle(*mut c_void);
    // SAFETY: dshr_node_post_message is mutex-synchronized and uses uv_async_send.
    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    pub struct NodeUiConfig {
        pub bootstrap_js: String,
        pub read_asset: Option<ReadAssetHandler>,
        pub on_emit: EmitHandler,
        pub on_log: LogHandler,
        pub thread_name: String,
    }

    pub struct NodeUiRuntime {
        handle: RawHandle,
        cb_ptr: *mut CallbackBox,
        thread: Option<JoinHandle<io::Result<i32>>>,
    }
    // SAFETY: cb_ptr is only freed in Drop after thread.join() and dshr_node_destroy_handle().
    unsafe impl Send for NodeUiRuntime {}
    // SAFETY: &self methods only call mutex-synchronized dshr_node_post_message (uv_async_send).
    unsafe impl Sync for NodeUiRuntime {}

    impl NodeUiRuntime {
        pub fn start(config: NodeUiConfig) -> io::Result<Self> {
            init_once()?;
            let callbacks = Box::new(CallbackBox {
                emit: config.on_emit,
                read: config.read_asset,
                log: config.on_log,
            });
            let cb_ptr = Box::into_raw(callbacks);
            // SAFETY: cb_ptr remains valid until dshr_node_destroy_handle returns after loop exit.
            let raw = unsafe {
                dshr_node_create_handle(
                    cb_ptr.cast::<c_void>(),
                    on_emit,
                    on_read,
                    free_rust_buf,
                    on_log,
                )
            };
            if raw.is_null() {
                unsafe { drop(Box::from_raw(cb_ptr)) };
                return Err(io::Error::other("failed to create libnode handle"));
            }
            let handle = RawHandle(raw);
            let (ready_tx, ready_rx): (Sender<()>, Receiver<()>) = async_channel::bounded(1);
            let bootstrap = config.bootstrap_js;
            let ready_ptr = Box::into_raw(Box::new(ready_tx)) as *mut c_void;
            // Wrap raw pointers so the closure satisfies Send cleanly.
            struct InitPtrs(*mut c_void, *mut CallbackBox, *mut c_void);
            unsafe impl Send for InitPtrs {}
            let ptrs = InitPtrs(raw, cb_ptr, ready_ptr);

            let thread = thread::Builder::new()
                .name(config.thread_name)
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let ptrs = ptrs;
                    let raw = ptrs.0;
                    let cb_ptr = ptrs.1;
                    let ready_ptr = ptrs.2;
                    let mut err_ptr: *mut c_char = std::ptr::null_mut();
                    let mut err_len: usize = 0;
                    // SAFETY: runs the V8/libuv environment exclusively on this OS thread.
                    let rc = unsafe {
                        dshr_node_run_loop(
                            raw,
                            bootstrap.as_ptr().cast::<c_char>(),
                            bootstrap.len(),
                            on_ready,
                            ready_ptr,
                            &mut err_ptr,
                            &mut err_len,
                        )
                    };
                    let err_msg = take_c_error(err_ptr, err_len);
                    // Wait until NodeUiRuntime::drop clears posting before freeing handle/callbacks?
                    // Note: handle is destroyed in Drop after thread.join(), so posting safely sees shutting_down or completes before join.
                    let _ = cb_ptr;
                    if !err_msg.is_empty() && rc != 0 {
                        Err(io::Error::other(err_msg))
                    } else {
                        Ok(rc)
                    }
                })?;

            // Wait for bootstrap & __dshrDispatch readiness.
            if ready_rx.recv_blocking().is_err() {
                let outcome = thread
                    .join()
                    .map_err(|_| io::Error::other("libnode UI thread panicked"))?;
                unsafe {
                    dshr_node_destroy_handle(raw);
                    drop(Box::from_raw(cb_ptr));
                }
                return match outcome {
                    Err(e) => Err(e),
                    Ok(code) => Err(io::Error::other(format!(
                        "libnode UI thread exited early with code {code}"
                    ))),
                };
            }

            Ok(Self {
                handle,
                cb_ptr,
                thread: Some(thread),
            })
        }

        pub fn post_message(&self, client_id: u32, payload: &str) -> io::Result<()> {
            // SAFETY: handle remains alive until Drop joins the thread and destroys handle.
            let rc = unsafe {
                dshr_node_post_message(
                    self.handle.0,
                    0,
                    client_id,
                    payload.as_ptr().cast::<c_char>(),
                    payload.len(),
                )
            };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::other("libnode runtime is shutting down"))
            }
        }

        pub fn eval(&self, script: &str) -> io::Result<()> {
            let rc = unsafe {
                dshr_node_post_message(
                    self.handle.0,
                    1,
                    0,
                    script.as_ptr().cast::<c_char>(),
                    script.len(),
                )
            };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::other("libnode runtime is shutting down"))
            }
        }

        pub fn shutdown(mut self) -> io::Result<i32> {
            self.shutdown_inner()
        }

        fn shutdown_inner(&mut self) -> io::Result<i32> {
            if let Some(thread) = self.thread.take() {
                // SAFETY: signals the uv_async loop to call node::Stop cleanly.
                let _ = unsafe { dshr_node_post_message(self.handle.0, 2, 0, std::ptr::null(), 0) };
                let result = thread
                    .join()
                    .map_err(|_| io::Error::other("libnode UI thread panicked"))?;
                // SAFETY: the loop thread has exited; no callbacks can run anymore.
                unsafe {
                    dshr_node_destroy_handle(self.handle.0);
                    if !self.cb_ptr.is_null() {
                        drop(Box::from_raw(self.cb_ptr));
                    }
                }
                self.handle.0 = std::ptr::null_mut();
                self.cb_ptr = std::ptr::null_mut();
                result
            } else {
                Ok(0)
            }
        }
    }

    impl Drop for NodeUiRuntime {
        fn drop(&mut self) {
            let _ = self.shutdown_inner();
        }
    }

    static INIT_LOCK: Mutex<()> = Mutex::new(());

    pub fn init_once() -> io::Result<()> {
        let _guard = INIT_LOCK
            .lock()
            .map_err(|_| io::Error::other("libnode init lock poisoned"))?;
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let mut err_len: usize = 0;
        let rc = unsafe { dshr_node_init(&mut err_ptr, &mut err_len) };
        let msg = take_c_error(err_ptr, err_len);
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::other(if msg.is_empty() {
                format!("dshr_node_init failed with code {rc}")
            } else {
                msg
            }))
        }
    }

    /// Run Node.js CLI/worker mode reusing the linked `libnode.dll`.
    pub fn run_node_worker(args: &[String]) -> i32 {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|a| CString::new(a.as_str()).unwrap_or_else(|_| CString::new("").unwrap()))
            .collect();
        let mut ptrs: Vec<*mut c_char> = cstrings
            .iter()
            .map(|s| {
                let p: &CStr = s.as_c_str();
                p.as_ptr().cast_mut()
            })
            .collect();
        // SAFETY: Node expects mutable argv strings valid for the duration of node::Start.
        unsafe { dshr_node_run_worker(ptrs.len() as c_int, ptrs.as_mut_ptr()) }
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn executes_js_wasm_crypto_vm_and_timers() {
        let (tx, rx) = async_channel::unbounded();
        let (log_tx, log_rx) = async_channel::unbounded();
        let bootstrap = r#"
const crypto = require('node:crypto');
const vm = require('node:vm');
const emit = (id, obj) => __dshrNativeEmit(id, JSON.stringify(obj));

globalThis.__dshrDispatch = (id, text) => {
  emit(id, { echo: JSON.parse(text) });
};

(async () => {
  const hash = crypto.createHash('sha256').update('dshr').digest('hex');
  const vmVal = vm.runInNewContext('6 * 7');
  // Valid minimal WASM module exporting add(i32, i32)->i32 and load(i32)->i32 over 1 page memory.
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
  const { instance } = await WebAssembly.instantiate(wasmBytes);
  const wasmSum = instance.exports.add(19, 23);
  let oobCaught = false;
  try {
    instance.exports.load(100000);
  } catch (err) {
    oobCaught = err instanceof WebAssembly.RuntimeError;
  }
  await new Promise(resolve => setTimeout(resolve, 10));
  emit(1, { node: process.version, modules: process.versions.modules, hash, vmVal, wasmSum, oobCaught });
})().catch(err => __dshrNativeLog(String(err.stack || err)));
"#;
        let rt = NodeUiRuntime::start(NodeUiConfig {
            bootstrap_js: bootstrap.into(),
            read_asset: None,
            on_emit: Arc::new(move |id, text| {
                let _ = tx.try_send((id, text));
            }),
            on_log: Arc::new(move |text| {
                eprintln!("libnode test log: {text}");
                let _ = log_tx.try_send(text);
            }),
            thread_name: "dshr-node-test".into(),
        })
        .expect("start libnode runtime");

        let (id, text) = rx.recv_blocking().expect("receive result");
        assert_eq!(id, 1);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["node"], "v24.10.0");
        assert_eq!(value["modules"], "137");
        assert_eq!(value["vmVal"], 42);
        assert_eq!(value["wasmSum"], 42);
        assert_eq!(value["oobCaught"], true);
        assert!(log_rx.try_recv().is_err(), "unexpected JS errors logged");

        let code = rt.shutdown().expect("clean shutdown");
        assert_eq!(code, 0);
        let _ = Duration::from_secs(0);
    }

    #[test]
    fn round_trips_1000_json_messages() {
        let (tx, rx) = async_channel::unbounded();
        let bootstrap = r#"
globalThis.__dshrDispatch = (id, text) => {
  const msg = JSON.parse(text);
  __dshrNativeEmit(id, JSON.stringify({ seq: msg.seq, ok: msg.payload === 'hello-' + msg.seq }));
};
"#;
        let rt = NodeUiRuntime::start(NodeUiConfig {
            bootstrap_js: bootstrap.into(),
            read_asset: None,
            on_emit: Arc::new(move |id, text| {
                let _ = tx.try_send((id, text));
            }),
            on_log: Arc::new(|text| eprintln!("libnode: {text}")),
            thread_name: "dshr-node-rt".into(),
        })
        .expect("start libnode runtime");

        for seq in 0..1000u32 {
            let payload = format!(r#"{{"seq":{seq},"payload":"hello-{seq}"}}"#);
            rt.post_message(7, &payload).expect("post message");
        }
        for seq in 0..1000u32 {
            let (id, text) = rx.recv_blocking().expect("receive echo");
            assert_eq!(id, 7);
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["seq"], seq);
            assert_eq!(value["ok"], true);
        }
        assert_eq!(rt.shutdown().expect("clean shutdown"), 0);
    }
}
