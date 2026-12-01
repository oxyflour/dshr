use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
            let config = match profile {
                Some(profile) if windows => windows_config(profile, id, package)?,
                Some(profile) => literal_config(profile, id, package)?,
                None => &Value::Null,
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
        let shared = native_tool_mounts(profile)?;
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
                "profile": profile.map(|plan| json!({"name": plan.profile, "directory": plan.directory})) }),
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

    pub async fn execute(
        &self,
        request: Value,
        mut relay: impl FnMut(&str, Value) -> io::Result<Value> + Send,
    ) -> io::Result<Value> {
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
        executor
            .request_adapter(
                "shell/execute",
                "shell/page",
                request,
                Some(&mut relay),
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
        self.executor
            .get()
            .ok_or_else(|| invalid("PowerShell jobs are inactive"))?
            .request_payload("shell/pulse", json!({"id": owner}), Some(&mut relay))
            .await?;
        Ok(())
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
