use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::value::to_raw_value;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

const VERSION: u64 = 1;
pub(crate) const MESSAGE_LIMIT: usize = 8 * 1024 * 1024;
pub(crate) const PAYLOAD_CHUNK: usize = 512 * 1024;
const NODE_SOURCE: &str = concat!(
    include_str!("executor.mjs"),
    "\n",
    include_str!("executor-protocol.mjs")
);

pub(crate) type Callback<'a> = dyn FnMut(&str, Value) -> io::Result<Value> + Send + 'a;

/// Owns one lazily started Node process for the compatibility tools of a turn.
pub struct ToolWorker {
    installation: PathBuf,
    timeout: Duration,
    title_key_env: Option<String>,
    current: Mutex<Option<Arc<Executor>>>,
}

impl ToolWorker {
    pub fn new(installation: &Path, timeout: Duration) -> Self {
        Self {
            installation: installation.into(),
            timeout,
            title_key_env: None,
            current: Mutex::new(None),
        }
    }

    pub(crate) fn for_title_provider(
        installation: &Path,
        timeout: Duration,
        api_key_env: &str,
    ) -> Self {
        Self {
            title_key_env: Some(api_key_env.to_owned()),
            ..Self::new(installation, timeout)
        }
    }

    pub fn installation(&self) -> &Path {
        &self.installation
    }

    pub(crate) fn has_worker(&self) -> bool {
        self.current
            .try_lock()
            .map_or(true, |current| current.is_some())
    }

    pub(crate) async fn connect(&self) -> io::Result<Arc<Executor>> {
        self.connect_with_dependencies(&[]).await
    }

    pub(crate) async fn connect_with_dependencies(
        &self,
        dependencies: &[&str],
    ) -> io::Result<Arc<Executor>> {
        let mut current = self.current.lock().await;
        if let Some(executor) = current.as_ref()
            && executor.is_alive().await
        {
            if !dependencies.is_empty()
                && let Err(error) = executor
                    .request("load-dependencies", json!({"services": dependencies}))
                    .await
            {
                executor.stop().await;
                *current = None;
                return Err(error);
            }
            return Ok(executor.clone());
        }
        let hello = if dependencies.is_empty() {
            Value::Null
        } else {
            json!({"services": dependencies})
        };
        let mut command = node_command(NODE_SOURCE);
        if let Some(api_key_env) = &self.title_key_env {
            for name in [api_key_env.as_str(), "DEEPSEEK_BASE_URL"] {
                if let Some(value) = env::var_os(name) {
                    command.env(name, value);
                }
            }
        }
        let executor = Arc::new(
            Executor::open_with_hello(command, &self.installation, self.timeout, hello, &[])
                .await?,
        );
        *current = Some(executor.clone());
        Ok(executor)
    }

    pub async fn shutdown(&self) {
        if let Some(executor) = self.current.lock().await.take() {
            executor.stop().await;
        }
    }
}

pub(crate) struct Executor {
    link: Mutex<Option<Link>>,
    timeout: Duration,
    pid: u32,
}

impl Executor {
    pub(crate) async fn open_model_source(
        source: &str,
        installation: &Path,
        home: Option<&Path>,
        credential: Option<&std::ffi::OsStr>,
        args: Value,
    ) -> io::Result<Self> {
        let mut command = node_command(source);
        if let Some(key) = credential {
            command.env("DSHR_MODEL_CREDENTIAL", key);
        }
        let environment: Vec<_> = home.into_iter().map(|path| ("DSH_HOME", path)).collect();
        Self::open_with_hello(
            command,
            installation,
            Duration::from_secs(10),
            args,
            &environment,
        )
        .await
    }

    pub(crate) async fn open_source(
        source: &str,
        installation: &Path,
        operation_timeout: Duration,
    ) -> io::Result<Self> {
        Self::open_with_hello(
            node_command(source),
            installation,
            operation_timeout,
            Value::Null,
            &[],
        )
        .await
    }

    pub(crate) async fn open_source_with_env(
        source: &str,
        installation: &Path,
        operation_timeout: Duration,
        environment: &[(&str, &Path)],
    ) -> io::Result<Self> {
        Self::open_with_hello(
            node_command(source),
            installation,
            operation_timeout,
            Value::Null,
            environment,
        )
        .await
    }

    pub(crate) async fn open_profile_source(
        source: &str,
        installation: &Path,
        operation_timeout: Duration,
        environment: &[(&str, &Path)],
    ) -> io::Result<Self> {
        Self::open_with_hello(
            node_command_with_flags(source, &["--expose-internals"]),
            installation,
            operation_timeout,
            Value::Null,
            environment,
        )
        .await
    }

    async fn open_with_hello(
        mut command: Command,
        installation: &Path,
        operation_timeout: Duration,
        args: Value,
        environment: &[(&str, &Path)],
    ) -> io::Result<Self> {
        command
            .arg(std::path::absolute(installation)?)
            .envs(environment.iter().copied());
        let executor = Self::spawn(command, operation_timeout)?;
        match executor.request("hello", args).await {
            Ok(hello)
                if hello["dsh"] == crate::profile::DSH_VERSION && hello["cordis"] == "4.1.0" =>
            {
                Ok(executor)
            }
            Ok(_) => {
                executor.stop().await;
                Err(io::Error::other(
                    "Node executor disagrees with the pinned DSH release",
                ))
            }
            Err(error) => {
                executor.stop().await;
                Err(error)
            }
        }
    }

    fn spawn(mut command: Command, operation_timeout: Duration) -> io::Result<Self> {
        let mut child = with_process_spawn(|| command.spawn())?;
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
        Ok(Self {
            pid,
            timeout: operation_timeout,
            link: Mutex::new(Some(Link {
                child,
                input,
                output: BufReader::new(output),
                last_id: 0,
                counters: (env::var_os("DSHR_BENCH_IPC").as_deref() == Some("1".as_ref()))
                    .then(IpcCounters::default),
            })),
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) async fn is_alive(&self) -> bool {
        let mut slot = self.link.lock().await;
        if let Some(link) = slot.as_mut()
            && matches!(link.child.try_wait(), Ok(None))
        {
            return true;
        }
        *slot = None;
        false
    }

    pub(crate) async fn request(&self, operation: &str, args: Value) -> io::Result<Value> {
        self.request_inner(operation, args, None, false, self.timeout)
            .await
    }

    pub(crate) async fn request_payload(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<Value> {
        self.request_inner(operation, args, callback, true, self.timeout)
            .await
    }

    pub(crate) async fn request_payload_with_timeout(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
        deadline: Duration,
    ) -> io::Result<Value> {
        self.request_inner(operation, args, callback, true, deadline)
            .await
    }

    pub(crate) async fn request_paged(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<Value> {
        let page = self.request_payload(operation, args, callback).await?;
        self.collect_pages(page, "response-next").await
    }

    pub(crate) async fn request_adapter(
        &self,
        operation: &str,
        next: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
        deadline: Duration,
    ) -> io::Result<Value> {
        let page = self
            .request_inner(operation, args, callback, true, deadline)
            .await?;
        self.collect_pages(page, next).await
    }

    async fn collect_pages(&self, mut page: Value, next_operation: &str) -> io::Result<Value> {
        let mut response = String::new();
        loop {
            response.push_str(page["part"].as_str().ok_or_else(malformed_page)?);
            match page["more"].as_bool() {
                Some(false) => return serde_json::from_str(&response).map_err(io::Error::from),
                Some(true) => page = self.request(next_operation, Value::Null).await?,
                None => return Err(malformed_page()),
            }
        }
    }

    async fn request_inner(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
        chunked: bool,
        deadline: Duration,
    ) -> io::Result<Value> {
        let mut slot = self.link.lock().await;
        // Taking ownership makes an abandoned in-flight call close its process. A subsequent
        // call cannot accidentally consume the abandoned call's reply.
        let mut link = slot.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "Node executor is unavailable")
        })?;
        let result = timeout(deadline, async {
            if chunked {
                link.exchange_payload(operation, args, callback).await
            } else {
                link.exchange(operation, args, callback).await
            }
        })
        .await;
        match result {
            Ok(Ok(reply)) => {
                *slot = Some(link);
                reply
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Node executor timed out during {operation}"),
            )),
        }
    }

    pub(crate) async fn stop(&self) {
        let link = self.link.lock().await.take();
        if let Some(mut link) = link {
            drop(link.input);
            // EOF gives Cordis a chance to dispose. Killing is the bounded fallback.
            if !matches!(timeout(self.timeout, link.child.wait()).await, Ok(Ok(_))) {
                let _ = link.child.kill().await;
            }
        }
    }
}

fn malformed_page() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed DSH response page")
}

fn node_command(source: &str) -> Command {
    node_command_with_flags(source, &[])
}

pub(crate) fn node_command_with_flags(source: &str, flags: &[&str]) -> Command {
    let mut command = Command::new("node");
    command
        .args(flags)
        .args(["--input-type=module", "-e", source, "--"])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    command.envs(tool_worker_environment());
    command
}

pub fn tool_worker_environment() -> impl Iterator<Item = (&'static str, std::ffi::OsString)> {
    [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
    ]
    .into_iter()
    .filter_map(|name| env::var_os(name).map(|value| (name, value)))
}

pub fn with_process_spawn<T>(spawn: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    // Coordinate with the Windows Job launcher while its stream handles are inheritable.
    // Hold this only during process creation and temporary handle cleanup.
    #[cfg(windows)]
    let _handles = {
        static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        SPAWN
            .lock()
            .map_err(|_| io::Error::other("Windows process launch lock poisoned"))?
    };
    spawn()
}

struct Link {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last_id: u64,
    counters: Option<IpcCounters>,
}

#[derive(Serialize)]
struct RequestFrame<'a, T> {
    protocol: u64,
    id: u64,
    operation: &'a str,
    args: &'a T,
}

#[derive(Default)]
struct IpcCounters {
    sent: usize,
    received: usize,
    sent_frames: usize,
    received_frames: usize,
}

impl Drop for IpcCounters {
    fn drop(&mut self) {
        use std::io::Write as _;
        let _ = writeln!(
            io::stderr().lock(),
            "DSHR_NODE_IPC {}",
            json!({
                "sentBytes": self.sent, "receivedBytes": self.received,
                "sentFrames": self.sent_frames, "receivedFrames": self.received_frames,
            })
        );
    }
}

impl Link {
    async fn exchange_payload(
        &mut self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<io::Result<Value>> {
        let encoded = to_raw_value(&args)?;
        drop(args);
        if encoded.get().len() < MESSAGE_LIMIT {
            let request = self.encode_request(operation, &encoded)?;
            if request.len() < MESSAGE_LIMIT {
                drop(encoded);
                return self.exchange_frame(operation, request, callback).await;
            }
        }
        let mut remaining = encoded.get();
        while !remaining.is_empty() {
            let mut end = remaining.len().min(PAYLOAD_CHUNK);
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (part, rest) = remaining.split_at(end);
            self.exchange("request-part", part, None).await??;
            remaining = rest;
        }
        self.exchange("request-commit", operation, callback).await
    }

    fn encode_request(&self, operation: &str, args: &impl Serialize) -> io::Result<Vec<u8>> {
        let id = self
            .last_id
            .checked_add(1)
            .filter(|id| *id < (1 << 53))
            .ok_or_else(|| io::Error::other("Node executor request ids exhausted"))?;
        Ok(serde_json::to_vec(&RequestFrame {
            protocol: VERSION,
            id,
            operation,
            args,
        })?)
    }

    async fn exchange(
        &mut self,
        operation: &str,
        args: impl Serialize,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<io::Result<Value>> {
        let request = self.encode_request(operation, &args)?;
        drop(args);
        if request.len() >= MESSAGE_LIMIT {
            return Ok(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Node executor request exceeds 8 MiB",
            )));
        }
        self.exchange_frame(operation, request, callback).await
    }

    // The outer result indicates transport integrity. The inner result is the executor's reply.
    async fn exchange_frame(
        &mut self,
        operation: &str,
        request: Vec<u8>,
        mut callback: Option<&mut Callback<'_>>,
    ) -> io::Result<io::Result<Value>> {
        self.last_id += 1;
        self.write_frame(request).await?;
        let mut callback_sequence = 0;
        let mut callback_failure = None;
        loop {
            let mut frame = self.read_frame().await?;
            if let Some(sequence) = frame.get("callback") {
                callback_sequence += 1;
                if sequence.as_u64() != Some(callback_sequence)
                    || frame.get("ok").is_some()
                    || callback_failure.is_some()
                {
                    return Err(io::Error::other(
                        "Node executor callback is out of sequence",
                    ));
                }
                let operation = frame["operation"].take();
                let operation = operation
                    .as_str()
                    .ok_or_else(|| io::Error::other("invalid callback operation"))?;
                let callback = callback
                    .as_deref_mut()
                    .ok_or_else(|| io::Error::other("unexpected Node executor callback"))?;
                let result = callback(operation, frame["args"].take());
                let mut receipt =
                    json!({"protocol": VERSION, "id": self.last_id, "callback": callback_sequence});
                match result {
                    Ok(value) => {
                        receipt["ok"] = json!(true);
                        receipt["result"] = value;
                    }
                    Err(error) => {
                        receipt["ok"] = json!(false);
                        receipt["error"] = json!(error.to_string());
                        callback_failure = Some(error);
                    }
                }
                self.write_frame(serde_json::to_vec(&receipt)?).await?;
            } else {
                let reply = decode_reply(operation, frame)?;
                return Ok(callback_failure.map_or(reply, Err));
            }
        }
    }

    async fn write_frame(&mut self, mut bytes: Vec<u8>) -> io::Result<()> {
        if bytes.len() >= MESSAGE_LIMIT {
            return Err(io::Error::other("Node executor frame exceeds 8 MiB"));
        }
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        if let Some(counters) = &mut self.counters {
            counters.sent += bytes.len();
            counters.sent_frames += 1;
        }
        self.input.flush().await
    }

    async fn read_frame(&mut self) -> io::Result<Value> {
        let mut response = Vec::new();
        loop {
            let available = self.output.fill_buf().await?;
            if available.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Node executor closed its reply channel",
                ));
            }
            let end = available.iter().position(|byte| *byte == b'\n');
            let take = end.map_or(available.len(), |index| index + 1);
            if response.len() + take > MESSAGE_LIMIT {
                return Err(io::Error::other("Node executor reply exceeds 8 MiB"));
            }
            response.extend_from_slice(&available[..take]);
            self.output.consume(take);
            if end.is_some() {
                break;
            }
        }
        if let Some(counters) = &mut self.counters {
            counters.received += response.len();
            counters.received_frames += 1;
        }
        let reply: Value = serde_json::from_slice(&response)?;
        if reply["id"] != self.last_id || reply["protocol"] != VERSION {
            return Err(io::Error::other(
                "Node executor reply protocol or id does not match",
            ));
        }
        Ok(reply)
    }
}

fn decode_reply(operation: &str, mut reply: Value) -> io::Result<io::Result<Value>> {
    match reply["ok"].as_bool() {
        Some(true) if reply.get("result").is_some() => Ok(Ok(reply["result"].take())),
        Some(false) => {
            let message = reply["error"]
                .as_str()
                .ok_or_else(|| io::Error::other("Node executor error reply is malformed"))?;
            let kind = match reply["errorCode"].as_str() {
                Some("SessionPersistenceNotFoundError" | "ENOENT") => io::ErrorKind::NotFound,
                Some("SessionAlreadyExistsError" | "EEXIST") => io::ErrorKind::AlreadyExists,
                Some("SessionAlreadyOwnedError" | "EBUSY") => io::ErrorKind::WouldBlock,
                Some("SessionFormatUnsupportedError") => io::ErrorKind::Unsupported,
                Some("SessionPersistenceCorruptionError") => io::ErrorKind::InvalidData,
                Some("SessionHandleClosedError") => io::ErrorKind::NotConnected,
                _ => io::ErrorKind::Other,
            };
            Ok(Err(io::Error::new(
                kind,
                format!("Node executor {operation}: {message}"),
            )))
        }
        _ => Err(io::Error::other("Node executor reply is malformed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATE_REPLY: &str = r#"
        import { createInterface } from 'node:readline';
        import { setTimeout } from 'node:timers/promises';
        for await (const line of createInterface({ input: process.stdin })) {
          const { id, protocol, operation } = JSON.parse(line);
          if (operation === 'wait') await setTimeout(10_000);
          process.stdout.write(JSON.stringify({ id, protocol, ok: true, result: operation }) + '\n');
        }
    "#;

    const CHECKPOINT_REPLY: &str = r#"
        import { createInterface } from 'node:readline';
        const input = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
        const send = value => process.stdout.write(JSON.stringify(value) + '\n');
        for (;;) {
          const request = await input.next();
          if (request.done) break;
          const { id, protocol, operation } = JSON.parse(request.value);
          const envelope = { id, protocol };
          if (operation === 'ping') {
            send({ ...envelope, ok: true, result: 'pong' });
            continue;
          }
          const frame = { ...envelope, callback: 1, operation: 'session/flush', args: { startSeq: 7 } };
          send(frame);
          const answer = await input.next();
          if (answer.done) break;
          const ack = JSON.parse(answer.value);
          if (ack.id !== id || ack.callback !== 1 || ack.protocol !== protocol) throw Error('bad acknowledgement');
          if (operation === 'replayed') {
            send(frame);
          } else {
            send({ ...envelope, ok: true, result: ack.result ?? 'ignored failure' });
          }
        }
    "#;

    const UNICODE_PAYLOAD_REPLY: &str = concat!(
        include_str!("executor-protocol.mjs"),
        r#"
        const marker = '汉😀' + String.fromCodePoint(0x2028, 0x2029, 10, 92, 34);
        await serveExecutor(async (operation, args, callHost) => {
          if (operation === 'ping') return 'pong';
          if (operation !== 'check' || args.text !== marker.repeat(args.repeats)) {
            throw Error('large request changed in transit');
          }
          return await callHost('confirmed', { repeats: args.repeats });
        }, async () => {});
        "#,
    );

    const CONCURRENT_CALLBACK_REPLY: &str = concat!(
        include_str!("executor-protocol.mjs"),
        r#"
        let previous;
        await serveExecutor(async (operation, args, callHost) => {
          if (operation === 'check') {
            previous = callHost;
            return Promise.all([callHost('first', 1), callHost('second', 2)]);
          }
          if (operation === 'late') {
            return previous('expired', null).catch(error => error.message);
          }
          throw Error('unexpected test operation');
        }, async () => {});
        "#,
    );

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn concurrent_callbacks_are_serial_and_expire_with_their_request() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let executor = Executor::spawn(
                node_command(CONCURRENT_CALLBACK_REPLY),
                Duration::from_secs(3),
            )
            .unwrap();
            let mut received = Vec::new();
            let mut callback = |method: &str, value: Value| {
                received.push(method.to_owned());
                Ok(value)
            };
            assert_eq!(
                executor
                    .request_payload("check", Value::Null, Some(&mut callback))
                    .await
                    .unwrap(),
                json!([1, 2]),
            );
            assert_eq!(received, ["first", "second"]);
            assert_eq!(
                executor.request("late", Value::Null).await.unwrap(),
                "executor callback is outside its active request",
            );
            executor.stop().await;
        });
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn unicode_payload_round_trips_on_both_sides_of_the_frame_limit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let executor =
                Executor::spawn(node_command(UNICODE_PAYLOAD_REPLY), Duration::from_secs(10))
                    .unwrap();
            let marker = "汉😀\u{2028}\u{2029}\n\\\"";
            for target in [PAYLOAD_CHUNK, MESSAGE_LIMIT] {
                let repeats = target / marker.len() + 1;
                let args = json!({"text": marker.repeat(repeats), "repeats": repeats});
                let previous = executor.link.lock().await.as_ref().unwrap().last_id;
                let mut called = false;
                let reply = executor
                    .request_payload(
                        "check",
                        args,
                        Some(&mut |method, value| {
                            assert_eq!(method, "confirmed");
                            assert_eq!(value, json!({"repeats": repeats}));
                            assert!(!called);
                            called = true;
                            Ok(json!({"accepted": true}))
                        }),
                    )
                    .await
                    .unwrap();
                assert!(called);
                assert_eq!(reply, json!({"accepted": true}));
                let sent = executor.link.lock().await.as_ref().unwrap().last_id - previous;
                if target == MESSAGE_LIMIT {
                    assert!(sent > 1);
                } else {
                    assert_eq!(sent, 1);
                }
            }
            let error = executor
                .request("check", Value::String("a".repeat(MESSAGE_LIMIT)))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(executor.request("ping", Value::Null).await.unwrap(), "pong");
            executor.stop().await;
        });
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn checkpoint_receipts_scope_durability_and_reject_replay() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let open =
                || Executor::spawn(node_command(CHECKPOINT_REPLY), Duration::from_secs(3)).unwrap();
            let executor = open();
            let mut calls = 0;
            let mut commit = |name: &str, args: Value| {
                calls += 1;
                assert_eq!(name, "session/flush");
                assert_eq!(args["startSeq"], 7);
                Ok(json!({"nextSeq": 8}))
            };
            let ok = executor
                .request_payload("persist", Value::Null, Some(&mut commit))
                .await
                .unwrap();
            assert_eq!(ok, json!({"nextSeq": 8}));

            let mut reject = |_: &str, _: Value| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "durability failure",
                ))
            };
            let failure = executor
                .request_payload("reject", Value::Null, Some(&mut reject))
                .await
                .unwrap_err();
            assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(executor.request("ping", Value::Null).await.unwrap(), "pong");

            let failure = executor
                .request_payload("replayed", Value::Null, Some(&mut commit))
                .await
                .unwrap_err();
            assert!(failure.to_string().contains("out of sequence"));
            assert_eq!(calls, 2);
            assert!(!executor.is_alive().await);

            let unscoped = open();
            assert!(
                unscoped
                    .request("persist", Value::Null)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("unexpected Node executor callback")
            );
            assert!(!unscoped.is_alive().await);
        });
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn timeout_and_cancellation_retire_the_executor() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            for cancel in [false, true] {
                let executor =
                    Executor::spawn(node_command(LATE_REPLY), Duration::from_secs(1)).unwrap();
                assert_eq!(executor.request("ping", Value::Null).await.unwrap(), "ping");
                if cancel {
                    assert!(
                        timeout(
                            Duration::from_millis(140),
                            executor.request("wait", Value::Null)
                        )
                        .await
                        .is_err()
                    );
                } else {
                    assert_eq!(
                        executor
                            .request("wait", Value::Null)
                            .await
                            .unwrap_err()
                            .kind(),
                        io::ErrorKind::TimedOut
                    );
                }
                assert!(!executor.is_alive().await);
                assert_eq!(
                    executor
                        .request("ping", Value::Null)
                        .await
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::NotConnected
                );
            }
        });
    }
}
