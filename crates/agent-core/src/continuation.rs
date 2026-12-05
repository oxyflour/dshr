use serde_json::Value;

use crate::inbox::Inbox;

pub(crate) fn eligible_failure(header: &Value, events: &[Value], inbox: &Inbox) -> Option<u64> {
    if header["origin"] == "subagent" || inbox.has_turn_inputs() || inbox.has_pending_user_step() {
        return None;
    }
    let start = events
        .iter()
        .rposition(|event| event["type"] == "turn/start")?;
    let mut admitted = false;
    let mut failed_attempt = false;
    let mut failure = None;
    for event in &events[start + 1..] {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("step/start" | "assistant/message") => failed_attempt = false,
            Some("user/message") if event["surfaceOp"] == "append" => {
                if let Some(content) = data["content"].as_array() {
                    admitted |= match data["source"]["kind"].as_str() {
                        Some("user") => !content.is_empty(),
                        Some("retry") => content.is_empty(),
                        _ => false,
                    };
                }
            }
            Some("assistant/attempt") => failed_attempt = true,
            Some("turn/end") => {
                let reason = &data["reason"];
                failure = if admitted
                    && failed_attempt
                    && reason["kind"] == "error"
                    && matches!(
                        reason["error"]["code"].as_str(),
                        Some(
                            "RATE_LIMIT"
                                | "SERVER"
                                | "TIMEOUT"
                                | "TRANSPORT"
                                | "EMPTY_RESPONSE"
                                | "STREAM_CLOSED"
                        )
                    ) {
                    event["seq"].as_u64()
                } else {
                    None
                };
                admitted = false;
                failed_attempt = false;
            }
            _ => {}
        }
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn continuation_requires_the_last_request_to_fail_after_admitting_human_input() {
        let header = json!({});
        let mut events = vec![
            json!({"type":"turn/start"}),
            json!({"type":"step/start"}),
            json!({"type":"user/message","surfaceOp":"append","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"hello"}]}}),
            json!({"type":"assistant/attempt"}),
            json!({"type":"turn/end","seq":5,"data":{"reason":{"kind":"error","error":{"code":"TRANSPORT"}}}}),
        ];
        let inbox = Inbox::default();
        assert_eq!(eligible_failure(&header, &events, &inbox), Some(5));
        assert_eq!(
            eligible_failure(&json!({"origin":"subagent"}), &events, &inbox),
            None
        );

        let mut queued = Inbox::default();
        queued
            .apply(&queued.enqueue_turn(vec![json!({"id":"queued"})]))
            .unwrap();
        assert_eq!(eligible_failure(&header, &events, &queued), None);

        events[2]["data"] = json!({"source":{"kind":"retry"},"content":[]});
        assert_eq!(eligible_failure(&header, &events, &inbox), Some(5));
        events[4]["data"]["reason"]["error"]["code"] = json!("AUTH");
        assert_eq!(eligible_failure(&header, &events, &inbox), None);
        events[4]["data"]["reason"]["error"]["code"] = json!("TRANSPORT");
        events.insert(4, json!({"type":"assistant/message"}));
        assert_eq!(eligible_failure(&header, &events, &inbox), None);
        events.remove(4);
        events.push(json!({"type":"turn/start"}));
        assert_eq!(eligible_failure(&header, &events, &inbox), None);
    }
}
