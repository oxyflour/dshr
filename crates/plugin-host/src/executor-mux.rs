use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde_json::{Value, json, value::to_raw_value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::runtime::Runtime;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::timeout;

use super::{
    IpcCounters, MESSAGE_LIMIT, PAYLOAD_CHUNK, RequestEncoding, RequestFrame, decode_reply,
    malformed_page, with_process_spawn,
};

const VERSION: u64 = 2;
const IN_FLIGHT: usize = 16;
const CANCEL_GRACE: Duration = Duration::from_millis(500);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(750);

// The transport must keep pumping when a caller is between block_on calls or
// is invoking a synchronous callback on another runtime.
fn driver() -> io::Result<&'static Runtime> {
    static DRIVER: OnceLock<Result<Runtime, String>> = OnceLock::new();
    DRIVER
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("dshr-ipc")
                .enable_all()
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|message| io::Error::other(message.clone()))
}

pub(super) struct Transport {
    shared: Arc<Shared>,
    data: mpsc::Sender<DataFrame>,
    stopped: watch::Receiver<bool>,
}

struct DataFrame {
    id: u64,
    bytes: Vec<u8>,
}

struct Shared {
    state: Mutex<State>,
    limit: Arc<Semaphore>,
    controls: mpsc::UnboundedSender<Vec<u8>>,
    stop: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    last_id: u64,
    pending: BTreeMap<u64, Pending>,
    closed: Option<String>,
    counters: Option<IpcCounters>,
}

struct Pending {
    reply: mpsc::UnboundedSender<Value>,
    _permit: OwnedSemaphorePermit,
    started: bool,
    cancelled: bool,
    callback: u64,
    awaiting: bool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("IPC state lock poisoned")
    }

    fn closed(&self) -> io::Error {
        let message = self
            .state()
            .closed
            .clone()
            .unwrap_or_else(|| "Node executor is unavailable".into());
        io::Error::new(io::ErrorKind::NotConnected, message)
    }

    fn close(&self, reason: String) {
        let mut state = self.state();
        if state.closed.is_none() {
            state.closed = Some(reason);
            state.pending.clear();
            self.limit.close();
            self.stop.send_replace(true);
        }
    }

    fn on_frame(&self, frame: Value, bytes: usize) -> io::Result<()> {
        let mut state = self.state();
        if let Some(counters) = state.counters.as_mut() {
            counters.received += bytes;
            counters.received_frames += 1;
        }
        if state.closed.is_some() {
            return Ok(());
        }
        let id = frame["id"]
            .as_u64()
            .filter(|_| frame["protocol"] == VERSION)
            .ok_or_else(|| io::Error::other("invalid multiplexed reply envelope"))?;
        let pending = state
            .pending
            .get_mut(&id)
            .ok_or_else(|| io::Error::other("reply for an unknown multiplexed request"))?;
        if let Some(callback) = frame.get("callback") {
            if pending.cancelled {
                return Ok(());
            }
            if pending.awaiting
                || callback.as_u64() != Some(pending.callback + 1)
                || frame.get("ok").is_some()
                || !frame["operation"].is_string()
            {
                return Err(io::Error::other(
                    "Node executor callback is out of sequence",
                ));
            }
            pending.callback += 1;
            pending.awaiting = true;
            let _ = pending.reply.send(frame);
        } else {
            if !frame["ok"].is_boolean() || (pending.awaiting && !pending.cancelled) {
                return Err(io::Error::other("invalid multiplexed terminal reply"));
            }
            let request = state.pending.remove(&id).expect("known request");
            if !request.cancelled {
                let _ = request.reply.send(frame);
            }
        }
        Ok(())
    }

    fn acknowledge(&self, id: u64, sequence: u64, receipt: Value) -> io::Result<()> {
        let bytes = wire(serde_json::to_vec(&receipt)?)?;
        {
            let mut state = self.state();
            let pending = state
                .pending
                .get_mut(&id)
                .filter(|entry| !entry.cancelled && entry.awaiting && entry.callback == sequence)
                .ok_or_else(|| io::Error::other("callback receipt lost its request"))?;
            pending.awaiting = false;
        }
        self.controls.send(bytes).map_err(|_| self.closed())
    }

    fn cancel(self: &Arc<Self>, id: u64) {
        {
            let mut state = self.state();
            let Some(request) = state.pending.get_mut(&id) else {
                return;
            };
            if !request.started {
                state.pending.remove(&id);
                return;
            }
            request.cancelled = true;
        }
        let mut frame = json!({"protocol": VERSION, "id": id, "cancel": true})
            .to_string()
            .into_bytes();
        frame.push(b'\n');
        let _ = self.controls.send(frame);
        if let Ok(runtime) = driver() {
            let shared = Arc::clone(self);
            runtime.spawn(async move {
                tokio::time::sleep(CANCEL_GRACE).await;
                let unsettled = shared.state().pending.contains_key(&id);
                if unsettled {
                    shared.close("Node executor did not settle a cancelled request".into());
                }
            });
        }
    }
}

struct Call<'a> {
    shared: &'a Arc<Shared>,
    id: u64,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.shared.cancel(self.id);
    }
}

impl Transport {
    pub(super) fn spawn(mut command: Command) -> io::Result<(u32, Self)> {
        let runtime = driver()?;
        let entered = runtime.enter();
        let mut child = with_process_spawn(|| command.spawn())?;
        drop(entered);
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Node executor has no PID"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Node stdin is unavailable"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Node stdout is unavailable"))?;
        let (data, outbound) = mpsc::channel(IN_FLIGHT);
        let (controls, priority) = mpsc::unbounded_channel();
        let (stop, cancel) = watch::channel(false);
        let (done, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                counters: (std::env::var_os("DSHR_BENCH_IPC").as_deref() == Some("1".as_ref()))
                    .then(IpcCounters::default),
                ..State::default()
            }),
            limit: Arc::new(Semaphore::new(IN_FLIGHT)),
            controls,
            stop,
        });
        let mut reader = runtime.spawn(read(output, Arc::clone(&shared)));
        let mut writer = runtime.spawn(write(input, Arc::clone(&shared), outbound, priority));
        let process = Arc::clone(&shared);
        runtime.spawn(async move {
            supervise(&mut child, cancel, &mut reader, &mut writer, &process).await;
            drop(process.state().counters.take());
            done.send_replace(true);
        });
        Ok((
            pid,
            Self {
                shared,
                data,
                stopped,
            },
        ))
    }

    pub(super) fn is_alive(&self) -> bool {
        !*self.shared.stop.borrow()
    }

    pub(super) async fn stop(&self) {
        self.shared.close("Node executor stopped".into());
        let mut stopped = self.stopped.clone();
        let _ = timeout(
            SHUTDOWN_GRACE + Duration::from_secs(1),
            stopped.wait_for(|done| *done),
        )
        .await;
    }

    pub(super) async fn request<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &self,
        operation: &str,
        args: Value,
        mut callback: Option<&mut C>,
        encoding: RequestEncoding<'_>,
    ) -> io::Result<Value> {
        let permit = Arc::clone(&self.shared.limit)
            .acquire_owned()
            .await
            .map_err(|_| self.shared.closed())?;
        let (reply, mut receive) = mpsc::unbounded_channel();
        let id = {
            let mut state = self.shared.state();
            if let Some(message) = &state.closed {
                return Err(io::Error::new(io::ErrorKind::NotConnected, message.clone()));
            }
            state.last_id = state
                .last_id
                .checked_add(1)
                .filter(|n| *n < (1 << 53))
                .ok_or_else(|| io::Error::other("Node executor request ids exhausted"))?;
            let id = state.last_id;
            state.pending.insert(
                id,
                Pending {
                    reply,
                    _permit: permit,
                    started: false,
                    cancelled: false,
                    callback: 0,
                    awaiting: false,
                },
            );
            id
        };
        let _call = Call {
            shared: &self.shared,
            id,
        };
        self.send_request(id, operation, args, encoding).await?;
        let mut pages = String::new();
        let mut rejected = None;
        loop {
            let mut frame = receive.recv().await.ok_or_else(|| self.shared.closed())?;
            let Some(sequence) = frame["callback"].as_u64() else {
                let reply = decode_reply(operation, frame)?;
                if let Some(error) = rejected {
                    return Err(error);
                }
                let reply = reply?;
                return if matches!(encoding, RequestEncoding::Paged(_)) {
                    if reply["more"] != false {
                        return Err(malformed_page());
                    }
                    pages.push_str(reply["part"].as_str().ok_or_else(malformed_page)?);
                    serde_json::from_str(&pages).map_err(io::Error::from)
                } else {
                    Ok(reply)
                };
            };
            if let Some(error) = rejected {
                return Err(error);
            }
            let name = frame["operation"].take();
            let name = name.as_str().expect("callback name already validated");
            let args = frame["args"].take();
            let result = if name == "executor/page" && matches!(encoding, RequestEncoding::Paged(_))
            {
                args.as_str().ok_or_else(malformed_page).map(|part| {
                    pages.push_str(part);
                    Value::Null
                })
            } else {
                callback
                    .as_deref_mut()
                    .ok_or_else(|| io::Error::other("unexpected Node executor callback"))
                    .and_then(|handle| handle(name, args))
            };
            let mut receipt = json!({"protocol":VERSION,"id":id,"callback":sequence});
            match result {
                Ok(value) => {
                    receipt["ok"] = json!(true);
                    receipt["result"] = value;
                }
                Err(error) => {
                    receipt["ok"] = json!(false);
                    receipt["error"] = json!(error.to_string());
                    rejected = Some(error);
                }
            }
            self.shared.acknowledge(id, sequence, receipt)?;
        }
    }

    async fn send_request(
        &self,
        id: u64,
        operation: &str,
        args: Value,
        encoding: RequestEncoding<'_>,
    ) -> io::Result<()> {
        let next = match encoding {
            RequestEncoding::Paged(next) => Some(next),
            _ => None,
        };
        let args = to_raw_value(&args)?;
        let threshold = if matches!(encoding, RequestEncoding::Inline) {
            MESSAGE_LIMIT
        } else {
            PAYLOAD_CHUNK
        };
        if args.get().len() < threshold {
            let frame = serde_json::to_vec(&RequestFrame {
                protocol: VERSION,
                id,
                operation,
                args: &args,
                next,
            })?;
            if frame.len() < MESSAGE_LIMIT {
                return self.send(id, frame).await;
            }
        }
        if matches!(encoding, RequestEncoding::Inline) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Node executor request exceeds 8 MiB",
            ));
        }
        let mut rest = args.get();
        while !rest.is_empty() {
            let mut end = rest.len().min(PAYLOAD_CHUNK);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            let (part, remaining) = rest.split_at(end);
            self.send(
                id,
                serde_json::to_vec(&json!({"protocol":VERSION,"id":id,"part":part}))?,
            )
            .await?;
            rest = remaining;
        }
        self.send(id, serde_json::to_vec(&json!({"protocol":VERSION,"id":id,"operation":operation,"next":next,"chunked":true}))?).await
    }

    async fn send(&self, id: u64, frame: Vec<u8>) -> io::Result<()> {
        self.data
            .send(DataFrame {
                id,
                bytes: wire(frame)?,
            })
            .await
            .map_err(|_| self.shared.closed())
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.shared.close("Node executor dropped".into());
    }
}

fn wire(mut frame: Vec<u8>) -> io::Result<Vec<u8>> {
    if frame.len() >= MESSAGE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Node executor frame exceeds 8 MiB",
        ));
    }
    frame.push(b'\n');
    Ok(frame)
}

async fn write(
    mut stdin: ChildStdin,
    shared: Arc<Shared>,
    mut data: mpsc::Receiver<DataFrame>,
    mut priority: mpsc::UnboundedReceiver<Vec<u8>>,
) -> io::Result<()> {
    loop {
        let bytes = tokio::select! {
            biased;
            control = priority.recv() => match control { Some(bytes) => bytes, None => return Ok(()) },
            data = data.recv() => {
                let Some(frame) = data else { return Ok(()) };
                let mut state = shared.state();
                let Some(pending) = state.pending.get_mut(&frame.id).filter(|p| !p.cancelled) else { continue };
                pending.started = true;
                frame.bytes
            }
        };
        stdin.write_all(&bytes).await?;
        stdin.flush().await?;
        if let Some(counters) = shared.state().counters.as_mut() {
            counters.sent += bytes.len();
            counters.sent_frames += 1;
        }
    }
}

async fn read(stdout: ChildStdout, shared: Arc<Shared>) -> io::Result<()> {
    let mut stdout = BufReader::new(stdout);
    loop {
        let mut frame = (&mut stdout).take(MESSAGE_LIMIT as u64);
        let mut bytes = Vec::new();
        if frame.read_until(b'\n', &mut bytes).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Node executor closed its reply channel",
            ));
        }
        if bytes.last() != Some(&b'\n') {
            return Err(io::Error::other(
                "Node executor reply is incomplete or exceeds 8 MiB",
            ));
        }
        shared.on_frame(serde_json::from_slice(&bytes)?, bytes.len())?;
    }
}

async fn supervise(
    child: &mut Child,
    mut stop: watch::Receiver<bool>,
    reader: &mut tokio::task::JoinHandle<io::Result<()>>,
    writer: &mut tokio::task::JoinHandle<io::Result<()>>,
    shared: &Shared,
) {
    let (reason, graceful) = tokio::select! {
        _ = stop.wait_for(|stop| *stop) => ("Node executor stopped".into(), true),
        result = child.wait() => (format!("Node executor exited: {result:?}"), false),
        result = &mut *reader => (transport_error(result), false),
        result = &mut *writer => (transport_error(result), false),
    };
    shared.close(reason);
    writer.abort(); // Close stdin before waiting for Node's disposal hooks.
    if !graceful || !matches!(timeout(SHUTDOWN_GRACE, child.wait()).await, Ok(Ok(_))) {
        let _ = child.kill().await;
    }
    reader.abort();
}

fn transport_error(result: Result<io::Result<()>, tokio::task::JoinError>) -> String {
    match result {
        Ok(Ok(())) => "Node executor pipe closed".into(),
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    }
}
