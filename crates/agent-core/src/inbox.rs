use std::collections::{HashMap, HashSet};
use std::io;

use serde::Serialize;
use serde_json::{Value, json};

use crate::invalid;

#[derive(Clone, Default)]
pub(crate) struct Inbox {
    next_step: Vec<Value>,
    next_turn: Vec<Value>,
}

/// Inbox claims and step position recorded at a job notice's committed message.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobNoticeEvidence {
    turn_start: Option<u64>,
    step: Option<u64>,
    next_turn: ClaimEvidence,
    next_step: ClaimEvidence,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClaimEvidence {
    seq: Option<u64>,
    contains: bool,
    first_human: Option<String>,
}

#[derive(Default)]
struct Claim {
    seq: Option<u64>,
    ids: HashSet<String>,
    first_human: Option<String>,
}

impl Claim {
    fn apply(&mut self, event: &Value, removed: &[Value]) {
        let data = &event["data"];
        if !removed.is_empty() && data["outcome"] != "canceled" {
            self.seq = event["seq"].as_u64();
            self.ids = removed
                .iter()
                .filter_map(|message| message["id"].as_str().map(str::to_owned))
                .collect();
            self.first_human = removed
                .iter()
                .find(|message| message["source"]["kind"] == "user")
                .and_then(|message| message["id"].as_str().map(str::to_owned));
        } else {
            for id in data["inserted"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|message| message["id"].as_str())
            {
                self.ids.remove(id);
            }
        }
    }

    fn evidence(&self, message: &Value) -> ClaimEvidence {
        ClaimEvidence {
            seq: self.seq,
            contains: message["id"]
                .as_str()
                .is_some_and(|id| self.ids.contains(id)),
            first_human: self.first_human.clone(),
        }
    }
}

impl JobNoticeEvidence {
    /// Index job notices by committed message sequence, independently of the caller's active turn.
    pub fn collect(events: &[Value]) -> io::Result<HashMap<u64, Self>> {
        Inbox::restore_with_job_notices(events).map(|(_, notices)| notices)
    }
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
        self.apply_with_removed(event, |_| {})
    }

    pub(crate) fn restore_with_job_notices(
        events: &[Value],
    ) -> io::Result<(Self, HashMap<u64, JobNoticeEvidence>)> {
        let mut inbox = Self::default();
        let mut notices = HashMap::new();
        let mut next_turn = Claim::default();
        let mut next_step = Claim::default();
        let mut turn_start = None;
        let mut step = None;
        for event in events {
            let data = &event["data"];
            match event["type"].as_str() {
                Some("turn/start") => {
                    turn_start = event["seq"].as_u64();
                    step = None;
                }
                Some("turn/end") => {
                    turn_start = None;
                    step = None;
                }
                Some("step/start") => step = data["step"].as_u64(),
                Some("step/end") => step = None,
                Some("agent/inbox/spliced") => {
                    let claim = if data["target"] == "next-turn" {
                        &mut next_turn
                    } else {
                        &mut next_step
                    };
                    inbox.apply_with_removed(event, |removed| claim.apply(event, removed))?;
                }
                Some("user/message") if data["source"]["kind"] == "tool-jobs" => {
                    if let Some(seq) = event["seq"].as_u64() {
                        notices.insert(
                            seq,
                            JobNoticeEvidence {
                                turn_start,
                                step,
                                next_turn: next_turn.evidence(data),
                                next_step: next_step.evidence(data),
                            },
                        );
                    }
                }
                _ => (),
            }
        }
        Ok((inbox, notices))
    }

    fn apply_with_removed(
        &mut self,
        event: &Value,
        removed_messages: impl FnOnce(&[Value]),
    ) -> io::Result<()> {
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
        removed_messages(&queue[start..end]);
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

    pub(crate) fn queued_steps(&self) -> &[Value] {
        &self.next_step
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_notices_keep_their_claims_at_each_message_sequence() -> io::Result<()> {
        let job = |id: &str| json!({"id":id, "source":{"kind":"tool-jobs"}});
        let splice = |seq, target: &str, removed, inserted: Value, canceled| {
            json!({
                "type":"agent/inbox/spliced", "seq":seq, "data":{
                    "target":target, "start":0, "removedCount":removed, "inserted":inserted,
                    "outcome":if canceled { "canceled" } else { "" },
                }
            })
        };
        let events = [
            splice(0, "next-turn", 0, json!([job("wake")]), false),
            json!({"type":"turn/start", "seq":1}),
            splice(2, "next-turn", 1, json!([]), false),
            json!({"type":"step/start", "seq":3, "data":{"step":1}}),
            json!({"type":"user/message", "seq":4, "data":job("wake")}),
            json!({"type":"step/end", "seq":5}),
            splice(
                6,
                "next-step",
                0,
                json!([
                    job("context"), {"id":"operator", "source":{"kind":"user"}},
                ]),
                false,
            ),
            splice(7, "next-step", 2, json!([]), false),
            json!({"type":"step/start", "seq":8, "data":{"step":2}}),
            json!({"type":"user/message", "seq":9, "data":job("context")}),
            splice(10, "next-turn", 0, json!([job("wake")]), false),
            splice(11, "next-turn", 1, json!([]), true),
            json!({"type":"user/message", "seq":12, "data":job("wake")}),
        ];
        let (inbox, evidence) = Inbox::restore_with_job_notices(&events)?;
        assert!(!inbox.has_step_inputs() && !inbox.has_turn_inputs());
        assert_eq!(evidence[&4].turn_start, Some(1));
        assert_eq!(evidence[&4].step, Some(1));
        assert!(evidence[&4].next_turn.contains);
        assert_eq!(evidence[&4].next_turn.seq, Some(2));
        assert_eq!(evidence[&9].step, Some(2));
        assert!(evidence[&9].next_step.contains);
        assert_eq!(
            evidence[&9].next_step.first_human.as_deref(),
            Some("operator")
        );
        assert!(!evidence[&9].next_turn.contains);
        assert!(!evidence[&12].next_turn.contains);
        Ok(())
    }
}
