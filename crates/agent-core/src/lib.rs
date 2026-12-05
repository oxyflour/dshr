//! Native agent turn driver and DSH v4 session integration.

#![cfg(windows)]

mod agent;
mod compaction;
#[doc(hidden)]
pub mod compat_model;
mod deepseek;
#[cfg(feature = "agent-phase-timings")]
#[doc(hidden)]
pub mod diagnostics;
mod goals;
mod human_commands;
mod image_offload;
mod inbox;
mod model;
mod model_retry;
mod permission;
mod persistence;
mod projection;
mod recovery;
mod repeat_tool_reminder;
mod request;
mod session;
mod session_query;
mod system_prompt;
mod title_checkpoint;
mod title_text;
mod titles;
mod token_meter;
mod tool_result_pruner;
mod tool_result_spill;
#[doc(hidden)]
pub mod win_file;
mod win_http;

macro_rules! measure_phase {
    ($phase:ident, $expression:expr) => {{
        #[cfg(feature = "agent-phase-timings")]
        let _timer = crate::diagnostics::Timer::start(|timings| &mut timings.$phase);
        $expression
    }};
}

pub(crate) use measure_phase;

pub use agent::{
    Agent, ModelProducer, Notification, SharedModelStream, SharedTools, StepInput, Tool,
    ToolExecution, ToolFailure, ToolReply, TurnBoundary, TurnOutcome,
};
pub use compaction::CompactionConfig;
pub use deepseek::{
    DeepSeekModel, DeepSeekRequestOptions, FilesOptions, ImageBackend, ImageConfig, ReasoningEffort,
};
pub use goals::{GoalSettings, GoalTool};
pub use model::{
    Cancellation, Model, ModelBlock, ModelDelta, ModelFinish, ModelInput, ModelOutput,
    ModelRequestMetadata, ScriptedModel, SummaryInput, TextKind, TokenUsage, ToolCall,
    ToolDefinition, ToolImageLimits, ToolUpdate,
};
pub use model_retry::ModelRetryPolicy;
pub use permission::{
    ApprovalDecision, ApprovalPolicy, ApprovalRequest, PermissionConfig, PermissionPreset,
    SandboxMode, add_file_approval_fields,
};
pub use persistence::{
    PersistenceBackend, PersistenceConfig, PersistencePlugin, PersistenceSelection,
    PersistenceService,
};
pub use projection::SessionProjections;
pub use repeat_tool_reminder::RepeatToolReminder;
pub use session::{ChildSpawnScope, Session, SessionLocation};
pub use session_query::{QueryBackend, SessionQuery};
pub use titles::SessionTitles;
pub use tool_result_spill::{SPILL_READ_HINT, retain_tool_text};

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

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
