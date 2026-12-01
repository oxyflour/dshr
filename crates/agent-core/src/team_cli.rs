use std::{
    collections::BTreeSet,
    io::{self, Write},
    path::Path,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use dshr_agent_core::{Cancellation, Model, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{ToolWorker, UpstreamTeam, literal_tool_config, profile::ProfilePlan};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::fs_search::{
    WorkspaceFiles,
    program::{FILE_TOOLS, FileScope},
};
use crate::subagent_cli::{INTERRUPT_TOOL, SEND_TOOL, Subagents, configured_max_active};

const TEAM_TOOLS: [&str; 4] = [
    "team_task_create",
    "team_task_list",
    "team_task_get",
    "team_task_update",
];
const CONTROL_TOOLS: [&str; 4] = ["list_agents", "wait_agent", SEND_TOOL, INTERRUPT_TOOL];
pub(crate) const WORKFLOW: &str = "workflow";
pub(crate) const RUN_CODE: &str = "run_code";

pub(crate) fn is_collaboration_tool(name: &str) -> bool {
    TEAM_TOOLS.contains(&name)
        || CONTROL_TOOLS.contains(&name)
        || matches!(name, WORKFLOW | RUN_CODE)
}

pub(crate) struct TeamBridge<'a> {
    runtime: &'a Runtime,
    worker: OnceLock<UpstreamTeam>,
    deferred: Option<DeferredProgram<'a>>,
    model_selection: Value,
    workflow_capacity: usize,
    program_grants: BTreeSet<String>,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
}

struct DeferredProgram<'a> {
    host: &'a ToolWorker,
    settings: Value,
    surface: Value,
}

pub(crate) struct TeamSettings {
    config: Value,
    grants: Vec<String>,
    eager_program: bool,
}

impl TeamSettings {
    pub(crate) fn configure_program_files(
        &mut self,
        files: Option<&WorkspaceFiles<'_>>,
    ) -> io::Result<()> {
        if self
            .grants
            .iter()
            .any(|name| FILE_TOOLS.contains(&name.as_str()))
        {
            let files = files.ok_or_else(|| invalid("missing run_code file tools"))?;
            self.config["programFiles"] = files.program_config(&self.grants);
        }
        Ok(())
    }

    pub(crate) fn take_job_workflow(&mut self) -> Option<Value> {
        if self.config["workflow"] != true
            || self.config["tool-workflow"]["enableRunInBackground"] == false
        {
            return None;
        }
        self.config["workflow"] = Value::Bool(false);
        self.grants.retain(|grant| grant != WORKFLOW);
        Some(
            json!({"ptc-runtime": self.config["ptc-runtime"], "workflow-ptc": self.config["workflow-ptc"],
            "tool-workflow": self.config["tool-workflow"]}),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    pub(crate) fn from_profile(
        profile: Option<&ProfilePlan>,
        root: &Path,
        allow: &BTreeSet<String>,
        eager_program: bool,
    ) -> io::Result<Self> {
        let program = allow.contains(RUN_CODE);
        let grants = allow
            .iter()
            .filter(|name| {
                is_collaboration_tool(name) || program && FILE_TOOLS.contains(&name.as_str())
            })
            .cloned()
            .collect();
        let team_tools = TEAM_TOOLS.iter().any(|name| allow.contains(*name));
        let control_tools = CONTROL_TOOLS.iter().any(|name| allow.contains(*name));
        let workflow = allow.contains(WORKFLOW);
        if program
            && allow.iter().any(|name| {
                name != RUN_CODE
                    && !TEAM_TOOLS.contains(&name.as_str())
                    && !FILE_TOOLS.contains(&name.as_str())
            })
        {
            return Err(invalid(
                "this run_code host supports explicitly granted team tasks and text file tools",
            ));
        }
        let mut config = json!({ "root": std::path::absolute(root)?, "compression": "zstd",
            "teamTools": team_tools, "controlTools": control_tools, "workflow": workflow, "program": program });
        if let Some(profile) = profile {
            let configured_ptc = profile
                .entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == "tool-executor-ptc")
                .is_some_and(|entry| !matches!(&entry["disabled"], Value::Bool(true)));
            for (enabled, id, package) in [
                (team_tools, "agent-team", "@deepseek-ai/dsh-agent-team"),
                (
                    team_tools,
                    "tool-agent-team",
                    "@deepseek-ai/dsh-tool-agent-team",
                ),
                (
                    control_tools,
                    "tool-subagent-control",
                    "@deepseek-ai/dsh-tool-subagent-control",
                ),
                (true, "subagent", "@deepseek-ai/dsh-subagent"),
                (
                    workflow || program,
                    "subprocess",
                    "@deepseek-ai/dsh-subprocess-local",
                ),
                (
                    workflow || program,
                    "sandbox",
                    "@deepseek-ai/dsh-sandbox-local",
                ),
                (
                    workflow || program,
                    "ptc-runtime",
                    "@deepseek-ai/dsh-ptc-runtime-node",
                ),
                (
                    program && configured_ptc,
                    "tool-executor-ptc",
                    "@deepseek-ai/dsh-tool-executor-ptc",
                ),
                (workflow, "workflow-ptc", "@deepseek-ai/dsh-workflow-ptc"),
                (workflow, "tool-workflow", "@deepseek-ai/dsh-tool-workflow"),
                (
                    !configured_ptc,
                    "tool-executor-native",
                    "@deepseek-ai/dsh-tool-executor-native",
                ),
            ] {
                if !enabled {
                    continue;
                }
                let settings = literal_tool_config(profile, id, package)?;
                config[id] = settings.clone();
            }
            if configured_ptc && !program {
                return Err(invalid(
                    "Collaboration tools in Rust Headless require the native tool executor",
                ));
            }
            if let Some(encoding) = profile.enabled_config(
                "session-persistence-jsonl",
                "@deepseek-ai/dsh-session-persistence-jsonl",
            )?["compression"]
                .as_str()
            {
                config["compression"] = json!(encoding);
            }
        }
        if (workflow || program)
            && (!["subprocess", "sandbox"]
                .into_iter()
                .all(|name| config[name].is_null() || config[name] == json!({}))
                || !config["ptc-runtime"]["launch"].is_null()
                || !matches!(
                    config["ptc-runtime"]["executionMode"].as_str(),
                    None | Some("per-call")
                )
                || config["ptc-runtime"]["scriptPersistence"] == true
                || !matches!(
                    config["workflow-ptc"]["provider"].as_str(),
                    None | Some("spawn")
                )
                || !matches!(
                    config["tool-workflow"]["toolName"].as_str(),
                    None | Some(WORKFLOW)
                ))
        {
            return Err(invalid(
                "program tools require standard local, per-call configuration",
            ));
        }
        Ok(Self {
            config,
            grants,
            eager_program,
        })
    }
}

impl<'a> TeamBridge<'a> {
    fn worker(&self) -> &UpstreamTeam {
        self.worker.get().expect("collaboration worker is active")
    }

    fn program_worker(
        &self,
        session: &mut Session,
        cancellation: &Cancellation,
    ) -> io::Result<&UpstreamTeam> {
        if let Some(worker) = self.worker.get() {
            return Ok(worker);
        }
        let deferred = self.deferred.as_ref().expect("deferred PTC configuration");
        let worker = self.runtime.block_on(async {
            let (worker, bundle) = open_worker(
                deferred.host,
                deferred.settings.clone(),
                session,
                &self.model_selection,
                false,
                cancellation,
            )
            .await?;
            if bundle["schemas"] != deferred.surface["schemas"]
                || bundle["instructions"] != deferred.surface["instructions"]
            {
                worker.close().await?;
                return Err(invalid(
                    "locked run_code declaration changed; retry with --ptc-startup eager",
                ));
            }
            Ok::<_, io::Error>(worker)
        })?;
        self.worker
            .set(worker)
            .map_err(|_| invalid("run_code worker is already active"))?;
        Ok(self.worker())
    }

    pub(crate) fn execute_workflow(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
        run_child: Option<crate::workflow_cli::RunChild>,
        children: Option<&Subagents>,
    ) -> io::Result<ToolReply> {
        let capacity = children
            .map(Subagents::available_capacity)
            .transpose()?
            .unwrap_or(self.workflow_capacity);
        let mut run = crate::workflow_cli::WorkflowCall::new(
            session,
            call,
            cancellation,
            run_child,
            capacity,
        )?;
        let request = run.request(&self.model_selection);
        let mut reply = self.runtime.block_on(
            self.worker()
                .scoped_execution(request, |operation, packet| run.callback(operation, packet)),
        )?;
        run.verify_result(&reply)?;
        cancellation.check()?;
        crate::plugins_cli::decode_tool_reply(reply["result"].take(), &call.name)
    }

    pub(crate) fn execute_program(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
        files: Option<&WorkspaceFiles<'_>>,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        let mode = session.program_sandbox(call)?;
        crate::shell_workspace::check(session.workspace())?;
        let cwd = crate::workspace_context::working_directory(session)?;
        if !cwd
            .canonicalize()?
            .starts_with(session.workspace().canonicalize()?)
        {
            return Err(invalid(
                "run_code working directory is outside its workspace",
            ));
        }
        let file_scope = if self
            .program_grants
            .iter()
            .any(|name| FILE_TOOLS.contains(&name.as_str()))
        {
            let files = files.ok_or_else(|| invalid("missing run_code file tools"))?;
            Some(FileScope::new(
                files,
                session.workspace(),
                &cwd,
                mode,
                cancellation,
            )?)
        } else {
            None
        };
        let worker = self.program_worker(session, cancellation)?;
        cancellation.check()?;
        let first = session.events().len();
        let mut file_calls = file_scope.as_ref().map(FileScope::dispatches);
        let request = json!({"header": session.header(), "events": session.events(),
            "modelSelection": self.model_selection, "callId": call.id, "name": call.name,
            "arguments": call.arguments, "cwd": cwd, "mode": mode.name()});
        let mut reply =
            self.runtime
                .block_on(worker.scoped_execution(request, |method, mut packet| {
                    match method {
                        "run_code/isCancelled" => {
                            Ok(json!({"cancelled": cancellation.is_cancelled()}))
                        }
                        "session/flush" => {
                            let cursor = packet["startSeq"]
                                .as_u64()
                                .ok_or_else(|| invalid("missing PTC checkpoint position"))?;
                            let Value::Array(events) = packet["events"].take() else {
                                return Err(invalid("invalid PTC checkpoint batch"));
                            };
                            if let Some(files) = &file_calls {
                                files.check_settlements(&events)?;
                            }
                            let next = session.commit_program(
                                first,
                                cursor,
                                events,
                                call,
                                &self.program_grants,
                            )?;
                            Ok(json!({"nextSeq": next}))
                        }
                        "program/file-begin" | "program/file-operation" | "program/file-end" => {
                            file_calls
                                .as_mut()
                                .ok_or_else(|| invalid("no active program file tools"))?
                                .callback(method, packet, &session.events()[first..], session, call)
                        }
                        _ => Err(invalid("unexpected run_code callback")),
                    }
                }))?;
        if reply["nextSeq"].as_u64() != Some(session.events().len() as u64) {
            return Err(invalid("run_code result disagrees with its checkpoint"));
        }
        session.verify_program(first, call, &self.program_grants)?;
        if let Some(files) = &file_calls {
            files.verify()?;
        }
        cancellation.check()?;
        crate::plugins_cli::decode_tool_reply(reply["result"].take(), &call.name)
    }

    pub(crate) fn open(
        runtime: &'a Runtime,
        worker: &'a ToolWorker,
        mut settings: TeamSettings,
        session: &mut Session,
        model: &dyn Model,
        startup: bool,
        cancellation: &Cancellation,
    ) -> io::Result<Self> {
        let enable_on_startup = startup && settings.config["agent-team"]["defaultEnabled"] == true;
        let workflow_capacity = if settings.grants.iter().any(|grant| grant == WORKFLOW) {
            configured_max_active(&settings.config["subagent"])?
        } else {
            0
        };
        settings.config["workspace"] = json!(session.workspace());
        settings.config["grants"] = json!(settings.grants);
        let model_selection = json!({ "provider": model.provider(), "model": model.name() });
        cancellation.check()?;
        let pinned = if settings.eager_program {
            None
        } else {
            UpstreamTeam::pinned_program_surface(worker, &settings.config, &settings.grants)?
        };
        let (worker, bundle, deferred) = if let Some(surface) = pinned {
            settings.config["fileOnlyProgram"] = Value::Bool(true);
            (
                OnceLock::new(),
                surface.clone(),
                Some(DeferredProgram {
                    host: worker,
                    settings: settings.config,
                    surface,
                }),
            )
        } else {
            let (worker, bundle) = runtime.block_on(open_worker(
                worker,
                settings.config,
                session,
                &model_selection,
                enable_on_startup,
                cancellation,
            ))?;
            (OnceLock::from(worker), bundle, None)
        };
        let mut seen = BTreeSet::new();
        let definitions = bundle["schemas"]
            .as_array()
            .ok_or_else(|| invalid("missing Team tool definitions"))?
            .iter()
            .map(|schema| {
                let name = schema["name"]
                    .as_str()
                    .ok_or_else(|| invalid("missing Team tool name"))?;
                if !settings.grants.iter().any(|grant| grant == name)
                    || settings.grants.iter().any(|grant| grant == RUN_CODE) && name != RUN_CODE
                    || !seen.insert(name)
                {
                    return Err(invalid("unexpected Team tool definition"));
                }
                let description = schema["description"]
                    .as_str()
                    .ok_or_else(|| invalid("missing Team tool description"))?
                    .to_owned();
                let input_schema = schema["parameters"]
                    .as_object()
                    .ok_or_else(|| invalid("invalid Team input schema"))?
                    .clone();
                Ok(ToolDefinition {
                    name: name.to_owned().into(),
                    description,
                    input_schema: Value::Object(input_schema),
                })
            })
            .collect::<io::Result<_>>()?;
        let instructions = serde_json::from_value(bundle["instructions"].clone())?;
        let program_grants = settings
            .grants
            .into_iter()
            .filter(|name| {
                TEAM_TOOLS.contains(&name.as_str()) || FILE_TOOLS.contains(&name.as_str())
            })
            .collect();
        Ok(Self {
            runtime,
            worker,
            deferred,
            model_selection,
            workflow_capacity,
            program_grants,
            definitions,
            instructions,
        })
    }

    pub(crate) fn execute(
        &self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
        children: Option<&Subagents>,
    ) -> io::Result<ToolReply> {
        let reply = self.runtime.block_on(async {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(cancelled()),
                result = async {
                    let running_children = children.map(Subagents::running_continuable_ids).transpose()?.unwrap_or_default();
                    let request = json!({
                        "header": session.header(), "events": session.events(),
                        "modelSelection": self.model_selection, "callId": call.id,
                        "name": call.name, "arguments": call.arguments, "runningChildren": running_children,
                    });
                    if let Some(window) = wait_window(call) {
                        return self.worker().wait(request, window, || {
                            wait_for_input(session, children, cancellation, window)
                        }).await;
                    }
                    if matches!(call.name.as_str(), SEND_TOOL | INTERRUPT_TOOL) {
                        let children = children.ok_or_else(|| invalid("subagent driver is not available"))?;
                        let method = if call.name == SEND_TOOL { "subagent/send" } else { "subagent/interrupt" };
                        return self.worker().control(request, method, |packet| {
                            subagent_control(children, session, call, &packet, cancellation)
                        }).await;
                    }
                    self.worker().execute(request, |start, events| {
                        cancellation.check()?;
                        session.commit_team_task(start, events, call)
                    }).await
                } => result,
            }
        });
        cancellation.check()?;
        let mut reply = reply?;
        crate::plugins_cli::decode_tool_reply(reply["result"].take(), &call.name)
    }
}

async fn open_worker(
    host: &ToolWorker,
    settings: Value,
    session: &mut Session,
    model_selection: &Value,
    enable_on_startup: bool,
    cancellation: &Cancellation,
) -> io::Result<(UpstreamTeam, Value)> {
    let measure_describe = settings["program"] == true && UpstreamTeam::measure_program_startup();
    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(cancelled()),
        result = async {
            let worker = UpstreamTeam::open(host, settings).await?;
            let start = measure_describe.then(Instant::now);
            let bundle = worker.describe(json!({
                "header": session.header(), "events": session.events(),
                "modelSelection": model_selection, "startup": enable_on_startup,
            }), |start, events| {
                cancellation.check()?;
                session.commit_team_startup(start, events, enable_on_startup)
            }).await;
            let bundle = match bundle {
                Ok(bundle) => bundle,
                Err(error) => {
                    let _ = worker.close().await;
                    return Err(error);
                }
            };
            if let Some(start) = start {
                let _ = writeln!(
                    io::stderr().lock(),
                    "DSHR_PTC_DESCRIBE {}",
                    json!({ "totalMs": start.elapsed().as_secs_f64() * 1000.0 })
                );
            }
            Ok((worker, bundle))
        } => result,
    }
}

fn subagent_control(
    children: &Subagents,
    session: &mut Session,
    call: &ToolCall,
    packet: &Value,
    cancellation: &Cancellation,
) -> io::Result<Value> {
    cancellation.check()?;
    let target = packet["target"]
        .as_str()
        .ok_or_else(|| invalid("subagent callback has no target"))?;
    let args: Value = serde_json::from_str(&call.arguments)?;
    if target == session.id() || args["agent"] == "lead" {
        return Ok(
            json!({"error":{"code":"UNAUTHORIZED", "message":"control requires another subagent in this tree"}}),
        );
    }
    let result = if call.name == SEND_TOOL {
        let text = args["message"]
            .as_str()
            .filter(|text| packet["message"] == *text)
            .ok_or_else(|| {
                invalid("subagent callback message differs from the active tool call")
            })?;
        children
            .send_message(session, target, text, cancellation)
            .map(|id| json!({"messageId":id}))
    } else {
        children
            .interrupt(target)
            .map(|()| json!({"accepted":true}))
    };
    match result {
        Ok(reply) => Ok(reply),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        Err(error) => {
            let code = match error.kind() {
                io::ErrorKind::PermissionDenied => "UNAUTHORIZED",
                io::ErrorKind::Unsupported | io::ErrorKind::NotFound => "NOT_RESUMABLE",
                io::ErrorKind::WouldBlock => "ACTIVATION_LIMIT_REACHED",
                io::ErrorKind::TimedOut => "DELIVERY_TIMEOUT",
                _ => "DELIVERY_UNCONFIRMED",
            };
            Ok(json!({"error":{"code":code,"message":error.to_string()}}))
        }
    }
}

fn wait_window(call: &ToolCall) -> Option<Duration> {
    if call.name != "wait_agent" {
        return None;
    }
    let args: Value = serde_json::from_str(&call.arguments).ok()?;
    let args = args.as_object()?;
    if args.is_empty() {
        return Some(Duration::from_secs(30));
    }
    if args.len() != 1 {
        return None;
    }
    let millis = args.get("timeout_ms")?.as_f64()?;
    (millis.fract() == 0.0 && (10_000.0..=3_600_000.0).contains(&millis))
        .then(|| Duration::from_millis(millis as u64))
}

fn wait_for_input(
    session: &mut Session,
    children: Option<&Subagents>,
    cancellation: &Cancellation,
    window: Duration,
) -> io::Result<Vec<String>> {
    let end = Instant::now() + window;
    loop {
        cancellation.check()?;
        if let Some(children) = children {
            children.checkpoint(
                session,
                dshr_agent_core::TurnBoundary::BeforeNextStep,
                cancellation,
            )?;
        }
        let ids = session.pending_step_message_ids();
        let remaining = end.saturating_duration_since(Instant::now());
        if !ids.is_empty() || remaining.is_zero() {
            return Ok(ids);
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "collaboration tool cancelled")
}
