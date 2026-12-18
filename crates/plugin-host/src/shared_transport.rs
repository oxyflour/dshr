use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::executor::{MESSAGE_LIMIT, PAYLOAD_CHUNK, node_command_with_flags, with_process_spawn};

const PROTOCOL: u64 = 2;
const MAX_ID: u64 = (1 << 53) - 1;

pub(crate) type Callback<'a> = dyn FnMut(&str, Value) -> io::Result<Value> + 'a;

#[derive(Deserialize)]
struct Incoming {
    protocol: u64,
    id: u64,
    #[serde(flatten)]
    body: Message,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message {
    Result {
        result: Value,
    },
    Error {
        error: String,
    },
    Callback {
        seq: u64,
        operation: String,
        args: Value,
    },
}

enum Outgoing {
    Request {
        id: u64,
        operation: &'static str,
        args: Value,
    },
    Frame(Value),
    Close,
}

#[derive(Default)]
struct Inflight {
    last_id: u64,
    requests: HashMap<u64, mpsc::UnboundedSender<Message>>,
    failure: Option<String>,
}

#[derive(Default)]
struct Routing {
    inner: Mutex<Inflight>,
    failed: tokio::sync::Notify,
}

impl Routing {
    fn pending(&self, id: u64) -> bool {
        self.inner.lock().unwrap().requests.contains_key(&id)
    }

    fn fail(&self, error: io::Error) {
        let mut state = self.inner.lock().unwrap();
        state.failure.get_or_insert_with(|| error.to_string());
        state.requests.clear();
        self.failed.notify_one();
    }

    fn error(&self) -> io::Error {
        let state = self.inner.lock().unwrap();
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            state
                .failure
                .clone()
                .unwrap_or_else(|| "shared Cordis connection closed".into()),
        )
    }
}

struct Request<'a> {
    routing: &'a Routing,
    writer: &'a mpsc::UnboundedSender<Outgoing>,
    id: u64,
    finished: bool,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        self.routing.inner.lock().unwrap().requests.remove(&self.id);
        if !self.finished {
            let _ = self.writer.send(Outgoing::Frame(
                json!({"protocol":PROTOCOL, "type":"cancel", "id":self.id}),
            ));
        }
    }
}

pub(crate) struct SharedTransport {
    child: tokio::sync::Mutex<Child>,
    writer: mpsc::UnboundedSender<Outgoing>,
    routing: Arc<Routing>,
}

impl SharedTransport {
    pub(crate) fn is_alive(&self) -> bool {
        self.routing.inner.lock().unwrap().failure.is_none()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.try_lock().ok()?.id()
    }

    // One reaper per Desktop transport. Notify retains a permit even when
    // the child fails before the task starts polling.
    pub(crate) async fn failed(&self) {
        self.routing.failed.notified().await;
    }

    pub(crate) fn open(source: &str, installation: &Path, home: Option<&Path>) -> io::Result<Self> {
        Self::spawn(
            node_command_with_flags(source, &["--expose-internals"]),
            installation,
            home,
        )
    }

    pub(crate) fn spawn(
        mut command: tokio::process::Command,
        installation: &Path,
        home: Option<&Path>,
    ) -> io::Result<Self> {
        command.arg(std::path::absolute(installation)?);
        if let Some(home) = home {
            command.env("DSH_HOME", home);
        }
        let mut child = with_process_spawn(|| command.spawn())?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("shared Node stdin is unavailable"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("shared Node stdout is unavailable"))?;
        let routing = Arc::new(Routing::default());
        let (writer, queue) = mpsc::unbounded_channel();
        let write_routing = Arc::clone(&routing);
        tokio::spawn(async move {
            if let Err(error) = write_loop(input, queue, &write_routing).await {
                write_routing.fail(error);
            }
        });
        let read_routing = Arc::clone(&routing);
        tokio::spawn(async move {
            if let Err(error) = read_loop(output, &read_routing).await {
                read_routing.fail(error);
            }
        });
        Ok(Self {
            child: tokio::sync::Mutex::new(child),
            writer,
            routing,
        })
    }

    pub(crate) async fn request(
        &self,
        operation: &'static str,
        args: Value,
        deadline: Duration,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<Value> {
        self.dispatch(operation, args, Some(deadline), callback)
            .await
    }

    pub(crate) async fn dispatch<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &self,
        operation: &'static str,
        args: Value,
        deadline: Option<Duration>,
        callback: Option<&mut C>,
    ) -> io::Result<Value> {
        let (sender, receive) = mpsc::unbounded_channel();
        let id = {
            let mut state = self.routing.inner.lock().unwrap();
            if let Some(error) = &state.failure {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, error.clone()));
            }
            if state.last_id == MAX_ID {
                return Err(io::Error::other("shared Cordis request IDs exhausted"));
            }
            state.last_id += 1;
            let id = state.last_id;
            state.requests.insert(id, sender);
            if self
                .writer
                .send(Outgoing::Request {
                    id,
                    operation,
                    args,
                })
                .is_err()
            {
                state.requests.remove(&id);
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "shared Cordis input closed",
                ));
            }
            id
        };
        let mut request = Request {
            id,
            writer: &self.writer,
            routing: &self.routing,
            finished: false,
        };
        let response = self.receive(id, operation, receive, callback);
        let Some(deadline) = deadline else {
            let result = response.await;
            request.finished = true;
            return result;
        };
        match timeout(deadline, response).await {
            Ok(result) => {
                request.finished = true;
                result
            }
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("shared Cordis request timed out during {operation}"),
            )),
        }
    }

    async fn receive<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &self,
        id: u64,
        operation: &str,
        mut receive: mpsc::UnboundedReceiver<Message>,
        mut callback: Option<&mut C>,
    ) -> io::Result<Value> {
        let mut seq = 0;
        let mut callback_failure = None;
        while let Some(message) = receive.recv().await {
            match message {
                Message::Result { result } => return callback_failure.map_or(Ok(result), Err),
                Message::Error { error } => {
                    return Err(callback_failure.unwrap_or_else(|| {
                        io::Error::other(format!("shared Cordis {operation}: {error}"))
                    }));
                }
                Message::Callback {
                    seq: number,
                    operation,
                    args,
                } => {
                    seq += 1;
                    if seq != number {
                        let error = io::Error::new(
                            io::ErrorKind::InvalidData,
                            "shared Cordis callback is out of sequence",
                        );
                        let _ = self.writer.send(Outgoing::Frame(
                            json!({"protocol":PROTOCOL, "type":"cancel", "id":id}),
                        ));
                        return Err(error);
                    }
                    let result = match callback
                        .as_deref_mut()
                        .filter(|_| callback_failure.is_none())
                    {
                        Some(callback) => callback(&operation, args),
                        None => Err(io::Error::other("unexpected shared Cordis callback")),
                    };
                    let frame = match result {
                        Ok(value) => {
                            json!({"protocol":PROTOCOL, "type":"receipt", "id":id, "seq":seq, "ok":true, "result":value})
                        }
                        Err(error) => {
                            let frame = json!({"protocol":PROTOCOL, "type":"receipt", "id":id, "seq":seq, "ok":false, "error":error.to_string()});
                            callback_failure.get_or_insert(error);
                            frame
                        }
                    };
                    self.writer
                        .send(Outgoing::Frame(frame))
                        .map_err(|_| self.routing.error())?;
                }
            }
        }
        Err(self.routing.error())
    }

    pub(crate) async fn close(&self) {
        let mut child = self.child.lock().await;
        if self.is_alive() {
            let _ = self.writer.send(Outgoing::Close);
            if matches!(
                timeout(Duration::from_secs(30), child.wait()).await,
                Ok(Ok(_))
            ) {
                return;
            }
        }
        let _ = child.kill().await;
    }
}

async fn write_loop(
    mut input: ChildStdin,
    mut queue: mpsc::UnboundedReceiver<Outgoing>,
    routing: &Routing,
) -> io::Result<()> {
    while let Some(outbound) = queue.recv().await {
        match outbound {
            Outgoing::Close => break,
            Outgoing::Frame(frame) => write_frame(&mut input, serde_json::to_vec(&frame)?).await?,
            Outgoing::Request {
                id,
                operation,
                args,
            } => {
                if !routing.pending(id) {
                    continue;
                }
                let wire = json!({"protocol":PROTOCOL, "type":"request", "id":id, "operation":operation, "args":args});
                let bytes = serde_json::to_vec(&wire)?;
                if bytes.len() < MESSAGE_LIMIT {
                    write_frame(&mut input, bytes).await?;
                } else {
                    let parts = serde_json::to_string(&wire["args"])?;
                    let mut rest = parts.as_str();
                    while !rest.is_empty() && routing.pending(id) {
                        let mut end = rest.len().min(PAYLOAD_CHUNK);
                        while !rest.is_char_boundary(end) {
                            end -= 1;
                        }
                        let (part, next) = rest.split_at(end);
                        let frame =
                            json!({"protocol":PROTOCOL, "type":"part", "id":id, "part":part});
                        write_frame(&mut input, serde_json::to_vec(&frame)?).await?;
                        rest = next;
                    }
                    if routing.pending(id) {
                        let frame = json!({"protocol":PROTOCOL, "type":"request", "id":id, "operation":operation});
                        write_frame(&mut input, serde_json::to_vec(&frame)?).await?;
                    }
                }
            }
        }
    }
    input.shutdown().await
}

async fn write_frame(input: &mut ChildStdin, mut frame: Vec<u8>) -> io::Result<()> {
    if frame.len() >= MESSAGE_LIMIT {
        return Err(io::Error::other(
            "shared Cordis request frame exceeds 8 MiB",
        ));
    }
    frame.push(b'\n');
    input.write_all(&frame).await
}

async fn read_loop(output: ChildStdout, routing: &Routing) -> io::Result<()> {
    let mut output = BufReader::new(output);
    let mut bytes = Vec::new();
    loop {
        let available = output.fill_buf().await?;
        if available.is_empty() {
            return Err(io::Error::other("shared Cordis output closed"));
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        let take = end.map_or(available.len(), |end| end + 1);
        if bytes.len() + take > MESSAGE_LIMIT {
            return Err(io::Error::other("shared Cordis reply frame exceeds 8 MiB"));
        }
        bytes.extend_from_slice(&available[..take]);
        output.consume(take);
        if end.is_none() {
            continue;
        }
        let frame: Incoming = serde_json::from_slice(&bytes)?;
        let state = routing.inner.lock().unwrap();
        if frame.protocol != PROTOCOL || frame.id == 0 || frame.id > state.last_id {
            return Err(io::Error::other(
                "shared Cordis reply protocol or id does not match",
            ));
        }
        if let Some(receiver) = state.requests.get(&frame.id) {
            let _ = receiver.send(frame.body);
        }
        bytes.clear();
    }
}
