use std::borrow::Cow;
use std::io;
use std::sync::{Arc, Weak};

use serde::Serialize;
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};

use super::WireBlock;

const MIN_PAIRS: usize = 64;
const MAX_PAIRS: usize = 8192;
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(in crate::deepseek) struct PrefixCache {
    lease: Weak<Value>,
    through: usize,
    prefix: Option<RequestPrefix>,
}

pub(super) struct RequestPrefix {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) messages: Vec<Box<RawValue>>,
    pub(super) encoded_bytes: usize,
}

impl PrefixCache {
    pub(super) fn resolve(
        &mut self,
        lease: &Arc<Value>,
        events: &[Value],
        surface: &[&Value],
    ) -> io::Result<Option<&RequestPrefix>> {
        if surface.len() < 2 * (MIN_PAIRS + 1) {
            self.prefix = None;
            return Ok(None);
        }
        let lease = Arc::downgrade(lease);
        if !lease.ptr_eq(&self.lease) {
            self.lease = lease;
            self.through = events.len();
            self.prefix = None;
            // Build only after another request needs the history.
            return Ok(None);
        }
        // Events under a lease are immutable and appended. A new replacement
        // can change the old visible prefix without rewriting old events.
        if events.get(self.through..).is_none_or(|suffix| {
            suffix
                .iter()
                .any(|event| event.get("surfaceOp").is_some_and(|op| op != "append"))
        }) {
            self.prefix = None;
        }
        if self.prefix.is_none() {
            self.prefix = RequestPrefix::encode(surface)?;
        }
        self.through = events.len();
        Ok(self.prefix.as_ref())
    }
}

impl RequestPrefix {
    fn encode(surface: &[&Value]) -> io::Result<Option<Self>> {
        let start = surface
            .iter()
            .take_while(|event| event["type"] == "system/message")
            .count();
        let mut pairs = Vec::new();
        let mut bytes = 0_usize;
        let (complete_pairs, _) = surface[start..].as_chunks::<2>();
        for pair in complete_pairs.iter().take(MAX_PAIRS + 1) {
            let (Some(user), Some(assistant)) = (plain_user(pair[0]), plain_assistant(pair[1]))
            else {
                break;
            };
            // Leave one complete pair in the live suffix. Its nonempty user
            // message prevents the final cached assistant message from merging.
            pairs.push((user, assistant));
            bytes = bytes
                .saturating_add(user.len())
                .saturating_add(assistant.len());
            if bytes > MAX_TEXT_BYTES {
                break;
            }
        }
        pairs.pop();
        if pairs.len() < MIN_PAIRS {
            return Ok(None);
        }
        let mut messages = Vec::with_capacity(2 * pairs.len());
        for (user, assistant) in pairs {
            messages.push(encode_text("user", user)?);
            messages.push(encode_text("assistant", assistant)?);
        }
        let encoded_bytes = messages.iter().map(|message| message.get().len() + 1).sum();
        Ok(Some(Self {
            start,
            end: start + messages.len(),
            messages,
            encoded_bytes,
        }))
    }
}

fn plain_user(event: &Value) -> Option<&str> {
    (event["type"] == "user/message")
        .then(|| plain_text(&event["data"]))
        .flatten()
}

fn plain_assistant(event: &Value) -> Option<&str> {
    (event["type"] == "assistant/message")
        .then(|| plain_text(&event["data"]["message"]))
        .flatten()
}

fn plain_text(message: &Value) -> Option<&str> {
    let [block] = message["content"].as_array()?.as_slice() else {
        return None;
    };
    if block["type"] != "text" {
        return None;
    }
    block["text"].as_str().filter(|text| !text.is_empty())
}

fn encode_text(role: &'static str, text: &str) -> io::Result<Box<RawValue>> {
    #[derive(Serialize)]
    struct Message<'a> {
        role: &'static str,
        content: [WireBlock<'a>; 1],
    }
    Ok(to_raw_value(&Message {
        role,
        content: [WireBlock::Text {
            text: Cow::Borrowed(text),
        }],
    })?)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{History, request_for_surface};
    use super::*;
    use crate::deepseek::{DeepSeekRequestOptions, Images, ReasoningEffort};
    use crate::session::visible_surface;
    use crate::{Cancellation, ModelInput};

    #[test]
    fn cached_request_matches_full_projection_after_append_and_replacement() {
        let mut events = vec![json!({
            "seq": 0, "type": "system/message", "surfaceOp": "append",
            "data": {"message": {"content": [{"type": "text", "text": "initial system"}]}}
        })];
        for turn in 0..MIN_PAIRS + 2 {
            events.push(json!({
                "seq": events.len(), "type": "user/message", "surfaceOp": "append",
                "data": {"content": [{"type": "text", "text": format!("Turn {turn}\n🧩\"")}]}
            }));
            events.push(json!({
                "seq": events.len(), "type": "assistant/message", "surfaceOp": "append",
                "data": {"message": {"content": [{"type": "text", "text": "answer\r\t\u{0001}"}]}}
            }));
        }
        let mut cache = PrefixCache::default();
        let lease = Arc::new(Value::Null);
        let check = |events: &[Value], lease: &Arc<Value>, cache: &mut PrefixCache| {
            let surface = visible_surface(events).unwrap();
            let prefix = cache.resolve(lease, events, &surface).unwrap();
            assert!(prefix.is_some());
            for model in ["deepseek-flash", "deepseek-v4-pro"] {
                let make_request = |prefix| {
                    request_for_surface(
                        History {
                            input: ModelInput {
                                events,
                                workspace: std::path::Path::new("."),
                                tools: &[],
                                session_header: None,
                                live_tool_arguments: false,
                            },
                            surface: &surface,
                            saved_header: None,
                            prefix,
                        },
                        model,
                        ReasoningEffort::Off,
                        DeepSeekRequestOptions::for_model(model),
                        super::super::RequestImages {
                            images: &mut Images::new(Err(io::Error::other("images unused"))),
                            upload: None,
                        },
                        &Cancellation::default(),
                    )
                    .unwrap()
                    .body
                };
                assert_eq!(make_request(prefix), make_request(None), "{model}");
            }
        };
        assert!(
            cache
                .resolve(&lease, &events, &visible_surface(&events).unwrap())
                .unwrap()
                .is_none()
        );
        check(&events, &lease, &mut cache);
        events.push(json!({
            "seq": events.len(), "type": "user/message", "surfaceOp": "append",
            "data": {"content": [{"type": "text", "text": "next user"}]}
        }));
        events.push(json!({
            "seq": events.len(), "type": "system/message", "surfaceOp": "append",
            "data": {"message": {"content": [{"type": "text", "text": "later system"}]}}
        }));
        check(&events, &lease, &mut cache);
        events.push(json!({
            "seq": events.len(), "type": "user/message",
            "surfaceOp": {"op": "replace", "startSeq": 1, "endSeq": 1},
            "data": {"content": [{"type": "text", "text": "replacement"}]}
        }));
        check(&events, &lease, &mut cache);
        events.last_mut().unwrap()["data"]["content"][0]["text"] = json!("another lease");
        let other_lease = Arc::new(Value::Null);
        assert!(
            cache
                .resolve(&other_lease, &events, &visible_surface(&events).unwrap())
                .unwrap()
                .is_none()
        );
        check(&events, &other_lease, &mut cache);
    }
}
