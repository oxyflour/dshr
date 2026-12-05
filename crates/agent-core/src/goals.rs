pub(crate) mod interactive;
mod state;

use std::io;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use self::state::{BlockReason, Definition, History, Phase, Snapshot, positive};
use crate::human_commands::js_trim;
use crate::{Session, ToolCall, ToolDefinition, ToolReply, new_id, now};

#[derive(Clone, Copy)]
pub struct GoalSettings {
    pub max_rounds: u64,
    pub blocked_after: u64,
    pub auto_continue: bool,
}

impl GoalSettings {
    pub fn desktop_profile(home: &Path) -> io::Result<Option<Self>> {
        const GOAL: (&str, &str) = ("goal", "@deepseek-ai/dsh-goal");
        const DRIVER: (&str, &str) = ("goal-round-driver", "@deepseek-ai/dsh-goal-round-driver");
        const TOOL: (&str, &str) = ("tool-goal", "@deepseek-ai/dsh-tool-goal");
        let entries = dshr_plugin_host::profile::local_builtin_overrides(
            &home.join("profiles/desktop/cordis.patch.yml"),
            &[GOAL, DRIVER, TOOL],
        )?;
        let active = |(id, package)| {
            entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == id)
                .filter(|entry| {
                    entry["name"] == package
                        && matches!(
                            entry.get("disabled"),
                            None | Some(Value::Null | Value::Bool(false))
                        )
                })
        };
        let Some(goal) = active(GOAL) else {
            return Ok(None);
        };
        let value = |config: &Value, key, default| {
            config.get(key).map_or(Ok(default), |value| {
                value
                    .as_u64()
                    .filter(|value| positive(*value))
                    .ok_or_else(|| crate::invalid(format!("invalid Desktop goal setting {key}")))
            })
        };
        Ok(Some(Self {
            max_rounds: value(&goal["config"], "defaultMaxGoalRounds", 256)?,
            blocked_after: match active(TOOL) {
                Some(tool) => value(&tool["config"], "blockedAfterConsecutiveRounds", 3)?,
                None => 3,
            },
            auto_continue: active(DRIVER).is_some(),
        }))
    }
}

#[derive(Clone, Copy)]
pub enum GoalTool {
    Get,
    Create,
    Update,
}

impl GoalTool {
    pub const ALL: [Self; 3] = [Self::Get, Self::Create, Self::Update];

    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "get_goal",
            Self::Create => "create_goal",
            Self::Update => "update_goal",
        }
    }

    pub fn definition(self, settings: &GoalSettings) -> ToolDefinition {
        let (description, properties, required) = match self {
            Self::Get => (
                "Read the current session goal, including the id and revision that update_goal requires.".to_owned(),
                json!({}),
                json!([]),
            ),
            Self::Create => (
                "Create a persisted goal that keeps this session working across automatic continuation rounds. Use it for a directly requested long-running objective in any language.".to_owned(),
                json!({"objective":{"type":"string","description":"The concrete completion objective from the direct human request."},
                    "max_goal_rounds":{"type":"number","description":"Optional positive safe-integer limit on automatic continuation rounds."}}),
                json!(["objective"]),
            ),
            Self::Update => (
                format!("Update the current goal. Rearm a disarmed active goal through resume when the user asks to continue. Complete only when the objective is verified. During automatic continuation, report a concrete blocker after it persists for at least {} consecutive goal rounds.", settings.blocked_after),
                json!({"goal_id":{"type":"string"},"revision":{"type":"number"},
                    "action":{"type":"string","enum":["edit","pause","resume","complete","blocked"],
                        "description":"Edit, pause and resume require a direct top-level human turn. Complete and blocked also accept the current automatic round."},
                    "objective":{"type":"string","description":"Replacement objective for edit."},
                    "max_goal_rounds":{"type":"number","description":"Replacement round limit for edit."},
                    "blocked_reason":{"type":"string","description":"Concrete blocker for action blocked."}}),
                json!(["goal_id","revision","action"]),
            ),
        };
        ToolDefinition {
            name: self.name().into(),
            description,
            input_schema: json!({"type":"object","properties":properties,"required":required,
                "additionalProperties":false}),
        }
    }
}

pub(crate) struct GoalRuntime {
    settings: GoalSettings,
    history: History,
    activation: interactive::GoalActivation,
}

pub(crate) enum IdleGoal {
    Round(Value),
    Block(Value),
}

impl GoalRuntime {
    pub(crate) fn new(settings: GoalSettings) -> Self {
        Self {
            settings,
            history: History::default(),
            activation: interactive::GoalActivation::default(),
        }
    }

    pub(crate) fn bind_activation(&mut self, activation: interactive::GoalActivation) {
        self.activation = activation;
    }

    pub(crate) fn start(&mut self, session: &Session) -> io::Result<()> {
        self.history = History::default();
        self.history.advance(session.events())
    }

    fn armed(&self) -> bool {
        self.history
            .current
            .as_ref()
            .is_some_and(|current| self.activation.matches(&current.goal))
    }

    pub(crate) fn disarm(&mut self) {
        self.activation.set(None);
    }

    pub(crate) fn execute(
        &mut self,
        tool: GoalTool,
        session: &mut Session,
        call: &ToolCall,
    ) -> io::Result<ToolReply> {
        self.history.advance(session.events())?;
        let Some(turn) = session.open_turn_events() else {
            return Ok(reject(
                "goal tools require an open model turn",
                "GOAL_TOOL_DRIVER_REQUIRED",
            ));
        };
        let root = session.header()["origin"] != "subagent";
        let sources = turn
            .iter()
            .filter(|event| event["type"] == "user/message")
            .map(|event| &event["data"]["source"]);
        let direct = root && sources.clone().any(|source| source["kind"] == "user");
        let automatic = root
            && self.armed()
            && self
                .history
                .current
                .as_ref()
                .is_some_and(|goal| sources.clone().any(|source| goal.matches(source)));
        match tool {
            GoalTool::Get => {
                serde_json::from_str::<GetArgs>(&call.arguments)?;
                self.reply()
            }
            GoalTool::Create => {
                if !direct {
                    return Ok(human_required());
                }
                self.create(session, serde_json::from_str(&call.arguments)?)
            }
            GoalTool::Update => self.update(
                session,
                serde_json::from_str(&call.arguments)?,
                direct,
                automatic,
            ),
        }
    }

    fn create(&mut self, session: &mut Session, args: CreateArgs) -> io::Result<ToolReply> {
        let objective = js_trim(&args.objective);
        let cap = args
            .max_goal_rounds
            .map_or(Some(self.settings.max_rounds), safe_integer);
        let Some(cap) = cap.filter(|cap| positive(*cap)) else {
            return Ok(reject(
                "max_goal_rounds must be a positive safe integer",
                "GOAL_INVALID_MAX_ROUNDS",
            ));
        };
        if objective.is_empty() {
            return Ok(reject(
                "goal objective must be non-empty",
                "GOAL_INVALID_OBJECTIVE",
            ));
        }
        if self
            .history
            .current
            .as_ref()
            .is_some_and(|goal| goal.goal.phase != Phase::Complete)
        {
            return Ok(reject(
                "a non-complete goal already exists",
                "GOAL_ALREADY_EXISTS",
            ));
        }
        let time = now();
        let snapshot = Snapshot {
            goal: Definition {
                id: format!("goal-{}", new_id()?),
                revision: 1,
                objective: objective.to_owned(),
                phase: Phase::Active,
                max_goal_rounds: cap,
                blocked_reason: None,
            },
            rounds: 0,
            created: time,
            updated: time,
        };
        self.commit(session, vec![snapshot.record("create")], true)
    }

    fn update(
        &mut self,
        session: &mut Session,
        args: UpdateArgs,
        direct: bool,
        automatic: bool,
    ) -> io::Result<ToolReply> {
        let Some(revision) = safe_integer(args.revision).filter(|revision| positive(*revision))
        else {
            return Ok(reject(
                "revision must be a positive safe integer",
                "GOAL_TOOL_INVALID_UPDATE",
            ));
        };
        if args.goal_id.is_empty() || js_trim(&args.goal_id) != args.goal_id {
            return Ok(reject(
                "goal_id must be non-empty and normalized",
                "GOAL_TOOL_INVALID_UPDATE",
            ));
        }
        let terminal = matches!(args.action, Action::Complete | Action::Blocked);
        if !direct && !(terminal && automatic) {
            return Ok(if terminal {
                reject(
                    "complete and blocked require a direct human turn or the current goal round",
                    "GOAL_TOOL_AUTHORITY_REQUIRED",
                )
            } else {
                human_required()
            });
        }
        let Some(current) = &self.history.current else {
            return Ok(reject("no current goal", "GOAL_NOT_FOUND"));
        };
        if args.goal_id != current.goal.id || revision != current.goal.revision {
            return Ok(reject(
                "goal id or revision no longer matches",
                "GOAL_STALE_REVISION",
            ));
        }
        let mut next = current.revised()?;
        let (operation, armed) = match args.action {
            Action::Edit => {
                let objective = args.objective.as_deref().filter(|text| !text.is_empty());
                let cap = args.max_goal_rounds.filter(|value| *value != 0.0);
                if objective.is_none() && cap.is_none() {
                    return Ok(reject(
                        "goal edit requires an objective or a round limit",
                        "GOAL_INVALID_EDIT",
                    ));
                }
                if let Some(objective) = objective {
                    let objective = js_trim(objective);
                    if objective.is_empty() {
                        return Ok(reject(
                            "goal objective must be non-empty",
                            "GOAL_INVALID_OBJECTIVE",
                        ));
                    }
                    next.goal.objective = objective.to_owned();
                }
                if let Some(cap) = cap {
                    let Some(cap) = safe_integer(cap).filter(|cap| positive(*cap)) else {
                        return Ok(reject(
                            "max_goal_rounds must be a positive safe integer",
                            "GOAL_INVALID_MAX_ROUNDS",
                        ));
                    };
                    next.goal.max_goal_rounds = cap;
                }
                ("edit", self.armed())
            }
            Action::Pause if current.goal.phase == Phase::Active => {
                next.goal.phase = Phase::Paused;
                ("pause", false)
            }
            Action::Resume if current.goal.phase == Phase::Paused => {
                return Ok(reject(
                    "the model cannot resume a paused goal; the user must resume it",
                    "GOAL_TOOL_RESUME_PAUSED",
                ));
            }
            Action::Resume
                if current.goal.phase != Phase::Complete
                    && !self.armed()
                    && current.rounds < current.goal.max_goal_rounds =>
            {
                next.goal.phase = Phase::Active;
                next.goal.blocked_reason = None;
                ("resume", true)
            }
            Action::Complete if current.goal.phase != Phase::Complete => {
                next.goal.phase = Phase::Complete;
                next.goal.blocked_reason = None;
                ("complete", false)
            }
            Action::Blocked if current.goal.phase == Phase::Active => {
                let reason = args
                    .blocked_reason
                    .as_deref()
                    .map(js_trim)
                    .filter(|text| !text.is_empty());
                let Some(reason) = reason else {
                    return Ok(reject(
                        "blocked_reason is required with action blocked",
                        "GOAL_TOOL_INVALID_UPDATE",
                    ));
                };
                if !direct && current.rounds < self.settings.blocked_after {
                    return Ok(reject(
                        format!(
                            "blocked requires at least {} consecutive goal rounds; current round is {}",
                            self.settings.blocked_after, current.rounds
                        ),
                        "GOAL_TOOL_BLOCK_THRESHOLD",
                    ));
                }
                next.goal.phase = Phase::Blocked;
                next.goal.blocked_reason = Some(BlockReason {
                    code: "model-reported".into(),
                    message: reason.into(),
                });
                ("block", false)
            }
            _ => {
                return Ok(reject(
                    "goal action is invalid for the current phase, activation or round limit",
                    "GOAL_INVALID_TRANSITION",
                ));
            }
        };
        let mut events = vec![next.record(operation)];
        if terminal && !direct {
            events.push(session.inbox.enqueue_step(vec![wrapup(&next.goal)?]));
        }
        self.commit(session, events, armed)
    }

    fn commit(
        &mut self,
        session: &mut Session,
        events: Vec<Value>,
        armed: bool,
    ) -> io::Result<ToolReply> {
        session.commit(events)?;
        self.history.advance(session.events())?;
        self.activation.set(
            self.history
                .current
                .as_ref()
                .filter(|_| armed)
                .map(|state| &state.goal),
        );
        self.reply()
    }

    fn reply(&self) -> io::Result<ToolReply> {
        let result = match &self.history.current {
            Some(state) => {
                let mut goal = serde_json::to_value(&state.goal)?;
                goal["roundsStarted"] = json!(state.rounds);
                json!({"goal":goal, "activation":if self.armed() { "armed" } else { "disarmed" }})
            }
            None => json!({"goal":null}),
        };
        Ok(ToolReply::text(serde_json::to_string(&result)?, None))
    }

    pub(crate) fn idle(&mut self, session: &Session) -> io::Result<Option<IdleGoal>> {
        if !self.settings.auto_continue {
            return Ok(None);
        }
        self.history.advance(session.events())?;
        if !self.armed() {
            return Ok(None);
        }
        let Some(state) = self
            .history
            .current
            .as_ref()
            .filter(|state| state.goal.phase == Phase::Active)
        else {
            return Ok(None);
        };
        let cap = state.goal.max_goal_rounds;
        if state.rounds >= cap {
            let mut next = state.revised()?;
            next.goal.phase = Phase::Blocked;
            next.goal.blocked_reason = Some(BlockReason {
                code: "round-limit".into(),
                message: format!("Goal reached its configured limit of {cap} rounds."),
            });
            self.disarm();
            return Ok(Some(IdleGoal::Block(next.record("block"))));
        }
        let round = state.rounds + 1;
        let objective = serde_json::to_string(&state.goal.objective)?;
        let prompt = format!(
            "<goal_round>\nObjective: {objective}\nRound: {round}/{cap}\n\nContinue this objective in the same session. Check the workspace, tool results and saved state, make concrete progress, and verify your work. Read the current goal before marking it complete. Keep it active if work remains and follow the goal-tool policy when reporting a blocker.\n</goal_round>"
        );
        Ok(Some(IdleGoal::Round(json!({"id":new_id()?, "role":"user",
            "source":{"kind":"goal","goalId":state.goal.id,"revision":state.goal.revision,"round":round},
            "content":[{"type":"text","text":prompt}]}))))
    }

    pub(crate) fn cancel_round(
        &mut self,
        session: &Session,
        source: &Value,
    ) -> io::Result<Option<Value>> {
        self.history.advance(session.events())?;
        if !self.armed() {
            return Ok(None);
        }
        self.disarm();
        let Some(state) = self
            .history
            .current
            .as_ref()
            .filter(|state| state.goal.phase == Phase::Active && state.matches(source))
        else {
            return Ok(None);
        };
        let mut next = state.revised()?;
        next.goal.phase = Phase::Paused;
        Ok(Some(next.record("pause")))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    objective: String,
    max_goal_rounds: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    goal_id: String,
    revision: f64,
    action: Action,
    objective: Option<String>,
    max_goal_rounds: Option<f64>,
    blocked_reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Edit,
    Pause,
    Resume,
    Complete,
    Blocked,
}

fn safe_integer(value: f64) -> Option<u64> {
    (value.is_finite()
        && (0.0..state::INTEGER_LIMIT as f64).contains(&value)
        && value.fract() == 0.0)
        .then_some(value as u64)
}

fn reject(message: impl Into<String>, code: &str) -> ToolReply {
    ToolReply::failure(message.into(), "HarnessError", code)
}

fn human_required() -> ToolReply {
    reject(
        "this goal operation requires a direct human turn on a top-level agent",
        "GOAL_TOOL_AUTHORITY_REQUIRED",
    )
}

fn wrapup(goal: &Definition) -> io::Result<Value> {
    let (action, tag, detail) = match &goal.blocked_reason {
        Some(reason) => (
            "blocked",
            "goal_blocked",
            format!(
                "Blocked: {}\nDescribe the concrete blocker, what you tried and what input you need. ",
                serde_json::to_string(&reason.message)?
            ),
        ),
        None => ("complete", "goal_complete", String::new()),
    };
    let objective = serde_json::to_string(&goal.objective)?;
    let text = format!(
        "<{tag}>\nObjective: {objective}\n{detail}Write the final message to the user. Explain what was done and verified and point to the concrete results. Ground the report in the session evidence. Finish without making further tool calls.\n</{tag}>"
    );
    let summary: String = format!("{action}: {}", goal.objective)
        .chars()
        .take(256)
        .collect();
    Ok(
        json!({"id":new_id()?, "role":"user", "source":{"kind":"tool-goal","form":"notice","summary":summary},
        "content":[{"type":"text","text":text}]}),
    )
}
