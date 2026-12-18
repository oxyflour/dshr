//! Native agent turn driver and DSH v4 session integration.

#![cfg(windows)]

extern crate self as dshr_agent_core;

mod agent;
mod approval_cli;
mod cli;
mod compaction;
#[doc(hidden)]
pub mod compat_model;
mod deepseek;
mod desktop_profile;
pub mod manual_terminal;
pub use desktop_profile::{
    AccountRequest, DesktopAccount, DesktopLease, DesktopProfileSnapshot, DesktopProfileWatch,
    DesktopServices, DesktopSettings, ModelSettings, SettingsEdit,
};
#[cfg(feature = "agent-phase-timings")]
#[doc(hidden)]
pub mod diagnostics;
mod file_attachments;
mod fs_search;
pub use fs_search::{FileDiffLine, chat_file_diff, desktop_file_version};
mod continuation;
mod goals;
mod headless;
mod human_commands;
mod image_offload;
mod inbox;
mod instructions_cli;
mod interactive_connection;
mod interactive_delegation;
mod interactive_input;
mod interactive_plan;
mod interactive_questions;
mod interactive_sessions;
mod mcp_catalog;
mod mcp_cli;
pub use mcp_cli::{DesktopMcp, DesktopMcpSession};
mod mcp_native;
mod mcp_stdio;
mod message_feedback;
mod model;
mod model_cli;
mod model_retry;
mod office_cli;
pub use office_cli::{DesktopOffice, DesktopOfficeWorkers};
mod permission;
mod permission_cli;
mod persistence;
mod plan_cli;
mod plugin_manager_cli;
mod plugins_cli;
mod present;
mod projection;
mod pwsh_native;
mod recovery;
mod runtime;
pub use runtime::plugin_runtime;
mod repeat_tool_reminder;
mod request;
mod session;
mod session_import;
mod session_query;
mod session_references;
mod shared_cordis_cli;
mod shell_cli;
mod shell_workspace;
mod skills_cli;
pub use skills_cli::DesktopSkills;
mod subagent_cli;
mod subagent_control;
mod subagent_delivery;
mod subagent_models;
mod system_prompt;
mod workspace_changes;
pub use workspace_changes::DesktopWorkspaceChanges;
mod workspace_dependencies;
pub use workspace_dependencies::DesktopWorkspaceDependencies;
mod scheduled_reminder;
mod session_stats;
mod system_prompt_cli;
mod team_board;
mod team_cli;
mod title_checkpoint;
mod title_text;
mod titles;
mod todo;
mod token_meter;
mod tool_result_pruner;
mod tool_result_spill;
mod turn_outline;
mod web_cli;
mod web_markdown;
mod web_native;
#[doc(hidden)]
pub mod win_file;
mod win_http;
mod windows_job;
mod windows_shell_grant;
mod windows_shell_token;
mod workflow_cli;
mod workspace_context;

macro_rules! measure_phase {
    ($phase:ident, $expression:expr) => {{
        #[cfg(feature = "agent-phase-timings")]
        let _timer = crate::diagnostics::Timer::start(|timings| &mut timings.$phase);
        $expression
    }};
}

pub(crate) use measure_phase;

pub use agent::{
    Agent, AssistantDelta, ModelProducer, Notification, SharedModelStream, SharedTools, StepInput,
    Tool, ToolExecution, ToolFailure, ToolReply, TurnBoundary, TurnOutcome,
};
pub use cli::{
    InteractiveCompaction, InteractivePresetTurn, InteractivePtc, InteractiveQuestions,
    InteractiveShell, InteractiveSubagentImageUnsupported, InteractiveTeam, InteractiveTurn,
    InteractiveWeb, run_armed_interactive_goal, run_interactive_compaction,
    run_interactive_job_wake, run_interactive_schedule_wake, run_interactive_subagent,
    run_interactive_turn, run_interactive_turn_with_delegation, run_interactive_turn_with_preset,
};
pub use compaction::CompactionConfig;
pub use deepseek::{
    DeepSeekModel, DeepSeekRequestOptions, FilesOptions, ImageBackend, ImageConfig, ReasoningEffort,
};
pub use goals::interactive::{
    GoalAction, GoalActionResult, GoalActivation, GoalCommand, GoalCommandReceipt,
    GoalCommandResult, GoalRef,
};
pub use goals::{GoalSettings, GoalTool};
pub use inbox::JobNoticeEvidence;
pub use interactive_delegation::{
    ChildModelRoute, InteractiveChildControl, InteractiveChildNotifications, InteractiveDelegation,
    InteractiveSubagentTools, ObserveInteractiveChild,
};
pub use interactive_input::{
    InputPlacement, InteractiveInput, QueueAction, QueueActionResult, SubmittedContent,
    SubmittedPrompt, prompt_receipts,
};
pub use interactive_plan::{
    PlanCommand, PlanCommandReceipt, PlanReviewDecision, PlanReviewRequest, PlanStatus,
};
pub use interactive_questions::{
    QuestionAnswer, QuestionClaim, QuestionDecision, QuestionOption, QuestionRequest,
    QuestionResponder, UserQuestion, question_result_is_pending,
};
pub use interactive_sessions::{
    CompatibilityChildCursor, CompatibilitySnapshot, InteractivePermissionPreset,
    InteractiveSessions, ModelSelectionOutcome, PermissionCommandOutcome, SessionEntry,
    SessionFork, SessionHistory, SessionModel, SessionPermission, SessionReferenceEntry,
    SessionTitle, SessionToolSubcall, SkillInputBatch, child_catalog_hint,
};
pub use message_feedback::{DesktopFeedbackWrite, MessageFeedbackResult};
pub use model::{
    Cancellation, Model, ModelBlock, ModelDelta, ModelFinish, ModelInput, ModelOutput,
    ModelRequestMetadata, ScriptedModel, SummaryInput, TextKind, TokenUsage, ToolArguments,
    ToolCall, ToolDefinition, ToolImageLimits, ToolUpdate,
};
pub use model_retry::ModelRetryPolicy;
pub use permission::{
    ApprovalDecision, ApprovalPolicy, ApprovalRequest, ApprovalResponder, ApprovedProfileCall,
    PermissionConfig, PermissionPreset, SandboxMode, add_file_approval_fields,
};
pub use persistence::{
    PersistenceBackend, PersistenceConfig, PersistencePlugin, PersistenceSelection,
    PersistenceService,
};
pub use projection::{SessionProjections, SessionTodo, TodoStatus};
pub use repeat_tool_reminder::RepeatToolReminder;
pub use scheduled_reminder::{ScheduleAdmission, ScheduledReminder, ScheduledSessionTitle};
pub use session::{ChildSpawnScope, Session, SessionLocation};
pub use session_import::{OfficialSession, OfficialSessions, SessionImport};
pub use session_query::{QueryBackend, SessionQuery};
pub use session_references::{rank_session_references, session_reference_mention};
pub use session_stats::{
    SessionContextUsage, SessionStats, SessionStatsEvent, SessionStatsTotals, SessionTokenTotals,
};
pub use shell_cli::{DesktopJobActivity, DesktopJobCommand, DesktopJobWake, DesktopShellSessions};
pub use titles::{DesktopTitleTasks, DesktopTitleUpdate, SessionTitles};
pub use tool_result_spill::{SPILL_READ_HINT, retain_tool_text};
pub use turn_outline::{TurnOutline, TurnOutlineEntry, TurnOutlineEvent};

use std::io;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

/// Whether this installation has the packaged executable for the native search tools.
pub fn packaged_file_search_available() -> bool {
    fs_search::ripgrep(None).is_ok()
}

#[doc(hidden)]
pub fn run_cli() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--internal-windows-job"))
    {
        return match windows_job::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dshr Windows Job: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let result = cli::run();
    #[cfg(feature = "agent-phase-timings")]
    diagnostics::print_phase_timings();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("dshr: {error}");
            ExitCode::FAILURE
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Generate a UUID for a new session or message.
pub fn new_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        u32::from_be_bytes(bytes[0..4].try_into().expect("UUID field size")),
        u16::from_be_bytes(bytes[4..6].try_into().expect("UUID field size")),
        u16::from_be_bytes(bytes[6..8].try_into().expect("UUID field size")),
        u16::from_be_bytes(bytes[8..10].try_into().expect("UUID field size")),
        u64::from_be_bytes([
            0, 0, bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
        ]),
    ))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
