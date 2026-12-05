use std::{io, sync::mpsc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Cancellation, Notification, Session, SubmittedContent, ToolCall, ToolReply,
    human_commands::{js_trim, js_whitespace},
    invalid, new_id,
};

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PlanStatus {
    pub active: bool,
    pub pending: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanCommand {
    pub raw_input: String,
    pub attachments: Vec<SubmittedContent>,
    pub attachment_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCommandReceipt {
    pub command_id: String,
    pub result: Value,
    #[serde(skip)]
    pub status: PlanStatus,
    #[serde(skip)]
    pub queued: bool,
    #[serde(skip)]
    pub seq: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PlanReviewDecision {
    Approve,
    KeepPlanning { feedback: Option<String> },
    Dismiss,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReviewRequest {
    pub call_id: String,
    pub plan: String,
}

impl Session {
    pub fn plan_status(&self) -> PlanStatus {
        PlanStatus {
            active: self.plan_mode_status().0,
            pending: self.projections.plan_requested().is_some(),
        }
    }

    pub(crate) fn apply_plan_selection(&mut self, approved_exit: bool) -> io::Result<bool> {
        let requested = self.projections.plan_requested();
        let Some(target) = requested.or_else(|| approved_exit.then_some(false)) else {
            return Ok(false);
        };
        if target == self.plan_mode_status().0 {
            return Ok(false);
        }
        let drafts = self.plan_mode_events(target, requested.is_some())?;
        self.commit(drafts)?;
        Ok(true)
    }

    fn plan_mode_events(&self, active: bool, narrate: bool) -> io::Result<Vec<Value>> {
        let mut events = vec![json!({"type":"plan/mode", "data":{"active":active}})];
        if narrate
            && self
                .projections
                .plan_at_header()
                .is_some_and(|previous| previous != active)
        {
            let text = if active {
                "The user switched this session to plan mode."
            } else {
                "The user switched this session back to the default mode."
            };
            let notice = json!({"id":new_id()?, "role":"user", "source":{"kind":"plan-mode", "form":"notice", "summary":text},
                "content":[{"type":"text", "text":text}]});
            events.push(self.inbox.enqueue_step(vec![notice]));
        }
        Ok(events)
    }

    pub(crate) fn execute_desktop_plan_command(
        &mut self,
        command: PlanCommand,
        can_steer: bool,
    ) -> io::Result<PlanCommandReceipt> {
        if self.header()["origin"] == "subagent"
            || command
                .attachments
                .iter()
                .any(|p| matches!(p, SubmittedContent::Text { .. }))
        {
            return Err(invalid("invalid selected-session plan command"));
        }
        let PlanCommand {
            raw_input,
            attachments,
            attachment_error,
        } = command;
        let message = js_trim(&raw_input);
        let target = message != "off";
        let command_id = new_id()?;
        let mut drafts = vec![json!({"type":"command/run", "data":{
            "commandId":command_id, "name":"plan", "args":raw_input, "source":{"kind":"user"},
        }})];
        let (active, _) = self.plan_mode_status();
        let selected = self.projections.plan_requested().unwrap_or(active);
        let running = can_steer && self.open_turn_events().is_some();
        let mut queued = false;
        let result = if let Some(error) = attachment_error {
            json!({"kind":"error", "text":error})
        } else if !target && !attachments.is_empty() {
            json!({"kind":"error", "text":"Attachments cannot accompany /plan off."})
        } else {
            let changes = target != active;
            if changes && !running {
                drafts.extend(self.plan_mode_events(target, true)?);
            }
            let text = match (target, active, selected, changes && !running) {
                (true, _, _, true) => "Plan mode on. Use /plan off to leave.",
                (true, _, _, false) => {
                    "Entering plan mode (applies from the next step). Use /plan off to leave."
                }
                (false, _, _, true) => "Plan mode off.",
                (false, true, _, false) => "Leaving plan mode (applies from the next step).",
                (false, false, true, false) => "Plan mode entry cancelled.",
                _ => "Plan mode is already inactive.",
            };
            if target && (!message.is_empty() || !attachments.is_empty()) {
                let mut content = attachments;
                if !message.is_empty() {
                    content.push(SubmittedContent::Text {
                        text: message.into(),
                    });
                }
                let user = json!({"id":new_id()?, "role":"user", "source":{"kind":"user"}, "content":content});
                drafts.push(if running {
                    self.inbox.enqueue_step(vec![user])
                } else {
                    self.inbox.enqueue_turn(vec![user])
                });
                queued = !running;
            }
            json!({"kind":"success", "text":text})
        };
        let mut done = result.clone();
        done["commandId"] = json!(command_id);
        drafts.push(json!({"type":"command/done", "data":done}));
        self.commit(drafts)?;
        Ok(PlanCommandReceipt {
            command_id,
            result,
            status: self.plan_status(),
            queued,
            seq: (self.events().len() - 1) as u64,
        })
    }
}

fn review_request(session: &Session, call_id: &str, args: &Value) -> io::Result<PlanReviewRequest> {
    if !session.plan_mode_status().0 {
        return Err(invalid("exit_plan_mode is only available in plan mode"));
    }
    let plan = args["plan"]
        .as_str()
        .filter(|plan| {
            js_trim(plan)
                .strip_prefix('#')
                .is_some_and(|tail| tail.starts_with(js_whitespace) && !js_trim(tail).is_empty())
        })
        .ok_or_else(|| {
            invalid("exit_plan_mode requires a non-empty markdown plan starting with a # heading")
        })?;
    Ok(PlanReviewRequest {
        call_id: call_id.into(),
        plan: plan.into(),
    })
}

#[derive(Default)]
pub(crate) struct ProgramPlanReviews {
    pending: Option<(String, mpsc::Receiver<PlanReviewDecision>)>,
    answered: Vec<(String, PlanReviewDecision)>,
}

impl ProgramPlanReviews {
    pub(crate) fn open(
        &mut self,
        session: &Session,
        first: usize,
        root: &ToolCall,
        packet: &Value,
    ) -> io::Result<(PlanReviewRequest, mpsc::Sender<PlanReviewDecision>)> {
        let id = packet["subCallId"]
            .as_str()
            .ok_or_else(|| invalid("missing plan review subcall ID"))?;
        let dispatch = session.events()[first..]
            .iter()
            .rev()
            .find(|event| event["data"]["subCallId"] == id);
        if self.pending.is_some()
            || self.answered.iter().any(|(answered, _)| answered == id)
            || !dispatch.is_some_and(|event| {
                let data = &event["data"];
                event["type"] == "tool/ptc-dispatch-start"
                    && data["rootCallId"] == root.id
                    && data["parentCallId"] == root.id
                    && data["name"] == crate::plan_cli::EXIT_TOOL
                    && data["arguments"]["plan"] == packet["plan"]
            })
        {
            return Err(invalid("plan review requires a committed PTC subcall"));
        }
        let request = review_request(session, id, packet)?;
        let (reply, receiver) = mpsc::channel();
        self.pending = Some((id.into(), receiver));
        Ok((request, reply))
    }

    pub(crate) fn poll(&mut self, id: &str) -> io::Result<Option<PlanReviewDecision>> {
        let (_, receiver) = self
            .pending
            .as_ref()
            .filter(|(pending, _)| pending == id)
            .ok_or_else(|| invalid("no active PTC plan review"))?;
        match receiver.try_recv() {
            Ok(decision) => {
                self.pending = None;
                self.answered.push((id.into(), decision.clone()));
                Ok(Some(decision))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(invalid(
                "no user-questions channel is available to review the plan",
            )),
        }
    }

    pub(crate) fn close_pending(&mut self) -> Option<String> {
        self.pending.take().map(|(id, _)| id)
    }

    pub(crate) fn settle(
        self,
        events: &[Value],
        concluded: bool,
    ) -> io::Result<Option<PlanReviewDecision>> {
        let resolved = self
            .answered
            .into_iter()
            .filter_map(|(id, decision)| {
                events
                    .iter()
                    .any(|event| {
                        event["type"] == "tool/ptc-dispatch"
                            && event["data"]["subCallId"] == id
                            && event["data"]["isError"] == false
                    })
                    .then_some(decision)
            })
            .collect::<Vec<_>>();
        if concluded {
            if resolved
                .iter()
                .any(|decision| matches!(decision, PlanReviewDecision::Dismiss))
            {
                return Ok(Some(PlanReviewDecision::Dismiss));
            }
            return Err(invalid("PTC concluded without a settled plan dismissal"));
        }
        Ok(resolved
            .into_iter()
            .find(|decision| matches!(decision, PlanReviewDecision::Approve)))
    }
}

pub(crate) fn review(
    session: &Session,
    call: &ToolCall,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
) -> io::Result<(ToolReply, bool, bool)> {
    let args: Value = serde_json::from_str(&call.arguments)?;
    let request = review_request(session, &call.id, &args)?;
    let (reply, answers) = mpsc::channel();
    notify(Notification::PlanReview {
        request: &request,
        reply,
    })?;
    let answer = loop {
        cancellation.check()?;
        match answers.recv_timeout(Duration::from_millis(40)) {
            Ok(answer) => break answer,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(invalid(
                    "no user-questions channel is available to review the plan",
                ));
            }
        }
    };
    notify(Notification::PlanReviewClosed(&request.call_id))?;
    let (text, approved, dismissed) = match answer {
        PlanReviewDecision::Approve => (
            "Plan approved — plan mode exited; carry out the plan starting with your next step.",
            true,
            false,
        ),
        PlanReviewDecision::Dismiss => (
            "The user dismissed the plan review to reply in their own words; plan mode remains active.",
            false,
            true,
        ),
        PlanReviewDecision::KeepPlanning { feedback } => {
            let message = feedback.filter(|text| !text.trim().is_empty()).map_or_else(
                || "The user chose to keep planning; revise the plan and present it again.".into(),
                |text| format!("The user chose to keep planning; their feedback: {text}"),
            );
            return Err(invalid(message));
        }
    };
    Ok((
        ToolReply::text(text.into(), Some(json!({"output":{"approved":approved}}))),
        approved,
        dismissed,
    ))
}
