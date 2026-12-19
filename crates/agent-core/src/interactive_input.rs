use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    Cancellation, GoalAction, GoalActionResult, GoalActivation, GoalCommand, GoalCommandReceipt,
    GoalSettings, Session, TurnBoundary, invalid, new_id,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum InputPlacement {
    Queue,
    Steer,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmittedPrompt {
    pub request_id: String,
    pub client_time_zone: Option<String>,
    pub content: Vec<SubmittedContent>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum SubmittedContent {
    Text { text: String },
    Image { attachment: Value },
    File { attachment: Value },
}

impl SubmittedPrompt {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|part| match part {
                SubmittedContent::Text { text } => Some(text.as_str()),
                SubmittedContent::Image { .. } | SubmittedContent::File { .. } => None,
            })
            .collect()
    }

    pub fn has_images(&self) -> bool {
        self.content
            .iter()
            .any(|part| matches!(part, SubmittedContent::Image { .. }))
    }

    pub fn has_attachments(&self) -> bool {
        self.content
            .iter()
            .any(|part| !matches!(part, SubmittedContent::Text { .. }))
    }

    pub(crate) fn message(&self) -> io::Result<Value> {
        if self.request_id.trim().is_empty()
            || !self.has_attachments() && self.text().trim().is_empty()
        {
            return Err(invalid(
                "submitted prompt requires an identity and visible content",
            ));
        }
        self.message_with_source("user")
    }

    pub(crate) fn retry_message(&self) -> io::Result<Value> {
        if self.request_id.trim().is_empty() || !self.content.is_empty() {
            return Err(invalid(
                "continuation requires an identity and empty content",
            ));
        }
        self.message_with_source("retry")
    }

    fn message_with_source(&self, kind: &str) -> io::Result<Value> {
        let mut source = json!({"kind": kind, "rpcId": self.request_id});
        if let Some(zone) = &self.client_time_zone {
            source["clientTimeZone"] = json!(zone);
        }
        let content = serde_json::to_value(&self.content)?;
        Ok(json!({"id": new_id()?, "role": "user", "source": source, "content": content}))
    }
}

pub fn prompt_receipts(event: &Value) -> impl Iterator<Item = (&str, &str)> {
    let messages = match event["type"].as_str() {
        Some("user/message") => std::slice::from_ref(&event["data"]),
        Some("agent/inbox/spliced") => event["data"]["inserted"]
            .as_array()
            .map_or(&[][..], Vec::as_slice),
        _ => &[],
    };
    messages.iter().filter_map(|message| {
        let source = &message["source"];
        if !matches!(source["kind"].as_str(), Some("user" | "retry")) {
            return None;
        }
        Some((source["rpcId"].as_str()?, message["id"].as_str()?))
    })
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum QueueAction {
    Edit { texts: Vec<String> },
    Remove,
    Steer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueActionResult {
    Applied,
    Missing,
    SteerUnavailable,
    UnsupportedContent,
}

impl QueueAction {
    pub fn edit(text: String) -> Self {
        Self::Edit { texts: vec![text] }
    }

    fn validate(&self) -> io::Result<()> {
        if let Self::Edit { texts } = self
            && !texts.iter().any(|text| !text.trim().is_empty())
        {
            return Err(invalid("queue edit requires visible text"));
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct InteractiveInput(Arc<Mutex<Mailbox>>, GoalActivation);

#[derive(Default)]
struct Mailbox {
    pending: VecDeque<Command>,
    closed: bool,
}

#[allow(clippy::enum_variant_names)]
enum Command {
    Submit(Value, InputPlacement),
    Schedule(
        crate::ScheduledReminder,
        oneshot::Sender<io::Result<crate::ScheduleAdmission>>,
    ),
    Relay(crate::subagent_delivery::Delivery),
    Update {
        id: String,
        action: QueueAction,
        confirmation: Option<oneshot::Sender<QueueActionResult>>,
    },
    Goal {
        action: GoalAction,
        default_rounds: u64,
        confirmation: oneshot::Sender<io::Result<GoalActionResult>>,
    },
    GoalCommand {
        command: GoalCommand,
        settings: GoalSettings,
        confirmation: oneshot::Sender<io::Result<GoalCommandReceipt>>,
    },
    BusyCompaction {
        raw_input: String,
        has_attachments: bool,
        confirmation: oneshot::Sender<io::Result<Value>>,
    },
    Plan {
        command: crate::PlanCommand,
        confirmation: oneshot::Sender<io::Result<crate::PlanCommandReceipt>>,
    },
    Permission {
        preset: String,
    },
    AnswerQuestion {
        call_id: String,
        answers: Vec<crate::QuestionAnswer>,
        confirmation: oneshot::Sender<io::Result<bool>>,
    },
    MessageFeedback(
        crate::DesktopFeedbackWrite,
        oneshot::Sender<io::Result<crate::MessageFeedbackResult>>,
    ),
}

impl InteractiveInput {
    pub fn commit_message_feedback(
        &self,
        write: crate::DesktopFeedbackWrite,
    ) -> io::Result<oneshot::Receiver<io::Result<crate::MessageFeedbackResult>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::MessageFeedback(write, confirmation))?;
        Ok(reply)
    }

    pub fn answer_question(
        &self,
        call_id: String,
        answers: Vec<crate::QuestionAnswer>,
    ) -> io::Result<oneshot::Receiver<io::Result<bool>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::AnswerQuestion {
            call_id,
            answers,
            confirmation,
        })?;
        Ok(reply)
    }

    pub fn goal_activation(&self) -> GoalActivation {
        self.1.clone()
    }

    pub fn mutate_goal(
        &self,
        action: GoalAction,
        default_rounds: u64,
    ) -> io::Result<oneshot::Receiver<io::Result<GoalActionResult>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::Goal {
            action,
            default_rounds,
            confirmation,
        })?;
        Ok(reply)
    }

    pub fn execute_goal_command(
        &self,
        command: GoalCommand,
        settings: GoalSettings,
    ) -> io::Result<oneshot::Receiver<io::Result<GoalCommandReceipt>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::GoalCommand {
            command,
            settings,
            confirmation,
        })?;
        Ok(reply)
    }

    pub fn reject_busy_compaction(
        &self,
        raw_input: String,
        has_attachments: bool,
    ) -> io::Result<oneshot::Receiver<io::Result<Value>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::BusyCompaction {
            raw_input,
            has_attachments,
            confirmation,
        })?;
        Ok(reply)
    }

    pub fn execute_plan_command(
        &self,
        command: crate::PlanCommand,
    ) -> io::Result<oneshot::Receiver<io::Result<crate::PlanCommandReceipt>>> {
        let (confirmation, reply) = oneshot::channel();
        self.push(Command::Plan {
            command,
            confirmation,
        })?;
        Ok(reply)
    }

    /// Queue a permission preset switch to commit durably on the live session.
    ///
    /// Returns immediately without waiting for the next turn boundary so
    /// switching permissions during streaming, tool execution, or approval
    /// prompts never blocks or deadlocks.
    pub fn set_permission(&self, preset: &str) -> io::Result<crate::SessionPermission> {
        let permission = crate::interactive_sessions::preview_permission_preset(preset)?;
        self.push(Command::Permission {
            preset: preset.to_owned(),
        })?;
        Ok(permission)
    }

    pub(crate) fn drain_permissions(&self, session: &mut Session) -> io::Result<()> {
        let presets: Vec<String> = {
            let mut mailbox = self.lock();
            let mut extracted = Vec::new();
            let mut kept = VecDeque::with_capacity(mailbox.pending.len());
            for command in mailbox.pending.drain(..) {
                match command {
                    Command::Permission { preset } => extracted.push(preset),
                    other => kept.push_back(other),
                }
            }
            mailbox.pending = kept;
            extracted
        };
        for preset in presets {
            crate::interactive_sessions::commit_permission_command(session, &preset, |_| Ok(()))?;
        }
        Ok(())
    }

    pub fn submit(&self, text: &str, placement: InputPlacement) -> io::Result<String> {
        validate_text(text)?;
        let id = new_id()?;
        let message = json!({"id": id, "role": "user", "source": {"kind": "user"},
            "content": [{"type": "text", "text": text}]});
        self.push(Command::Submit(message, placement))?;
        Ok(id)
    }

    pub fn submit_remote(
        &self,
        prompt: &SubmittedPrompt,
        placement: InputPlacement,
    ) -> io::Result<String> {
        let message = prompt.message()?;
        let id = message["id"]
            .as_str()
            .expect("generated prompt identity")
            .to_owned();
        self.push(Command::Submit(message, placement))?;
        Ok(id)
    }

    pub(crate) fn submit_relay(
        &self,
        delivery: crate::subagent_delivery::Delivery,
    ) -> io::Result<()> {
        self.push(Command::Relay(delivery))
    }

    pub fn admit_scheduled_reminder(
        &self,
        reminder: crate::ScheduledReminder,
    ) -> io::Result<oneshot::Receiver<io::Result<crate::ScheduleAdmission>>> {
        let (confirm, receipt) = oneshot::channel();
        self.push(Command::Schedule(reminder, confirm))?;
        Ok(receipt)
    }

    pub fn update(&self, id: String, action: QueueAction) -> io::Result<()> {
        self.enqueue_update(id, action, None)
    }

    pub fn update_confirmed(
        &self,
        id: String,
        action: QueueAction,
    ) -> io::Result<oneshot::Receiver<QueueActionResult>> {
        let (confirmation, receipt) = oneshot::channel();
        self.enqueue_update(id, action, Some(confirmation))?;
        Ok(receipt)
    }

    fn enqueue_update(
        &self,
        id: String,
        action: QueueAction,
        confirmation: Option<oneshot::Sender<QueueActionResult>>,
    ) -> io::Result<()> {
        action.validate()?;
        self.push(Command::Update {
            id,
            action,
            confirmation,
        })
    }

    fn push(&self, command: Command) -> io::Result<()> {
        let mut mailbox = self.lock();
        if mailbox.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the active conversation has settled",
            ));
        }
        mailbox.pending.push_back(command);
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn has_pending_submission(&self) -> bool {
        self.lock().pending.iter().any(|command| {
            matches!(
                command,
                Command::Submit(..)
                    | Command::Schedule(..)
                    | Command::Relay(_)
                    | Command::AnswerQuestion { .. }
            )
        })
    }

    pub(crate) fn checkpoint(
        &self,
        session: &mut Session,
        boundary: TurnBoundary,
        cancellation: &Cancellation,
        close_idle: bool,
    ) -> io::Result<()> {
        loop {
            let commands = {
                let mut mailbox = self.lock();
                if matches!(boundary, TurnBoundary::AfterTurn)
                    || (close_idle
                        && matches!(boundary, TurnBoundary::Idle)
                        && mailbox.pending.is_empty()
                        && !session.inbox.has_turn_inputs()
                        && self.1.current().is_none())
                {
                    mailbox.closed = true;
                }
                std::mem::take(&mut mailbox.pending)
            };
            if commands.is_empty() {
                return Ok(());
            }
            for command in commands {
                let can_steer = matches!(boundary, TurnBoundary::BeforeNextStep)
                    && !cancellation.is_cancelled();
                match command {
                    Command::Submit(message, placement) => {
                        let queue = placement == InputPlacement::Queue || !can_steer;
                        session.queue_background_messages(vec![message], queue)?;
                    }
                    Command::Schedule(reminder, confirm) => {
                        let _ = confirm.send(reminder.admit(session));
                    }
                    Command::Relay(delivery) => {
                        delivery.commit(session, !can_steer, cancellation)?;
                    }
                    Command::AnswerQuestion {
                        call_id,
                        answers,
                        confirmation,
                    } => {
                        let result =
                            session.answer_continued_question(&call_id, answers, !can_steer);
                        let _ = confirmation.send(result);
                    }
                    Command::MessageFeedback(write, confirmation) => {
                        let _ = confirmation.send(write.apply(session));
                    }
                    Command::Update {
                        id,
                        action,
                        confirmation,
                    } => {
                        let result = apply_queue_action(session, &id, action, can_steer)?;
                        if let Some(confirmation) = confirmation {
                            let _ = confirmation.send(result);
                        }
                    }
                    Command::Goal {
                        action,
                        default_rounds,
                        confirmation,
                    } => {
                        let pause = matches!(action, GoalAction::Pause { .. });
                        let result = crate::goals::interactive::apply(
                            session,
                            action,
                            &self.1,
                            default_rounds,
                        );
                        if pause && matches!(result, Ok(GoalActionResult::Applied(_))) {
                            cancellation.cancel();
                        }
                        let _ = confirmation.send(result);
                    }
                    Command::GoalCommand {
                        command,
                        settings,
                        confirmation,
                    } => {
                        if matches!(boundary, TurnBoundary::AfterTurn)
                            || cancellation.is_cancelled()
                        {
                            let _ = confirmation.send(Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "the active conversation has settled; retry the goal command",
                            )));
                            continue;
                        }
                        let result = crate::goals::interactive::execute_command(
                            session,
                            command,
                            &self.1,
                            settings.max_rounds,
                            settings.auto_continue,
                        );
                        if result.as_ref().is_ok_and(|receipt| receipt.paused) {
                            cancellation.cancel();
                        }
                        let _ = confirmation.send(result);
                    }
                    Command::BusyCompaction {
                        raw_input,
                        has_attachments,
                        confirmation,
                    } => {
                        let result = crate::CompactionConfig::reject_busy_command(
                            session,
                            &raw_input,
                            has_attachments,
                        );
                        let _ = confirmation.send(result);
                    }
                    Command::Plan {
                        command,
                        confirmation,
                    } => {
                        let result = if matches!(boundary, TurnBoundary::AfterTurn)
                            || cancellation.is_cancelled()
                        {
                            Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "the active conversation has settled; retry the plan command",
                            ))
                        } else {
                            session.execute_desktop_plan_command(command, can_steer)
                        };
                        let _ = confirmation.send(result);
                    }
                    Command::Permission { preset } => {
                        crate::interactive_sessions::commit_permission_command(
                            session,
                            &preset,
                            |_| Ok(()),
                        )?;
                    }
                }
            }
            if !matches!(boundary, TurnBoundary::Idle) || session.inbox.has_turn_inputs() {
                return Ok(());
            }
        }
    }
}

pub(crate) fn apply_queue_action(
    session: &mut Session,
    id: &str,
    action: QueueAction,
    can_steer: bool,
) -> io::Result<QueueActionResult> {
    action.validate()?;
    let Some((target, index, message)) = session.inbox.find_pending_user(id) else {
        return Ok(QueueActionResult::Missing);
    };
    let events = match action {
        QueueAction::Edit { texts } => {
            if !message["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().all(|block| block["type"] == "text"))
            {
                return Ok(QueueActionResult::UnsupportedContent);
            }
            let mut edited = message.clone();
            edited["content"] = Value::Array(
                texts
                    .into_iter()
                    .map(|text| json!({"type": "text", "text": text}))
                    .collect(),
            );
            vec![queue_splice(target, index, vec![edited], false)]
        }
        QueueAction::Remove => vec![queue_splice(target, index, Vec::new(), true)],
        QueueAction::Steer if can_steer && target == "next-turn" => vec![
            queue_splice(target, index, Vec::new(), false),
            session.inbox.enqueue_step(vec![message.clone()]),
        ],
        QueueAction::Steer => return Ok(QueueActionResult::SteerUnavailable),
    };
    session.commit(events)?;
    Ok(QueueActionResult::Applied)
}

fn queue_splice(target: &str, index: usize, inserted: Vec<Value>, removed: bool) -> Value {
    let mut event = json!({"type": "agent/inbox/spliced", "data": {
        "target": target, "start": index, "removedCount": 1, "inserted": inserted,
    }});
    if removed {
        event["data"]["outcome"] = json!("canceled");
    }
    event
}

fn validate_text(text: &str) -> io::Result<()> {
    if text.trim().is_empty() {
        return Err(invalid("prompt is empty"));
    }
    Ok(())
}
