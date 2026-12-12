#[cfg(test)]
use std::io;
use std::sync::mpsc;

#[cfg(test)]
use dshr_agent_core::{
    ApprovalDecision, DesktopFeedbackWrite, GoalAction, GoalCommand, InputPlacement,
    MessageFeedbackResult, PlanCommand, PlanReviewDecision, QuestionAnswer, QuestionDecision,
    QueueAction, SubmittedPrompt,
};
use dshr_agent_core::{
    DesktopJobActivity, GoalActionResult, GoalCommandReceipt, PlanCommandReceipt,
    QueueActionResult, ScheduleAdmission, ScheduledReminder,
};
use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::compatibility_host::HostEvent;
use super::workspace_state::SessionFlags;
#[cfg(test)]
use super::workspace_state::WorkspaceAction;

#[cfg(test)]
pub(super) enum TurnAction {
    Goal(GoalAction),
    GoalCommand(GoalCommand),
    PlanCommand(PlanCommand),
    MessageFeedback(DesktopFeedbackWrite),
    DecidePlan {
        call_id: String,
        decision: PlanReviewDecision,
    },
    DecideQuestion {
        call_id: String,
        decision: QuestionDecision,
    },
    AnswerQuestion {
        call_id: String,
        answers: Vec<QuestionAnswer>,
    },
    CompactCommand {
        raw_input: String,
        has_attachments: bool,
    },
    Prompt {
        prompt: SubmittedPrompt,
        placement: InputPlacement,
    },
    UpdateQueue {
        item: String,
        action: QueueAction,
    },
    DecideApproval {
        approval_id: String,
        decision: RemoteApprovalDecision,
    },
    Cancel,
    Workspace {
        action: WorkspaceAction,
        stop_activity: bool,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum ScheduleRequest {
    Catalog,
    Target,
    Snapshot,
    Deliver {
        reminder: ScheduledReminder,
    },
    Reservation {
        cwd: Option<std::path::PathBuf>,
        agent_preset: Option<String>,
        create: Option<ScheduleSessionCreation>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScheduleSessionCreation {
    pub(super) preset: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleCatalog {
    pub(super) items: Vec<serde_json::Value>,
    pub(super) archived_session_ids: Vec<String>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum RemoteApprovalDecision {
    AllowedOnce,
    Rejected,
}

#[cfg(test)]
impl From<RemoteApprovalDecision> for ApprovalDecision {
    fn from(decision: RemoteApprovalDecision) -> Self {
        match decision {
            RemoteApprovalDecision::AllowedOnce => Self::AllowOnce,
            RemoteApprovalDecision::Rejected => Self::Reject,
        }
    }
}

#[cfg(test)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalNotice {
    pub(super) id: String,
    pub(super) tool_name: String,
    pub(super) call_id: String,
    pub(super) reason: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum ActionResult {
    Job(Option<serde_json::Value>),
    #[cfg(test)]
    QuestionClaimed(u64),
    Goal(GoalActionResult),
    GoalCommand(GoalCommandReceipt),
    PlanCommand(PlanCommandReceipt),
    ScheduleCommitted(ScheduleAdmission),
    ScheduleSnapshot {
        pending: Vec<serde_json::Value>,
        running: bool,
        titled: bool,
    },
    ScheduleCatalog(ScheduleCatalog),
    ScheduleTarget(Option<serde_json::Value>),
    ScheduleNotReserved,
    #[cfg(test)]
    Feedback(MessageFeedbackResult),
    CompactCommand(serde_json::Value),
    Accepted,
    Busy,
    Unavailable,
    QueueItemNotFound,
    SteerUnavailable,
    UnsupportedQueueContent,
    UnsupportedImageModel,
    WorkspaceChanged(SessionFlags),
    WorkspaceActive(Vec<WorkspaceActivity>),
    WorkspaceNotFound,
    WorkspaceArchived,
    ChildPrompt(String),
    ChildUnauthorized,
    ChildNotResumable,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum WorkspaceActivity {
    Turn,
    Subagent { items: Vec<WorkspaceActivityItem> },
    Job { items: Vec<DesktopJobActivity> },
    Schedule { items: Vec<ScheduleArchiveItem> },
}

#[derive(Clone, serde::Deserialize, Serialize)]
pub(super) struct ScheduleArchiveItem {
    pub(super) id: String,
    pub(super) label: String,
}

#[derive(Clone, Serialize)]
pub(super) struct WorkspaceActivityItem {
    pub(super) id: String,
}

impl ActionResult {
    #[cfg(test)]
    pub(super) fn feedback(result: io::Result<MessageFeedbackResult>) -> Self {
        match result {
            Ok(result) => Self::Feedback(result),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Self::Busy,
            Err(_) => Self::Unavailable,
        }
    }

    pub(super) fn compact_command(mut done: serde_json::Value) -> Self {
        let id = done
            .as_object_mut()
            .and_then(|object| object.remove("commandId"));
        Self::CompactCommand(serde_json::json!({"commandId":id, "result":done}))
    }
}

impl From<QueueActionResult> for ActionResult {
    fn from(result: QueueActionResult) -> Self {
        match result {
            QueueActionResult::Applied => Self::Accepted,
            QueueActionResult::Missing => Self::QueueItemNotFound,
            QueueActionResult::SteerUnavailable => Self::SteerUnavailable,
            QueueActionResult::UnsupportedContent => Self::UnsupportedQueueContent,
        }
    }
}

pub(super) type ActionReply = mpsc::Sender<ActionResult>;

#[cfg(test)]
#[derive(Default)]
pub(super) struct PendingActions(Vec<(String, mpsc::Receiver<ActionResult>)>);

#[cfg(test)]
impl PendingActions {
    #[cfg(test)]
    pub(super) fn forward(
        &mut self,
        updates: &async_channel::Sender<HostEvent>,
        id: &str,
        action: TurnAction,
    ) -> Option<ActionResult> {
        self.track(id, |reply| {
            updates
                .try_send(HostEvent::TurnAction { action, reply })
                .is_ok()
        })
    }

    pub(super) fn track(
        &mut self,
        id: &str,
        dispatch: impl FnOnce(ActionReply) -> bool,
    ) -> Option<ActionResult> {
        if self.0.len() >= 32 {
            return Some(ActionResult::Busy);
        }
        let (reply, outcome) = mpsc::channel();
        if !dispatch(reply) {
            return Some(ActionResult::Unavailable);
        }
        self.0.push((id.to_owned(), outcome));
        None
    }

    pub(super) fn poll(
        &mut self,
        mut send: impl FnMut(&str, ActionResult) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut index = 0;
        while index < self.0.len() {
            let outcome = match self.0[index].1.try_recv() {
                Ok(outcome) => outcome,
                Err(mpsc::TryRecvError::Disconnected) => ActionResult::Unavailable,
                Err(mpsc::TryRecvError::Empty) => {
                    index += 1;
                    continue;
                }
            };
            let (id, _) = self.0.swap_remove(index);
            send(&id, outcome)?;
        }
        Ok(())
    }
}
