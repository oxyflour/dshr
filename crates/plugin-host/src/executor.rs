use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Serialize;
use serde_json::value::to_raw_value;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

#[path = "executor-mux.rs"]
mod mux;

const VERSION: u64 = 1;
pub(crate) const MESSAGE_LIMIT: usize = 8 * 1024 * 1024;
pub(crate) const PAYLOAD_CHUNK: usize = 512 * 1024;
const NODE_SOURCE: &str = concat!(
    include_str!("fetch-audit.mjs"),
    "\n",
    include_str!("session-routes.mjs"),
    "\n",
    include_str!("scoped-tools.mjs"),
    "\n",
    include_str!("call-frame.mjs"),
    "\n",
    include_str!("executor.mjs"),
    "\n",
    include_str!("executor-protocol.mjs"),
    "\n",
    include_str!("executor-mux.mjs")
);

pub(crate) type Callback<'a> = dyn FnMut(&str, Value) -> io::Result<Value> + Send + 'a;

/// Owns one lazily started, multiplexed Node process for compatibility tools.
pub struct ToolWorker {
    installation: PathBuf,
    desktop: Option<PathBuf>,
    shared_home: Option<(crate::PluginRuntime, PathBuf)>,
    timeout: Duration,
    title_key_env: Option<String>,
    managed_title_key: Option<String>,
    current: Mutex<Option<Arc<Executor>>>,
}

impl ToolWorker {
    pub fn new(installation: &Path, timeout: Duration) -> Self {
        Self {
            installation: installation.into(),
            desktop: None,
            shared_home: None,
            timeout,
            title_key_env: None,
            managed_title_key: None,
            current: Mutex::new(None),
        }
    }

    pub fn for_desktop(executable: &Path, timeout: Duration) -> io::Result<Self> {
        let installation = desktop_installation(executable)?;
        Ok(Self {
            desktop: Some(executable.into()),
            ..Self::new(&installation, timeout)
        })
    }

    /// One isolated tool scope on the application's shared Cordis runtime.
    /// The home here is the official profile home, not the session store.
    pub fn for_desktop_scope(
        owner: crate::PluginRuntime,
        executable: &Path,
        home: &Path,
        timeout: Duration,
    ) -> io::Result<Self> {
        Ok(Self {
            shared_home: Some((owner, home.to_owned())),
            ..Self::for_desktop(executable, timeout)?
        })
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

    pub(crate) fn for_desktop_title_provider(
        executable: &Path,
        timeout: Duration,
        api_key_env: &str,
        key: Option<String>,
    ) -> io::Result<Self> {
        Ok(Self {
            title_key_env: Some(api_key_env.to_owned()),
            managed_title_key: key,
            ..Self::for_desktop(executable, timeout)?
        })
    }

    pub fn installation(&self) -> &Path {
        &self.installation
    }

    pub fn uses_desktop_runtime(&self) -> bool {
        self.desktop.is_some()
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
        if self.shared_home.is_some() && !dependencies.is_empty() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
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
        if let (Some(executable), Some((owner, home))) = (&self.desktop, &self.shared_home) {
            let scope = scope::Scope::open(owner.clone(), executable, home).await?;
            let executor = Arc::new(Executor {
                pid: scope.pid()?,
                connection: Connection::Scope(scope),
                timeout: self.timeout,
            });
            *current = Some(executor.clone());
            return Ok(executor);
        }
        let hello = if dependencies.is_empty() {
            Value::Null
        } else {
            json!({"services": dependencies})
        };
        let mut command = self.desktop.as_deref().map_or_else(
            || node_command(NODE_SOURCE),
            |executable| desktop_node_command(executable, NODE_SOURCE),
        );
        if let Some(api_key_env) = &self.title_key_env {
            for name in [api_key_env.as_str(), "DEEPSEEK_BASE_URL"] {
                if let Some(value) = env::var_os(name) {
                    command.env(name, value);
                }
            }
            if let Some(key) = &self.managed_title_key {
                command.env(api_key_env, key);
            }
        }
        let executor = Arc::new(
            Executor::open_with_hello(command, &self.installation, self.timeout, hello, &[], true)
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
    connection: Connection,
    timeout: Duration,
    pid: u32,
}

#[path = "executor-scope.rs"]
mod scope;

enum Connection {
    Scope(scope::Scope),
    Serial(Box<Mutex<Option<Link>>>),
    Multiplexed(mux::Transport),
}

#[derive(Clone, Copy)]
enum RequestEncoding<'a> {
    Inline,
    Payload,
    Paged(&'a str),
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
            true,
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
            false,
        )
        .await
    }

    pub(crate) async fn open_desktop_source(
        source: &str,
        executable: &Path,
        operation_timeout: Duration,
    ) -> io::Result<Self> {
        let installation = desktop_installation(executable)?;
        let command = desktop_node_command(executable, source);
        Self::open_with_hello(
            command,
            &installation,
            operation_timeout,
            Value::Null,
            &[],
            false,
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
            false,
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
            false,
        )
        .await
    }

    async fn open_with_hello(
        mut command: Command,
        installation: &Path,
        operation_timeout: Duration,
        args: Value,
        environment: &[(&str, &Path)],
        multiplexed: bool,
    ) -> io::Result<Self> {
        command
            .arg(std::path::absolute(installation)?)
            .envs(environment.iter().copied());
        let executor = if multiplexed {
            Self::spawn_mux(command, operation_timeout)?
        } else {
            Self::spawn(command, operation_timeout)?
        };
        match executor.request("hello", args).await {
            Ok(hello) if crate::profile::supported_pair(&hello) => Ok(executor),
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
            connection: Connection::Serial(Box::new(Mutex::new(Some(Link {
                child,
                input,
                output: BufReader::new(output),
                last_id: 0,
                counters: (env::var_os("DSHR_BENCH_IPC").as_deref() == Some("1".as_ref()))
                    .then(IpcCounters::default),
            })))),
        })
    }

    fn spawn_mux(mut command: Command, timeout: Duration) -> io::Result<Self> {
        command.env("DSHR_IPC_MUX", "1");
        let (pid, transport) = mux::Transport::spawn(command)?;
        Ok(Self {
            pid,
            timeout,
            connection: Connection::Multiplexed(transport),
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) async fn is_alive(&self) -> bool {
        let link = match &self.connection {
            Connection::Scope(scope) => return scope.is_alive(),
            Connection::Serial(link) => link,
            Connection::Multiplexed(transport) => return transport.is_alive(),
        };
        let Ok(mut slot) = link.try_lock() else {
            return true;
        };
        if let Some(link) = slot.as_mut()
            && matches!(link.child.try_wait(), Ok(None))
        {
            return true;
        }
        *slot = None;
        false
    }

    pub(crate) async fn request(&self, operation: &str, args: Value) -> io::Result<Value> {
        self.request_inner::<Callback<'_>>(
            operation,
            args,
            None,
            RequestEncoding::Inline,
            Some(self.timeout),
        )
        .await
    }

    pub(crate) async fn request_payload(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<Value> {
        self.request_payload_with_timeout(operation, args, callback, self.timeout)
            .await
    }

    pub(crate) async fn request_payload_with_timeout(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
        deadline: Duration,
    ) -> io::Result<Value> {
        self.request_inner(
            operation,
            args,
            callback,
            RequestEncoding::Payload,
            Some(deadline),
        )
        .await
    }

    pub(crate) async fn request_on_caller(
        &self,
        operation: &str,
        args: Value,
        callback: &mut impl FnMut(&str, Value) -> io::Result<Value>,
        deadline: Option<Duration>,
    ) -> io::Result<Value> {
        self.request_inner(
            operation,
            args,
            Some(callback),
            RequestEncoding::Payload,
            deadline,
        )
        .await
    }

    pub(crate) async fn request_paged(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
    ) -> io::Result<Value> {
        self.request_adapter(operation, "response-next", args, callback, self.timeout)
            .await
    }

    pub(crate) async fn request_adapter(
        &self,
        operation: &str,
        next: &str,
        args: Value,
        callback: Option<&mut Callback<'_>>,
        deadline: Duration,
    ) -> io::Result<Value> {
        self.request_inner(
            operation,
            args,
            callback,
            RequestEncoding::Paged(next),
            Some(deadline),
        )
        .await
    }

    async fn request_inner<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &self,
        operation: &str,
        args: Value,
        callback: Option<&mut C>,
        encoding: RequestEncoding<'_>,
        deadline: Option<Duration>,
    ) -> io::Result<Value> {
        let request = async {
            let serial = match &self.connection {
                Connection::Scope(scope) => {
                    return scope.request(operation, args, callback, encoding).await;
                }
                Connection::Serial(serial) => serial,
                Connection::Multiplexed(transport) => {
                    return transport.request(operation, args, callback, encoding).await;
                }
            };
            let mut slot = serial.lock().await;
            // A queued timeout leaves the worker alone. Once a request owns
            // the link, abandoning it must retire the worker and its replies.
            let mut link = slot.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "Node executor is unavailable")
            })?;
            let reply = match encoding {
                RequestEncoding::Inline => link.exchange(operation, args, callback).await?,
                _ => link.exchange_payload(operation, args, callback).await?,
            };
            let reply = match (encoding, reply) {
                (RequestEncoding::Paged(next), Ok(page)) => link.collect_pages(page, next).await?,
                (_, reply) => reply,
            };
            *slot = Some(link);
            reply
        };
        match deadline {
            Some(deadline) => timeout(deadline, request).await.map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Node executor timed out during {operation}"),
                )
            })?,
            None => request.await,
        }
    }

    pub(crate) async fn stop(&self) {
        let serial = match &self.connection {
            Connection::Scope(scope) => return scope.close().await,
            Connection::Serial(serial) => serial,
            Connection::Multiplexed(transport) => return transport.stop().await,
        };
        let link = serial.lock().await.take();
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

static EMBEDDED_NODE_WORKER: OnceLock<PathBuf> = OnceLock::new();

pub fn register_embedded_node_worker(exe: PathBuf) {
    let _ = EMBEDDED_NODE_WORKER.set(exe);
}

pub(crate) fn embedded_node_worker() -> Option<PathBuf> {
    if let Some(exe) = EMBEDDED_NODE_WORKER.get() {
        return has_libnode(exe).then(|| exe.clone());
    }
    let exe = env::current_exe().ok()?;
    if exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("dshr.exe"))
        && has_libnode(&exe)
    {
        return Some(exe);
    }
    #[cfg(any(test, debug_assertions))]
    {
        let parent = exe.parent()?;
        if parent
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("deps"))
        {
            let candidate = parent.parent()?.join("dshr.exe");
            if candidate.is_file() && has_libnode(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn has_libnode(exe: &Path) -> bool {
    exe.parent()
        .is_some_and(|dir| dir.join("libnode.dll").is_file())
}

pub(crate) fn desktop_root(executable: &Path) -> io::Result<PathBuf> {
    if !executable.is_absolute() {
        return Err(io::Error::other(
            "expected the installed Desktop executable or app.asar path",
        ));
    }
    if executable
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("app.asar"))
    {
        executable
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| io::Error::other("invalid app.asar path"))
    } else {
        executable
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| io::Error::other("expected the installed Desktop executable path"))
    }
}

pub(crate) fn desktop_installation(executable: &Path) -> io::Result<PathBuf> {
    Ok(desktop_root(executable)?.join("resources/app.asar/dsh"))
}

pub(crate) fn desktop_node_command(executable: &Path, source: &str) -> Command {
    if let Some(worker) = embedded_node_worker() {
        let mut command = Command::new(worker);
        command.arg("--internal-node-worker");
        let mut command = configure_embedded_node_command(
            command,
            include_str!("asar-vfs.mjs"),
            source,
            &["--expose-internals"],
        );
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        return command;
    }
    let mut command =
        configure_node_command(Command::new(executable), source, &["--expose-internals"]);
    command.env("ELECTRON_RUN_AS_NODE", "1");
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

fn chunk_env_source(command: &mut Command, prefix: &str, source: &str) {
    let mut remaining = source;
    for index in 0.. {
        if remaining.is_empty() {
            break;
        }
        let mut end = remaining.len().min(16_000);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (part, rest) = remaining.split_at(end);
        command.env(format!("{prefix}{index}"), part);
        remaining = rest;
    }
}

fn configure_embedded_node_command(
    mut command: Command,
    vfs_source: &str,
    source: &str,
    flags: &[&str],
) -> Command {
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    command.envs(tool_worker_environment());
    const BOOTSTRAP: &str = r#"
const readChunks = prefix => {
  const parts = [];
  for (let i = 0; ; i++) {
    const key = prefix + i;
    if (!(key in process.env)) break;
    parts.push(process.env[key]);
    delete process.env[key];
  }
  return parts.join('');
};
const vfs = readChunks('DSHR_IPC_VFS_');
const src = readChunks('DSHR_IPC_SOURCE_');
await import('data:text/javascript;base64,' +
  Buffer.from(vfs + '\n//# sourceURL=dshr-asar-vfs.mjs').toString('base64'));
await import('data:text/javascript;base64,' +
  Buffer.from(src + '\n//# sourceURL=dshr-node-executor.mjs').toString('base64'));
"#;
    chunk_env_source(&mut command, "DSHR_IPC_VFS_", vfs_source);
    chunk_env_source(&mut command, "DSHR_IPC_SOURCE_", source);
    command
        .args(flags)
        .args(["--input-type=module", "-e", BOOTSTRAP, "--"]);
    command
}

pub(crate) fn node_command_with_flags(source: &str, flags: &[&str]) -> Command {
    configure_node_command(Command::new("node"), source, flags)
}

fn configure_node_command(mut command: Command, source: &str, flags: &[&str]) -> Command {
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    command.envs(tool_worker_environment());
    // The embedded bridge may exceed the Windows command-line limit. Hand
    // the larger source to a small ESM bootstrap and erase it before startup.
    const BOOTSTRAP: &str = r#"
const parts = [];
for (let i = 0; ; i++) {
  const key = 'DSHR_IPC_SOURCE_' + i;
  if (!(key in process.env)) break;
  parts.push(process.env[key]);
  delete process.env[key];
}
await import('data:text/javascript;base64,' +
  Buffer.from(parts.join('') + '\n//# sourceURL=dshr-node-executor.mjs').toString('base64'));
"#;
    let entry = if cfg!(windows) && source.len() > 25_000 {
        let mut remaining = source;
        for index in 0.. {
            if remaining.is_empty() {
                break;
            }
            let mut end = remaining.len().min(16_000);
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (part, rest) = remaining.split_at(end);
            command.env(format!("DSHR_IPC_SOURCE_{index}"), part);
            remaining = rest;
        }
        BOOTSTRAP
    } else {
        source
    };
    command
        .args(flags)
        .args(["--input-type=module", "-e", entry, "--"]);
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
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'a str>,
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
    async fn collect_pages(
        &mut self,
        mut page: Value,
        next: &str,
    ) -> io::Result<io::Result<Value>> {
        let mut response = String::new();
        loop {
            response.push_str(page["part"].as_str().ok_or_else(malformed_page)?);
            match page["more"].as_bool() {
                Some(false) => return Ok(serde_json::from_str(&response).map_err(io::Error::from)),
                Some(true) => {
                    page = match self
                        .exchange::<Callback<'_>>(next, Value::Null, None)
                        .await?
                    {
                        Ok(page) => page,
                        Err(error) => return Ok(Err(error)),
                    };
                }
                None => return Err(malformed_page()),
            }
        }
    }

    async fn exchange_payload<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &mut self,
        operation: &str,
        args: Value,
        callback: Option<&mut C>,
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
            self.exchange::<Callback<'_>>("request-part", part, None)
                .await??;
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
            next: None,
        })?)
    }

    async fn exchange<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &mut self,
        operation: &str,
        args: impl Serialize,
        callback: Option<&mut C>,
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
    async fn exchange_frame<C: FnMut(&str, Value) -> io::Result<Value> + ?Sized>(
        &mut self,
        operation: &str,
        request: Vec<u8>,
        mut callback: Option<&mut C>,
    ) -> io::Result<io::Result<Value>> {
        self.last_id += 1;
        self.write_frame(request).await?;
        let mut callback_sequence = 0;
        let mut callback_failure = None;
        loop {
            let mut frame = self.read_frame().await?;
            if let Some(sequence) = frame.get("callback") {
                callback_sequence += 1;
                if let Some(error) = callback_failure {
                    return Err(error);
                }
                if sequence.as_u64() != Some(callback_sequence) || frame.get("ok").is_some() {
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

    const QUEUE_REPLY: &str = concat!(
        include_str!("executor-protocol.mjs"),
        r#"
        import { setTimeout as sleep } from 'node:timers/promises';
        let page;
        await serveExecutor(async (operation, args, callHost) => {
          switch (operation) {
            case 'hold':
              await callHost('entered', null);
              await sleep(400);
              return 'finished';
            case 'start-pages':
              await callHost('entered', null);
              await sleep(50);
              page = '1]';
              return { part: '[', more: true };
            case 'next-page': {
              const part = page;
              page = undefined;
              return { part, more: false };
            }
            case 'short':
              if (page !== undefined) throw Error('a request interrupted an active response');
              return 'ready';
            default:
              throw Error(operation);
          }
        }, async () => {});
        "#,
    );

    const MUX_REPLY: &str = concat!(
        include_str!("executor-protocol.mjs"),
        include_str!("executor-mux.mjs"),
        r#"
        import { setTimeout as sleep } from 'node:timers/promises';
        let queuedRuns = 0;
        let page;
        await serveExecutor(async (operation, args, callHost, signal) => {
          switch (operation) {
            case 'pid': return process.pid;
            case 'queued': return ++queuedRuns;
            case 'queued-runs': return queuedRuns;
            case 'hold':
            case 'stuck':
              await callHost('entered', null);
              if (operation === 'stuck') await sleep(10000);
              else await sleep(400, undefined, { signal });
              return 'finished';
            case 'roundtrip': {
              const echoed = await callHost('echo', args);
              return { echoed, pid: process.pid };
            }
            case 'start-pages':
              await callHost('entered', null);
              await sleep(35);
              page = '1]';
              return { part: '[', more: true };
            case 'next-page': {
              const part = page;
              page = undefined;
              return { part, more: false };
            }
            default: throw Error(operation);
          }
        }, () => {}, operation => ['hold', 'stuck', 'queued', 'start-pages', 'next-page'].includes(operation)
          ? 'stateful' : operation);
        "#
    );

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn multiplexed_worker_bypasses_busy_lanes_and_cancels_queued_work() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let executor = Arc::new(
                Executor::spawn_mux(node_command(MUX_REPLY), Duration::from_secs(3)).unwrap(),
            );
            let pid = executor.request("pid", Value::Null).await.unwrap();
            assert_eq!(pid, executor.pid());
            let (signal, entered) = tokio::sync::oneshot::channel();
            let running = tokio::spawn({
                let executor = Arc::clone(&executor);
                async move {
                    let mut signal = Some(signal);
                    let mut started = |name: &str, _: Value| {
                        assert_eq!(name, "entered");
                        signal.take().unwrap().send(()).unwrap();
                        Ok(Value::Null)
                    };
                    executor
                        .request_payload("hold", Value::Null, Some(&mut started))
                        .await
                }
            });
            entered.await.unwrap();
            assert_eq!(executor.request("pid", Value::Null).await.unwrap(), pid);
            assert!(!running.is_finished());
            let queued_error = executor
                .request_payload_with_timeout(
                    "queued",
                    Value::Null,
                    None,
                    Duration::from_millis(20),
                )
                .await
                .unwrap_err();
            assert_eq!(queued_error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(running.await.unwrap().unwrap(), "finished");
            assert_eq!(
                executor.request("queued-runs", Value::Null).await.unwrap(),
                0
            );
            assert_eq!(executor.request("pid", Value::Null).await.unwrap(), pid);
            executor.stop().await;
        });
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn multiplexed_callbacks_pages_and_chunks_keep_request_identity() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let deadline = Duration::from_secs(5);
            let executor = Executor::spawn_mux(node_command(MUX_REPLY), deadline).unwrap();
            let mut saw_page_start = false;
            let mut relay = |operation: &str, _: Value| {
                assert_eq!(operation, "entered");
                saw_page_start = true;
                Ok(Value::Null)
            };
            let paged = executor.request_adapter(
                "start-pages",
                "next-page",
                Value::Null,
                Some(&mut relay),
                deadline,
            );
            let large = "汉😀\u{2028}\u{2029}\n".repeat(70_000);
            let mut check = |operation: &str, value: Value| {
                assert_eq!(operation, "echo");
                assert_eq!(value["text"], large);
                Ok(json!("identity preserved"))
            };
            let echoed =
                executor.request_payload("roundtrip", json!({"text":large}), Some(&mut check));
            let (paged, echoed) = tokio::join!(paged, echoed);
            assert!(saw_page_start);
            assert_eq!(paged.unwrap(), json!([1]));
            assert_eq!(
                echoed.unwrap(),
                json!({"echoed":"identity preserved","pid":executor.pid()})
            );
            executor.stop().await;
        });
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn multiplexed_cancel_and_stop_do_not_wait_for_an_unrelated_callers_lock() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let executor = Arc::new(
                Executor::spawn_mux(node_command(MUX_REPLY), Duration::from_secs(3)).unwrap(),
            );
            let pid = executor.request("pid", Value::Null).await.unwrap();
            for operation in ["hold", "stuck"] {
                let (send, entered) = tokio::sync::oneshot::channel();
                let pending = tokio::spawn({
                    let executor = Arc::clone(&executor);
                    async move {
                        let mut send = Some(send);
                        let mut relay = |method: &str, _: Value| {
                            assert_eq!(method, "entered");
                            send.take().unwrap().send(()).unwrap();
                            Ok(Value::Null)
                        };
                        executor
                            .request_on_caller(operation, Value::Null, &mut relay, None)
                            .await
                    }
                });
                entered.await.unwrap();
                if operation == "hold" {
                    pending.abort();
                    let _ = pending.await;
                    assert_eq!(executor.request("queued", Value::Null).await.unwrap(), 1);
                    assert_eq!(executor.request("pid", Value::Null).await.unwrap(), pid);
                } else {
                    timeout(Duration::from_secs(2), executor.stop())
                        .await
                        .unwrap();
                    assert!(pending.await.unwrap().is_err());
                    assert!(!executor.is_alive().await);
                }
            }
        });
    }

    #[test]
    #[ignore = "requires the locked official DSH Windows Desktop"]
    fn installed_desktop_title_and_web_share_the_multiplexed_worker() -> io::Result<()> {
        let desktop = std::env::var_os("DSHR_LOCKED_DESKTOP_TEST").ok_or_else(|| {
            io::Error::other("set DSHR_LOCKED_DESKTOP_TEST to the locked Desktop executable")
        })?;
        let make_runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
        };
        let worker = ToolWorker::for_desktop(Path::new(&desktop), Duration::from_secs(10))?;
        let opening = make_runtime()?;
        let executor = opening.block_on(worker.connect_with_dependencies(&[
            "sessions",
            "sessionProjections",
            "agents",
        ]))?;
        drop(opening);
        // The runtime that opens the worker is not responsible for pumping it.
        make_runtime()?.block_on(async {
            let activation = executor
                .request(
                    "activate",
                    json!({"config":{
                        "fallbackMaxWords": 5, "fallbackMaxBytes": 40, "maxTitleBytes": 80
                    }}),
                )
                .await?;
            let title = executor.request(
                "probe-title",
                json!({
                    "prompt": "A locked Cordis session title",
                    "generation": activation["generation"],
                }),
            );
            let html = worker.render_web_html(json!({
                "url":"https://example.invalid", "statusCode":200, "truncated":false,
                "body":"<main><h1>Multiplexed Web</h1></main>",
            }));
            let (title, html) = tokio::try_join!(title, html)?;
            assert_eq!(title["value"]["title"], "A locked Cordis session title");
            assert_eq!(title["requiresLiveObject"], true);
            assert!(
                html["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("Multiplexed Web")
            );
            assert_eq!(worker.connect().await?.pid(), executor.pid());
            worker.shutdown().await;
            Ok(())
        })
    }

    #[test]
    #[ignore = "starts Node; run with --include-ignored when validating compatibility"]
    fn pagination_keeps_the_connection_until_the_reply_is_complete() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let deadline = Duration::from_secs(3);
            let executor = Arc::new(Executor::spawn(node_command(QUEUE_REPLY), deadline).unwrap());
            let (signal, entered) = tokio::sync::oneshot::channel();
            let paged = tokio::spawn({
                let executor = Arc::clone(&executor);
                async move {
                    let mut signal = Some(signal);
                    let mut started = |name: &str, _: Value| {
                        assert_eq!(name, "entered");
                        signal.take().unwrap().send(()).unwrap();
                        Ok(Value::Null)
                    };
                    executor
                        .request_adapter(
                            "start-pages",
                            "next-page",
                            Value::Null,
                            Some(&mut started),
                            deadline,
                        )
                        .await
                }
            });
            entered.await.unwrap();
            assert_eq!(
                executor.request("short", Value::Null).await.unwrap(),
                "ready"
            );
            assert_eq!(paged.await.unwrap().unwrap(), json!([1]));
            executor.stop().await;
        });
    }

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
            let Connection::Serial(link) = &executor.connection else {
                unreachable!()
            };
            let marker = "汉😀\u{2028}\u{2029}\n\\\"";
            for target in [PAYLOAD_CHUNK, MESSAGE_LIMIT] {
                let repeats = target / marker.len() + 1;
                let args = json!({"text": marker.repeat(repeats), "repeats": repeats});
                let previous = link.lock().await.as_ref().unwrap().last_id;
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
                let sent = link.lock().await.as_ref().unwrap().last_id - previous;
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
