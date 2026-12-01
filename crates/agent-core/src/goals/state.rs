use std::collections::HashSet;
use std::io;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::human_commands::js_trim;
use crate::{invalid, now};

pub(super) const INTEGER_LIMIT: u64 = 1 << 53;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    Active,
    Paused,
    Blocked,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BlockReason {
    pub(super) code: String,
    pub(super) message: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Definition {
    pub(super) id: String,
    pub(super) revision: u64,
    pub(super) objective: String,
    pub(super) phase: Phase,
    pub(super) max_goal_rounds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) blocked_reason: Option<BlockReason>,
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) goal: Definition,
    pub(super) rounds: u64,
    pub(super) created: u64,
    pub(super) updated: u64,
}

impl Snapshot {
    pub(super) fn revised(&self) -> io::Result<Self> {
        let mut next = self.clone();
        next.goal.revision += 1;
        if !positive(next.goal.revision) {
            return Err(invalid("goal revision exhausted"));
        }
        next.updated = now().max(next.updated);
        Ok(next)
    }

    pub(super) fn record(&self, operation: &str) -> Value {
        json!({"type":"goal/change","data":{"kind":"goal/change","version":1,"operation":operation,
            "goal":self.goal,"roundsStarted":self.rounds,"createdAt":self.created,"updatedAt":self.updated}})
    }

    pub(super) fn matches(&self, source: &Value) -> bool {
        source["kind"] == "goal"
            && source["goalId"] == self.goal.id
            && source["revision"] == self.goal.revision
            && source["round"] == self.rounds
    }
}

#[derive(Default)]
pub(super) struct History {
    pub(super) current: Option<Snapshot>,
    ids: HashSet<String>,
    seen: usize,
}

impl History {
    pub(super) fn advance(&mut self, events: &[Value]) -> io::Result<()> {
        for event in events
            .get(self.seen..)
            .ok_or_else(|| invalid("goal log changed underneath its driver"))?
        {
            match event["type"].as_str() {
                Some("goal/change") => self.change(&event["data"]),
                Some("user/message") => self.round(&event["data"]["source"]),
                _ => Ok(()),
            }
            .map_err(|error| {
                invalid(format!(
                    "goal replay failed at session event {}: {error}",
                    event["seq"]
                ))
            })?;
            self.seen += 1;
        }
        Ok(())
    }

    fn round(&mut self, source: &Value) -> io::Result<()> {
        if source["kind"] != "goal" {
            return Ok(());
        }
        let current = self
            .current
            .as_mut()
            .ok_or_else(|| invalid("goal round has no current goal"))?;
        let round = number(&source["round"])?;
        if !positive(round)
            || current.goal.phase != Phase::Active
            || source["goalId"] != current.goal.id
            || source["revision"] != current.goal.revision
            || round != current.rounds + 1
            || round > current.goal.max_goal_rounds
        {
            return Err(invalid(
                "goal round is not the next round of the active revision",
            ));
        }
        current.rounds = round;
        Ok(())
    }

    fn change(&mut self, change: &Value) -> io::Result<()> {
        if change["kind"] != "goal/change" || change["version"] != 1 {
            return Err(invalid("unsupported goal change"));
        }
        let operation = change["operation"]
            .as_str()
            .ok_or_else(|| invalid("goal change is missing its operation"))?;
        if operation == "clear" {
            let current = self
                .current
                .as_ref()
                .ok_or_else(|| invalid("goal clear has no current goal"))?;
            if !positive(current.goal.revision + 1)
                || !field_count(change, 5)
                || change["cleared"]
                    != json!({"id":current.goal.id,"revision":current.goal.revision + 1})
                || number(&change["clearedAt"])? < current.updated
            {
                return Err(invalid(
                    "goal clear must identify the next revision and a valid timestamp",
                ));
            }
            self.current = None;
            return Ok(());
        }
        if !field_count(change, 7) {
            return Err(invalid("invalid goal snapshot fields"));
        }
        let goal: Definition = serde_json::from_value(change["goal"].clone())?;
        goal.validate(&change["goal"])?;
        let snapshot = Snapshot {
            goal,
            rounds: number(&change["roundsStarted"])?,
            created: number(&change["createdAt"])?,
            updated: number(&change["updatedAt"])?,
        };
        if snapshot.updated < snapshot.created {
            return Err(invalid("goal update precedes creation"));
        }
        if operation == "create" {
            if snapshot.goal.revision != 1
                || snapshot.goal.phase != Phase::Active
                || snapshot.rounds != 0
                || self
                    .current
                    .as_ref()
                    .is_some_and(|state| state.goal.phase != Phase::Complete)
                || !self.ids.insert(snapshot.goal.id.clone())
            {
                return Err(invalid("goal creation must start a fresh active revision"));
            }
        } else {
            let current = self
                .current
                .as_ref()
                .ok_or_else(|| invalid("goal transition has no current goal"))?;
            if snapshot.goal.id != current.goal.id
                || snapshot.goal.revision != current.goal.revision + 1
                || snapshot.rounds != current.rounds
                || snapshot.created != current.created
                || snapshot.updated < current.updated
                || !valid_transition(current, &snapshot, operation)
            {
                return Err(invalid("invalid goal snapshot transition"));
            }
        }
        self.current = Some(snapshot);
        Ok(())
    }
}

impl Definition {
    fn validate(&self, raw: &Value) -> io::Result<()> {
        if !positive(self.revision)
            || !positive(self.max_goal_rounds)
            || self.id.is_empty()
            || self.objective.is_empty()
            || js_trim(&self.objective) != self.objective
        {
            return Err(invalid("invalid goal definition"));
        }
        let valid = match (&self.blocked_reason, self.phase) {
            (Some(reason), Phase::Blocked) => {
                valid_code(&reason.code)
                    && !reason.message.is_empty()
                    && js_trim(&reason.message) == reason.message
                    && field_count(raw, 6)
            }
            (None, Phase::Active | Phase::Paused | Phase::Complete) => field_count(raw, 5),
            _ => false,
        };
        if !valid {
            return Err(invalid("invalid goal blocker"));
        }
        Ok(())
    }
}

fn valid_transition(current: &Snapshot, next: &Snapshot, op: &str) -> bool {
    let from = &current.goal;
    let to = &next.goal;
    if op == "edit" {
        return from.phase == to.phase && from.blocked_reason == to.blocked_reason;
    }
    if from.objective != to.objective || from.max_goal_rounds != to.max_goal_rounds {
        return false;
    }
    match op {
        "pause" => from.phase == Phase::Active && to.phase == Phase::Paused,
        "resume" => {
            from.phase != Phase::Complete
                && to.phase == Phase::Active
                && current.rounds < to.max_goal_rounds
        }
        "complete" => from.phase != Phase::Complete && to.phase == Phase::Complete,
        "block" => from.phase == Phase::Active && to.phase == Phase::Blocked,
        _ => false,
    }
}

fn valid_code(code: &str) -> bool {
    code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && code.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        })
}

fn field_count(value: &Value, len: usize) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == len)
}

pub(super) fn positive(value: u64) -> bool {
    (1..INTEGER_LIMIT).contains(&value)
}

fn number(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|&value| value < INTEGER_LIMIT)
        .ok_or_else(|| invalid("invalid goal number"))
}
