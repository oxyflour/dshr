use std::collections::HashSet;
use std::io;

use serde_json::{Value, json};

use crate::invalid;

#[derive(Clone, Default)]
pub(crate) struct Inbox {
    next_step: Vec<Value>,
    next_turn: Vec<Value>,
}

impl Inbox {
    pub(crate) fn restore(events: &[Value]) -> io::Result<Self> {
        let mut inbox = Self::default();
        for event in events {
            inbox.apply(event)?;
        }
        Ok(inbox)
    }

    pub(crate) fn apply(&mut self, event: &Value) -> io::Result<()> {
        if event["type"] != "agent/inbox/spliced" {
            return Ok(());
        }
        let data = &event["data"];
        let queue = match data["target"].as_str() {
            Some("next-step") => &mut self.next_step,
            Some("next-turn") => &mut self.next_turn,
            _ => return Err(invalid("invalid inbox splice target")),
        };
        let index = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
        let start = index(&data["start"]).ok_or_else(|| invalid("invalid inbox splice start"))?;
        let removed = match data.get("removedCount") {
            Some(value) => index(value).ok_or_else(|| invalid("invalid inbox splice count"))?,
            None => 0,
        };
        let end = start
            .checked_add(removed)
            .filter(|&end| end <= queue.len())
            .ok_or_else(|| invalid("inbox splice is outside its pending input"))?;
        let inserted = data["inserted"]
            .as_array()
            .ok_or_else(|| invalid("invalid inbox splice messages"))?;
        queue.splice(start..end, inserted.iter().cloned());
        let mut ids = HashSet::new();
        for message in self.next_step.iter().chain(&self.next_turn) {
            let id = message["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("pending input has no message id"))?;
            if !ids.insert(id) {
                return Err(invalid("duplicate pending input message id"));
            }
        }
        Ok(())
    }

    pub(crate) fn enqueue_step(&self, messages: Vec<Value>) -> Value {
        json!({"type": "agent/inbox/spliced", "data": {
            "target": "next-step", "start": self.next_step.len(), "inserted": messages,
        }})
    }

    pub(crate) fn has_step_inputs(&self) -> bool {
        !self.next_step.is_empty()
    }

    pub(crate) fn has_pending_user_step(&self) -> bool {
        self.next_step
            .iter()
            .any(|message| message["source"]["kind"] == "user")
    }

    pub(crate) fn step_message_ids(&self) -> Vec<String> {
        self.next_step
            .iter()
            .filter_map(|message| message["id"].as_str().map(str::to_owned))
            .collect()
    }

    pub(crate) fn has_turn_inputs(&self) -> bool {
        !self.next_turn.is_empty()
    }

    pub(crate) fn has_question_reply(&self, call_id: &str) -> bool {
        self.next_step.iter().chain(&self.next_turn).any(|message| {
            message["source"]["kind"] == "user-question-reply"
                && message["source"]["callId"] == call_id
        })
    }

    pub(crate) fn queued_turns(&self) -> &[Value] {
        &self.next_turn
    }

    pub(crate) fn has_job_wake(&self, id: Option<&str>) -> bool {
        self.next_turn.iter().any(|message| {
            message["source"]["kind"] == "tool-jobs" && id.is_none_or(|id| message["id"] == id)
        })
    }

    pub(crate) fn has_schedule_wake(&self, id: &str) -> bool {
        self.next_turn
            .iter()
            .any(|message| message["source"]["kind"] == "schedule" && message["id"] == id)
    }

    pub(crate) fn find_pending_user(&self, id: &str) -> Option<(&'static str, usize, &Value)> {
        [
            ("next-turn", &self.next_turn),
            ("next-step", &self.next_step),
        ]
        .into_iter()
        .find_map(|(target, queue)| {
            queue.iter().enumerate().find_map(|(index, message)| {
                (message["id"] == id && message["source"]["kind"] == "user")
                    .then_some((target, index, message))
            })
        })
    }

    pub(crate) fn enqueue_turn(&self, messages: Vec<Value>) -> Value {
        json!({"type": "agent/inbox/spliced", "data": {
            "target": "next-turn", "start": self.next_turn.len(), "inserted": messages,
        }})
    }

    pub(crate) fn turn_input(&self) -> Option<(Value, &Value)> {
        let message = self.next_turn.first()?;
        let splice = json!({"type": "agent/inbox/spliced", "data": {
            "target": "next-turn", "start": 0, "removedCount": 1, "inserted": [],
        }});
        Some((splice, message))
    }

    pub(crate) fn cancel_pending(&self) -> impl Iterator<Item = Value> {
        [("next-step", self.next_step.len()), ("next-turn", self.next_turn.len())]
            .into_iter()
            .filter(|(_, count)| *count != 0)
            .map(|(target, count)| json!({"type": "agent/inbox/spliced", "data": {
                "target": target, "start": 0, "removedCount": count, "inserted": [], "outcome": "canceled",
            }}))
    }

    pub(crate) fn discard_goal_reservations(&self) -> Vec<Value> {
        [("next-step", &self.next_step), ("next-turn", &self.next_turn)]
            .into_iter()
            .flat_map(|(target, queue)| {
                queue.iter().enumerate().rev()
                    .filter(|(_, message)| message["source"]["kind"] == "goal")
                    .map(move |(start, _)| json!({"type":"agent/inbox/spliced","data":{
                        "target":target,"start":start,"removedCount":1,"inserted":[],"outcome":"canceled",
                    }}))
            })
            .collect()
    }

    pub(crate) fn step_inputs(&self) -> Option<(Value, &[Value])> {
        if self.next_step.is_empty() {
            return None;
        }
        let splice = json!({"type": "agent/inbox/spliced", "data": {
            "target": "next-step", "start": 0, "removedCount": self.next_step.len(), "inserted": [],
        }});
        Some((splice, self.next_step.as_slice()))
    }
}
