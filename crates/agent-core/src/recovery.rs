use std::io;

use serde_json::{Value, json};

use crate::invalid;

struct PendingCall<'a> {
    id: &'a str,
    source_seq: Option<u64>,
}

pub(crate) fn prepare_turn(events: &[Value]) -> io::Result<(u64, Vec<Value>)> {
    let mut position = RecoveryPosition::default();
    for (index, event) in events.iter().enumerate() {
        position.observe(event["type"].as_str().unwrap_or_default(), index);
    }
    position.prepare(events)
}

/// Positions in the validated, committed session log used for recovery.
#[derive(Default)]
pub(crate) struct RecoveryPosition {
    turn_start: Option<usize>,
    turn_open: bool,
    compaction_start: Option<usize>,
}

impl RecoveryPosition {
    pub(crate) fn open_turn_start(&self) -> Option<usize> {
        self.turn_start.filter(|_| self.turn_open)
    }

    pub(crate) fn observe(&mut self, kind: &str, index: usize) {
        match kind {
            "turn/start" => {
                self.turn_start = Some(index);
                self.turn_open = true;
            }
            "turn/end" => self.turn_open = false,
            "compaction/start" => self.compaction_start = Some(index),
            "compaction/end" | "session/end-seed" => self.compaction_start = None,
            _ => (),
        }
    }

    pub(crate) fn prepare(&self, events: &[Value]) -> io::Result<(u64, Vec<Value>)> {
        let turn = self.turn_start.map_or(Ok(0), |index| {
            events[index]["data"]["turn"]
                .as_u64()
                .ok_or_else(|| invalid("invalid turn number"))
        })?;
        let next = turn
            .checked_add(1)
            .ok_or_else(|| invalid("turn counter exhausted"))?;
        if !self.turn_open && self.compaction_start.is_none() {
            return Ok((next, Vec::new()));
        }
        let time = events
            .last()
            .and_then(|event| event["time"].as_u64())
            .ok_or_else(|| invalid("open turn has no valid timestamp"))?;
        let mut closers = Vec::new();
        if let Some(index) = self.compaction_start {
            let start = &events[index]["data"];
            let mut data = json!({"compactionId":start["compactionId"], "turn":start["turn"],
                "error":"compaction was interrupted before it was closed"});
            if let Some(command) = start.get("sourceCommandId") {
                data["sourceCommandId"] = command.clone();
            }
            closers.push(json!({"type":"compaction/end", "time":time, "data":data}));
        }
        if self.turn_open {
            let start = self.turn_start.expect("open turn has a start");
            close_turn(events, start + 1, turn, time, &mut closers)?;
        }
        Ok((next, closers))
    }
}

fn close_turn(
    events: &[Value],
    start: usize,
    turn: u64,
    time: u64,
    closers: &mut Vec<Value>,
) -> io::Result<()> {
    let mut step = None;
    let mut pending: Vec<PendingCall<'_>> = Vec::new();
    let mut approvals: Vec<&str> = Vec::new();
    for event in &events[start..] {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("step/start") => {
                step = Some(
                    data["step"]
                        .as_u64()
                        .ok_or_else(|| invalid("invalid step number"))?,
                );
            }
            Some("step/end") => {
                step = None;
                pending.clear();
            }
            Some("approval/asked") => {
                if let Some(id) = data["id"].as_str() {
                    approvals.push(id);
                }
            }
            Some("approval/decided") => {
                approvals.retain(|id| data["id"] != *id);
            }
            Some("assistant/message") if step.is_some() => {
                let blocks = data["message"]["content"]
                    .as_array()
                    .ok_or_else(|| invalid("assistant message has no content array"))?;
                for block in blocks.iter().filter(|block| block["type"] == "tool-call") {
                    let id = block["id"]
                        .as_str()
                        .ok_or_else(|| invalid("tool call has no id"))?;
                    pending.push(PendingCall {
                        id,
                        source_seq: None,
                    });
                }
            }
            Some("tool/call") => {
                if let Some(call) = pending.iter_mut().find(|call| data["callId"] == call.id) {
                    call.source_seq = event["seq"].as_u64();
                }
            }
            Some("tool/result")
                if event["surfaceOp"] == "append" && data["step"].as_u64() == step =>
            {
                pending.retain(|call| data["message"]["toolCallId"] != call.id);
            }
            _ => (),
        }
    }

    closers.extend(approvals.into_iter().map(|id| {
        json!({"type": "approval/decided", "time": time, "data": {"id": id, "outcome": "cancelled"}})
    }));
    if let Some(step) = step {
        for call in pending {
            let seq = events.len() + closers.len();
            closers.push(interrupted_tool_result(
                call.id,
                call.source_seq,
                turn,
                step,
                time,
                seq,
            ));
        }
        closers
            .push(json!({"type": "step/end", "time": time, "data": {"turn": turn, "step": step}}));
    }
    closers.push(json!({"type": "turn/end", "time": time, "data": {"turn": turn, "reason": {"kind": "interrupted"}}}));
    Ok(())
}

pub(crate) fn interrupted_tool_result(
    id: &str,
    source_seq: Option<u64>,
    turn: u64,
    step: u64,
    time: u64,
    seq: usize,
) -> Value {
    let (name, code, text) = if source_seq.is_some() {
        (
            "ToolOutcomeUnknownError",
            "TOOL_OUTCOME_UNKNOWN",
            "The tool started, but its result was not recorded. Verify any external effects before retrying.",
        )
    } else {
        (
            "ToolNotStartedError",
            "TOOL_NOT_STARTED",
            // The released v4 relationship validator checks this exact wire value.
            "The tool call was interrupted before the Harness recorded it as started. Retry it if it is still needed.",
        )
    };
    let mut event = json!({"type": "tool/result", "time": time, "surfaceOp": "append", "data": {
        "turn": turn, "step": step, "error": {"name": name, "code": code}, "message": {
            "id": format!("interrupted-tool-result-{id}-{seq}"), "role": "tool", "toolCallId": id,
            "source": {"kind": "tool", "callId": id}, "isError": true,
            "content": [{"type": "text", "text": text}],
        },
    }});
    if let Some(source_seq) = source_seq {
        event["sourceEventSeqs"] = json!([source_seq]);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_cancels_only_pending_approvals_before_settling_the_step() {
        let events = [
            json!({"type": "turn/start", "time": 1, "data": {"turn": 1}}),
            json!({"type": "step/start", "time": 2, "data": {"step": 1}}),
            json!({"type": "approval/asked", "time": 3, "data": {"id": "closed"}}),
            json!({"type": "approval/decided", "time": 4, "data": {"id": "closed", "outcome": "rejected"}}),
            json!({"type": "approval/asked", "time": 5, "data": {"id": "pending"}}),
        ];
        let (next, recovery) = prepare_turn(&events).unwrap();
        assert_eq!(next, 2);
        assert_eq!(
            recovery[0],
            json!({"type": "approval/decided", "time": 5, "data": {"id": "pending", "outcome": "cancelled"}})
        );
        assert_eq!(recovery[1]["type"], "step/end");
        assert_eq!(recovery[2]["type"], "turn/end");
    }

    #[test]
    fn committed_position_tracks_later_turns_and_idle_compaction() {
        let mut events = vec![
            json!({"type": "turn/start", "data": {"turn": 1}}),
            json!({"type": "step/start", "data": {"step": 1}}),
            json!({"type": "step/end"}),
            json!({"type": "turn/end"}),
        ];
        let mut projections = crate::SessionProjections::restore(&events);
        assert_eq!(projections.recovery.prepare(&events).unwrap(), (2, vec![]));

        events.push(json!({"type": "compaction/start", "time": 9, "data": {
            "compactionId": "pending", "turn": null, "sourceCommandId": "manual"
        }}));
        projections.advance(&events).unwrap();
        let (next, recovery) = projections.recovery.prepare(&events).unwrap();
        assert_eq!(next, 2);
        assert_eq!(recovery.len(), 1);
        assert_eq!(recovery[0]["type"], "compaction/end");
        assert_eq!(recovery[0]["data"]["sourceCommandId"], "manual");
        events.extend(recovery);
        events.extend([
            json!({"type": "turn/start", "data": {"turn": 2}}),
            json!({"type": "step/start", "data": {"step": 1}}),
            json!({"type": "assistant/message", "data": {"message": {"content": [
                {"type": "tool-call", "id": "pending-call"}
            ]}}}),
            json!({"type": "tool/call", "seq": 9, "time": 10, "data": {"callId": "pending-call"}}),
        ]);
        projections.advance(&events).unwrap();
        let (next, recovery) = projections.recovery.prepare(&events).unwrap();
        assert_eq!(next, 3);
        assert_eq!(recovery.len(), 3);
        assert_eq!(recovery[0]["data"]["error"]["code"], "TOOL_OUTCOME_UNKNOWN");
        assert_eq!(recovery[0]["sourceEventSeqs"], json!([9]));
        assert_eq!(recovery[1]["type"], "step/end");
        assert_eq!(recovery[2]["type"], "turn/end");
        events.extend(recovery);
        projections.advance(&events).unwrap();
        assert_eq!(projections.recovery.prepare(&events).unwrap(), (3, vec![]));
    }
}
