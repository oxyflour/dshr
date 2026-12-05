use std::io;

use serde_json::{Value, json};

use crate::{Session, invalid};

use super::{js_trim, js_whitespace};

pub(crate) enum Action<'a> {
    View,
    Create(&'a str),
    Edit(&'a str),
    Pause,
    Resume,
    Clear,
    InvalidEdit,
}

struct CurrentGoal<'a> {
    snapshot: &'a Value,
    definition: &'a Value,
    rounds: u64,
}

impl Session {
    /// Export the inputs needed by the original goal projection without sending model context.
    pub fn goal_history(&self) -> Vec<Value> {
        self.events()
            .iter()
            .filter_map(|event| match event["type"].as_str() {
                Some("goal/change") => {
                    Some(json!({"type":"goal/change", "time":event["time"], "data":event["data"]}))
                }
                Some("user/message") if event["data"]["source"]["kind"] == "goal" => Some(json!({
                    "type":"user/message", "time":event["time"], "surfaceOp":"append", "data":{
                        "id":event["data"]["id"], "role":"user", "source":event["data"]["source"],
                        "content":[{"type":"text", "text":"Previously admitted goal round."}]
                    }
                })),
                _ => None,
            })
            .collect()
    }

    /// Validate a standalone goal command against the session whose write lease is held.
    pub fn commit_goal_command(
        &mut self,
        response: &Value,
        input: &str,
        max_goal_rounds: u64,
    ) -> io::Result<Value> {
        let receipt = self.human_command_receipt(response, "goal", Some(input))?;
        if receipt.done["kind"] == "success" {
            let events = self.events();
            let current = current_goal(events)?;
            validate_effect(
                events,
                current.as_ref(),
                action(input),
                receipt.effect,
                max_goal_rounds,
            )?;
        } else if receipt.effect.is_some() {
            return Err(invalid("a failed goal command cannot change the goal"));
        }
        self.commit(receipt.events.clone())?;
        Ok(receipt.done)
    }
}

pub(crate) fn action(input: &str) -> Action<'_> {
    let input = js_trim(input);
    if input.is_empty() {
        return Action::View;
    }
    for (verb, action) in [
        ("pause", Action::Pause),
        ("resume", Action::Resume),
        ("clear", Action::Clear),
        ("edit", Action::InvalidEdit),
    ] {
        if input.eq_ignore_ascii_case(verb) {
            return action;
        }
    }
    if input
        .get(..4)
        .is_some_and(|verb| verb.eq_ignore_ascii_case("edit"))
    {
        let rest = &input[4..];
        if rest.starts_with(js_whitespace) {
            return Action::Edit(js_trim(rest));
        }
    }
    Action::Create(input)
}

fn current_goal(events: &[Value]) -> io::Result<Option<CurrentGoal<'_>>> {
    let Some(index) = events
        .iter()
        .rposition(|event| event["type"] == "goal/change")
    else {
        return Ok(None);
    };
    let snapshot = &events[index]["data"];
    if snapshot["operation"] == "clear" {
        return Ok(None);
    }
    let definition = &snapshot["goal"];
    let mut rounds = number(&snapshot["roundsStarted"])?;
    for event in &events[index + 1..] {
        let source = &event["data"]["source"];
        if event["type"] == "user/message" && source["kind"] == "goal" {
            if source["goalId"] != definition["id"]
                || source["revision"] != definition["revision"]
                || source["round"].as_u64() != rounds.checked_add(1)
            {
                return Err(invalid(
                    "goal round does not belong to the current revision",
                ));
            }
            rounds = number(&source["round"])?;
        }
    }
    Ok(Some(CurrentGoal {
        snapshot,
        definition,
        rounds,
    }))
}

fn validate_effect(
    events: &[Value],
    current: Option<&CurrentGoal<'_>>,
    action: Action<'_>,
    effect: Option<&Value>,
    max_goal_rounds: u64,
) -> io::Result<()> {
    if matches!(action, Action::View) || matches!(action, Action::Clear) && current.is_none() {
        return if effect.is_none() {
            Ok(())
        } else {
            Err(invalid("goal view cannot change the goal"))
        };
    }
    let event = effect
        .filter(|event| {
            event.as_object().is_some_and(|event| event.len() == 2)
                && event["type"] == "goal/change"
        })
        .ok_or_else(|| invalid("goal command is missing its state change"))?;
    let proposed = &event["data"];
    let expected = match (action, current) {
        (Action::Create(objective), None) => create(events, proposed, objective, max_goal_rounds)?,
        (Action::Create(objective) | Action::Edit(objective), Some(current))
            if current.definition["phase"] == "complete" =>
        {
            create(events, proposed, objective, max_goal_rounds)?
        }
        (Action::Edit(objective), Some(current)) => {
            let mut definition = next_definition(current)?;
            definition["objective"] = json!(objective);
            snapshot(current, proposed, "edit", definition)?
        }
        (Action::Pause, Some(current)) if current.definition["phase"] == "active" => {
            let mut definition = next_definition(current)?;
            definition["phase"] = json!("paused");
            snapshot(current, proposed, "pause", definition)?
        }
        (Action::Resume, Some(current))
            if matches!(
                current.definition["phase"].as_str(),
                Some("active" | "paused" | "blocked")
            ) && current.rounds < number(&current.definition["maxGoalRounds"])? =>
        {
            let mut definition = next_definition(current)?;
            definition["phase"] = json!("active");
            definition
                .as_object_mut()
                .expect("validated goal")
                .remove("blockedReason");
            snapshot(current, proposed, "resume", definition)?
        }
        (Action::Clear, Some(current)) => {
            let cleared_at = number(&proposed["clearedAt"])?;
            if cleared_at < number(&current.snapshot["updatedAt"])? {
                return Err(invalid("goal clear precedes its current revision"));
            }
            json!({"kind":"goal/change","version":1,"operation":"clear","clearedAt":cleared_at,
                "cleared":{"id":current.definition["id"],"revision":next_revision(current)?}})
        }
        _ => return Err(invalid("goal command cannot make this transition")),
    };
    if *proposed != expected {
        return Err(invalid(
            "goal change does not match the current revision and requested operation",
        ));
    }
    Ok(())
}

fn create(
    events: &[Value],
    proposed: &Value,
    objective: &str,
    max_goal_rounds: u64,
) -> io::Result<Value> {
    let id = proposed["goal"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("missing new goal id"))?;
    if events
        .iter()
        .any(|event| event["type"] == "goal/change" && event["data"]["goal"]["id"] == id)
    {
        return Err(invalid("new goal id was already in use"));
    }
    let created = number(&proposed["createdAt"])?;
    Ok(
        json!({"kind":"goal/change","version":1,"operation":"create","roundsStarted":0,
        "createdAt":created,"updatedAt":created,"goal":{"id":id,"revision":1,"phase":"active",
            "objective":objective,"maxGoalRounds":max_goal_rounds}}),
    )
}

fn snapshot(
    current: &CurrentGoal<'_>,
    proposed: &Value,
    operation: &str,
    definition: Value,
) -> io::Result<Value> {
    let updated = number(&proposed["updatedAt"])?;
    if updated < number(&current.snapshot["updatedAt"])? {
        return Err(invalid("goal transition precedes its current revision"));
    }
    Ok(
        json!({"kind":"goal/change","version":1,"operation":operation,"roundsStarted":current.rounds,
        "createdAt":current.snapshot["createdAt"],"updatedAt":updated,"goal":definition}),
    )
}

fn next_definition(current: &CurrentGoal<'_>) -> io::Result<Value> {
    let mut definition = current.definition.clone();
    if !definition.is_object() {
        return Err(invalid("invalid stored goal definition"));
    }
    definition["revision"] = json!(next_revision(current)?);
    Ok(definition)
}

fn next_revision(current: &CurrentGoal<'_>) -> io::Result<u64> {
    let next = number(&current.definition["revision"])? + 1;
    (next < 1 << 53)
        .then_some(next)
        .ok_or_else(|| invalid("goal revision exhausted"))
}

fn number(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|&value| value < 1 << 53)
        .ok_or_else(|| invalid("invalid goal counter or timestamp"))
}
