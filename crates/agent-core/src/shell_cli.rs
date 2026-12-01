use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use crate::fs_search::ToolBackend;
use crate::pwsh_native::NativePwsh;
use crate::workflow_cli::{RunChild, WorkflowChildren, workflow_context};
use dshr_agent_core::{
    Cancellation, SandboxMode, Session, ToolCall, ToolDefinition, ToolReply, TurnBoundary,
};
use dshr_plugin_host::{JOB_TOOLS, ShellSettings, ToolWorker, UpstreamShell};
use serde_json::{Value, json};

type ActiveWorkflows = Mutex<BTreeMap<String, WorkflowChildren>>;

struct WorkflowJobs {
    runs: Arc<ActiveWorkflows>,
    pump: RefCell<Option<JobPump>>,
}

struct JobPump {
    stop: Arc<AtomicBool>,
    task: Option<tokio::task::JoinHandle<io::Result<()>>>,
}

impl Drop for JobPump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(crate) struct ShellBridge<'a> {
    runtime: &'a tokio::runtime::Runtime,
    shell: Arc<UpstreamShell>,
    native_pwsh: Option<NativePwsh>,
    use_shared_worker: bool,
    definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
    jobs: bool,
    workflows: Option<WorkflowJobs>,
    job_start: Cell<Option<usize>>,
    delivered_cursor: Cell<usize>,
}

impl<'a> ShellBridge<'a> {
    pub(crate) fn open(
        runtime: &'a tokio::runtime::Runtime,
        worker: Arc<ToolWorker>,
        settings: ShellSettings,
        tools: &[&'static str],
        tool_backend: Option<ToolBackend>,
    ) -> io::Result<Self> {
        let (shell, mut opened) = runtime.block_on(UpstreamShell::open(worker, settings))?;
        let instructions = match opened["instructions"].take() {
            Value::Null => Vec::new(),
            value => serde_json::from_value(value)?,
        };
        let schemas = opened["schemas"]
            .as_array()
            .filter(|schemas| schemas.len() == tools.len())
            .ok_or_else(|| invalid("unexpected original PowerShell and job tool schemas"))?;
        let mut definitions = Vec::new();
        for &name in tools {
            let schema = schemas
                .iter()
                .find(|schema| schema["name"] == name)
                .ok_or_else(|| invalid("missing original PowerShell or job tool schema"))?;
            let description = schema["description"]
                .as_str()
                .ok_or_else(|| invalid("missing original tool description"))?
                .to_owned();
            let input_schema = schema["parameters"].clone();
            if !input_schema.is_object() {
                return Err(invalid("invalid original tool input schema"));
            }
            definitions.push(ToolDefinition {
                name: name.into(),
                description,
                input_schema,
            });
        }
        let native_pwsh = if tool_backend != Some(ToolBackend::Dsh) {
            let workspace_write = shell.allows_native_workspace_write();
            shell
                .native_read_only_environment()
                .map(|env| NativePwsh::new(env, workspace_write))
        } else {
            None
        };
        Ok(Self {
            runtime,
            shell: Arc::new(shell),
            native_pwsh,
            use_shared_worker: tool_backend.is_none(),
            definitions,
            instructions,
            jobs: tools.iter().any(|name| JOB_TOOLS.contains(name)),
            workflows: tools.contains(&"workflow").then(|| WorkflowJobs {
                runs: Arc::new(Mutex::new(BTreeMap::new())),
                pump: RefCell::new(None),
            }),
            job_start: Cell::new(None),
            delivered_cursor: Cell::new(0),
        })
    }

    pub(crate) fn definition(&self, name: &str) -> Option<ToolDefinition> {
        self.definitions
            .iter()
            .find(|tool| tool.name == name)
            .cloned()
    }

    pub(crate) fn has_jobs(&self) -> bool {
        self.jobs
    }

    pub(crate) fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        mode: Option<SandboxMode>,
        cancel: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancel.check()?;
        let authority = mode
            .map(|mode| {
                crate::shell_workspace::check(session.workspace())?;
                Ok::<_, io::Error>((crate::workspace_context::working_directory(session)?, mode))
            })
            .transpose()?;
        if let Some(native) = &self.native_pwsh
            && let Some((cwd, mode)) = &authority
            && (!self.use_shared_worker || !self.shell.has_worker())
            && let Some(result) = native.execute(session, cwd, *mode, call, cancel)?
        {
            return Ok(result);
        }
        self.execute_bound(session, call, authority, cancel)
    }

    pub(crate) fn execute_workflow(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancel: &Cancellation,
        run_child: Option<RunChild>,
        selection: Value,
        capacity: usize,
    ) -> io::Result<ToolReply> {
        cancel.check()?;
        let jobs = self
            .workflows
            .as_ref()
            .ok_or_else(|| invalid("workflow jobs are inactive"))?;
        let (cwd, mode) = workflow_context(session, call)?;
        let scope = run_child
            .is_some()
            .then(|| session.child_spawn_scope(Some(&cwd), 1))
            .transpose()?;
        let mut run = WorkflowChildren::new(cancel, run_child, cwd.clone(), selection, capacity);
        if let Some(scope) = scope {
            run.set_scope(scope);
        }
        {
            let mut runs = jobs
                .runs
                .lock()
                .map_err(|_| invalid("workflow jobs lock poisoned"))?;
            if runs.contains_key(&call.id) {
                return Err(invalid("duplicate workflow job call"));
            }
            runs.insert(call.id.clone(), run);
        }
        let reply = self.execute_bound(session, call, Some((cwd, mode)), cancel)?;
        if jobs.pump.borrow().is_none()
            && reply.error.is_none()
            && serde_json::from_str::<Value>(&call.arguments)
                .is_ok_and(|args| args["run_in_background"] == true)
        {
            let stop = Arc::new(AtomicBool::new(false));
            let finished = Arc::clone(&stop);
            let owner = session.id().to_owned();
            let shell = Arc::clone(&self.shell);
            let runs = Arc::clone(&jobs.runs);
            let task = self.runtime.spawn(async move {
                while !finished.load(Ordering::Acquire) {
                    shell
                        .pulse(&owner, |operation, packet| {
                            workflow_callback(Some(&runs), &owner, operation, packet)
                        })
                        .await?;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Ok(())
            });
            jobs.pump.replace(Some(JobPump {
                stop,
                task: Some(task),
            }));
        }
        Ok(reply)
    }

    fn execute_bound(
        &self,
        session: &mut Session,
        call: &ToolCall,
        authority: Option<(PathBuf, SandboxMode)>,
        cancel: &Cancellation,
    ) -> io::Result<ToolReply> {
        if self.jobs && self.job_start.get().is_none() {
            self.job_start
                .set(Some(session.events().len().saturating_sub(1)));
            self.delivered_cursor.set(session.events().len());
        }
        let owner = session.id().to_owned();
        let runs = self.workflows.as_ref().map(|jobs| jobs.runs.as_ref());
        let payload = json!({ "id": session.id(), "callId": call.id, "workspace": session.workspace(),
            "name": call.name, "cwd": authority.as_ref().map(|(cwd, _)| cwd),
            "mode": authority.as_ref().map(|(_, mode)| mode.name()),
            "arguments": call.arguments, "delivered": self.delivered(session) });
        let through = session.events().len();
        let result = self
            .runtime
            .block_on(self.shell.execute(payload, |operation, packet| {
                if operation == "shell/cancel" && packet.is_null() {
                    return Ok(json!(cancel.is_cancelled()));
                }
                workflow_callback(runs, &owner, operation, packet)
            }));
        if !self.jobs {
            cancel.check()?;
            return crate::plugins_cli::decode_tool_reply(result?, &call.name);
        }
        let mut result = result?;
        self.delivered_cursor.set(through);
        session.record_job_checkpoint(
            self.job_start
                .get()
                .expect("job checkpoint starts with the first tool call"),
            authority.is_some().then_some(call),
            take_array(&mut result, "events")?,
            Vec::new(),
            &workflow_proof(runs)?,
        )?;
        cancel.check()?;
        crate::plugins_cli::decode_tool_reply(result["result"].take(), &call.name)
    }

    pub(crate) fn checkpoint(
        &self,
        session: &mut Session,
        boundary: TurnBoundary,
    ) -> io::Result<()> {
        let Some(start) = self.job_start.get() else {
            return Ok(());
        };
        let finish = matches!(boundary, TurnBoundary::AfterTurn);
        let mut pump_result = Ok(());
        let runs = self.workflows.as_ref().map(|jobs| jobs.runs.as_ref());
        if let Some(jobs) = &self.workflows {
            let mut pump = jobs.pump.borrow_mut();
            if (finish
                || pump
                    .as_ref()
                    .is_some_and(|pump| pump.task.as_ref().is_some_and(|task| task.is_finished())))
                && let Some(mut pump) = pump.take()
            {
                pump.stop.store(true, Ordering::Release);
                let task = pump.task.take().expect("unfinished workflow poll task");
                pump_result = self
                    .runtime
                    .block_on(task)
                    .map_err(|error| io::Error::other(error.to_string()))
                    .and_then(|result| result);
            }
        }
        let request = json!({
            "id": session.id(), "workspace": session.workspace(), "delivered": self.delivered(session),
        });
        let owner = session.id().to_owned();
        let mut reply =
            self.runtime
                .block_on(self.shell.updates(request, finish, |operation, packet| {
                    workflow_callback(runs, &owner, operation, packet)
                }))?;
        self.delivered_cursor.set(session.events().len());
        if finish {
            self.job_start.set(None);
        }
        session.record_job_checkpoint(
            start,
            None,
            take_array(&mut reply, "events")?,
            take_array(&mut reply, "notices")?,
            &workflow_proof(runs)?,
        )?;
        if finish && let Some(runs) = runs {
            runs.lock()
                .map_err(|_| invalid("workflow jobs lock poisoned"))?
                .clear();
        }
        pump_result
    }

    fn delivered<'s>(&self, session: &'s Session) -> Vec<&'s str> {
        if !self.jobs {
            return Vec::new();
        }
        session.events()[self.delivered_cursor.get()..]
            .iter()
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "tool-jobs"
            })
            .filter_map(|event| event["data"]["id"].as_str())
            .collect()
    }
}

fn workflow_callback(
    runs: Option<&ActiveWorkflows>,
    owner: &str,
    operation: &str,
    packet: Value,
) -> io::Result<Value> {
    if packet["id"] != owner {
        return Err(invalid("unexpected callback from a different job owner"));
    }
    let runs = runs.ok_or_else(|| invalid("unexpected callback from PowerShell tool"))?;
    let call = packet["callId"]
        .as_str()
        .ok_or_else(|| invalid("missing workflow job call"))?;
    let mut runs = runs
        .lock()
        .map_err(|_| invalid("workflow jobs lock poisoned"))?;
    let active = runs.values().map(WorkflowChildren::active).sum();
    let run = runs
        .get_mut(call)
        .ok_or_else(|| invalid("unknown workflow job call"))?;
    if operation == "workflow/startChild" && !run.has_capacity(active) {
        return Ok(json!({"error": "workflow child limit reached"}));
    }
    run.callback(operation, &packet)
}

fn workflow_proof(
    runs: Option<&ActiveWorkflows>,
) -> io::Result<BTreeMap<String, BTreeSet<String>>> {
    let Some(runs) = runs else {
        return Ok(BTreeMap::new());
    };
    Ok(runs
        .lock()
        .map_err(|_| invalid("workflow jobs lock poisoned"))?
        .iter()
        .map(|(call, run)| (call.clone(), run.known().clone()))
        .collect())
}

fn take_array(reply: &mut Value, key: &str) -> io::Result<Vec<Value>> {
    match reply[key].take() {
        Value::Array(items) => Ok(items),
        _ => Err(invalid("missing or invalid original job checkpoint batch")),
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
