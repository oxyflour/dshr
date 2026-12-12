use std::io;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::state::{Definition, History, Phase, Snapshot, positive};
use crate::{
    Session, SubmittedContent,
    human_commands::{GoalCommandAction, goal_command_action, js_trim},
    invalid, new_id, now,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalRef {
    pub id: String,
    pub revision: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GoalAction {
    Create {
        objective: String,
        max_goal_rounds: Option<u64>,
    },
    Edit {
        target: GoalRef,
        objective: Option<String>,
        max_goal_rounds: Option<u64>,
    },
    Pause {
        target: GoalRef,
    },
    Resume {
        target: GoalRef,
    },
    Complete {
        target: GoalRef,
    },
    Clear {
        target: GoalRef,
    },
}

impl GoalAction {
    pub fn may_start_driver(&self) -> bool {
        matches!(self, Self::Create { .. } | Self::Resume { .. })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalActionResult {
    Applied(Value),
    Rejected {
        code: &'static str,
        message: &'static str,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalCommand {
    pub raw_input: String,
    pub attachments: Vec<SubmittedContent>,
    pub attachment_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalCommandReceipt {
    pub command_id: String,
    pub result: GoalCommandResult,
    #[serde(skip)]
    pub run: Value,
    #[serde(skip)]
    pub done: Value,
    #[serde(skip)]
    pub starts_work: bool,
    #[serde(skip)]
    pub paused: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "text")]
pub enum GoalCommandResult {
    Success(String),
    Error(String),
}

#[derive(Clone, Default)]
pub struct GoalActivation(Arc<Mutex<Option<GoalRef>>>);

impl GoalActivation {
    pub fn clear(&self) {
        self.set(None);
    }

    pub fn current(&self) -> Option<GoalRef> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub(super) fn matches(&self, goal: &Definition) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .is_some_and(|active| active.id == goal.id && active.revision == goal.revision)
    }

    pub(super) fn set(&self, goal: Option<&Definition>) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = goal.map(|goal| GoalRef {
            id: goal.id.clone(),
            revision: goal.revision,
        });
    }
}

pub(crate) fn view(events: &[Value], activation: &GoalActivation) -> io::Result<Option<Value>> {
    let mut history = History::default();
    history.advance(events)?;
    history
        .current
        .as_ref()
        .map(|state| current_view(state, activation))
        .transpose()
}

fn current_view(state: &Snapshot, activation: &GoalActivation) -> io::Result<Value> {
    snapshot_view(state, activation.matches(&state.goal))
}

fn snapshot_view(state: &Snapshot, armed: bool) -> io::Result<Value> {
    let mut view = serde_json::to_value(&state.goal)?;
    view["roundsStarted"] = json!(state.rounds);
    view["createdAt"] = json!(state.created);
    view["updatedAt"] = json!(state.updated);
    view["activation"] = json!(if armed { "armed" } else { "disarmed" });
    Ok(view)
}

fn reject(code: &'static str, message: &'static str) -> GoalActionResult {
    GoalActionResult::Rejected { code, message }
}

pub(crate) fn apply(
    session: &mut Session,
    action: GoalAction,
    activation: &GoalActivation,
    default_rounds: u64,
) -> io::Result<GoalActionResult> {
    if session.header()["origin"] == "subagent" {
        return Ok(reject(
            "GOAL_AGENT_NOT_LIVE",
            "Goal controls require the selected root session.",
        ));
    }
    let mut history = History::default();
    history.advance(session.events())?;
    match prepare(history.current.as_ref(), action, activation, default_rounds)? {
        Ok(change) => {
            session.commit(vec![change.event])?;
            activation.set(change.armed.as_ref());
            Ok(GoalActionResult::Applied(change.result))
        }
        Err(rejected) => Ok(rejected),
    }
}

struct Change {
    event: Value,
    armed: Option<Definition>,
    view: Option<Value>,
    result: Value,
}

fn prepare(
    current: Option<&Snapshot>,
    action: GoalAction,
    activation: &GoalActivation,
    default_rounds: u64,
) -> io::Result<Result<Change, GoalActionResult>> {
    use GoalAction::*;
    let (operation, next, arm) = match action {
        Create {
            objective,
            max_goal_rounds,
        } => {
            let objective = js_trim(&objective);
            let max_goal_rounds = max_goal_rounds.unwrap_or(default_rounds);
            if objective.is_empty() {
                return Ok(Err(reject(
                    "GOAL_INVALID_OBJECTIVE",
                    "Goal objective must be non-empty.",
                )));
            }
            if !positive(max_goal_rounds) {
                return Ok(Err(reject(
                    "GOAL_INVALID_MAX_ROUNDS",
                    "Goal round cap must be a positive safe integer.",
                )));
            }
            if current.is_some_and(|state| state.goal.phase != Phase::Complete) {
                return Ok(Err(reject(
                    "GOAL_ALREADY_EXISTS",
                    "The session already has a goal.",
                )));
            }
            let time = now();
            (
                "create",
                Snapshot {
                    goal: Definition {
                        id: format!("goal-{}", new_id()?),
                        revision: 1,
                        objective: objective.into(),
                        phase: Phase::Active,
                        max_goal_rounds,
                        blocked_reason: None,
                    },
                    rounds: 0,
                    created: time,
                    updated: time,
                },
                true,
            )
        }
        Edit { ref target, .. }
        | Pause { ref target }
        | Resume { ref target }
        | Complete { ref target }
        | Clear { ref target } => {
            let Some(current) = current else {
                return Ok(Err(reject("GOAL_NOT_FOUND", "No current goal.")));
            };
            if target.id != current.goal.id || target.revision != current.goal.revision {
                return Ok(Err(reject(
                    "GOAL_STALE_REVISION",
                    "The goal has changed. Refresh its current revision.",
                )));
            }
            let mut next = current.revised()?;
            let armed = activation.matches(&current.goal);
            match action {
                Edit {
                    objective,
                    max_goal_rounds,
                    ..
                } => {
                    if objective.is_none() && max_goal_rounds.is_none() {
                        return Ok(Err(reject(
                            "GOAL_INVALID_EDIT",
                            "Goal edit requires an objective or round cap.",
                        )));
                    }
                    if let Some(objective) = objective {
                        let objective = js_trim(&objective);
                        if objective.is_empty() {
                            return Ok(Err(reject(
                                "GOAL_INVALID_OBJECTIVE",
                                "Goal objective must be non-empty.",
                            )));
                        }
                        next.goal.objective = objective.into();
                    }
                    if let Some(limit) = max_goal_rounds {
                        if !positive(limit) {
                            return Ok(Err(reject(
                                "GOAL_INVALID_MAX_ROUNDS",
                                "Goal round cap must be a positive safe integer.",
                            )));
                        }
                        next.goal.max_goal_rounds = limit;
                    }
                    ("edit", next, armed)
                }
                Pause { .. } if current.goal.phase == Phase::Active => {
                    next.goal.phase = Phase::Paused;
                    ("pause", next, false)
                }
                Resume { .. }
                    if current.goal.phase != Phase::Complete
                        && !armed
                        && current.rounds < current.goal.max_goal_rounds =>
                {
                    next.goal.phase = Phase::Active;
                    next.goal.blocked_reason = None;
                    ("resume", next, true)
                }
                Complete { .. } if current.goal.phase != Phase::Complete => {
                    next.goal.phase = Phase::Complete;
                    next.goal.blocked_reason = None;
                    ("complete", next, false)
                }
                Clear { .. } => {
                    let tombstone = json!({"id": next.goal.id, "revision": next.goal.revision});
                    return Ok(Ok(Change {
                        event: json!({"type": "goal/change", "data": {
                            "kind": "goal/change", "version": 1, "operation": "clear",
                            "cleared": tombstone, "clearedAt": next.updated,
                        }}),
                        armed: None,
                        view: None,
                        result: tombstone,
                    }));
                }
                _ => {
                    return Ok(Err(reject(
                        "GOAL_INVALID_TRANSITION",
                        "Goal action is unavailable in its current state.",
                    )));
                }
            }
        }
    };
    let view = snapshot_view(&next, arm)?;
    let result = if operation == "create" {
        json!({"ref": {"id": next.goal.id, "revision": next.goal.revision}})
    } else {
        view.clone()
    };
    Ok(Ok(Change {
        event: next.record(operation),
        armed: arm.then_some(next.goal),
        view: Some(view),
        result,
    }))
}

pub(crate) fn execute_command(
    session: &mut Session,
    command: GoalCommand,
    activation: &GoalActivation,
    default_rounds: u64,
    auto_continue: bool,
) -> io::Result<GoalCommandReceipt> {
    use GoalCommandAction::*;
    use GoalCommandResult::{Error, Success};

    if session.header()["origin"] == "subagent"
        || command
            .attachments
            .iter()
            .any(|part| matches!(part, SubmittedContent::Text { .. }))
        || (!command.attachments.is_empty() && command.attachment_error.is_some())
    {
        return Err(invalid("invalid selected-session goal command"));
    }
    let command_id = new_id()?;
    let mut events = vec![json!({"type":"command/run", "data":{
        "commandId":command_id, "name":"goal", "args":command.raw_input, "source":{"kind":"user"},
    }})];
    let mut history = History::default();
    history.advance(session.events())?;
    let current = history.current.as_ref();
    let action = goal_command_action(&command.raw_input);
    let has_attachments = !command.attachments.is_empty();
    let (mut change, mut starts_work, mut paused) = (None, false, false);
    const USAGE: &str = "Usage: /goal [<objective>|clear|edit <objective>|pause|resume]";
    let result = if let Some(error) = command.attachment_error {
        Error(error)
    } else if has_attachments && !matches!(action, Create(_) | Edit(_)) {
        Error("Attachments only accompany a goal objective: /goal <objective> or /goal edit <objective>.".into())
    } else {
        let target = current.map(|state| GoalRef {
            id: state.goal.id.clone(),
            revision: state.goal.revision,
        });
        let inactive = current.is_none_or(|state| state.goal.phase == Phase::Complete);
        let create = |objective: &str| GoalAction::Create {
            objective: objective.into(),
            max_goal_rounds: None,
        };
        let request = match (action, target) {
            (View, _) => match current {
                Some(state) => Err(Success(render_goal(
                    "Goal",
                    &current_view(state, activation)?,
                ))),
                None => Err(Success(format!("No goal is currently set.\n{USAGE}"))),
            },
            (InvalidEdit, _) => Err(Error(format!(
                "Goal editing requires a replacement objective.\n{USAGE}"
            ))),
            (Create(objective), _) if inactive => Ok((create(objective), "Goal created")),
            (Create(_), _) => {
                let phase = phase_label(current.expect("an existing goal").goal.phase);
                Err(Error(format!(
                    "A goal is already {phase}. Use /goal edit <objective> to change it or /goal clear before replacing it."
                )))
            }
            (Edit(objective), Some(_)) if inactive => Ok((create(objective), "Goal created")),
            (Edit(objective), Some(target)) => Ok((
                GoalAction::Edit {
                    target,
                    objective: Some(objective.into()),
                    max_goal_rounds: None,
                },
                "Goal updated",
            )),
            (Pause, Some(target)) => Ok((GoalAction::Pause { target }, "Goal paused")),
            (Resume, Some(target)) => Ok((GoalAction::Resume { target }, "Goal resumed")),
            (Clear, Some(target)) => Ok((GoalAction::Clear { target }, "Goal cleared.")),
            (Clear, None) => Err(Success("No goal to clear.".into())),
            (action, None) => {
                let verb = match action {
                    Edit(_) => "edit",
                    Pause => "pause",
                    Resume => "resume",
                    _ => unreachable!(),
                };
                Err(Error(format!(
                    "No goal is currently set; /goal {verb} requires one. {USAGE}"
                )))
            }
        };
        match request {
            Err(result) => result,
            Ok((request, title)) => {
                let pause = matches!(request, GoalAction::Pause { .. });
                let start = request.may_start_driver() && auto_continue;
                match prepare(current, request, activation, default_rounds)? {
                    Err(_) => Error("The goal command is not valid for the current state. Run /goal to view available commands.".into()),
                    Ok(prepared) => {
                        events.push(prepared.event);
                        if has_attachments {
                            let mut content = command.attachments;
                            content.push(SubmittedContent::Text { text: "Reference attachments for the goal objective.".into() });
                            let message = json!({"id":new_id()?, "role":"user", "source":{"kind":"user"}, "content":content});
                            events.push(session.inbox.enqueue_turn(vec![message]));
                        }
                        starts_work = start || has_attachments;
                        paused = pause;
                        change = Some(prepared.armed);
                        Success(prepared.view.as_ref().map_or_else(|| title.into(), |view| render_goal(title, view)))
                    }
                }
            }
        }
    };
    let mut done = serde_json::to_value(&result)?;
    done["commandId"] = json!(command_id);
    events.push(json!({"type":"command/done", "data":done}));
    let [run, .., done] = session.commit(events)? else {
        unreachable!("goal commands commit both lifecycle events")
    };
    if let Some(reference) = &change {
        activation.set(reference.as_ref());
    }
    Ok(GoalCommandReceipt {
        command_id,
        result,
        run: run.clone(),
        done: done.clone(),
        starts_work,
        paused,
    })
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Active => "active",
        Phase::Paused => "paused",
        Phase::Blocked => "blocked",
        Phase::Complete => "complete",
    }
}

fn render_goal(title: &str, goal: &Value) -> String {
    let field = |name: &str| goal[name].as_str().unwrap_or_default();
    let mut lines = vec![title.into(), format!("Status: {}", field("phase"))];
    if field("phase") == "blocked" {
        let reason = &goal["blockedReason"];
        lines.push(format!(
            "Blocker: {}: {}",
            reason["code"].as_str().unwrap_or_default(),
            reason["message"].as_str().unwrap_or_default()
        ));
    }
    let hint = match (field("phase"), field("activation")) {
        ("complete", _) => "/goal <objective>, /goal clear",
        ("active", "armed") => "/goal edit <objective>, /goal pause, /goal clear",
        _ => "/goal edit <objective>, /goal resume, /goal clear",
    };
    lines.extend([
        format!("Objective: {}", field("objective")),
        format!(
            "Rounds: {}/{}",
            goal["roundsStarted"], goal["maxGoalRounds"]
        ),
        format!("Activation: {}", field("activation")),
        String::new(),
        format!("Commands: {hint}"),
    ]);
    lines.join("\n")
}
