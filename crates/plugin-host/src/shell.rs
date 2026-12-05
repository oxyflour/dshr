use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::profile::ProfilePlan;
use crate::tools::{
    contains_expression, literal_config, locked_packages_present, native_tool_mounts,
    standard_tool_packages,
};
use crate::{Executor, ToolWorker};

const ADAPTER: &str = include_str!("shell.mjs");
const WINDOWS_JOB: &str = include_str!("windows-job.mjs");
const WINDOWS_DISABLED: &str = "process.platform !== 'win32'";
const PWSH_FOREGROUND_SCHEMA: &str = include_str!("pwsh-foreground-schema.json");
const ACL_PACKAGE: &str = "@deepseek-ai/dsh-sandbox-windows-acl";
const SANDBOX_PACKAGE: &str = "@deepseek-ai/dsh-sandbox";
pub const JOB_TOOLS: [&str; 3] = ["job_list", "job_output", "job_kill"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ShellAclBackend {
    Dsh,
    RustReadOnly,
    Rust,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopShellConfig {
    tools: BTreeSet<String>,
    mounts: BTreeMap<String, Value>,
    timeout_policy: bool,
    #[serde(default)]
    persistent: bool,
}

impl DesktopShellConfig {
    pub fn is_persistent(&self) -> bool {
        self.persistent
    }

    pub fn keeps_session_host(&self) -> bool {
        self.persistent || self.grants().any(|name| JOB_TOOLS.contains(&name))
    }

    pub fn grants(&self) -> impl Iterator<Item = &'static str> {
        ["pwsh"]
            .into_iter()
            .chain(JOB_TOOLS)
            .filter(|name| self.tools.contains(*name))
    }

    /// The installed job plugin's idle completion policy. The largest value represents no cap.
    pub fn job_wake_limit(&self) -> Option<u64> {
        let config = self.mounts.get("tool-jobs")?;
        (config["completionDelivery"] != "quiet")
            .then(|| config["maxConsecutiveWakes"].as_u64().unwrap_or(u64::MAX))
    }

    pub fn program_config(&self, home: &Path) -> io::Result<Option<Value>> {
        if self.persistent || !self.tools.contains("pwsh") {
            return Ok(None);
        }
        let mut config = json!({"home": home, "timeoutPolicy": self.timeout_policy,
            "grants": self.grants().collect::<Vec<_>>()});
        for id in [
            "subprocess",
            "sandbox",
            "pwsh-sandbox",
            "shell-env",
            "tool-pwsh",
        ] {
            config[id] = self
                .mounts
                .get(id)
                .ok_or_else(|| {
                    invalid(format!(
                        "missing original Desktop PowerShell dependency {id}"
                    ))
                })?
                .clone();
        }
        if self.keeps_session_host() {
            for id in ["jobs", "tool-jobs"] {
                config[id] = self
                    .mounts
                    .get(id)
                    .ok_or_else(|| {
                        invalid(format!("missing original Desktop job dependency {id}"))
                    })?
                    .clone();
            }
        }
        Ok(Some(config))
    }
}

enum ShellProfile<'a> {
    Cli(Option<&'a ProfilePlan>),
    Desktop(&'a DesktopShellConfig),
}

pub struct ShellSettings {
    settings: Value,
    deadline: Duration,
    foreground_packages: Option<Vec<&'static str>>,
}

impl ShellSettings {
    pub fn new(
        profile: Option<&ProfilePlan>,
        home: &Path,
        runner: Option<&Path>,
        acl_backend: ShellAclBackend,
        tools: &[&str],
        workflow: Option<&Value>,
    ) -> io::Result<Self> {
        Self::assemble(
            ShellProfile::Cli(profile),
            home,
            runner,
            acl_backend,
            tools,
            workflow,
        )
    }

    pub fn desktop(config: &DesktopShellConfig, home: &Path) -> io::Result<Self> {
        if config.persistent {
            return Self::persistent_desktop(config);
        }
        let mut shell = Self::assemble(
            ShellProfile::Desktop(config),
            home,
            None,
            ShellAclBackend::Dsh,
            &config.grants().collect::<Vec<_>>(),
            None,
        )?;
        if let Some(controller) = config.mounts.get("job-controller") {
            shell.settings["desktopJobController"] = json!({"config": controller});
        }
        Ok(shell)
    }

    fn persistent_desktop(config: &DesktopShellConfig) -> io::Result<Self> {
        if config.grants().collect::<Vec<_>>() != ["pwsh"] {
            return Err(invalid("unexpected persistent PowerShell grants"));
        }
        let mut mounts = Vec::new();
        for id in [
            "subprocess",
            "sandbox",
            "pty",
            "terminal-pwsh",
            "persistent-pwsh",
        ] {
            let value = config
                .mounts
                .get(id)
                .ok_or_else(|| invalid(format!("missing persistent PowerShell dependency {id}")))?;
            mounts.push(json!({"id":id,"config":value}));
        }
        let deadline = milliseconds(&config.mounts["persistent-pwsh"], "timeoutMs", 300_000.0)?;
        let mut shared = native_tool_mounts(None)?;
        shared.retain(|mount| mount.id != "timeout-policy" || config.timeout_policy);
        Ok(Self {
            settings: json!({"shared":shared,"mounts":mounts,"tools":["pwsh"],"persistent":true}),
            deadline: Duration::from_secs_f64(deadline / 1000.0 + 16.0),
            foreground_packages: None,
        })
    }

    fn assemble(
        profile: ShellProfile<'_>,
        home: &Path,
        runner: Option<&Path>,
        acl_backend: ShellAclBackend,
        tools: &[&str],
        workflow: Option<&Value>,
    ) -> io::Result<Self> {
        let desktop = matches!(profile, ShellProfile::Desktop(_));
        let jobs = tools.iter().any(|name| JOB_TOOLS.contains(name));
        let pwsh = tools.contains(&"pwsh");
        let mut mounts = Vec::new();
        let mut packages = Vec::new();
        let mut deadline = 0.0_f64;
        let mut job_wait = 0.0_f64;
        for (enabled, id, package, windows) in [
            (jobs, "jobs", "@deepseek-ai/dsh-jobs-local", false),
            (jobs, "tool-jobs", "@deepseek-ai/dsh-tool-jobs", false),
            (
                pwsh || workflow.is_some(),
                "subprocess",
                "@deepseek-ai/dsh-subprocess-local",
                false,
            ),
            (
                pwsh || workflow.is_some(),
                "sandbox",
                "@deepseek-ai/dsh-sandbox-local",
                false,
            ),
            (pwsh, "pwsh-sandbox", "@deepseek-ai/dsh-pwsh-sandbox", true),
            (pwsh, "shell-env", "@deepseek-ai/dsh-shell-env", false),
            (pwsh, "tool-pwsh", "@deepseek-ai/dsh-tool-pwsh", true),
        ] {
            if !enabled {
                continue;
            }
            let config = match &profile {
                ShellProfile::Cli(Some(profile)) if windows => {
                    windows_config(profile, id, package)?
                }
                ShellProfile::Cli(Some(profile)) => literal_config(profile, id, package)?,
                ShellProfile::Cli(None) => &Value::Null,
                ShellProfile::Desktop(profile) => profile.mounts.get(id).ok_or_else(|| {
                    invalid(format!(
                        "missing original Desktop PowerShell dependency {id}"
                    ))
                })?,
            };
            mounts.push(json!({"id": id, "config": config}));
            packages.push(package);
            match id {
                "tool-jobs" => job_wait = milliseconds(config, "maxWaitTimeoutMs", 600_000.0)?,
                "sandbox" => deadline += milliseconds(config, "probeTimeoutMs", 5_000.0)?,
                "pwsh-sandbox" => {
                    deadline += milliseconds(config, "maxTimeoutMs", 600_000.0)?
                        + 2.0 * milliseconds(config, "graceMs", 10_000.0)?
                }
                _ => (),
            }
        }
        if let Some(workflow) = workflow {
            mounts.push(json!({"id":"workflow-fs", "config": {"cwd": std::env::current_dir()?}}));
            for id in ["ptc-runtime", "workflow-ptc", "tool-workflow"] {
                mounts.push(json!({"id":id, "config": workflow[id]}));
            }
        }
        let (shared, identity) = match profile {
            ShellProfile::Cli(profile) => (
                native_tool_mounts(profile)?,
                profile.map(|plan| json!({"name":plan.profile,"directory":plan.directory})),
            ),
            ShellProfile::Desktop(config) => {
                let mut shared = native_tool_mounts(None)?;
                if !config.timeout_policy {
                    shared.retain(|mount| mount.id != "timeout-policy");
                }
                (
                    shared,
                    Some(json!({"name":"desktop","directory":home.join("profiles/desktop")})),
                )
            }
        };
        let foreground_packages = if tools == ["pwsh"]
            && runner.is_some()
            && mounts.iter().all(|mount| mount["config"].is_null())
        {
            standard_tool_packages(&shared).map(|mut dependencies| {
                dependencies.extend(packages);
                dependencies
            })
        } else {
            None
        };
        Ok(Self {
            settings: json!({"shared": shared, "mounts": mounts, "home": home,
                "tools": tools, "workflow": workflow.is_some(),
                "runner": runner, "windowsJob": runner.map(|_| WINDOWS_JOB),
                "nativeAcl": acl_backend != ShellAclBackend::Dsh && foreground_packages.is_some(),
                "nativeWriteAcl": acl_backend == ShellAclBackend::Rust && foreground_packages.is_some(),
                "measureJob": std::env::var_os("DSHR_BENCH_JOB").as_deref() == Some("1".as_ref()),
                "measureStartup": std::env::var_os("DSHR_BENCH_SHELL_STARTUP").as_deref() == Some("1".as_ref()),
                "profile": identity, "desktopInstructions": desktop }),
            deadline: Duration::from_secs_f64(deadline.max(job_wait) / 1000.0 + 8.0),
            foreground_packages,
        })
    }
}

fn milliseconds(config: &Value, field: &str, default: f64) -> io::Result<f64> {
    config.get(field).map_or(Ok(default), |value| {
        value
            .as_f64()
            .filter(|number| *number > 0.0 && *number <= f64::from(i32::MAX))
            .ok_or_else(|| invalid(format!("invalid shell deadline setting {field}")))
    })
}

pub struct UpstreamShell {
    worker: Arc<ToolWorker>,
    executor: OnceCell<Arc<Executor>>,
    deferred: Option<Value>,
    deadline: Duration,
    workflow: bool,
    desktop_jobs: Option<DesktopJobControl>,
}

#[derive(Default)]
struct DesktopJobControl {
    wire: tokio::sync::Mutex<()>,
    submit: tokio::sync::Mutex<()>,
    pending: std::sync::Mutex<Option<JobRequest>>,
}

struct JobRequest {
    input: Option<Value>,
    parts: String,
    reply: tokio::sync::oneshot::Sender<io::Result<Value>>,
}

impl DesktopJobControl {
    fn pending(&self) -> std::sync::MutexGuard<'_, Option<JobRequest>> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn receive(&self, cancelled: Value) -> Value {
        let input = self
            .pending()
            .as_mut()
            .and_then(|request| request.input.take());
        json!({"cancelled":cancelled, "job":input})
    }

    fn receive_part(&self, part: Value) -> io::Result<Value> {
        let mut pending = self.pending();
        let request = pending
            .as_mut()
            .filter(|item| item.input.is_none())
            .ok_or_else(|| invalid("unsolicited desktop job response"))?;
        let chunk = part["part"]
            .as_str()
            .ok_or_else(|| invalid("invalid desktop job response"))?;
        request.parts.push_str(chunk);
        if part["more"] == false {
            let request = pending.take().expect("active desktop job request");
            let _ = request
                .reply
                .send(serde_json::from_str(&request.parts).map_err(io::Error::from));
        }
        Ok(Value::Null)
    }
}

impl UpstreamShell {
    pub async fn open(
        worker: Arc<ToolWorker>,
        settings: ShellSettings,
    ) -> io::Result<(Self, Value)> {
        let ShellSettings {
            mut settings,
            deadline,
            foreground_packages,
        } = settings;
        let workflow = settings["workflow"] == true;
        let desktop_jobs = settings["desktopJobController"].is_object();
        let standard = foreground_packages
            .is_some_and(|packages| locked_packages_present(worker.installation(), packages));
        if settings["nativeAcl"] == true
            && (!standard || !locked_packages_present(worker.installation(), vec![ACL_PACKAGE]))
        {
            settings["nativeAcl"] = Value::Bool(false);
        }
        settings["nativeReadOnlySandbox"] = Value::Bool(
            settings["nativeAcl"] == true
                && locked_packages_present(worker.installation(), vec![SANDBOX_PACKAGE]),
        );
        let (executor, deferred, schemas) = if standard {
            let schema: Value = serde_json::from_str(PWSH_FOREGROUND_SCHEMA)?;
            let schemas = json!([schema]);
            settings["expectedSchemas"] = schemas.clone();
            (None, Some(settings), json!({"schemas": schemas}))
        } else {
            let (executor, schemas) = start(&worker, &settings).await?;
            (Some(executor), None, schemas)
        };
        Ok((
            Self {
                worker,
                executor: OnceCell::new_with(executor),
                deferred,
                deadline,
                workflow,
                desktop_jobs: desktop_jobs.then(DesktopJobControl::default),
            },
            schemas,
        ))
    }

    pub fn native_read_only_environment(&self) -> Option<BTreeMap<String, String>> {
        let settings = self
            .deferred
            .as_ref()
            .filter(|settings| settings["nativeReadOnlySandbox"] == true)?;
        let mut env = BTreeMap::from([("DSH_HOME".into(), settings["home"].as_str()?.to_owned())]);
        if let Some(profile) = settings["profile"].as_object() {
            let install = self.worker.installation();
            let bundled_dir = install.join("node_modules/@deepseek-ai/dsh");
            let directory = profile
                .get("directory")
                .and_then(Value::as_str)
                .unwrap_or(bundled_dir.to_str()?);
            env.insert("DSH_PROFILE".into(), profile.get("name")?.as_str()?.into());
            env.insert("DSH_PROFILE_DIR".into(), directory.into());
            env.insert("DSH_INSTALL_DIR".into(), install.to_str()?.into());
        }
        Some(env)
    }

    pub fn allows_native_workspace_write(&self) -> bool {
        self.deferred.as_ref().is_some_and(|settings| {
            settings["nativeReadOnlySandbox"] == true && settings["nativeWriteAcl"] == true
        })
    }

    pub fn has_worker(&self) -> bool {
        self.worker.has_worker()
    }

    pub async fn is_alive(&self) -> bool {
        match self.executor.get() {
            Some(executor) => executor.is_alive().await,
            None => false,
        }
    }

    pub async fn execute(
        &self,
        request: Value,
        mut relay: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        let _wire = self.job_wire().await;
        let executor = self
            .executor
            .get_or_try_init(|| async {
                let mut settings = self
                    .deferred
                    .as_ref()
                    .expect("deferred PowerShell settings")
                    .clone();
                if request["mode"] != "read-only" {
                    settings["nativeReadOnlySandbox"] = Value::Bool(false);
                }
                start(&self.worker, &settings)
                    .await
                    .map(|(executor, _)| executor)
            })
            .await?;
        if self.deferred.is_some() && relay("shell/cancel", Value::Null)? == true {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "PowerShell call cancelled",
            ));
        }
        let mut callback = |operation: &str, packet| match (&self.desktop_jobs, operation) {
            (Some(jobs), "shell/job-ui/pump") if packet == Value::Null => {
                relay("shell/cancel", Value::Null).map(|cancelled| jobs.receive(cancelled))
            }
            (Some(jobs), "shell/job-ui/part") => jobs.receive_part(packet),
            _ => relay(operation, packet),
        };
        executor
            .request_adapter(
                "shell/execute",
                "shell/page",
                request,
                Some(&mut callback),
                self.deadline,
            )
            .await
    }

    pub async fn updates(
        &self,
        request: Value,
        finish: bool,
        mut relay: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
        let _wire = self.job_wire().await;
        let operation = if finish {
            "shell/finish"
        } else {
            "shell/updates"
        };
        let deadline = if finish && self.workflow {
            Duration::from_secs(12)
        } else if finish {
            self.deadline
        } else {
            Duration::from_secs(8)
        };
        self.executor
            .get()
            .ok_or_else(|| invalid("PowerShell jobs are inactive"))?
            .request_adapter(operation, "shell/page", request, Some(&mut relay), deadline)
            .await
    }

    pub async fn pulse(
        &self,
        owner: &str,
        mut relay: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<()> {
        let _wire = self.job_wire().await;
        self.executor
            .get()
            .ok_or_else(|| invalid("PowerShell jobs are inactive"))?
            .request_payload("shell/pulse", json!({"id": owner}), Some(&mut relay))
            .await?;
        Ok(())
    }

    async fn job_wire(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        Some(self.desktop_jobs.as_ref()?.wire.lock().await)
    }

    pub async fn desktop_job(&self, input: Value) -> io::Result<Option<Value>> {
        let Some(jobs) = &self.desktop_jobs else {
            return Ok(None);
        };
        let executor = self
            .executor
            .get()
            .ok_or_else(|| invalid("desktop job owner is inactive"))?;
        let _submit = jobs.submit.lock().await;
        let (send, mut reply) = tokio::sync::oneshot::channel();
        *jobs.pending() = Some(JobRequest {
            input: Some(input),
            parts: String::new(),
            reply: send,
        });
        // During a PowerShell call, its callback pump claims the request. The
        // idle route holds the same wire permit through all pages of its reply.
        let result = tokio::select! {
            biased;
            result = &mut reply => result.map_err(|_| invalid("desktop job reply closed"))?,
            _wire = jobs.wire.lock() => {
                let pending = jobs.pending().take();
                if let Some(request) = pending {
                    let input = request.input.ok_or_else(|| invalid("desktop job request lost its worker"))?;
                    executor.request_adapter("shell/job-ui", "shell/page", input, None, Duration::from_secs(8)).await
                } else {
                    // The callback published its reply just as execution released the wire.
                    reply.await.map_err(|_| invalid("desktop job reply closed"))?
                }
            }
        };
        result.map(Some)
    }
}

async fn start(worker: &ToolWorker, settings: &Value) -> io::Result<(Arc<Executor>, Value)> {
    let started = (settings["measureStartup"] == true).then(Instant::now);
    let executor = worker.connect().await?;
    let connected = started.map(|started| started.elapsed().as_secs_f64() * 1000.0);
    let reply = executor
        .request_payload(
            "shell/open",
            json!({"adapter": ADAPTER, "settings": settings, "workflow":
                (settings["workflow"] == true).then_some(include_str!("workflow-child.mjs"))}),
            None,
        )
        .await?;
    if let Some(started) = started {
        use std::io::Write as _;
        let _ = writeln!(
            io::stderr().lock(),
            "DSHR_SHELL_OPEN {}",
            json!({
                "connectMs": connected, "totalMs": started.elapsed().as_secs_f64() * 1000.0,
                "node": reply["benchmark"],
            })
        );
    }
    if !reply["schemas"].is_array() {
        return Err(invalid("missing original PowerShell schemas"));
    }
    Ok((executor, reply))
}

fn windows_config<'a>(profile: &'a ProfilePlan, id: &str, package: &str) -> io::Result<&'a Value> {
    let entry = profile.entries.iter().rev().find(|entry| entry["id"] == id);
    if let Some(entry) = entry.filter(|entry| entry["disabled"]["__jsExpr"] == WINDOWS_DISABLED) {
        let config = &entry["config"];
        if entry["name"] == package
            && entry["group"] != true
            && ["inject", "intercept", "isolate"]
                .into_iter()
                .all(|field| entry[field].is_null())
            && !contains_expression(config)
            && (config.is_null() || config.is_object())
        {
            return Ok(config);
        }
        return Err(invalid(format!("unsupported {id} configuration")));
    }
    literal_config(profile, id, package)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
