use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::interactive_questions::{ASK_TOOL, ForegroundQuestions};
use dshr_agent_core::{Cancellation, Model, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::{
    DesktopWebAuth, DesktopWebConfig, ToolWorker, UpstreamTeam, literal_tool_config,
    profile::ProfilePlan,
};
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::fs_search::{
    WorkspaceFiles,
    program::{FILE_TOOLS, FileScope},
};
use crate::interactive_plan::ProgramPlanReviews;
use crate::permission::{ApprovalResponder, ShellAdmission, admit_shell};
use crate::session::ProgramGrants;
use crate::shell_cli::{ProgramShellTask, ShellBridge};
use crate::skills_cli::WorkspaceSkills;
use crate::subagent_cli::{INTERRUPT_TOOL, SEND_TOOL, Subagents, configured_max_active};
use crate::{Notification, PlanReviewDecision, PlanReviewRequest, plan_cli::EXIT_TOOL};

pub(crate) const TEAM_TOOLS: [&str; 4] = [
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

fn program_shell_admission(
    session: &mut Session,
    first: usize,
    root: &ToolCall,
    packet: &Value,
    shell_calls: &mut BTreeSet<String>,
    cancellation: &Cancellation,
    approval: Option<&mut ApprovalResponder<'_>>,
    managed: Option<(&ShellBridge<'_>, &mut Option<ProgramShellTask>)>,
) -> io::Result<Value> {
    let id = packet["subCallId"]
        .as_str()
        .ok_or_else(|| invalid("missing nested PowerShell call ID"))?;
    let name = packet["name"]
        .as_str()
        .filter(|name| *name == "pwsh" || dshr_plugin_host::JOB_TOOLS.contains(name))
        .ok_or_else(|| invalid("unknown nested PowerShell or job tool"))?;
    let dispatch = session.events()[first..].iter().rev().find(|event| {
        matches!(
            event["type"].as_str(),
            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch")
        ) && event["data"]["subCallId"] == id
    });
    if packet["startSeq"].as_u64() != Some(session.events().len() as u64)
        || !dispatch.is_some_and(|event| {
            let data = &event["data"];
            event["type"] == "tool/ptc-dispatch-start"
                && data["rootCallId"] == root.id
                && data["name"] == name
                && data.get("arguments") == packet.get("arguments")
        })
        || !shell_calls.insert(id.to_owned())
    {
        return Err(invalid("PowerShell requires a committed PTC dispatch"));
    }
    cancellation.check()?;
    crate::shell_workspace::check(session.workspace())?;
    let mut call = ToolCall {
        id: id.to_owned(),
        name: name.into(),
        arguments: serde_json::to_string(&packet["arguments"])?,
    };
    let mut receipt = if name != "pwsh" {
        start_program_shell(session, call, root, None, cancellation, managed)
    } else {
        match admit_shell(session, &call, cancellation, approval) {
            Ok(ShellAdmission::Allowed { mode, arguments }) if managed.is_some() => {
                if let Some(arguments) = arguments {
                    call.arguments = arguments;
                }
                start_program_shell(session, call, root, Some(mode), cancellation, managed)
            }
            Ok(ShellAdmission::Allowed { mode, arguments }) => json!({
                "mode": mode.name(),
                "arguments": match arguments {
                    Some(arguments) => serde_json::from_str::<Value>(&arguments)?,
                    None => packet["arguments"].clone(),
                }
            }),
            Ok(ShellAdmission::Denied(reply)) => json!({
                "failure": reply.error,
                "message": reply.content[0]["text"],
            }),
            Err(error) => json!({"failure": {"name":"Error", "code":"SHELL_ADMISSION_FAILED"},
            "message":error.to_string()}),
        }
    };
    receipt["nextSeq"] = json!(session.events().len());
    Ok(receipt)
}

fn start_program_shell(
    session: &Session,
    call: ToolCall,
    root: &ToolCall,
    mode: Option<crate::SandboxMode>,
    cancellation: &Cancellation,
    managed: Option<(&ShellBridge<'_>, &mut Option<ProgramShellTask>)>,
) -> Value {
    let result = (|| {
        let (shell, pending) = managed.ok_or_else(|| invalid("missing Desktop job owner"))?;
        if pending.is_some() {
            return Err(invalid("previous program shell call is pending"));
        }
        *pending = Some(shell.start_program(session, call, &root.id, mode, cancellation)?);
        Ok(())
    })();
    match result {
        Ok(()) => json!({"pending": true}),
        Err(error) => json!({"failure":{"name":"Error","code":"SHELL_EXECUTION_FAILED"},
            "message":error.to_string()}),
    }
}

fn poll_program_shell(
    session: &mut Session,
    root: &ToolCall,
    packet: &Value,
    shell: &ShellBridge<'_>,
    pending: &mut Option<ProgramShellTask>,
) -> io::Result<Value> {
    use tokio::sync::oneshot::error::TryRecvError;

    let task = pending
        .as_mut()
        .filter(|task| packet["subCallId"] == task.call.id)
        .ok_or_else(|| invalid("no matching program shell call"))?;
    if packet["startSeq"].as_u64() != Some(session.events().len() as u64) {
        return Err(invalid("invalid program shell checkpoint position"));
    }
    if packet["cancelled"] == true {
        task.cancellation.cancel();
    }
    let mut receipt = match task.reply.try_recv() {
        Err(TryRecvError::Empty) => json!({"pending": true}),
        result => {
            let result = result
                .map_err(|_| invalid("program shell worker closed"))
                .and_then(|result| result)
                .and_then(|reply| shell.finish_program(session, &task.call, &root.id, reply));
            *pending = None;
            match result {
                Ok(result) => json!({"result":result}),
                Err(error) => json!({"failure":{"name":"Error","code":"SHELL_EXECUTION_FAILED"},
                    "message":error.to_string()}),
            }
        }
    };
    receipt["nextSeq"] = json!(session.events().len());
    Ok(receipt)
}

pub(crate) struct TeamBridge<'a> {
    runtime: &'a Runtime,
    worker: OnceLock<UpstreamTeam>,
    deferred: Option<DeferredProgram<'a>>,
    model_selection: Value,
    workflow_capacity: usize,
    program_grants: BTreeSet<String>,
    program_todo_parallel: Option<bool>,
    program_present_limit: Option<usize>,
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) instructions: Vec<String>,
    pub(crate) plan_instructions: Option<Vec<String>>,
    pub(crate) office_instructions: Option<Vec<String>>,
    pub(crate) office_plan_instructions: Option<Vec<String>>,
}

enum ProgramUpdate {
    Events(Vec<Value>),
    PlanReview(PlanReviewRequest, mpsc::Sender<PlanReviewDecision>),
    PlanReviewClosed(String),
    Question(crate::QuestionRequest, crate::QuestionResponder),
    QuestionClosed(String, bool),
}

impl ProgramUpdate {
    fn publish(
        self,
        session: &str,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        match self {
            Self::Events(events) => {
                for event in &events {
                    notify(Notification::Committed { session, event })?;
                }
                Ok(())
            }
            Self::PlanReview(request, reply) => notify(Notification::PlanReview {
                request: &request,
                reply,
            }),
            Self::PlanReviewClosed(id) => notify(Notification::PlanReviewClosed(&id)),
            Self::Question(request, reply) => notify(Notification::Question {
                request: &request,
                reply,
            }),
            Self::QuestionClosed(id, continued) => notify(Notification::QuestionClosed {
                call_id: &id,
                continued,
            }),
        }
    }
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

pub(crate) type ProgramSubagent<'a> = dyn Fn(
        &mut dyn Model,
        &mut Session,
        &ToolCall,
        &Cancellation,
    ) -> io::Result<Result<Value, ToolReply>>
    + 'a;

#[derive(Clone, Copy)]
pub(crate) struct ProgramSubagents<'a> {
    pub(crate) invoke: &'a ProgramSubagent<'a>,
    pub(crate) children: Option<&'a Subagents>,
    pub(crate) input: Option<&'a crate::InteractiveInput>,
    pub(crate) inbox: Option<&'a crate::subagent_delivery::ChildInbox>,
}

fn subagent_binding(name: &str) -> bool {
    matches!(
        name,
        crate::subagent_cli::SPAWN_TOOL
            | crate::subagent_cli::FORK_TOOL
            | crate::subagent_models::DISCOVERY_TOOL
    ) || CONTROL_TOOLS.contains(&name)
}

fn subagent_receipt(result: Result<Value, ToolReply>) -> Value {
    match result {
        Ok(value) => json!({"isError":false, "value":value}),
        Err(reply) => json!({"isError":true, "error":{
            "name":reply.error.as_ref().map(|error| &error.name),
            "code":reply.error.as_ref().map(|error| &error.code),
            "message":reply.content.first().and_then(|block| block["text"].as_str()),
        }}),
    }
}

impl TeamSettings {
    pub(crate) fn board_worker(root: &Path, workspace: &Path, team: &Value) -> io::Result<Value> {
        let mut settings =
            Self::from_profile(None, root, &crate::team_board::board_grants(), false)?
                .with_desktop_team(Some(team))?;
        settings.config["workspace"] = json!(workspace);
        settings.config["grants"] = json!(settings.grants);
        settings.config["desktopTeamBoard"] = Value::Bool(true);
        Ok(settings.config)
    }

    pub(crate) fn with_team_relay(mut self, member: bool) -> Self {
        if self.config["desktopTeam"] == true {
            self.config["desktopTeamRelay"] = json!(if member { "member" } else { "lead" });
        }
        self
    }

    pub(crate) fn with_desktop_team(mut self, team: Option<&Value>) -> io::Result<Self> {
        let Some(team) = team else { return Ok(self) };
        let config = team
            .as_object()
            .filter(|config| config.len() == 2)
            .ok_or_else(|| invalid("invalid Desktop Team configuration"))?;
        if !config
            .get("maxTasks")
            .and_then(Value::as_u64)
            .is_some_and(|limit| (1..=9_007_199_254_740_991).contains(&limit))
            || !config.get("defaultEnabled").is_some_and(Value::is_boolean)
        {
            return Err(invalid("invalid Desktop Team settings"));
        }
        self.config["teamTools"] = Value::Bool(true);
        self.config["desktopTeam"] = Value::Bool(true);
        self.config["agent-team"] = team.clone();
        if self.config["program"] == true {
            self.grants.extend(TEAM_TOOLS.map(str::to_owned));
        }
        Ok(self)
    }

    pub(crate) fn with_desktop_questions(mut self, config: &Value) -> io::Result<Self> {
        if !matches!(config["mode"].as_str(), Some("legacy" | "timed"))
            || !config["timeout"].is_i64()
            || !matches!(config["timeout"].as_i64(), Some(-1 | 1..=2_147_483))
        {
            return Err(invalid("unexpected Desktop question configuration"));
        }
        self.config["desktopQuestions"] = config.clone();
        self.grants.push(ASK_TOOL.into());
        Ok(self)
    }
    pub(crate) fn with_desktop_program(
        mut self,
        executor: &Value,
        runtime: &Value,
        plan_section: Option<&str>,
        todo_parallel: Option<bool>,
        present_max_files: Option<usize>,
    ) -> io::Result<Self> {
        let literal = |config: &Value| {
            config.is_null() || config.is_object() && config.get("__jsExpr").is_none()
        };
        if !literal(executor)
            || !literal(runtime)
            || !runtime["launch"].is_null()
            || !matches!(runtime["executionMode"].as_str(), None | Some("per-call"))
            || runtime["scriptPersistence"] == true
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "桌面 PTC 需要本地、逐次执行的 Node 运行时配置。",
            ));
        }
        self.config["fileOnlyProgram"] = Value::Bool(true);
        self.config["tool-executor-ptc"] = executor.clone();
        self.config["ptc-runtime"] = runtime.clone();
        if let Some(section) = plan_section {
            self.config["desktopPlan"] = json!({"section":section});
            self.grants.push(EXIT_TOOL.into());
        }
        if let Some(allow_parallel) = todo_parallel {
            self.config["desktopTodoParallel"] = json!(allow_parallel);
            self.grants.push("todo_write".into());
        }
        if let Some(max_files) = present_max_files {
            self.config["desktopPresent"] = json!({"maxFiles":max_files});
            self.grants.push(crate::present::NAME.into());
        }
        Ok(self)
    }

    pub(crate) fn with_desktop_program_web(
        mut self,
        web: Option<&DesktopWebConfig>,
        auth: &DesktopWebAuth,
    ) -> Self {
        if let Some(web) = web {
            let names: Vec<_> = web.grants().collect();
            self.config["desktopWeb"] = json!({
                "grants":names, "tool":web.tool, "mounts":web.mounts(), "timeoutPolicy":web.timeout_policy,
                "environment":auth.environment, "officialRoute":auth.route_wire(), "searchAudit":web.search_audit_policy()
            });
            self.grants.extend(names.into_iter().map(str::to_owned));
        }
        self
    }

    pub(crate) fn with_desktop_program_skill(
        mut self,
        skill: Option<&crate::DesktopSkills>,
    ) -> Self {
        if let Some(skill) = skill {
            self.config["desktopSkill"] = skill.config["tool"].clone();
            self.grants.push("skill".into());
        }
        self
    }

    pub(crate) fn with_desktop_program_dependencies(
        mut self,
        settings: Option<&crate::DesktopWorkspaceDependencies>,
    ) -> Self {
        if let Some(settings) = settings {
            self.config["desktopWorkspaceDependencies"] = settings.config();
            self.grants.push(crate::workspace_dependencies::NAME.into());
        }
        self
    }

    pub(crate) fn with_desktop_program_office(
        mut self,
        office: Option<&crate::DesktopOffice>,
        names: &BTreeSet<String>,
    ) -> Self {
        if let Some(office) = office {
            self.config["desktopOffice"] = office.settings["tool"].clone();
            self.grants.extend(names.iter().cloned());
        }
        self
    }

    pub(crate) fn with_desktop_program_mcp(mut self, mcp: Option<&crate::DesktopMcp>) -> Self {
        if let Some(mcp) = mcp {
            self.config["desktopMcp"] =
                json!({ "tools": mcp.program_definitions(), "instructions": mcp.instructions });
            self.grants.extend(mcp.names().map(str::to_owned));
        }
        self
    }

    pub(crate) fn with_desktop_program_subagents(mut self, bindings: &[Value]) -> io::Result<Self> {
        let mut names = BTreeSet::new();
        for binding in bindings {
            let name = binding["name"]
                .as_str()
                .filter(|name| subagent_binding(name))
                .ok_or_else(|| invalid("unsupported Desktop PTC subagent binding"))?;
            if !names.insert(name)
                || !binding["description"].is_string()
                || !binding["parameters"].is_object()
                || !binding["output"].is_object()
            {
                return Err(invalid("invalid Desktop PTC subagent schema"));
            }
            self.grants.push(name.into());
        }
        if !bindings.is_empty() {
            self.config["desktopSubagents"] = json!(bindings);
        }
        Ok(self)
    }

    pub(crate) fn with_desktop_program_shell(
        mut self,
        shell: Option<&crate::InteractiveShell>,
    ) -> io::Result<Self> {
        if let Some(shell) = shell
            && let Some(config) = shell.config.program_config(&shell.home)?
        {
            self.config["desktopShell"] = config;
            self.grants.extend(shell.config.grants().map(str::to_owned));
        }
        Ok(self)
    }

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
            let registry = profile.upstream_version == "0.3.0-rc.1";
            let ptc_id = if registry { "tool-registry-ptc" } else { "tool-executor-ptc" };
            let configured_ptc = profile
                .entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == ptc_id)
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
                let (source, package) = match (registry, id) {
                    (true, "tool-executor-ptc") => (ptc_id, "@deepseek-ai/dsh-tool-registry-ptc"),
                    (true, "tool-executor-native") => ("tool-registry-native", "@deepseek-ai/dsh-tool-registry-native"),
                    _ => (id, package),
                };
                let settings = literal_tool_config(profile, source, package)?;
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
        model: &mut dyn Model,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
        files: Option<&WorkspaceFiles<'_>>,
        skills: Option<&WorkspaceSkills<'_>>,
        workspace_dependencies: Option<&crate::workspace_dependencies::WorkspaceDependencies<'_>>,
        office: Option<&crate::office_cli::WorkspaceOffice>,
        mcp: Option<&crate::DesktopMcp>,
        subagents: Option<ProgramSubagents<'_>>,
        team_board: Option<(&Subagents, Option<&str>)>,
        shell: Option<&ShellBridge<'_>>,
        mut approval: Option<&mut ApprovalResponder<'_>>,
        capture: Option<&dyn Fn(&Path)>,
        publish: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<(ToolReply, Option<PlanReviewDecision>, Vec<Value>)> {
        cancellation.check()?;
        let program = call.name == RUN_CODE;
        let mut request = json!({"header": session.header(), "events": session.events(),
            "modelSelection": self.model_selection, "callId": call.id, "name": call.name,
            "arguments": call.arguments, "officeActive": program && office.is_some(),
            "mcpActive": program && mcp.is_some()});
        let file_scope = if program {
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
            request["cwd"] = json!(cwd);
            request["mode"] = json!(mode.name());
            self.program_grants
                .iter()
                .any(|name| FILE_TOOLS.contains(&name.as_str()))
                .then(|| {
                    FileScope::new(
                        files.ok_or_else(|| invalid("missing run_code file tools"))?,
                        session.workspace(),
                        &cwd,
                        mode,
                        cancellation,
                    )
                })
                .transpose()?
        } else {
            if call.name != ASK_TOOL
                || !self.program_grants.contains(ASK_TOOL)
                || !session.events().last().is_some_and(|event| {
                    event["type"] == "tool/call"
                        && event["data"]["callId"] == call.id
                        && event["data"]["name"] == ASK_TOOL
                })
            {
                return Err(invalid("question callback is outside its active tool call"));
            }
            None
        };
        let worker = self.program_worker(session, cancellation)?;
        cancellation.check()?;
        let first = session.events().len();
        let program_cwd = request["cwd"].as_str().map(PathBuf::from);
        let mut delivery_receipts = BTreeMap::new();
        let mut native_events = BTreeSet::new();
        let mut pending_wait = None::<(String, Instant)>;
        let mut reported_input = BTreeSet::new();
        let mut file_calls = file_scope.as_ref().map(FileScope::dispatches);
        let mut relayed_calls = BTreeSet::new();
        let mut program_images = BTreeMap::new();
        let mut mcp_calls = BTreeMap::<String, ProgramMcpCall>::new();
        let mut shell_calls = BTreeSet::new();
        let mut pending_shell = None;
        let session_id = session.id().to_owned();
        let mut reviews = ProgramPlanReviews::default();
        let mut questions = ForegroundQuestions::default();
        let reply = self.runtime.block_on(async {
            let (updates, mut receiver) = tokio::sync::mpsc::unbounded_channel::<ProgramUpdate>();
            let send = |update| {
                updates
                    .send(update)
                    .map_err(|_| invalid("program notification stream closed"))
            };
            let mut forwarded = first;
            let execution = worker.scoped_execution(request, |method, mut packet| {
                let response = match method {
                    "run_code/isCancelled" | "ask_user_question/isCancelled" => {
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
                        let next = if program {
                            session.commit_program(
                                first,
                                cursor,
                                events,
                                call,
                                ProgramGrants {
                                    tools: &self.program_grants,
                                    todo_parallel: self.program_todo_parallel,
                                    delivery_receipts: &delivery_receipts,
                                    native_events: &native_events,
                                },
                            )?
                        } else if cursor == first as u64 && events.is_empty() {
                            cursor
                        } else {
                            return Err(invalid("unexpected question checkpoint events"));
                        };
                        Ok(json!({"nextSeq": next}))
                    }
                    "program/file-begin" | "program/file-operation" | "program/file-end" => {
                        file_calls
                            .as_mut()
                            .ok_or_else(|| invalid("no active program file tools"))?
                            .callback(
                                method,
                                packet,
                                &session.events()[first..],
                                session,
                                call,
                                capture,
                            )
                    }
                    "program/present"
                        if let (Some(maximum), Some(cwd)) =
                            (self.program_present_limit, program_cwd.as_deref()) =>
                    {
                        crate::present::authorize_program_delivery(
                            session,
                            call,
                            first,
                            cwd,
                            &packet,
                            maximum,
                            &mut delivery_receipts,
                            cancellation,
                        )
                    }
                    "program/skill"
                        if self.program_grants.contains("skill")
                            && let Some(skills) = skills =>
                    {
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            "skill",
                            &mut relayed_calls,
                        )?;
                        skills.execute_program(session, &nested, cancellation)
                    }
                    "program/workspace-dependencies"
                        if self
                            .program_grants
                            .contains(crate::workspace_dependencies::NAME)
                            && let Some(dependencies) = workspace_dependencies =>
                    {
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            crate::workspace_dependencies::NAME,
                            &mut relayed_calls,
                        )?;
                        dependencies.execute_program(&nested, cancellation)
                    }
                    "program/office" if program && let Some(office) = office => {
                        let name = packet["name"]
                            .as_str()
                            .filter(|name| {
                                crate::office_cli::NAMES.contains(name)
                                    && self.program_grants.contains(*name)
                            })
                            .ok_or_else(|| {
                                invalid("Office program callback is outside the tool grant")
                            })?;
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            name,
                            &mut relayed_calls,
                        )?;
                        let result =
                            office.execute_program(model, session, &nested, cancellation)?;
                        if let Some(receipt) =
                            ProgramImageReceipt::from_result(nested.name, &result)
                        {
                            program_images.insert(nested.id, receipt);
                        }
                        Ok(result)
                    }
                    "program/team" if program && let Some((children, root_id)) = team_board => {
                        if packet["startSeq"].as_u64() != Some(session.events().len() as u64) {
                            return Err(invalid("invalid program Team checkpoint position"));
                        }
                        let name = packet["name"]
                            .as_str()
                            .filter(|name| {
                                TEAM_TOOLS.contains(name) && self.program_grants.contains(*name)
                            })
                            .ok_or_else(|| invalid("Team callback is outside the program grant"))?;
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            name,
                            &mut relayed_calls,
                        )?;
                        let board = children
                            .team_board()
                            .ok_or_else(|| invalid("Team board is outside the live root"))?;
                        let before = session.events().len();
                        let result = if let Some(root_id) = root_id {
                            board.submit(root_id, session, &nested, cancellation)?
                        } else {
                            board.execute(session, &nested, None, cancellation, cancellation)?
                        };
                        native_events.extend(before..session.events().len());
                        Ok(json!({ "result": result, "nextSeq": session.events().len() }))
                    }
                    "program/subagent" if program && let Some(subagents) = subagents => {
                        if packet["startSeq"].as_u64() != Some(session.events().len() as u64) {
                            return Err(invalid("invalid program subagent checkpoint position"));
                        }
                        let name = packet["name"]
                            .as_str()
                            .filter(|name| {
                                subagent_binding(name) && self.program_grants.contains(*name)
                            })
                            .ok_or_else(|| {
                                invalid("subagent callback is outside the program grant")
                            })?;
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            name,
                            &mut relayed_calls,
                        )?;
                        let before = session.events().len();
                        let mut receipt = if name == "wait_agent" {
                            cancellation.check()?;
                            if pending_wait.is_some() {
                                return Err(invalid("a program inbox wait is already active"));
                            }
                            match wait_window(&nested) {
                                Some(duration) => {
                                    pending_wait = Some((nested.id, Instant::now() + duration));
                                    json!({"pending":true})
                                }
                                None => {
                                    subagent_receipt(Err(crate::subagent_control::invalid_wait()))
                                }
                            }
                        } else {
                            let result = (subagents.invoke)(model, session, &nested, cancellation);
                            native_events.extend(before..session.events().len());
                            subagent_receipt(result?)
                        };
                        receipt["nextSeq"] = json!(session.events().len());
                        Ok(receipt)
                    }
                    "program/subagent-wait" if program && let Some(subagents) = subagents => {
                        let before = session.events().len();
                        let (_, deadline) = pending_wait
                            .as_ref()
                            .filter(|(id, _)| packet["subCallId"] == *id)
                            .ok_or_else(|| invalid("unknown program inbox wait"))?;
                        if packet["startSeq"].as_u64() != Some(before as u64) {
                            return Err(invalid("invalid program wait checkpoint position"));
                        }
                        let mut receipt = if packet["cancelled"] == true {
                            pending_wait = None;
                            Value::Object(Default::default())
                        } else {
                            let ids = checkpoint_wait_inputs(
                                session,
                                subagents.children,
                                subagents.input,
                                subagents.inbox,
                                cancellation,
                            );
                            native_events.extend(before..session.events().len());
                            let ids = ids?;
                            let ready = ids.iter().any(|id| !reported_input.contains(id));
                            if ready || Instant::now() >= *deadline {
                                pending_wait = None;
                                if ready {
                                    reported_input = ids.into_iter().collect();
                                }
                                subagent_receipt(Ok(json!({"timedOut":!ready})))
                            } else {
                                json!({"pending":true})
                            }
                        };
                        receipt["nextSeq"] = json!(session.events().len());
                        Ok(receipt)
                    }
                    "program/mcp-start" if program && let Some(mcp) = mcp => {
                        cancellation.check()?;
                        let name = packet["name"]
                            .as_str()
                            .filter(|name| {
                                self.program_grants.contains(*name)
                                    && mcp.names().any(|granted| granted == *name)
                            })
                            .ok_or_else(|| {
                                invalid("MCP program callback is outside the tool grant")
                            })?;
                        let nested = committed_program_call(
                            &session.events()[first..],
                            call,
                            &packet,
                            name,
                            &mut relayed_calls,
                        )?;
                        let id = nested.id.clone();
                        mcp_calls.insert(
                            id,
                            ProgramMcpCall::start(
                                mcp.clone(),
                                session,
                                call,
                                nested,
                                &self.model_selection,
                                cancellation,
                            )?,
                        );
                        Ok(Value::Null)
                    }
                    "program/mcp-poll" | "program/mcp-cancel" if program && mcp.is_some() => {
                        let id = packet["subCallId"]
                            .as_str()
                            .ok_or_else(|| invalid("missing PTC MCP call ID"))?;
                        if method == "program/mcp-cancel" {
                            mcp_calls.remove(id);
                            Ok(Value::Null)
                        } else {
                            let pending = mcp_calls
                                .get_mut(id)
                                .ok_or_else(|| invalid("unknown PTC MCP call"))?;
                            let page = pending.poll()?;
                            if page["more"] == false {
                                if let Some(receipt) = pending.image.take() {
                                    program_images.insert(id.to_owned(), receipt);
                                }
                                mcp_calls.remove(id);
                            }
                            Ok(page)
                        }
                    }
                    "program/shell"
                        if program
                            && packet["name"]
                                .as_str()
                                .is_some_and(|name| self.program_grants.contains(name)) =>
                    {
                        program_shell_admission(
                            session,
                            first,
                            call,
                            &packet,
                            &mut shell_calls,
                            cancellation,
                            approval.as_deref_mut(),
                            shell.map(|shell| (shell, &mut pending_shell)),
                        )
                    }
                    "program/shell-poll" if let Some(shell) = shell => {
                        poll_program_shell(session, call, &packet, shell, &mut pending_shell)
                    }
                    "program/plan-review/open" if self.program_grants.contains(EXIT_TOOL) => {
                        cancellation.check()?;
                        let (request, reply) = reviews.open(session, first, call, &packet)?;
                        send(ProgramUpdate::PlanReview(request, reply))?;
                        Ok(Value::Null)
                    }
                    "program/plan-review/poll" if self.program_grants.contains(EXIT_TOOL) => {
                        cancellation.check()?;
                        let id = packet["subCallId"]
                            .as_str()
                            .ok_or_else(|| invalid("missing PTC review subcall ID"))?;
                        let decision = reviews.poll(id)?;
                        if decision.is_some() {
                            send(ProgramUpdate::PlanReviewClosed(id.into()))?;
                        }
                        Ok(json!({"decision":decision}))
                    }
                    "question/open" if self.program_grants.contains(ASK_TOOL) => {
                        cancellation.check()?;
                        let (request, reply) = questions.open(session, first, call, &packet)?;
                        send(ProgramUpdate::Question(request, reply))?;
                        Ok(Value::Null)
                    }
                    "question/poll" | "question/close"
                        if self.program_grants.contains(ASK_TOOL) =>
                    {
                        let id = packet["questionCallId"]
                            .as_str()
                            .ok_or_else(|| invalid("missing question call ID"))?;
                        if method == "question/poll" {
                            cancellation.check()?;
                            return Ok(json!({"decision": questions.poll(id)?}));
                        }
                        if questions.close(id) {
                            send(ProgramUpdate::QuestionClosed(
                                id.into(),
                                packet["continued"] == true,
                            ))?;
                        }
                        Ok(Value::Null)
                    }
                    _ => Err(invalid("unexpected interactive tool callback")),
                };
                let events = session.events();
                if forwarded < events.len() {
                    send(ProgramUpdate::Events(events[forwarded..].to_vec()))?;
                    forwarded = events.len();
                }
                response
            });
            tokio::pin!(execution);
            loop {
                tokio::select! {
                    biased;
                    Some(update) = receiver.recv() => update.publish(&session_id, publish)?,
                    () = cancellation.cancelled(), if !program => break Err(cancelled()),
                    result = &mut execution => {
                        while let Ok(update) = receiver.try_recv() {
                            update.publish(&session_id, publish)?;
                        }
                        break result;
                    }
                }
            }
        });
        let mcp_unsettled = !mcp_calls.is_empty();
        mcp_calls.clear();
        let closed = reviews
            .close_pending()
            .map(|id| publish(Notification::PlanReviewClosed(&id)));
        for id in questions.pending_ids() {
            publish(Notification::QuestionClosed {
                call_id: &id,
                continued: false,
            })?;
        }
        if let Some(task) = pending_shell {
            task.cancellation.cancel();
            let settled = task
                .reply
                .blocking_recv()
                .map_err(|_| invalid("program shell worker closed"))
                .and_then(|result| result)
                .and_then(|result| {
                    shell
                        .expect("active Desktop job owner")
                        .finish_program(session, &task.call, &call.id, result)
                });
            // The outcome of a failed program takes precedence over the cleanup report.
            reply?;
            settled?;
            return Err(invalid("run_code finished before its shell call settled"));
        }
        let mut reply = reply?;
        closed.transpose()?;
        if mcp_unsettled {
            return Err(invalid("run_code finished before its MCP calls settled"));
        }
        if reply["nextSeq"].as_u64() != Some(session.events().len() as u64) {
            return Err(invalid("run_code result disagrees with its checkpoint"));
        }
        if program {
            session.verify_program(
                first,
                call,
                ProgramGrants {
                    tools: &self.program_grants,
                    todo_parallel: self.program_todo_parallel,
                    delivery_receipts: &delivery_receipts,
                    native_events: &native_events,
                },
            )?;
        }
        if let Some(files) = &file_calls {
            files.verify()?;
        }
        cancellation.check()?;
        let decision = reviews.settle(&session.events()[first..], reply["concluded"] == true)?;
        let contexts = verified_program_images(
            &session.events()[first..],
            reply["additionalContexts"].take(),
            program_images,
        )?;
        let reply = crate::plugins_cli::decode_tool_reply(reply["result"].take(), &call.name)?;
        Ok((reply, decision, contexts))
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
        let program_todo_parallel = settings.config["desktopTodoParallel"].as_bool();
        let program_present_limit = settings.config["desktopPresent"]["maxFiles"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok());
        let desktop_skill = settings.config["desktopSkill"].is_object();
        let desktop_dependencies = settings.config["desktopWorkspaceDependencies"].is_object();
        let desktop_office = settings.config["desktopOffice"].is_object();
        let desktop_subagents = settings.config["desktopSubagents"].is_array();
        let mcp_grants: BTreeSet<String> = settings.config["desktopMcp"]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str())
            .map(str::to_owned)
            .collect();
        let desktop_questions = settings.config["desktopQuestions"].is_object();
        let shell_grants: BTreeSet<String> = settings.config["desktopShell"]["grants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let enable_on_startup = startup && settings.config["agent-team"]["defaultEnabled"] == true;
        let workflow_capacity = if settings.grants.iter().any(|grant| grant == WORKFLOW) {
            configured_max_active(&settings.config["subagent"])?
        } else {
            0
        };
        settings.config["workspace"] = json!(session.workspace());
        settings.config["grants"] = json!(settings.grants);
        if session.header()["origin"] == "subagent" && settings.config["fileOnlyProgram"] == true {
            settings.config["desktopChildProgram"] = Value::Bool(true);
        }
        let web_grants: BTreeSet<String> = settings.config["desktopWeb"]["grants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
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
        let plan_instructions = serde_json::from_value(bundle["planInstructions"].clone())?;
        let office_instructions = serde_json::from_value(bundle["officeInstructions"].clone())?;
        let office_plan_instructions =
            serde_json::from_value(bundle["officePlanInstructions"].clone())?;
        let program_grants = settings
            .grants
            .into_iter()
            .filter(|name| {
                TEAM_TOOLS.contains(&name.as_str())
                    || FILE_TOOLS.contains(&name.as_str())
                    || name == EXIT_TOOL
                    || name == ASK_TOOL && desktop_questions
                    || shell_grants.contains(name)
                    || name == "todo_write" && program_todo_parallel.is_some()
                    || name == crate::present::NAME && program_present_limit.is_some()
                    || name == "skill" && desktop_skill
                    || name == crate::workspace_dependencies::NAME && desktop_dependencies
                    || desktop_office && crate::office_cli::NAMES.contains(&name.as_str())
                    || desktop_subagents && subagent_binding(name)
                    || mcp_grants.contains(name)
                    || web_grants.contains(name)
            })
            .collect();
        Ok(Self {
            runtime,
            worker,
            deferred,
            model_selection,
            workflow_capacity,
            program_grants,
            program_todo_parallel,
            program_present_limit,
            definitions,
            instructions,
            plan_instructions,
            office_instructions,
            office_plan_instructions,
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
                            wait_for_input(session, children, None, None, cancellation, window)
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

pub(crate) fn wait_window(call: &ToolCall) -> Option<Duration> {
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

pub(crate) fn wait_for_input(
    session: &mut Session,
    children: Option<&Subagents>,
    input: Option<&crate::InteractiveInput>,
    inbox: Option<&crate::subagent_delivery::ChildInbox>,
    cancellation: &Cancellation,
    window: Duration,
) -> io::Result<Vec<String>> {
    let end = Instant::now() + window;
    loop {
        let ids = checkpoint_wait_inputs(session, children, input, inbox, cancellation)?;
        let remaining = end.saturating_duration_since(Instant::now());
        if !ids.is_empty() || remaining.is_zero() {
            return Ok(ids);
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn checkpoint_wait_inputs(
    session: &mut Session,
    children: Option<&Subagents>,
    input: Option<&crate::InteractiveInput>,
    inbox: Option<&crate::subagent_delivery::ChildInbox>,
    cancellation: &Cancellation,
) -> io::Result<Vec<String>> {
    use crate::TurnBoundary::BeforeNextStep;
    cancellation.check()?;
    if let Some(inbox) = inbox {
        inbox.drain(session, false, cancellation)?;
    }
    if let Some(input) = input {
        input.checkpoint(session, BeforeNextStep, cancellation, false)?;
    }
    if let Some(children) = children {
        children.checkpoint(session, BeforeNextStep, cancellation)?;
    }
    Ok(session.pending_step_message_ids())
}

struct ProgramImageReceipt {
    name: String,
    content: Value,
}

impl ProgramImageReceipt {
    fn from_result(name: String, result: &Value) -> Option<Self> {
        let content = &result["content"];
        (result["isError"] == false
            && content
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image")))
        .then(|| Self {
            name,
            content: content.clone(),
        })
    }
}

fn verified_program_images(
    events: &[Value],
    contexts: Value,
    mut receipts: BTreeMap<String, ProgramImageReceipt>,
) -> io::Result<Vec<Value>> {
    let contexts: Vec<Value> = serde_json::from_value::<Option<_>>(contexts)?.unwrap_or_default();
    let mut received = contexts.iter();
    for event in events
        .iter()
        .filter(|event| event["type"] == "tool/ptc-dispatch")
    {
        let dispatch = &event["data"];
        if let Some(expected) = dispatch["subCallId"]
            .as_str()
            .and_then(|id| receipts.remove(id))
        {
            if dispatch["name"] != expected.name {
                return Err(invalid("deferred image belongs to a different PTC tool"));
            }
            if dispatch["isError"] == true {
                continue;
            }
            let Some(message) = received.next() else {
                return Err(invalid("missing deferred program image context"));
            };
            if dispatch["isError"] != false
                || dispatch["content"] != expected.content
                || message["content"] != expected.content
                || message["role"] != "user"
                || message["source"] != json!({"kind":"ptc-mode"})
                || !message["id"].as_str().is_some_and(|id| !id.is_empty())
            {
                return Err(invalid(
                    "deferred program context differs from its committed tool result",
                ));
            }
        }
    }
    if received.next().is_some() || !receipts.is_empty() {
        return Err(invalid("unexpected deferred program image context"));
    }
    Ok(contexts)
}

struct ProgramMcpCall {
    cancellation: Cancellation,
    reply: std::sync::mpsc::Receiver<io::Result<Value>>,
    name: String,
    payload: String,
    position: usize,
    image: Option<ProgramImageReceipt>,
}

impl ProgramMcpCall {
    fn start(
        mcp: crate::DesktopMcp,
        session: &Session,
        root: &ToolCall,
        call: ToolCall,
        model_selection: &Value,
        parent: &Cancellation,
    ) -> io::Result<Self> {
        let cancellation = parent.child();
        let signal = cancellation.clone();
        let session = crate::DesktopMcpSession::resolve(session, parent)?;
        let root = root.id.clone();
        let name = call.name.clone();
        let model_selection = model_selection.clone();
        let (send, reply) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("dshr-ptc-mcp".into())
            .spawn(move || {
                let _ = send.send(mcp.dispatch(
                    &session,
                    &call,
                    Some(&root),
                    &model_selection,
                    &signal,
                ));
            })?;
        Ok(Self {
            cancellation,
            reply,
            name,
            payload: String::new(),
            position: 0,
            image: None,
        })
    }

    fn poll(&mut self) -> io::Result<Value> {
        if self.payload.is_empty() {
            let result = match self.reply.try_recv() {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => return Ok(json!({"error": error.to_string(), "more": false})),
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(Value::Null),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(invalid("PTC MCP worker closed"));
                }
            };
            self.image = ProgramImageReceipt::from_result(self.name.clone(), &result);
            self.payload = serde_json::to_string(&result)?;
        }
        let end = self
            .payload
            .floor_char_boundary((self.position + 256 * 1024).min(self.payload.len()));
        let part = &self.payload[self.position..end];
        self.position = end;
        Ok(json!({"part": part, "more": end < self.payload.len()}))
    }
}

impl Drop for ProgramMcpCall {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

fn committed_program_call(
    events: &[Value],
    root: &ToolCall,
    packet: &Value,
    name: &str,
    seen: &mut BTreeSet<String>,
) -> io::Result<ToolCall> {
    let id = packet["subCallId"]
        .as_str()
        .ok_or_else(|| invalid("missing nested tool call ID"))?;
    let dispatch = events.iter().rev().find(|event| {
        matches!(
            event["type"].as_str(),
            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch")
        ) && event["data"]["subCallId"] == id
    });
    if !dispatch.is_some_and(|event| {
        let data = &event["data"];
        event["type"] == "tool/ptc-dispatch-start"
            && data["rootCallId"] == root.id
            && data["parentCallId"] == root.id
            && data["name"] == name
            && data.get("arguments") == packet.get("arguments")
    }) || !seen.insert(id.to_owned())
    {
        return Err(invalid(format!("{name} requires a committed PTC dispatch")));
    }
    Ok(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: packet["arguments"].to_string(),
    })
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "collaboration tool cancelled")
}
