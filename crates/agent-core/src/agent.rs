use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use crate::compaction::{CompactionConfig, CompactionOwner, Policy, Region};
use crate::goals::{GoalRuntime, GoalSettings, GoalTool, IdleGoal};
use crate::model_retry::{self, ModelRetryPolicy, RequestFailure};
use crate::permission::{
    ApprovalResponder, FileAdmission, ShellAdmission, admit_file, admit_profile_management,
    admit_shell,
};
use crate::recovery::interrupted_tool_result;
use crate::repeat_tool_reminder::{RepeatChain, RepeatToolReminder};
use crate::request::RequestAdmission;
use crate::session::surface_operation;
use crate::system_prompt;
use crate::token_meter::TokenMeter;
use crate::workspace_changes::{DesktopWorkspaceChanges, WorkspaceCapture};
use crate::{
    Cancellation, Model, ModelBlock, ModelDelta, ModelFinish, ModelInput, ModelOutput, SandboxMode,
    Session, SessionTitles, TextKind, ToolCall, ToolDefinition, invalid, new_id, now,
};

pub struct Tool<'a> {
    pub definition: ToolDefinition,
    pub execute: ToolExecution<'a>,
}

type ExternalTool<'a> =
    dyn FnMut(&mut Session, &ToolCall, &Cancellation) -> io::Result<ToolReply> + 'a;
type ModelTool<'a> =
    dyn FnMut(&mut dyn Model, &mut Session, &ToolCall, &Cancellation) -> io::Result<ToolReply> + 'a;
type ShellTool<'a> =
    dyn FnMut(&mut Session, &ToolCall, SandboxMode, &Cancellation) -> io::Result<ToolReply> + 'a;
type ProgramTool<'a> = dyn FnMut(
        &mut dyn Model,
        &mut Session,
        &ToolCall,
        &Cancellation,
        bool,
        Option<&mut ApprovalResponder<'_>>,
        Option<&dyn Fn(&Path)>,
        &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<(ToolReply, Option<crate::PlanReviewDecision>, Vec<Value>)>
    + 'a;

pub enum ToolExecution<'a> {
    Native(fn(&Path, &Value, &Cancellation) -> io::Result<String>),
    External(&'a mut ExternalTool<'a>),
    Shared,
    WithModel(&'a mut ModelTool<'a>),
    Shell(&'a mut ShellTool<'a>),
    Program(&'a mut ProgramTool<'a>),
    ProfileManagement {
        profile: &'a Path,
        execute: &'a mut (
                    dyn FnMut(
            crate::ApprovedProfileCall<'_>,
            &Cancellation,
        ) -> io::Result<ToolReply>
                        + 'a
                ),
    },
    Goal(GoalTool),
    Present(usize),
    PlanReview,
}

/// Tool bridge for one shared Cordis host.
pub trait SharedTools {
    /// Resolve permission to run each call concurrently before dispatch.
    fn concurrent(
        &self,
        session: &Session,
        calls: &[&ToolCall],
        cancel: &Cancellation,
    ) -> io::Result<Vec<bool>>;
    /// Execute committed calls and return one result per call in input order.
    fn execute(
        &self,
        session: &mut Session,
        calls: &[&ToolCall],
        cancel: &Cancellation,
    ) -> io::Result<Vec<ToolReply>>;
}

pub type ModelProducer<'a> = dyn FnMut(
        &Cancellation,
        &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput>
    + 'a;

/// A profile model waterfall operating on the current Rust model stream.
pub trait SharedModelStream {
    fn sync(&self, session: &Session, cancel: &Cancellation) -> io::Result<()>;

    fn stream(
        &self,
        request: Value,
        cancel: &Cancellation,
        produce: &mut ModelProducer<'_>,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput>;
}

pub struct ToolReply {
    pub content: Vec<Value>,
    pub error: Option<ToolFailure>,
    pub meta: Option<Value>,
}

#[derive(Serialize)]
pub struct ToolFailure {
    pub name: String,
    pub code: String,
}

impl ToolReply {
    pub fn text(text: String, meta: Option<Value>) -> Self {
        let mut block = json!({"type": "text"});
        block["text"] = Value::String(text);
        Self {
            content: vec![block],
            error: None,
            meta,
        }
    }

    pub fn failure(text: String, name: &str, code: &str) -> Self {
        let mut reply = Self::text(text, None);
        reply.error = Some(ToolFailure {
            name: name.to_owned(),
            code: code.to_owned(),
        });
        reply
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Notification<'a> {
    Text {
        session: &'a str,
        turn: u64,
        step: u64,
        text: &'a str,
    },
    Committed {
        session: &'a str,
        event: &'a Value,
    },
    /// Model output for callers with interactive input. The CLI event format is unchanged.
    #[serde(skip)]
    AssistantDelta(AssistantDelta<'a>),
    #[serde(skip)]
    PlanReview {
        request: &'a crate::PlanReviewRequest,
        reply: std::sync::mpsc::Sender<crate::PlanReviewDecision>,
    },
    #[serde(skip)]
    PlanReviewClosed(&'a str),
    #[serde(skip)]
    Question {
        request: &'a crate::QuestionRequest,
        reply: crate::QuestionResponder,
    },
    #[serde(skip)]
    QuestionClosed {
        call_id: &'a str,
        continued: bool,
    },
}

pub struct AssistantDelta<'a> {
    pub turn: u64,
    pub step: u64,
    pub started_after_seq: usize,
    pub time: u64,
    pub block: crate::ModelDelta<'a>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum TurnOutcome {
    Completed,
    Blocked,
    MaxTokens,
    Aborted,
}

#[derive(Clone, Copy)]
pub enum TurnBoundary {
    BeforeNextStep,
    Idle,
    AfterTurn,
}

pub struct Agent<'a> {
    model: &'a mut dyn Model,
    tools: BTreeMap<Cow<'static, str>, &'a mut Tool<'a>>,
    shared_tools: Option<&'a dyn SharedTools>,
    shared_model: Option<&'a dyn SharedModelStream>,
    authorize: &'a dyn Fn(&str) -> bool,
    approval_responder: Option<&'a mut ApprovalResponder<'a>>,
    file_writable_roots: &'a [PathBuf],
    tool_order: Option<Vec<Cow<'static, str>>>,
    initial_system_prompt: Option<String>,
    program_plan_prompt: Option<String>,
    program_office_prompt: Option<String>,
    program_office_plan_prompt: Option<String>,
    plan_policy: Option<String>,
    adopt_plan_prompt: bool,
    model_retry: Option<ModelRetryPolicy>,
    compaction: Option<CompactionConfig>,
    image_offload: bool,
    step_context: Option<&'a mut StepContext<'a>>,
    pre_step: Option<&'a mut PreStep<'a>>,
    turn_checkpoint: Option<&'a mut TurnCheckpoint<'a>>,
    interactive_input: Option<&'a crate::InteractiveInput>,
    session_references: Option<crate::session_references::SessionReferences<'a>>,
    preserve_inbox_on_cancel: bool,
    titles: Option<SessionTitles>,
    repeat_tool_reminder: Option<RepeatToolReminder>,
    tool_result_filter: Option<&'a mut ToolResultFilter<'a>>,
    goals: Option<GoalRuntime>,
    terminal_tool: Option<&'static str>,
    workspace_changes: Option<(&'a tokio::runtime::Runtime, &'a DesktopWorkspaceChanges)>,
    office_activation: Option<&'a [String]>,
}

type StepContext<'a> =
    dyn FnMut(&Session, u64, &[String], &Cancellation) -> io::Result<Vec<Value>> + 'a;
type PreStep<'a> =
    dyn FnMut(&Session, u64, u64, Vec<Value>, &Cancellation) -> io::Result<StepInput> + 'a;

/// The input decision returned by an Agent's host before it opens a step.
pub enum StepInput {
    Enter(Vec<Value>),
    Reject,
}
type TurnCheckpoint<'a> = dyn FnMut(&mut Session, TurnBoundary) -> io::Result<()> + 'a;
type ToolResultFilter<'a> = dyn FnMut(&Session, &ToolCall, &mut ToolReply, &Cancellation) + 'a;

struct AttemptFailure {
    error: io::Error,
    visible: bool,
}

struct SuccessfulAttempt {
    output: ModelOutput,
    first_call_seq: Option<usize>,
}

impl<'a> Agent<'a> {
    pub fn new(
        model: &'a mut dyn Model,
        tools: &'a mut [Tool<'a>],
        authorize: &'a dyn Fn(&str) -> bool,
    ) -> Self {
        let tools = tools
            .iter_mut()
            .map(|tool| (tool.definition.name.clone(), tool))
            .collect();
        Self {
            model,
            tool_order: None,
            tools,
            shared_tools: None,
            shared_model: None,
            authorize,
            approval_responder: None,
            file_writable_roots: &[],
            initial_system_prompt: None,
            program_plan_prompt: None,
            program_office_prompt: None,
            program_office_plan_prompt: None,
            plan_policy: None,
            adopt_plan_prompt: false,
            model_retry: None,
            compaction: None,
            image_offload: false,
            step_context: None,
            pre_step: None,
            turn_checkpoint: None,
            interactive_input: None,
            session_references: None,
            preserve_inbox_on_cancel: false,
            titles: None,
            repeat_tool_reminder: None,
            tool_result_filter: None,
            goals: None,
            terminal_tool: None,
            workspace_changes: None,
            office_activation: None,
        }
    }

    pub fn with_model_retry(mut self, policy: Option<ModelRetryPolicy>) -> Self {
        self.model_retry = policy;
        self
    }

    pub fn with_goals(mut self, settings: Option<GoalSettings>) -> Self {
        self.goals = settings.map(GoalRuntime::new);
        self
    }

    pub(crate) fn with_plan_policy(mut self, section: String) -> Self {
        self.plan_policy = Some(section);
        self.adopt_plan_prompt = true;
        self
    }

    pub(crate) fn with_program_plan_prompt(mut self, prompt: String) -> Self {
        self.program_plan_prompt = Some(prompt);
        self
    }

    pub(crate) fn with_office_activation(mut self, skills: &'a [String]) -> Self {
        self.office_activation = Some(skills);
        self
    }

    pub(crate) fn with_program_office_prompt(
        mut self,
        prompt: String,
        plan: Option<String>,
    ) -> Self {
        self.program_office_prompt = Some(prompt);
        self.program_office_plan_prompt = plan;
        self
    }

    fn system_text(&self, session: &Session, office_active: bool) -> Option<Cow<'_, str>> {
        let (active, entered) = session.plan_mode_status();
        let baseline = self
            .program_office_plan_prompt
            .as_deref()
            .filter(|_| office_active)
            .or(self.program_plan_prompt.as_deref())
            .filter(|_| entered)
            .or(self
                .program_office_prompt
                .as_deref()
                .filter(|_| office_active))
            .or(self.initial_system_prompt.as_deref());
        match self.plan_policy.as_deref().filter(|_| active) {
            Some(policy) => Some(match baseline.filter(|text| !text.is_empty()) {
                Some(base) => Cow::Owned(format!("{base}\n\n{policy}")),
                None => Cow::Borrowed(policy),
            }),
            None => baseline.map(Cow::Borrowed),
        }
    }

    pub fn with_approval_responder(mut self, responder: &'a mut ApprovalResponder<'a>) -> Self {
        self.approval_responder = Some(responder);
        self
    }

    pub fn with_file_writable_roots(mut self, roots: &'a [PathBuf]) -> Self {
        self.file_writable_roots = roots;
        self
    }

    pub fn with_auto_compaction(mut self, config: Option<CompactionConfig>) -> Self {
        self.compaction = config;
        self
    }

    pub fn with_image_offload(mut self, enabled: bool) -> Self {
        self.image_offload = enabled;
        self
    }

    pub fn with_step_context(mut self, context: &'a mut StepContext<'a>) -> Self {
        self.step_context = Some(context);
        self
    }

    pub fn with_pre_step(mut self, hook: &'a mut PreStep<'a>) -> Self {
        self.pre_step = Some(hook);
        self
    }

    pub fn with_shared_tools(mut self, tools: &'a dyn SharedTools) -> Self {
        self.shared_tools = Some(tools);
        self
    }

    pub fn with_shared_model(mut self, model: &'a dyn SharedModelStream) -> Self {
        self.shared_model = Some(model);
        self
    }

    pub fn with_turn_checkpoint(mut self, checkpoint: &'a mut TurnCheckpoint<'a>) -> Self {
        self.turn_checkpoint = Some(checkpoint);
        self
    }

    pub(crate) fn with_workspace_changes(
        mut self,
        runtime: &'a tokio::runtime::Runtime,
        settings: &'a DesktopWorkspaceChanges,
    ) -> Self {
        self.workspace_changes = Some((runtime, settings));
        self
    }

    pub(crate) fn with_interactive_input(mut self, input: &'a crate::InteractiveInput) -> Self {
        self.interactive_input = Some(input);
        self
    }

    pub(crate) fn with_session_references(
        mut self,
        references: crate::session_references::SessionReferences<'a>,
    ) -> Self {
        self.session_references = Some(references);
        self
    }

    fn has_checkpoint(&self) -> bool {
        self.turn_checkpoint.is_some() || self.interactive_input.is_some()
    }

    /// A targeted interruption of a continuable child preserves unclaimed durable input.
    pub fn with_preserved_inbox_on_cancel(mut self) -> Self {
        self.preserve_inbox_on_cancel = true;
        self
    }

    pub fn with_session_titles(mut self, titles: Option<SessionTitles>) -> Self {
        self.titles = titles;
        self
    }

    pub fn with_repeat_tool_reminder(mut self, settings: Option<RepeatToolReminder>) -> Self {
        self.repeat_tool_reminder = settings;
        self
    }

    pub fn with_tool_result_filter(mut self, filter: &'a mut ToolResultFilter<'a>) -> Self {
        self.tool_result_filter = Some(filter);
        self
    }

    /// Run one child turn and conclude it when the named tool commits successfully.
    pub fn with_terminal_tool(mut self, name: &'static str) -> Self {
        self.terminal_tool = Some(name);
        self
    }

    /// Set the opening prompt and model-facing tool order for a resolved profile.
    pub fn with_profile_prompt(
        mut self,
        prompt: String,
        tool_order: Option<Vec<Cow<'static, str>>>,
    ) -> io::Result<Self> {
        if let Some(order) = &tool_order {
            let names: HashSet<&str> = order.iter().map(Cow::as_ref).collect();
            if names.len() != order.len()
                || names.len() != self.tools.len()
                || !self.tools.keys().all(|name| names.contains(name.as_ref()))
            {
                return Err(invalid(
                    "profile tool order does not match the registered definitions",
                ));
            }
        }
        self.initial_system_prompt = Some(prompt);
        self.tool_order = tool_order;
        Ok(self)
    }

    pub fn run(
        &mut self,
        session: &mut Session,
        prompt: &str,
        image_paths: &[PathBuf],
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        let result = self.run_inputs(session, prompt, image_paths, cancellation, notify);
        let cleanup = self.checkpoint(session, TurnBoundary::AfterTurn, cancellation, notify);
        result.and_then(|outcome| cleanup.map(|()| outcome))
    }

    /// Reconcile the caller's already merged plan section through a fresh request prefix.
    pub fn with_adopted_plan_prompt(mut self) -> Self {
        self.adopt_plan_prompt = true;
        self
    }

    /// Drive a user turn already admitted to the durable inbox by a command.
    pub fn run_queued(
        &mut self,
        session: &mut Session,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        if !self.has_queued_input(session) {
            return Err(invalid("there is no queued user input"));
        }
        let result = self.drive_inputs(session, None, false, cancellation, notify);
        let cleanup = self.checkpoint(session, TurnBoundary::AfterTurn, cancellation, notify);
        result.and_then(|outcome| cleanup.map(|()| outcome))
    }

    pub(crate) fn run_armed_goal(
        &mut self,
        session: &mut Session,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        let result = self.drive_inputs(session, None, true, cancellation, notify);
        let cleanup = self.checkpoint(session, TurnBoundary::AfterTurn, cancellation, notify);
        result.and_then(|outcome| cleanup.map(|()| outcome))
    }

    pub(crate) fn run_submitted(
        &mut self,
        session: &mut Session,
        prompt: &crate::SubmittedPrompt,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        if session
            .local_events()
            .iter()
            .flat_map(crate::interactive_input::prompt_receipts)
            .any(|(id, _)| id == prompt.request_id)
        {
            return Ok(TurnOutcome::Completed);
        }
        let message = if prompt.content.is_empty() {
            if crate::continuation::eligible_failure(
                session.header(),
                session.events(),
                &session.inbox,
            )
            .is_none()
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "会话当前无法继续",
                ));
            }
            prompt.retry_message()?
        } else {
            prompt.message()?
        };
        let admitted = session.inbox.enqueue_turn(vec![message]);
        commit_and_notify(session, vec![admitted], notify)?;
        self.run_queued(session, cancellation, notify)
    }

    fn has_queued_input(&self, session: &Session) -> bool {
        session.inbox.has_turn_inputs()
            || (self.preserve_inbox_on_cancel && session.inbox.has_step_inputs())
    }

    fn checkpoint(
        &mut self,
        session: &mut Session,
        boundary: TurnBoundary,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let from = session.events().len();
        let idle_hook = matches!(boundary, TurnBoundary::Idle) && self.turn_checkpoint.is_some();
        if let Some(input) = self.interactive_input {
            input.checkpoint(session, boundary, cancellation, !idle_hook)?;
        }
        if let Some(checkpoint) = &mut self.turn_checkpoint
            && (!matches!(boundary, TurnBoundary::Idle) || !session.inbox.has_turn_inputs())
        {
            checkpoint(session, boundary)?;
        }
        if idle_hook && let Some(input) = self.interactive_input {
            input.checkpoint(session, boundary, cancellation, true)?;
        }
        for event in &session.events()[from..] {
            notify(Notification::Committed {
                session: session.id(),
                event,
            })?;
        }
        Ok(())
    }

    fn drain_permissions(&mut self, run: &mut Run<'_>) -> io::Result<()> {
        let Some(input) = self.interactive_input else {
            return Ok(());
        };
        let from = run.session.events().len();
        input.drain_permissions(run.session)?;
        for event in &run.session.events()[from..] {
            (run.notify)(Notification::Committed {
                session: run.session.id(),
                event,
            })?;
        }
        Ok(())
    }

    fn run_inputs(
        &mut self,
        session: &mut Session,
        prompt: &str,
        image_paths: &[PathBuf],
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        if prompt.trim().is_empty() {
            return Err(invalid("prompt is empty"));
        }
        let mut content = vec![json!({"type": "text", "text": prompt})];
        match self.model.attach_images(image_paths, cancellation) {
            Ok(images) => content.extend(images),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return Ok(TurnOutcome::Aborted);
            }
            Err(error) => return Err(error),
        }
        let user = json!({"id": new_id()?, "role": "user", "source": {"kind": "user"},
            "content": content});
        self.drive_inputs(session, Some(user), false, cancellation, notify)
    }

    fn drive_inputs(
        &mut self,
        session: &mut Session,
        user: Option<Value>,
        goal_only: bool,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        if self.preserve_inbox_on_cancel && cancellation.is_cancelled() {
            return Ok(TurnOutcome::Aborted);
        }
        if let Some(goals) = &mut self.goals {
            if let Some(input) = self.interactive_input {
                goals.bind_activation(input.goal_activation());
            } else {
                goals.disarm();
            }
            goals.start(session)?;
        }
        // Goal reservations from a previous driver are never armed on reopening.
        let stale = session.inbox.discard_goal_reservations();
        if !stale.is_empty() {
            commit_and_notify(session, stale, notify)?;
        }
        let mut outcome = if goal_only {
            TurnOutcome::Completed
        } else {
            self.run_turn(session, user, cancellation, notify)?
        };
        if self.terminal_tool.is_some() {
            return Ok(outcome);
        }
        while matches!(outcome, TurnOutcome::Completed | TurnOutcome::MaxTokens) {
            if outcome == TurnOutcome::MaxTokens
                && let Some(goals) = &mut self.goals
            {
                goals.disarm();
            }
            if self.interactive_input.is_some()
                || (self.turn_checkpoint.is_some() && !self.has_queued_input(session))
            {
                self.checkpoint(session, TurnBoundary::Idle, cancellation, notify)?;
            }
            if cancellation.is_cancelled() {
                return Ok(TurnOutcome::Aborted);
            }
            let next = if self.has_queued_input(session) {
                None
            } else {
                match self
                    .goals
                    .as_mut()
                    .map(|goals| goals.idle(session))
                    .transpose()?
                    .flatten()
                {
                    Some(IdleGoal::Round(message)) => Some(message),
                    Some(IdleGoal::Block(event)) => {
                        commit_and_notify(session, vec![event], notify)?;
                        break;
                    }
                    None => break,
                }
            };
            outcome = self.run_turn(session, next, cancellation, notify)?;
        }
        Ok(outcome)
    }

    fn run_turn(
        &mut self,
        session: &mut Session,
        user: Option<Value>,
        cancellation: &Cancellation,
        notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    ) -> io::Result<TurnOutcome> {
        let goal_source = user
            .as_ref()
            .map(|user| &user["source"])
            .filter(|source| source["kind"] == "goal")
            .cloned();
        let (turn, recovery) = session.prepare_turn()?;
        let title_observed = session.events().len();
        let automatic_compaction = self
            .compaction
            .as_ref()
            .is_some_and(CompactionConfig::auto_enabled);
        let office_active = self.office_activation.is_none()
            || self.program_office_prompt.is_none() && crate::office_cli::in_latest_header(session);
        let mut run = Run {
            session,
            cancellation,
            notify,
            turn,
            step: 1,
            instruction_touches: Vec::new(),
            compaction_policy: self
                .compaction
                .as_ref()
                .filter(|_| automatic_compaction)
                .and_then(|config| {
                    config.policy(
                        self.model.provider(),
                        self.model.name(),
                        self.model.request_metadata()?,
                    )
                }),
            token_meter: TokenMeter::default(),
            automatic_compaction,
            title_prepared: false,
            title_observed,
            adopt_plan_prompt: self.adopt_plan_prompt,
            repeat_chain: None,
            concluded: false,
            approved_plan_exit: false,
            changes: None,
            office_active,
            deferred_contexts: Vec::new(),
        };
        if !recovery.is_empty() {
            run.commit(recovery)?;
        }
        if self.plan_policy.is_some() {
            run.apply_plan()?;
        }
        let mut admission = RequestAdmission::new(
            self.model,
            &ordered_definitions(
                &self.tools,
                self.tool_order.as_deref(),
                self.plan_policy.is_none() || run.session.plan_mode_status().1,
                run.office_active,
            ),
            run.session.events(),
        );
        if goal_source.is_some()
            && let Some(admission) = &mut admission
        {
            admission.starts_series = true;
        }
        let switching = run.check_switch(admission.as_ref());
        let mut drafts = Vec::new();
        let user = if run.session.inbox.has_turn_inputs() {
            if let Some(user) = user {
                drafts.push(run.session.inbox.enqueue_turn(vec![user]));
            }
            None
        } else {
            user
        };
        let mut pre_step = self.pre_step.take();
        let drafted = run.draft_step(
            &mut drafts,
            user,
            self.system_text(run.session, run.office_active).as_deref(),
            if switching { None } else { admission.as_mut() },
            pre_step.as_deref_mut(),
            false,
        );
        self.pre_step = pre_step;
        if let Some(outcome) = drafted? {
            return Ok(outcome);
        }
        let context_window = self
            .session_references
            .as_ref()
            .and_then(|_| self.model.request_metadata())
            .map(|metadata| metadata.context_window);
        let mut preparation_error = run
            .prepare_references(
                &mut drafts,
                self.session_references.as_mut(),
                context_window,
            )
            .err();
        if preparation_error.is_none() && self.step_context.is_none() && !switching {
            run.admit(&mut drafts, admission.take())?;
        }
        run.commit(drafts)?;
        run.changes = self.workspace_changes.and_then(|(runtime, settings)| {
            WorkspaceCapture::start(runtime, settings, run.session, turn)
        });

        loop {
            let mut result = if let Some(error) = preparation_error.take() {
                Err(error)
            } else {
                self.step(&mut run, admission.take())
            };
            if self.has_checkpoint()
                && matches!(result, Ok(ModelFinish::ToolCalls | ModelFinish::Stop))
                && !cancellation.is_cancelled()
                && let Err(error) = self.checkpoint(
                    run.session,
                    TurnBoundary::BeforeNextStep,
                    cancellation,
                    run.notify,
                )
            {
                result = Err(error);
            }
            let end_step = run.step_boundary("step/end");
            if !cancellation.is_cancelled()
                && !run.concluded
                && (matches!(result, Ok(ModelFinish::ToolCalls))
                    || (matches!(result, Ok(ModelFinish::Stop))
                        && self.has_checkpoint()
                        && run.session.inbox.has_step_inputs()))
            {
                run.step += 1;
                // Results and plugin checkpoints are already durable. Publish
                // the transition to the next step in one append.
                let mut drafts = vec![end_step];
                if self.plan_policy.is_some() && run.apply_plan()? {
                    admission = RequestAdmission::new(
                        self.model,
                        &ordered_definitions(
                            &self.tools,
                            self.tool_order.as_deref(),
                            run.session.plan_mode_status().1,
                            run.office_active,
                        ),
                        run.session.events(),
                    );
                }
                if let Some(outcome) = run.draft_step(
                    &mut drafts,
                    None,
                    None,
                    None,
                    self.pre_step.as_deref_mut(),
                    matches!(result, Ok(ModelFinish::ToolCalls)),
                )? {
                    return Ok(outcome);
                }
                preparation_error = run
                    .prepare_references(
                        &mut drafts,
                        self.session_references.as_mut(),
                        context_window,
                    )
                    .err();
                if preparation_error.is_none()
                    && let (Some(text), Some(request)) = (
                        self.system_text(run.session, run.office_active),
                        admission.as_mut(),
                    )
                {
                    run.update_system(&mut drafts, &text, request)?;
                }
                run.commit(drafts)?;
                continue;
            }
            let aborted = cancellation.is_cancelled()
                || result
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted);
            let reason = match (&result, aborted) {
                (_, true) => json!({"kind": "aborted", "reason": {
                    "kind": if self.preserve_inbox_on_cancel { "parent" } else { "user" },
                }}),
                (Err(error), false) => {
                    json!({"kind": "error", "error": RequestFailure::logged(error)})
                }
                (Ok(ModelFinish::MaxTokens), false) => json!({"kind": "max-tokens"}),
                (Ok(_), false) => json!({"kind": "completed"}),
            };
            let mut settlement = Vec::new();
            if result.is_err() {
                // The subscriber can fail after an assistant or tool call is already durable.
                // Close any advertised calls before closing their owning step.
                let (_, mut recovery) = run.session.prepare_turn()?;
                recovery.retain(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("tool/result" | "compaction/end" | "approval/decided")
                    )
                });
                settlement = recovery;
            }
            if cancellation.is_cancelled()
                && !self.preserve_inbox_on_cancel
                && self.interactive_input.is_none()
            {
                settlement.extend(run.session.inbox.cancel_pending());
            }
            if let Some(event) = run
                .changes
                .take()
                .and_then(|changes| changes.finish(run.session))
            {
                settlement.push(event);
            }
            settlement.extend([
                end_step,
                record("turn/end", json!({"turn": turn, "reason": reason})),
            ]);
            if aborted
                && let Some(source) = &goal_source
                && let Some(goals) = &mut self.goals
                && let Some(pause) = goals.cancel_round(run.session, source)?
            {
                settlement.push(pause);
            }
            run.commit(settlement)?;
            return if aborted {
                Ok(TurnOutcome::Aborted)
            } else {
                result.map(|finish| {
                    if finish == ModelFinish::MaxTokens {
                        TurnOutcome::MaxTokens
                    } else {
                        TurnOutcome::Completed
                    }
                })
            };
        }
    }

    fn step(
        &mut self,
        run: &mut Run<'_>,
        mut admission: Option<RequestAdmission>,
    ) -> io::Result<ModelFinish> {
        let mut drafts = Vec::new();
        if let Some(context) = &mut self.step_context {
            let paths = std::mem::take(&mut run.instruction_touches);
            let messages = context(run.session, run.step, &paths, run.cancellation)?;
            drafts.extend(
                messages
                    .into_iter()
                    .map(|message| surface("user/message", message)),
            );
        }
        let office_changed = !run.office_active
            && self
                .office_activation
                .is_some_and(|skills| crate::office_cli::skill_activated(run.session, skills));
        if office_changed {
            run.office_active = true;
            let starts_series = admission
                .as_ref()
                .is_some_and(|request| request.starts_series);
            admission = RequestAdmission::new(
                self.model,
                &ordered_definitions(
                    &self.tools,
                    self.tool_order.as_deref(),
                    self.plan_policy.is_none() || run.session.plan_mode_status().1,
                    true,
                ),
                run.session.events(),
            );
            if starts_series && let Some(request) = &mut admission {
                request.starts_series = true;
            }
        }
        let switching = run.check_switch(admission.as_ref());
        if switching {
            if !drafts.is_empty() {
                run.commit(std::mem::take(&mut drafts))?;
            }
            self.compact_before_switch(run)?;
        }
        if (switching || office_changed && self.program_office_prompt.is_some())
            && let (Some(text), Some(request)) = (
                self.system_text(run.session, run.office_active),
                admission.as_mut(),
            )
        {
            run.update_system(&mut drafts, &text, request)?;
        }
        run.admit(&mut drafts, admission)?;
        if !drafts.is_empty() {
            run.commit(drafts)?;
        }
        if !switching {
            self.compact(run, false)?;
        }
        let mut chain = None;
        let mut retry = 0_u64;
        let mut overflow_retries = 0_u64;
        let output = loop {
            let AttemptFailure { error, visible } = match self.attempt(run)? {
                Ok(output) => break output,
                Err(failure) => failure,
            };
            run.cancellation.check()?;
            // Notifications may already be displayed by the CLI and cannot be retracted.
            if visible {
                return Err(error);
            }
            let failure = RequestFailure::get(&error);
            if let Some(count) = failure.and_then(|failure| failure.offload_images) {
                if self.image_offload
                    && let Some(event) =
                        crate::image_offload::select(run.session.events(), count, |_| true)?
                {
                    run.commit(vec![event])?;
                    continue;
                }
                return Err(error);
            }
            if failure.is_some_and(RequestFailure::is_context_overflow)
                && run
                    .compaction_policy
                    .as_ref()
                    .is_some_and(|policy| overflow_retries < policy.overflow_retries)
                && self.compact(run, true)?
            {
                overflow_retries += 1;
                continue;
            }
            let (Some(policy), Some(failure)) = (&self.model_retry, failure) else {
                return Err(error);
            };
            retry += 1;
            let Some(delay) = policy.delay(failure, retry)? else {
                return Err(error);
            };
            let mut events = Vec::new();
            if chain.is_none() {
                chain = Some(new_id()?);
            }
            if retry == 1 && self.model.request_metadata().is_none() {
                let mut header = json!({"config": {"provider": self.model.provider(), "model": self.model.name()}});
                if !self.tools.is_empty() {
                    header["tools"] = ordered_definitions(
                        &self.tools,
                        self.tool_order.as_deref(),
                        self.plan_policy.is_none() || run.session.plan_mode_status().1,
                        run.office_active,
                    )
                    .into_iter()
                    .map(|definition| {
                        json!({"name": definition.name, "description": definition.description,
                            "parameters": definition.input_schema})
                    })
                    .collect();
                }
                let previous = run
                    .session
                    .events()
                    .iter()
                    .rev()
                    .find(|event| event["type"] == "request/header");
                let reason = match previous {
                    None => "initial",
                    Some(event) if event["data"]["header"] == header => "resume",
                    Some(_) => "change",
                };
                events.push(record(
                    "request/header",
                    json!({"header": header, "reason": reason}),
                ));
            }
            let identity = chain.as_deref().expect("retry chain initialized");
            let mut scheduled = json!({"retryId": identity, "turn": run.turn, "step": run.step,
                "provider": self.model.provider(), "mode": policy.mode, "policyKey": policy.key,
                "retry": retry, "delayMs": delay, "failure": failure});
            if let Some(max) = policy.max_retries {
                scheduled["maxRetries"] = json!(max);
            }
            events.push(record("llm/retry", scheduled));
            run.commit(events)?;
            model_retry::wait(delay, run.cancellation)?;
            run.commit(vec![record(
                "llm/retry-started",
                json!({
                    "retryId": identity, "turn": run.turn, "step": run.step, "retry": retry,
                }),
            )])?;
        };
        let SuccessfulAttempt {
            output,
            mut first_call_seq,
        } = output;
        self.drain_permissions(run)?;
        if first_call_seq.is_some()
            && let Some(changes) = &mut run.changes
        {
            changes.before_dispatch(run.session);
        }
        let mut reminders = Vec::new();
        let dispatch_result = if self.shared_tools.is_some() {
            self.dispatch_shared(run, output.calls(), first_call_seq, &mut reminders)
        } else {
            output.calls().try_for_each(|call| {
                reminders.extend(self.dispatch(run, call, first_call_seq.take())?);
                Ok::<_, io::Error>(())
            })
        };
        if !reminders.is_empty() {
            run.commit(vec![run.session.inbox.enqueue_step(reminders)])?;
        }
        dispatch_result?;
        Ok(if run.concluded {
            ModelFinish::Stop
        } else {
            output.finish
        })
    }

    fn compact(&mut self, run: &mut Run<'_>, overflow: bool) -> io::Result<bool> {
        let Some(policy) = &run.compaction_policy else {
            return Ok(false);
        };
        let policy = policy.clone();
        let measured = self.measure_compaction_pressure(run)?;
        if !overflow && measured < policy.threshold {
            return Ok(false);
        }
        let mut changed = self.prune_tool_results(run)?;
        if changed {
            let measured = self.measure_compaction_pressure(run)?;
            if !overflow && measured < policy.threshold {
                return Ok(true);
            }
        }
        for _ in 0..=if overflow { 0 } else { policy.retries } {
            run.cancellation.check()?;
            let retain = if overflow { 0 } else { policy.retain };
            let Some(region) = Region::select(&run.token_meter, run.session.events(), retain)?
            else {
                break;
            };
            if self.commit_compaction(run, &policy, &region)?.is_err() {
                break;
            }
            changed = true;
            if self.measure_compaction_pressure(run)? < policy.threshold {
                break;
            }
        }
        Ok(changed)
    }

    fn compact_before_switch(&mut self, run: &mut Run<'_>) -> io::Result<()> {
        let target = format!("{}/{}", self.model.provider(), self.model.name());
        let cannot_switch = |reason: &str| {
            RequestFailure::local(
                "MODEL_SWITCH_COMPACTION_FAILED",
                io::ErrorKind::InvalidInput,
                format!(
                    "Cannot switch to {target}: {reason}; the previous request route is preserved"
                ),
            )
        };
        run.cancellation.check()?;
        let Some(policy) = run.compaction_policy.clone() else {
            return Err(cannot_switch("invalid target context pressure budget"));
        };
        // The old provider usage is tied to its request envelope. For the new
        // route price the same visible history and the old declared tools anew.
        self.measure_compaction_pressure(run)?;
        if run.token_meter.estimated_pressure() >= policy.threshold
            && self.prune_tool_results(run)?
        {
            self.measure_compaction_pressure(run)?;
        }
        for _ in 0..=policy.retries {
            if run.token_meter.estimated_pressure() < policy.threshold {
                return Ok(());
            }
            let Some(region) =
                Region::select(&run.token_meter, run.session.events(), policy.retain)?
            else {
                let reason = "no safe history range fits the target pressure budget";
                return Err(cannot_switch(reason));
            };
            if let Err(error) = self.commit_compaction(run, &policy, &region)? {
                return Err(cannot_switch(&error.to_string()));
            }
            self.measure_compaction_pressure(run)?;
        }
        if run.token_meter.estimated_pressure() >= policy.threshold {
            return Err(cannot_switch(
                "history still exceeds its pressure threshold",
            ));
        }
        Ok(())
    }

    fn measure_compaction_pressure(&mut self, run: &mut Run<'_>) -> io::Result<u64> {
        run.token_meter
            .measure_model(run.session.events(), self.model, run.cancellation)
    }

    fn prune_tool_results(&self, run: &mut Run<'_>) -> io::Result<bool> {
        let Some(pruner) = self
            .compaction
            .as_ref()
            .and_then(|config| config.tool_pruner.as_ref())
        else {
            return Ok(false);
        };
        let drafts = pruner.replacements(
            &run.token_meter.nodes,
            run.session.events(),
            run.cancellation,
        )?;
        if drafts.is_empty() {
            return Ok(false);
        }
        run.cancellation.check()?;
        run.commit(drafts)?;
        Ok(true)
    }

    fn commit_compaction(
        &mut self,
        run: &mut Run<'_>,
        policy: &Policy,
        region: &Region,
    ) -> io::Result<io::Result<u64>> {
        region.execute(
            self.model,
            run.session,
            &policy.summary,
            run.cancellation,
            CompactionOwner {
                turn: Some(run.turn),
                command: None,
            },
            |session, events| commit_and_notify(session, events, run.notify),
        )
    }

    fn attempt(
        &mut self,
        run: &mut Run<'_>,
    ) -> io::Result<Result<SuccessfulAttempt, AttemptFailure>> {
        run.cancellation.check()?;
        let title = if let Some(title) = &self.titles {
            let (fallback, generate) =
                title.prepare(run.session, run.title_observed, !run.title_prepared);
            run.title_prepared = true;
            run.title_observed = run.session.events().len();
            if let Some(fallback) = fallback {
                run.commit(vec![fallback])?;
            }
            generate.then_some(title)
        } else {
            None
        };
        let mut chunks = BTreeMap::<usize, TextChunks>::new();
        let mut source =
            json!({"kind": "model", "provider": self.model.provider(), "model": self.model.name()});
        let definitions = ordered_definitions(
            &self.tools,
            self.tool_order.as_deref(),
            self.plan_policy.is_none() || run.session.plan_mode_status().1,
            run.office_active,
        );
        let (turn, step) = (run.turn, run.step);
        let started_after_seq = run.session.events().len() - 1;
        let interactive = self.interactive_input.is_some();
        let cancellation = run.cancellation;
        let notify = &mut run.notify;
        let mut emit = |session_id: &str, delta: crate::ModelDelta<'_>| {
            cancellation.check()?;
            let time = now();
            if let crate::ModelDelta::Text { index, kind, text } = delta {
                if text.is_empty() {
                    return Ok(());
                }
                let block = chunks.entry(index).or_insert_with(|| TextChunks {
                    kind,
                    parts: Vec::new(),
                });
                if block.kind != kind {
                    return Err(invalid("model changed the content block type"));
                }
                block.parts.push((time, text.to_owned()));
                if kind == TextKind::Text {
                    notify(Notification::Text {
                        session: session_id,
                        turn,
                        step,
                        text,
                    })?;
                }
            }
            if interactive {
                notify(Notification::AssistantDelta(AssistantDelta {
                    turn,
                    step,
                    started_after_seq,
                    time,
                    block: delta,
                }))?;
            }
            Ok(())
        };
        let shared = self.shared_model;
        let options = shared.map(|_| {
            let mut options = json!({"provider":self.model.provider(), "model":self.model.name()});
            if let Some(metadata) = self.model.request_metadata() {
                if let Some(effort) = metadata.reasoning_effort {
                    options["reasoningEffort"] = json!(effort);
                }
                if let Some(tokens) = metadata.max_tokens {
                    options["maxTokens"] = json!(tokens);
                }
            }
            options
        });
        let dispatch =
            |request,
             producer: &mut ModelProducer<'_>,
             emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>| {
                if let (Some(shared), Some(request)) = (shared, request) {
                    shared.stream(request, cancellation, producer, emit)
                } else {
                    producer(cancellation, emit)
                }
            };
        let output = if let Err(error) =
            shared.map_or(Ok(()), |model| model.sync(run.session, cancellation))
        {
            Err(error)
        } else if let Some(title) = title {
            let from = run.session.events().len();
            let output = title.concurrent(run.session, |events, workspace, id, header| {
                let input = ModelInput {
                    events,
                    workspace,
                    tools: &definitions,
                    session_header: Some(header),
                    live_tool_arguments: interactive,
                };
                dispatch(
                    options
                        .as_ref()
                        .map(|options| shared_model_options(input, options))
                        .transpose()?,
                    &mut |cancel, emit| self.model.stream(input, cancel, emit),
                    &mut |delta| emit(id, delta),
                )
            });
            for event in &run.session.events()[from..] {
                notify(Notification::Committed {
                    session: run.session.id(),
                    event,
                })?;
            }
            output
        } else {
            let session: &Session = run.session;
            let input = ModelInput {
                events: session.events(),
                workspace: session.workspace(),
                tools: &definitions,
                session_header: Some(session.header()),
                live_tool_arguments: interactive,
            };
            options
                .as_ref()
                .map(|options| shared_model_options(input, options))
                .transpose()
                .and_then(|request| {
                    dispatch(
                        request,
                        &mut |cancel, emit| {
                            self.model.stream_session(
                                session,
                                &definitions,
                                interactive,
                                cancel,
                                emit,
                            )
                        },
                        &mut |delta| emit(session.id(), delta),
                    )
                })
        };
        let output = output.and_then(|output| {
            run.cancellation.check()?;
            let mut ids = HashSet::new();
            if output
                .calls()
                .any(|call| call.id.is_empty() || call.name.is_empty() || !ids.insert(&call.id))
            {
                return Err(invalid(
                    "model returned invalid or duplicate tool call identities",
                ));
            }
            if (output.finish == ModelFinish::ToolCalls) == ids.is_empty() {
                return Err(invalid("model finish and tool calls disagree"));
            }
            Ok(output)
        });

        let interrupted = output.as_ref().is_err_and(|error| {
            run.cancellation.is_cancelled() || error.kind() == io::ErrorKind::Interrupted
        });
        let (content, stream) = assemble(&chunks, output.as_ref(), interrupted);
        if let Ok(output) = &output
            && let Some(replay) = &output.replay_state
        {
            source["replayState"] = replay.clone();
        }
        let event = if output.is_ok() || (interrupted && !content.is_empty()) {
            let mut data = json!({"turn": turn, "step": step, "stream": stream,
                "message": {"role": "assistant", "id": new_id()?, "source": source, "content": content}});
            if let Ok(output) = &output
                && let Some(usage) = &output.usage
            {
                data["usage"] = json!(usage);
            }
            if interrupted {
                data["interrupted"] = json!(true);
            }
            surface("assistant/message", data)
        } else {
            record(
                "assistant/attempt",
                json!({"turn": turn, "step": step, "stream": stream}),
            )
        };
        let mut drafts = vec![event];
        if let Some(receipt) = self.model.take_session_delivery_receipt() {
            drafts.insert(0, receipt);
        }
        let first_call_seq = output
            .as_ref()
            .ok()
            .filter(|_| !run.cancellation.is_cancelled())
            .and_then(|output| output.calls().next())
            .map(|call| {
                let seq = run.session.events().len() + drafts.len();
                drafts.push(run.tool_call(call));
                seq
            });
        // Persist the first dispatch before notifying subscribers or executing it.
        run.commit(drafts)?;

        Ok(output
            .map(|output| SuccessfulAttempt {
                output,
                first_call_seq,
            })
            .map_err(|error| AttemptFailure {
                error,
                visible: chunks.values().any(|block| block.kind == TextKind::Text),
            }))
    }

    fn dispatch_shared<'call>(
        &mut self,
        run: &mut Run<'_>,
        calls: impl Iterator<Item = &'call ToolCall>,
        mut first_seq: Option<usize>,
        reminders: &mut Vec<Value>,
    ) -> io::Result<()> {
        let shared = self.shared_tools.expect("shared tool host");
        let mut calls = calls.peekable();
        while let Some(call) = calls.next() {
            if run.concluded
                || run.cancellation.is_cancelled()
                || self.terminal_tool.is_some()
                || !self.is_shared(call)
                || !calls.peek().is_some_and(|next| self.is_shared(next))
            {
                reminders.extend(self.dispatch(run, call, first_seq.take())?);
                continue;
            }
            let mut group = vec![call];
            while let Some(call) = calls.next_if(|next| self.is_shared(next)) {
                group.push(call);
            }
            let concurrent = shared.concurrent(run.session, &group, run.cancellation)?;
            if concurrent.len() != group.len() {
                return Err(invalid(
                    "shared tool concurrency plan does not match its calls",
                ));
            }
            let mut start = 0;
            while start < group.len() {
                let end = if concurrent[start] {
                    start + concurrent[start..].iter().take_while(|&&safe| safe).count()
                } else {
                    start + 1
                };
                if end - start > 1 && !run.cancellation.is_cancelled() {
                    self.dispatch_parallel(run, &group[start..end], first_seq.take(), reminders)?;
                } else {
                    for call in &group[start..end] {
                        reminders.extend(self.dispatch(run, call, first_seq.take())?);
                    }
                }
                start = end;
            }
        }
        Ok(())
    }

    fn is_shared(&self, call: &ToolCall) -> bool {
        self.tools.get(call.name.as_str()).is_some_and(|tool| {
            matches!(tool.execute, ToolExecution::Shared)
                && (self.authorize)(tool.definition.name.as_ref())
        })
    }

    fn dispatch_parallel(
        &mut self,
        run: &mut Run<'_>,
        calls: &[&ToolCall],
        first_seq: Option<usize>,
        reminders: &mut Vec<Value>,
    ) -> io::Result<()> {
        self.drain_permissions(run)?;
        let start = run.session.events().len();
        let precommitted = usize::from(first_seq.is_some());
        run.commit(
            calls[precommitted..]
                .iter()
                .map(|call| run.tool_call(call))
                .collect(),
        )?;
        let replies = self.shared_tools.expect("shared tool host").execute(
            run.session,
            calls,
            run.cancellation,
        )?;
        if replies.len() != calls.len() {
            return Err(invalid("shared tool results do not match their calls"));
        }
        for (index, (call, reply)) in calls.iter().zip(replies).enumerate() {
            let seq = if index < precommitted {
                first_seq.unwrap()
            } else {
                start + index - precommitted
            };
            reminders.extend(self.settle_tool(run, call, seq, reply, false, None)?);
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        run: &mut Run<'_>,
        call: &ToolCall,
        committed_call_seq: Option<usize>,
    ) -> io::Result<Option<Value>> {
        self.drain_permissions(run)?;
        let (turn, step) = (run.turn, run.step);
        if run.cancellation.is_cancelled() {
            run.commit(vec![interrupted_tool_result(
                &call.id,
                committed_call_seq.map(|seq| seq as u64),
                turn,
                step,
                now(),
                run.session.events().len(),
            )])?;
            return Ok(None);
        }
        let source_seq = if let Some(seq) = committed_call_seq {
            seq
        } else {
            let seq = run.session.events().len();
            run.commit(vec![run.tool_call(call)])?;
            seq
        };
        let blocked = run.concluded;
        let mut next_event = source_seq + 1;
        let reply = crate::measure_phase!(tool_invoke, {
            if blocked {
                Ok(ToolReply::text(
                    format!(
                        "Error: structured output already recorded: the run is complete, so `{}` is not executed",
                        call.name
                    ),
                    None,
                ))
            } else {
                self.invoke(run, call, &mut next_event)
            }
        })?;
        self.settle_tool(run, call, source_seq, reply, blocked, Some(next_event))
    }

    fn settle_tool(
        &mut self,
        run: &mut Run<'_>,
        call: &ToolCall,
        source_seq: usize,
        mut reply: ToolReply,
        blocked: bool,
        next_event: Option<usize>,
    ) -> io::Result<Option<Value>> {
        let (turn, step) = (run.turn, run.step);
        if let Some(filter) = &mut self.tool_result_filter {
            filter(run.session, call, &mut reply, run.cancellation);
        }
        let ToolReply {
            content,
            error,
            mut meta,
        } = reply;
        let is_error = blocked || error.is_some();
        let delivery = (!is_error
            && self
                .tools
                .get(call.name.as_str())
                .is_some_and(|tool| matches!(tool.execute, ToolExecution::Present(_))))
        .then(|| meta.take())
        .flatten()
        .map(|files| {
            record(
                crate::present::EVENT,
                json!({"turn":turn,"callId":call.id,"files":files}),
            )
        });
        if self.step_context.is_some()
            && !is_error
            && matches!(call.name.as_str(), "read" | "read_image" | "edit" | "write")
            && let Some(path) = meta.as_ref().and_then(|value| value["path"].as_str())
        {
            run.instruction_touches.push(path.to_owned());
        }
        if let Some(next_event) = next_event {
            for event in &run.session.events()[next_event..] {
                (run.notify)(Notification::Committed {
                    session: run.session.id(),
                    event,
                })?;
            }
        }
        let mut data = json!({"turn": turn, "step": step, "message": {
            "id": new_id()?, "role": "tool", "toolCallId": call.id, "source": {"kind": "tool", "callId": call.id},
            "isError": is_error,
        }});
        data["message"]["content"] = Value::Array(content);
        if let Some(error) = error {
            data["error"] = json!(error);
        }
        if let Some(meta) = meta {
            data["meta"] = meta;
        }
        let mut event = surface("tool/result", data);
        event["sourceEventSeqs"] = json!([source_seq]);
        let mut events: Vec<_> = delivery.into_iter().chain([event]).collect();
        let contexts = std::mem::take(&mut run.deferred_contexts);
        if !contexts.is_empty() {
            events.push(run.session.inbox.enqueue_step(contexts));
        }
        run.commit(events)?;
        if !is_error && self.terminal_tool == Some(call.name.as_str()) {
            run.concluded = true;
        }
        if run.concluded {
            return Ok(None);
        }
        self.repeat_tool_reminder
            .as_ref()
            .map_or(Ok(None), |settings| {
                settings.observe(&mut run.repeat_chain, call)
            })
    }

    fn invoke(
        &mut self,
        run: &mut Run<'_>,
        call: &ToolCall,
        next_event: &mut usize,
    ) -> io::Result<ToolReply> {
        if !run.office_active && crate::office_cli::NAMES.contains(&call.name.as_str()) {
            return Ok(ToolReply::failure(
                format!("Unknown tool {}", call.name),
                "ToolNotFoundError",
                "TOOL_NOT_FOUND",
            ));
        }
        let Some(tool) = self.tools.get_mut(call.name.as_str()) else {
            return Ok(ToolReply::failure(
                format!("Unknown tool {}", call.name),
                "ToolNotFoundError",
                "TOOL_NOT_FOUND",
            ));
        };
        if !(self.authorize)(tool.definition.name.as_ref()) {
            return Ok(ToolReply::failure(
                format!("Tool {} was not authorized", tool.definition.name),
                "ToolDeniedError",
                "TOOL_DENIED",
            ));
        }
        let mut adjusted = None;
        if !run.cancellation.is_cancelled() && matches!(call.name.as_str(), "write" | "edit") {
            match admit_file(
                run.session,
                call,
                run.cancellation,
                self.approval_responder.as_deref_mut(),
                self.file_writable_roots,
            )? {
                FileAdmission::Unchanged => (),
                FileAdmission::UseArguments(arguments) => {
                    adjusted = Some(ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments,
                    });
                }
                FileAdmission::Denied(reply) => return Ok(reply),
            }
        }
        let call = adjusted.as_ref().unwrap_or(call);
        if !run.cancellation.is_cancelled()
            && let Some(changes) = &run.changes
        {
            changes.capture(run.session, call);
        }
        let result = run
            .cancellation
            .check()
            .and_then(|()| match &mut tool.execute {
                ToolExecution::Native(execute) => {
                    let arguments: Value = serde_json::from_str(&call.arguments)?;
                    execute(run.session.workspace(), &arguments, run.cancellation)
                        .map(|text| ToolReply::text(text, None))
                }
                ToolExecution::External(execute) => execute(run.session, call, run.cancellation),
                ToolExecution::Program(execute) => {
                    let session_id = run.session.id().to_owned();
                    let capture = run
                        .changes
                        .as_ref()
                        .map(|changes| move |path: &Path| changes.capture_from_program(path));
                    let mut publish = |notice: Notification<'_>| {
                        let committed = if let Notification::Committed { session, event } = &notice
                        {
                            if *session != session_id
                                || event["seq"].as_u64() != Some(*next_event as u64)
                            {
                                return Err(invalid(
                                    "program notification is out of session sequence",
                                ));
                            }
                            true
                        } else {
                            false
                        };
                        (run.notify)(notice)?;
                        *next_event += usize::from(committed);
                        Ok(())
                    };
                    execute(
                        self.model,
                        run.session,
                        call,
                        run.cancellation,
                        run.office_active,
                        self.approval_responder.as_deref_mut(),
                        capture.as_ref().map(|capture| capture as &dyn Fn(&Path)),
                        &mut publish,
                    )
                    .map(|(reply, decision, contexts)| {
                        run.deferred_contexts.extend(contexts);
                        run.approved_plan_exit |=
                            matches!(decision, Some(crate::PlanReviewDecision::Approve));
                        run.concluded |=
                            matches!(decision, Some(crate::PlanReviewDecision::Dismiss));
                        reply
                    })
                }
                ToolExecution::Shared => self
                    .shared_tools
                    .ok_or_else(|| invalid("missing shared tool host"))?
                    .execute(run.session, &[call], run.cancellation)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| invalid("missing shared tool result")),
                ToolExecution::ProfileManagement { profile, execute } => {
                    let grant = match admit_profile_management(
                        run.session,
                        call,
                        profile,
                        run.cancellation,
                        self.approval_responder.as_deref_mut(),
                    )? {
                        Ok(grant) => grant,
                        Err(denied) => return Ok(denied),
                    };
                    run.cancellation.check()?;
                    execute(grant, run.cancellation)
                }
                ToolExecution::Goal(goal) => match &mut self.goals {
                    Some(runtime) => runtime.execute(*goal, run.session, call),
                    None => Err(invalid("goal runtime is not configured")),
                },
                ToolExecution::Present(maximum) => {
                    crate::present::execute(run.session, call, *maximum, run.cancellation)
                }
                ToolExecution::PlanReview => {
                    crate::interactive_plan::review(run.session, call, run.cancellation, run.notify)
                        .map(|(reply, approved, dismissed)| {
                            run.approved_plan_exit |= approved;
                            run.concluded |= dismissed;
                            reply
                        })
                }
                ToolExecution::WithModel(execute) => {
                    execute(self.model, run.session, call, run.cancellation)
                }
                ToolExecution::Shell(execute) => {
                    match admit_shell(
                        run.session,
                        call,
                        run.cancellation,
                        self.approval_responder.as_deref_mut(),
                    )? {
                        ShellAdmission::Denied(reply) => Ok(reply),
                        ShellAdmission::Allowed { mode, arguments } => {
                            let adjusted = arguments.map(|arguments| ToolCall {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments,
                            });
                            run.cancellation.check()?;
                            execute(
                                run.session,
                                adjusted.as_ref().unwrap_or(call),
                                mode,
                                run.cancellation,
                            )
                        }
                    }
                }
            });
        Ok(match result {
            Ok(reply) => reply,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => ToolReply::failure(
                error.to_string(),
                "ToolOutcomeUnknownError",
                "TOOL_OUTCOME_UNKNOWN",
            ),
            Err(error) => ToolReply::failure(
                error.to_string(),
                "ToolExecutionError",
                "TOOL_EXECUTION_FAILED",
            ),
        })
    }
}

fn shared_model_options(input: ModelInput<'_>, options: &Value) -> io::Result<Value> {
    let messages = input
        .visible_events()?
        .into_iter()
        .filter_map(|event| match event["type"].as_str() {
            Some("user/message") => Some(&event["data"]),
            Some("assistant/message" | "tool/result" | "system/message" | "developer/message") => {
                Some(&event["data"]["message"])
                    .filter(|message| !message["content"].as_array().is_none_or(Vec::is_empty))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let tools = input
        .tools
        .iter()
        .map(|tool| {
            json!({"name":tool.name,
        "description":tool.description, "parameters":tool.input_schema})
        })
        .collect::<Vec<_>>();
    let mut options = options.clone();
    options["messages"] = json!(messages);
    options["tools"] = json!(tools);
    options["sessionId"] = json!(
        input
            .session_header
            .and_then(|header| header["id"].as_str())
    );
    Ok(options)
}

struct Run<'a> {
    session: &'a mut Session,
    cancellation: &'a Cancellation,
    notify: &'a mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    turn: u64,
    step: u64,
    instruction_touches: Vec<String>,
    compaction_policy: Option<Policy>,
    token_meter: TokenMeter,
    automatic_compaction: bool,
    title_prepared: bool,
    title_observed: usize,
    adopt_plan_prompt: bool,
    repeat_chain: Option<RepeatChain>,
    concluded: bool,
    approved_plan_exit: bool,
    changes: Option<WorkspaceCapture<'a>>,
    office_active: bool,
    deferred_contexts: Vec<Value>,
}

impl Run<'_> {
    fn apply_plan(&mut self) -> io::Result<bool> {
        self.cancellation.check()?;
        let from = self.session.events().len();
        let changed = self
            .session
            .apply_plan_selection(std::mem::take(&mut self.approved_plan_exit))?;
        for event in &self.session.events()[from..] {
            (self.notify)(Notification::Committed {
                session: self.session.id(),
                event,
            })?;
        }
        Ok(changed)
    }
    fn check_switch(&self, admission: Option<&RequestAdmission>) -> bool {
        self.automatic_compaction
            && admission.is_some_and(|request| request.changes_route(self.session.events()))
    }

    fn update_system(
        &self,
        drafts: &mut Vec<Value>,
        text: &str,
        request: &mut RequestAdmission,
    ) -> io::Result<()> {
        if !self.cancellation.is_cancelled() {
            request.starts_series |= system_prompt::update(
                self.session.events(),
                drafts,
                text,
                system_prompt::UpdateMode {
                    in_history: request.system_prompt_in_history,
                    starts_series: request.starts_series,
                    adopt_foreign: self.adopt_plan_prompt,
                },
                self.turn,
                self.step,
            )?;
        }
        Ok(())
    }

    fn draft_step(
        &mut self,
        drafts: &mut Vec<Value>,
        prompt: Option<Value>,
        profile_prompt: Option<&str>,
        admission: Option<&mut RequestAdmission>,
        pre_step: Option<&mut PreStep<'_>>,
        continue_for_tools: bool,
    ) -> io::Result<Option<TurnOutcome>> {
        let first_step = self.step == 1;
        if first_step {
            drafts.push(record("turn/start", json!({"turn": self.turn})));
        }
        let inputs = self.session.inbox.step_inputs().map(|(splice, messages)| {
            drafts.push(splice);
            messages
        });
        let queued_turn = if first_step && prompt.is_none() {
            self.session.inbox.turn_input().map(|(splice, message)| {
                drafts.push(splice);
                message
            })
        } else {
            None
        };
        let messages = inputs
            .into_iter()
            .flatten()
            .cloned()
            .chain(prompt.or_else(|| queued_turn.cloned()));
        if let Some(hook) = pre_step {
            let claimed = messages.collect();
            self.commit(std::mem::take(drafts))?;
            let decision = hook(
                self.session,
                self.turn,
                self.step,
                claimed,
                self.cancellation,
            )
            .and_then(|decision| self.cancellation.check().map(|()| decision));
            let (reason, outcome) = match decision {
                Ok(StepInput::Enter(messages)) if !messages.is_empty() || continue_for_tools => {
                    self.draft_entered_step(drafts, profile_prompt, admission, messages)?;
                    return Ok(None);
                }
                Ok(StepInput::Enter(_)) => {
                    (json!({"kind":"completed"}), Ok(TurnOutcome::Completed))
                }
                Ok(StepInput::Reject) => (json!({"kind":"blocked"}), Ok(TurnOutcome::Blocked)),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => (
                    json!({"kind":"aborted", "reason":{"kind":"user"}}),
                    Ok(TurnOutcome::Aborted),
                ),
                Err(error) => (
                    json!({"kind":"error", "error":RequestFailure::logged(&error)}),
                    Err(error),
                ),
            };
            self.commit(vec![record(
                "turn/end",
                json!({"turn":self.turn, "reason":reason}),
            )])?;
            return outcome.map(Some);
        }
        self.draft_entered_step(drafts, profile_prompt, admission, messages)?;
        Ok(None)
    }

    fn draft_entered_step(
        &self,
        drafts: &mut Vec<Value>,
        profile_prompt: Option<&str>,
        admission: Option<&mut RequestAdmission>,
        messages: impl IntoIterator<Item = Value>,
    ) -> io::Result<()> {
        let first_step = self.step == 1;
        drafts.push(self.step_boundary("step/start"));
        if first_step {
            let events = self.session.events();
            if !events
                .iter()
                .any(|event| surface_operation(event).is_some())
            {
                drafts.push(system_prompt::head(profile_prompt, self.turn, self.step)?);
            } else if let (Some(text), Some(request)) = (profile_prompt, admission) {
                self.update_system(drafts, text, request)?;
            }
        }
        drafts.extend(
            messages
                .into_iter()
                .map(|message| surface("user/message", message)),
        );
        Ok(())
    }

    fn prepare_references(
        &self,
        drafts: &mut Vec<Value>,
        references: Option<&mut crate::session_references::SessionReferences<'_>>,
        context_window: Option<u64>,
    ) -> io::Result<()> {
        let Some(references) = references else {
            return Ok(());
        };
        let first = drafts
            .iter()
            .position(|event| event["type"] == "user/message");
        let Some(first) = first else {
            return Ok(());
        };
        let inputs = &drafts[first..];
        if !inputs
            .iter()
            .any(|event| crate::session_references::has_reference(&event["data"]))
        {
            return Ok(());
        }
        let messages = inputs
            .iter()
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>();
        match references.prepare(
            self.session.id(),
            &messages,
            context_window,
            self.cancellation,
        ) {
            Ok(Some(messages)) => {
                drafts.truncate(first);
                drafts.extend(
                    messages
                        .into_iter()
                        .map(|message| surface("user/message", message)),
                );
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                // Keep a cancelled offer in its queue. A rejected batch is consumed
                // with an error turn and never becomes part of model-visible history.
                drafts.truncate(first);
                if error.kind() == io::ErrorKind::Interrupted {
                    drafts.retain(|event| {
                        event["type"] != "agent/inbox/spliced"
                            || event["data"]["removedCount"].as_u64().unwrap_or_default() == 0
                    });
                }
                Err(error)
            }
        }
    }

    fn admit(
        &self,
        drafts: &mut Vec<Value>,
        admission: Option<RequestAdmission>,
    ) -> io::Result<()> {
        if let Some(admission) = admission.filter(|_| !self.cancellation.is_cancelled()) {
            admission.append(self.session.events(), drafts, self.turn, self.step)?;
        }
        Ok(())
    }

    fn commit(&mut self, events: Vec<Value>) -> io::Result<()> {
        commit_and_notify(self.session, events, self.notify)
    }

    fn step_boundary(&self, kind: &str) -> Value {
        record(kind, json!({"turn": self.turn, "step": self.step}))
    }

    fn tool_call(&self, call: &ToolCall) -> Value {
        record(
            "tool/call",
            json!({"turn": self.turn, "step": self.step,
                "callId": call.id, "name": call.name, "arguments": call.arguments}),
        )
    }
}

fn commit_and_notify(
    session: &mut Session,
    events: Vec<Value>,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let id = session.id().to_owned();
    for event in session.commit(events)? {
        notify(Notification::Committed {
            session: &id,
            event,
        })?;
    }
    Ok(())
}

fn ordered_definitions<'a>(
    tools: &'a BTreeMap<Cow<'static, str>, &mut Tool<'_>>,
    order: Option<&[Cow<'static, str>]>,
    include_plan: bool,
    include_office: bool,
) -> Vec<&'a ToolDefinition> {
    let mut definitions: Vec<_> = match order {
        Some(order) => order.iter().map(|name| &tools[name].definition).collect(),
        None => tools.values().map(|tool| &tool.definition).collect(),
    };
    if !include_plan {
        definitions.retain(|tool| tool.name != crate::plan_cli::EXIT_TOOL);
    }
    if !include_office {
        definitions.retain(|tool| !crate::office_cli::NAMES.contains(&tool.name.as_ref()));
    }
    definitions
}

fn record(kind: &str, data: Value) -> Value {
    json!({"type": kind, "data": data})
}

fn surface(kind: &str, data: Value) -> Value {
    json!({"type": kind, "data": data, "surfaceOp": "append"})
}

struct TextChunks {
    kind: TextKind,
    parts: Vec<(u64, String)>,
}

fn assemble(
    chunks: &BTreeMap<usize, TextChunks>,
    output: Result<&ModelOutput, &io::Error>,
    interrupted: bool,
) -> (Vec<Value>, Vec<Value>) {
    let mut content = Vec::new();
    let mut stream = Vec::new();
    let mut clock = 0;
    let raw = |time, chunk| json!({"type": "chunk", "time": time, "chunk": chunk});
    if let Ok(finished) = output {
        for block in &finished.blocks {
            match block {
                ModelBlock::Text { index, kind } => {
                    let parts = chunks
                        .get(index)
                        .map_or(&[][..], |chunk| chunk.parts.as_slice());
                    push_text_block(&mut stream, &mut content, *kind, parts, true, &mut clock);
                }
                ModelBlock::Tool(call) => {
                    let index = content.len();
                    let time = now().max(clock);
                    clock = time;
                    let block = json!({"type": "tool-call", "id": call.id, "name": call.name, "arguments": call.arguments});
                    stream.push(raw(
                        time,
                        json!({"type": "block-start", "index": index, "blockType": "tool-call"}),
                    ));
                    stream.push(
                        json!({"type": "tool-call-chunks", "index": index, "time0": time, "dt": [],
                        "id": call.id, "name": call.name, "args": [call.arguments]}),
                    );
                    stream.push(raw(
                        time,
                        json!({"type": "block-end", "index": index, "block": block}),
                    ));
                    content.push(block);
                }
            }
        }
    } else {
        for block in chunks.values() {
            push_text_block(
                &mut stream,
                &mut content,
                block.kind,
                &block.parts,
                false,
                &mut clock,
            );
        }
    }
    let reason = match output {
        Err(error) if interrupted => json!({"kind": "aborted",
            "failure": {"message": error.to_string(), "code": "ABORTED"}}),
        Err(error) => json!({"kind": "error", "failure": RequestFailure::logged(error)}),
        Ok(finished) => {
            if let Some(usage) = &finished.usage {
                stream.push(raw(
                    now().max(clock),
                    json!({"type": "usage", "usage": usage}),
                ));
            }
            json!({"kind": finished.finish.wire_name()})
        }
    };
    let mut finish = json!({"type": "finish", "reason": reason});
    if let Ok(output) = output
        && let Some(replay) = &output.replay_state
    {
        finish["replayState"] = replay.clone();
    }
    stream.push(raw(now().max(clock), finish));
    (content, stream)
}

fn push_text_block(
    stream: &mut Vec<Value>,
    content: &mut Vec<Value>,
    kind: TextKind,
    parts: &[(u64, String)],
    closed: bool,
    clock: &mut u64,
) {
    let index = content.len();
    *clock = parts
        .first()
        .map_or_else(now, |(time, _)| *time)
        .max(*clock);
    stream.push(json!({"type": "chunk", "time": *clock, "chunk":
        {"type": "block-start", "index": index, "blockType": kind.wire_name()}}));
    let mut full = String::new();
    if let Some((_, first)) = parts.first() {
        let time0 = *clock;
        let mut texts = Vec::with_capacity(parts.len());
        let mut dt = Vec::with_capacity(parts.len() - 1);
        texts.push(first.as_str());
        full.push_str(first);
        for (time, text) in &parts[1..] {
            let next = (*clock).max(*time);
            dt.push(next - *clock);
            *clock = next;
            texts.push(text);
            full.push_str(text);
        }
        stream.push(json!({"type": kind.packed_name(), "index": index, "time0": time0, "dt": dt, "texts": texts}));
    }
    let block = json!({"type": kind.wire_name(), "text": full});
    if closed {
        stream.push(json!({"type": "chunk", "time": *clock, "chunk":
            {"type": "block-end", "index": index, "block": block}}));
    }
    content.push(block);
}

#[cfg(test)]
mod permission_tests {
    use super::*;
    use crate::{ApprovalPolicy, InteractiveInput, PersistenceBackend, SessionLocation};
    use dshr_session_log::{Encoding, SessionPersistence};

    struct SwitchDuringStreamModel {
        input: InteractiveInput,
        cancel_after_switch: bool,
        cancel: Cancellation,
        called: bool,
        preview: Option<crate::SessionPermission>,
    }

    impl Model for SwitchDuringStreamModel {
        fn provider(&self) -> &str {
            "scripted"
        }

        fn name(&self) -> &str {
            "permission-switch"
        }

        fn stream_session(
            &mut self,
            _session: &Session,
            _tools: &[&ToolDefinition],
            _live_tool_arguments: bool,
            cancellation: &Cancellation,
            _emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        ) -> io::Result<ModelOutput> {
            assert!(!self.called, "model should be called once");
            self.called = true;
            let preview = self.input.set_permission("danger-full-access")?;
            self.preview = Some(preview);
            if self.cancel_after_switch {
                self.cancel.cancel();
                cancellation.check()?;
            }
            Ok(ModelOutput {
                blocks: vec![ModelBlock::Tool(ToolCall {
                    id: "call-perm".into(),
                    name: "check_perm".into(),
                    arguments: "{}".into(),
                })],
                finish: ModelFinish::ToolCalls,
                usage: None,
                replay_state: None,
            })
        }

        fn stream(
            &mut self,
            _input: ModelInput<'_>,
            _cancellation: &Cancellation,
            _emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        ) -> io::Result<ModelOutput> {
            unreachable!("Agent calls stream_session")
        }
    }

    #[test]
    fn mid_stream_permission_switch_takes_effect_before_same_step_tool_call() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = SessionPersistence::new(dir.path(), Encoding::Zstandard)?;
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let location = SessionLocation::new(
            PersistenceBackend::Rust(store),
            &workspace,
            "live-perm".into(),
            true,
        )?;
        let mut session = Session::open_desktop(location, true, None)?;
        let config = crate::permission_cli::config(None)?;
        let initial = session.permissions()?;
        let changes = session.permission_updates(&initial, &config, Some("read-only"), None)?;
        session.commit(changes)?;
        assert!(session.permissions()?.sandbox_mode() == SandboxMode::ReadOnly);

        let input = InteractiveInput::default();
        let cancel = Cancellation::default();
        let mut model = SwitchDuringStreamModel {
            input: input.clone(),
            cancel_after_switch: false,
            cancel: cancel.clone(),
            called: false,
            preview: None,
        };
        let mut observed_mode = None;
        let mut exec = |session: &mut Session, _call: &ToolCall, _cancel: &Cancellation| {
            observed_mode = Some(session.permissions()?.sandbox_mode());
            Ok(ToolReply::text("ok".into(), None))
        };
        let mut tools = [Tool {
            definition: ToolDefinition {
                name: Cow::Borrowed("check_perm"),
                description: "check live session permission".into(),
                input_schema: json!({"type": "object"}),
            },
            execute: ToolExecution::External(&mut exec),
        }];
        let mut agent = Agent::new(&mut model, &mut tools, &|_| true)
            .with_interactive_input(&input)
            .with_terminal_tool("check_perm");
        let mut committed = Vec::new();
        agent.run(&mut session, "go", &[], &cancel, &mut |notice| {
            if let Notification::Committed { event, .. } = notice {
                committed.push(event["type"].as_str().unwrap_or_default().to_owned());
            }
            Ok(())
        })?;

        let preview = model.preview.expect("preview captured");
        assert_eq!(preview.current_value, "danger-full-access");
        assert!(preview.sandbox == SandboxMode::FullAccess);
        assert!(preview.approval == ApprovalPolicy::Never);
        assert!(observed_mode == Some(SandboxMode::FullAccess));
        for expected in [
            "command/run",
            "permission/preset",
            "sandbox/mode",
            "approval/policy",
            "command/done",
        ] {
            assert!(
                committed.iter().any(|kind| kind == expected),
                "missing committed event {expected} in {committed:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn permission_switch_queued_before_cancel_still_commits_after_turn() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = SessionPersistence::new(dir.path(), Encoding::Zstandard)?;
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let location = SessionLocation::new(
            PersistenceBackend::Rust(store),
            &workspace,
            "cancel-perm".into(),
            true,
        )?;
        let mut session = Session::open_desktop(location, true, None)?;
        let input = InteractiveInput::default();
        let cancel = Cancellation::default();
        let mut model = SwitchDuringStreamModel {
            input: input.clone(),
            cancel_after_switch: true,
            cancel: cancel.clone(),
            called: false,
            preview: None,
        };
        let mut agent = Agent::new(&mut model, &mut [], &|_| false).with_interactive_input(&input);
        let outcome = agent.run(&mut session, "go", &[], &cancel, &mut |_| Ok(()))?;
        assert_eq!(outcome, crate::TurnOutcome::Aborted);
        let perms = session.permissions()?;
        assert!(perms.sandbox_mode() == SandboxMode::FullAccess);
        assert!(perms.policy == Some(ApprovalPolicy::Never));
        assert!(
            session
                .events()
                .iter()
                .any(|e| e["type"] == "command/done" && e["data"]["text"] == "preset danger-full-access")
        );
        Ok(())
    }
}
