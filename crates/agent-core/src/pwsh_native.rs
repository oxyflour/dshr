use std::cell::RefCell;
use std::collections::{BTreeMap, btree_map::Entry};
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use dshr_agent_core::{Cancellation, SandboxMode, Session, ToolCall, ToolReply, new_id, win_file};
use dshr_plugin_host::tool_worker_environment;
use serde_json::{Value, json};

use crate::windows_job::JobProcess;
use crate::windows_shell_grant::WorkspaceWriteGrant;

const DEFAULT_TIMEOUT_MS: f64 = 120_000.0;
const MAX_TIMEOUT_MS: f64 = 600_000.0;
const OUTPUT_BYTES: usize = 64_000;
const SPILL_BYTES: usize = 64 * 1024 * 1024;
const ENCODING: &str = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false); ";
const DENIAL_SIGNATURES: [&str; 4] = [
    "access is denied",
    "access to the path",
    "permission denied",
    "operation not permitted",
];

pub(super) struct NativePwsh {
    managed_env: BTreeMap<String, String>,
    workspace_grants: Option<RefCell<BTreeMap<(String, PathBuf), WorkspaceWriteGrant>>>,
}

impl NativePwsh {
    pub(super) fn new(managed_env: BTreeMap<String, String>, workspace_write: bool) -> Self {
        Self {
            managed_env,
            workspace_grants: workspace_write.then(RefCell::default),
        }
    }

    pub(super) fn execute(
        &self,
        session: &Session,
        cwd: &Path,
        mode: SandboxMode,
        call: &ToolCall,
        cancel: &Cancellation,
    ) -> io::Result<Option<ToolReply>> {
        let write_grants = match mode {
            SandboxMode::ReadOnly => None,
            SandboxMode::WorkspaceWrite => match &self.workspace_grants {
                Some(grants) => Some(grants),
                None => return Ok(None),
            },
            SandboxMode::FullAccess => return Ok(None),
        };
        let input: Value = serde_json::from_str(&call.arguments)?;
        let Some(request) = Request::from_args(&input, cwd) else {
            return Ok(None);
        };
        let Some(program) = powershell().and_then(|path| path.into_os_string().into_string().ok())
        else {
            return Ok(None);
        };
        let Some(env) = self.environment(session) else {
            return Ok(None);
        };
        let Some(temp) = crate::shell_workspace::node_temp_root() else {
            return Ok(None);
        };
        if !temp.is_absolute() || !temp.is_dir() {
            return Ok(None);
        }
        let argv = vec![
            program,
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!("{ENCODING}{}", request.command),
        ];
        let deadline =
            Instant::now() + Duration::from_secs_f64(request.timeout_ms.floor().max(1.0) / 1000.0);
        cancel.check()?;
        let started = if let Some(grants) = write_grants {
            if !crate::shell_workspace::node_temp_root_allows_native_write() {
                return Ok(None);
            }
            let mut grants = grants.borrow_mut();
            let grant = match grants
                .entry((session.id().to_owned(), session.workspace().to_owned()))
            {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    match WorkspaceWriteGrant::prepare(session.workspace(), &temp) {
                        Ok(Some(grant)) => entry.insert(grant),
                        Ok(None) => return Ok(None),
                        Err(error) => {
                            return Ok(Some(ToolReply::failure(
                                format!(
                                    "sandbox-local: windows-acl sandbox preparation failed: {error}"
                                ),
                                "SandboxPreparationError",
                                "SANDBOX_PREPARATION_FAILED",
                            )));
                        }
                    }
                }
            };
            cancel.check()?;
            JobProcess::start_workspace_write(&argv, &request.workdir, grant, env)
        } else {
            JobProcess::start_read_only(&argv, &request.workdir, session.workspace(), &temp, &env)
        };
        let (job, stdout, stderr) = match started {
            Ok(started) => started,
            Err(error) => {
                return Ok(Some(sandbox_unavailable(
                    mode,
                    &format!("windows-acl-run: {error}"),
                )));
            }
        };
        if env::var_os("DSHR_BENCH_JOB").as_deref() == Some("1".as_ref()) {
            eprintln!("DSHR_NATIVE_JOB");
            eprintln!(
                "{}",
                if write_grants.is_some() {
                    "DSHR_NATIVE_WRITE_ACL"
                } else {
                    "DSHR_NATIVE_ACL"
                }
            );
        }
        if env::var_os("DSHR_BENCH_SHELL_STARTUP").as_deref() == Some("1".as_ref()) {
            eprintln!("DSHR_RUST_PWSH");
        }
        let temp = &temp;
        let result = thread::scope(move |threads| {
            let stdout = thread::Builder::new()
                .spawn_scoped(threads, move || Capture::read(stdout, temp, "stdout"))?;
            let stderr = thread::Builder::new()
                .spawn_scoped(threads, move || Capture::read(stderr, temp, "stderr"))?;
            let outcome = job.wait_shell(cancel, deadline)?;
            let join_error = |_| io::Error::other("PowerShell output reader failed");
            Ok::<_, io::Error>((
                outcome,
                stdout.join().map_err(join_error)??,
                stderr.join().map_err(join_error)??,
            ))
        });
        cancel.check()?;
        let ((exit, timed_out), stdout, stderr) = result?;
        let text = render(stdout, stderr, exit, timed_out, request.timeout_ms, mode);
        Ok(Some(ToolReply::text(
            text,
            Some(json!({"cwd": request.workdir})),
        )))
    }

    fn environment(&self, session: &Session) -> Option<BTreeMap<String, String>> {
        // The compatibility worker already uses this allowlist before the original
        // subprocess service scrubs its environment. Keep the Rust path equally scoped.
        let mut env = tool_worker_environment()
            .map(|(key, value)| Some((key.to_owned(), value.into_string().ok()?)))
            .collect::<Option<BTreeMap<_, _>>>()?;
        env.extend(self.managed_env.clone());
        env.extend([
            ("NO_COLOR".into(), "1".into()),
            ("PAGER".into(), "cat".into()),
            ("GIT_PAGER".into(), "cat".into()),
            ("DSH_SHELL".into(), "1".into()),
            ("DSH_SESSION_ID".into(), session.id().to_owned()),
        ]);
        if let Some(path) = on_path("node.exe").find(|path| executable(path))
            && let Ok(path) = path
                .canonicalize()
                .and_then(|path| win_file::unprefixed(&path))
            && let Some(display) = path.to_str()
        {
            env.insert("DSH_NODE_EXECUTABLE".into(), display.to_owned());
        }
        Some(env)
    }
}

struct Request<'a> {
    command: &'a str,
    workdir: String,
    timeout_ms: f64,
}

impl<'a> Request<'a> {
    fn from_args(args: &'a Value, cwd: &Path) -> Option<Self> {
        let args = args.as_object()?;
        if args.keys().any(|key| {
            !matches!(
                key.as_str(),
                "command" | "description" | "workdir" | "timeoutMs"
            )
        }) {
            return None;
        }
        let command = args.get("command")?.as_str()?;
        if !accepted_text(command) || !accepted_text(args.get("description")?.as_str()?) {
            return None;
        }
        let timeout_ms = match args.get("timeoutMs") {
            Some(timeout) => timeout
                .as_f64()
                .filter(|value| *value > 0.0)?
                .min(MAX_TIMEOUT_MS),
            None => DEFAULT_TIMEOUT_MS,
        };
        let directory = match args.get("workdir") {
            Some(path) => {
                let path = path.as_str().filter(|path| !path.contains('\0'))?;
                let path = Path::new(path);
                if path.is_absolute() {
                    path.to_owned()
                } else {
                    win_file::resolve_file_path(cwd, path).ok()?
                }
            }
            None => cwd.to_owned(),
        };
        if !directory.is_absolute() || !directory.is_dir() {
            return None;
        }
        Some(Self {
            command,
            workdir: directory.into_os_string().into_string().ok()?,
            timeout_ms,
        })
    }
}

fn accepted_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn powershell() -> Option<PathBuf> {
    let system_root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let legacy = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    [PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe")]
        .into_iter()
        .chain(on_path("pwsh.exe"))
        .chain([legacy])
        .find(|path| executable(path))
        .filter(|path| path.is_absolute())
}

fn on_path(program: &str) -> impl Iterator<Item = PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .map(|root| root.join(program))
        .collect::<Vec<_>>()
        .into_iter()
}

fn executable(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file() || metadata.is_symlink())
}

fn sandbox_unavailable(mode: SandboxMode, detail: &str) -> ToolReply {
    ToolReply::failure(
        format!(
            "sandbox mode \"{}\" is requested but no sandbox backend is usable on this host; refusing to run the command unconfined. Install bubblewrap or run a Landlock-enforcing kernel (Linux), ensure sandbox-exec is usable (macOS), or ensure the ACL restricted-token runner can start (Windows) — otherwise switch the consumer to danger-full-access. Runner failure: {detail}",
            mode.name()
        ),
        "SandboxUnavailableError",
        "SANDBOX_UNAVAILABLE",
    )
}

struct Capture {
    tail: Vec<u8>,
    total: usize,
    spill: Option<Spill>,
}

impl Capture {
    fn read(mut reader: impl Read, temp: &Path, channel: &str) -> io::Result<Self> {
        let mut capture = Self {
            tail: Vec::new(),
            total: 0,
            spill: None,
        };
        let mut spill_available = true;
        let mut buffer = [0; 16 * 1024];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                return Ok(capture);
            }
            let chunk = &buffer[..count];
            capture.total = capture.total.saturating_add(count);
            if spill_available
                && capture.total > OUTPUT_BYTES
                && (capture.total > SPILL_BYTES
                    || capture.append_spill(temp, channel, chunk).is_err())
            {
                capture.spill = None;
                spill_available = false;
            }
            let excess = (capture.tail.len() + count).saturating_sub(OUTPUT_BYTES);
            capture.tail.drain(..excess);
            capture.tail.extend_from_slice(chunk);
        }
    }

    fn append_spill(&mut self, temp: &Path, channel: &str, chunk: &[u8]) -> io::Result<()> {
        if self.spill.is_none() {
            let path = temp.join(format!("dsh-subprocess-{}-{channel}.log", new_id()?));
            let file = File::create_new(&path)?;
            self.spill = Some(Spill {
                file: Some(file),
                path,
                retained: false,
            });
            self.spill.as_mut().unwrap().write(&self.tail)?;
        }
        self.spill.as_mut().unwrap().write(chunk)
    }

    fn render(self) -> String {
        let mut text = String::from_utf8_lossy(&self.tail).into_owned();
        if self.total > OUTPUT_BYTES {
            let path = self.spill.map(Spill::retain);
            let path = path
                .as_ref()
                .and_then(|path| path.to_str())
                .unwrap_or("(unavailable)");
            text.push_str(&format!("\n[output truncated; full output: {path}]"));
        }
        text
    }
}

struct Spill {
    file: Option<File>,
    path: PathBuf,
    retained: bool,
}

impl Spill {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file
            .as_mut()
            .expect("open PowerShell spill")
            .write_all(bytes)
    }

    fn retain(mut self) -> PathBuf {
        self.retained = true;
        self.path.clone()
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.retained {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn render(
    stdout: Capture,
    stderr: Capture,
    exit: Option<u32>,
    timed_out: bool,
    timeout_ms: f64,
    mode: SandboxMode,
) -> String {
    let denied = exit.is_some_and(|code| code != 0) && {
        let lowered = String::from_utf8_lossy(&stderr.tail).to_lowercase();
        DENIAL_SIGNATURES
            .iter()
            .any(|signature| lowered.contains(signature))
    };
    let mut message = stdout.render();
    let stderr = stderr.render();
    if !stderr.is_empty() {
        append_line(&mut message, "[stderr]");
        append_line(&mut message, &stderr);
    }
    if message.is_empty() {
        message.push_str("(no output)");
    }
    if denied {
        append_line(
            &mut message,
            &format!("[sandbox: file access denied under {} mode]", mode.name()),
        );
        append_line(
            &mut message,
            "[sandbox: escalation available — retry this exact command once with sandbox_permissions (the narrowest wider mode that suffices) + justification; the approval prompt asks the user]",
        );
    }
    if timed_out {
        append_line(&mut message, &format!("[timed out after {timeout_ms}ms]"));
    }
    match exit {
        None => append_line(&mut message, "[exit code: null]"),
        Some(0) => {}
        Some(code) => append_line(&mut message, &format!("[exit code: {code}]")),
    }
    message
}

fn append_line(text: &mut String, line: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
}
