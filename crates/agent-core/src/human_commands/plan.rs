use std::io;

use serde_json::{Value, json};

use crate::{Session, invalid};

use super::js_trim;

fn mode(event: &Value) -> Option<bool> {
    (event["type"] == "plan/mode")
        .then(|| event["data"]["active"].as_bool())
        .flatten()
}

impl Session {
    /// Cross the lease boundary for an idle command, using ordinary session recovery.
    pub fn prepare_plan_command(&mut self) -> io::Result<()> {
        let (_, recovery) = self.prepare_turn()?;
        if !recovery.is_empty() {
            self.commit(recovery)?;
        }
        if self.open_turn_events().is_some() {
            return Err(invalid("the session still has an unsettled turn"));
        }
        Ok(())
    }

    /// Export only the records needed by the original plan projection.
    pub fn plan_history(&self) -> Vec<Value> {
        let events = self.events();
        let header = events
            .iter()
            .rposition(|event| event["type"] == "request/header");
        let mut indices = [
            header,
            header.and_then(|i| events[..i].iter().rposition(|event| mode(event).is_some())),
            events.iter().position(|event| mode(event) == Some(true)),
            events.iter().rposition(|event| mode(event).is_some()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        indices.sort_unstable();
        indices.dedup();
        indices
            .into_iter()
            .map(|i| {
                let event = &events[i];
                json!({"type":event["type"], "time":event["time"], "data":event["data"]})
            })
            .collect()
    }

    pub fn commit_plan_command(
        &mut self,
        response: &Value,
        input: &str,
    ) -> io::Result<(Value, bool)> {
        let receipt = self.human_command_receipt(response, "plan", Some(input))?;
        let input = js_trim(input);
        let enabled = input != "off";
        let (active, _) = self.plan_mode_status();
        let changed = enabled != active;
        let expected = changed.then(|| json!({"type":"plan/mode", "data":{"active":enabled}}));
        if receipt.done["kind"] != "success" || receipt.effect != expected.as_ref() {
            return Err(invalid("unexpected plan mode transition"));
        }

        let told = self
            .events()
            .iter()
            .rposition(|event| event["type"] == "request/header")
            .map(|i| {
                self.events()[..i]
                    .iter()
                    .rev()
                    .find_map(mode)
                    .unwrap_or(false)
            });
        let notice = (changed && told.is_some_and(|mode| mode != enabled)).then_some(if enabled {
            "The user switched this session to plan mode."
        } else {
            "The user switched this session back to the default mode."
        });
        let notices = validated_messages(
            &response["notices"],
            notice.map(|text| {
                (
                    text,
                    json!({"kind":"plan-mode", "form":"notice", "summary":text}),
                )
            }),
        )?;
        let messages = validated_messages(
            &response["messages"],
            (enabled && !input.is_empty()).then(|| (input, json!({"kind":"user"}))),
        )?;
        let queued = !messages.is_empty();
        let mut drafts = receipt.events.clone();
        if !notices.is_empty() {
            drafts.push(self.inbox.enqueue_step(notices));
        }
        if queued {
            drafts.push(self.inbox.enqueue_turn(messages));
        }
        self.commit(drafts)?;
        Ok((receipt.done, queued))
    }
}

fn validated_messages(value: &Value, expected: Option<(&str, Value)>) -> io::Result<Vec<Value>> {
    let messages = value
        .as_array()
        .ok_or_else(|| invalid("invalid plan mode messages"))?;
    if let Some((text, source)) = expected {
        let [message] = messages.as_slice() else {
            return Err(invalid("missing plan mode message"));
        };
        let id = message["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("missing plan mode message identity"))?;
        if *message
            != json!({"id":id,"role":"user","source":source,"content":[{"type":"text","text":text}]})
        {
            return Err(invalid("invalid plan mode message"));
        }
    } else if !messages.is_empty() {
        return Err(invalid("unexpected plan mode messages"));
    }
    Ok(messages.clone())
}
