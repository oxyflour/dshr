use std::collections::{HashMap, HashSet};
use std::io;

use serde_json::{Value, json};

use crate::invalid;
use crate::session::fold_surface;
use crate::token_meter::blocks;

pub(crate) const EVENT: &str = "image/offload";

#[derive(Default)]
pub(crate) struct ImageOffloads(HashMap<u64, Value>);

impl ImageOffloads {
    pub(crate) fn surface(events: &[Value]) -> io::Result<(Vec<&Value>, Self)> {
        let mut offloads = Self::default();
        let surface = fold_surface(events, |event, nodes| {
            if event["type"] == EVENT {
                offloads.apply(event, events, |seq| {
                    nodes.iter().any(|node| node["seq"].as_u64() == Some(seq))
                })?;
            }
            Ok(())
        })?;
        Ok((surface, offloads))
    }

    pub(crate) fn apply(
        &mut self,
        event: &Value,
        events: &[Value],
        visible: impl Fn(u64) -> bool,
    ) -> io::Result<()> {
        let malformed = || invalid("invalid image/offload decision");
        let data = event["data"]
            .as_object()
            .filter(|data| data.len() == 1)
            .ok_or_else(malformed)?;
        let targets = data
            .get("targets")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
            .ok_or_else(malformed)?;
        let mut seen = HashSet::new();
        let mut updates = Vec::with_capacity(targets.len());
        for target in targets {
            if target.as_object().is_none_or(|target| target.len() != 2) {
                return Err(malformed());
            }
            let seq = target["seq"]
                .as_u64()
                .filter(|&seq| visible(seq) && seen.insert(seq))
                .ok_or_else(malformed)?;
            let source = usize::try_from(seq)
                .ok()
                .and_then(|index| events.get(index))
                .filter(|source| source["seq"].as_u64() == Some(seq) && input(source))
                .ok_or_else(malformed)?;
            let indexes = target["imageIndexes"]
                .as_array()
                .filter(|list| !list.is_empty())
                .ok_or_else(malformed)?;
            let mut indexes = indexes.iter().peekable();
            let mut projected = self.get(source).clone();
            let is_user = source["type"] == "user/message";
            let data = &mut projected["data"];
            let message = if is_user { data } else { &mut data["message"] };
            let images = message["content"]
                .as_array_mut()
                .ok_or_else(malformed)?
                .iter_mut()
                .filter(|block| block["type"] == "image");
            for (index, block) in images.enumerate() {
                if indexes.peek().and_then(|value| value.as_u64()) == Some(index as u64) {
                    if block["offloaded"] == true {
                        return Err(malformed());
                    }
                    block["offloaded"] = json!(true);
                    indexes.next();
                }
            }
            if indexes.next().is_some() {
                return Err(malformed());
            }
            updates.push((seq, projected));
        }
        self.0.extend(updates);
        Ok(())
    }

    pub(crate) fn get<'a>(&'a self, event: &'a Value) -> &'a Value {
        if self.0.is_empty() {
            return event;
        }
        event["seq"]
            .as_u64()
            .and_then(|seq| self.0.get(&seq))
            .unwrap_or(event)
    }

    pub(crate) fn project<'a>(&'a self, surface: &mut [&'a Value]) {
        if !self.0.is_empty() {
            for event in surface {
                *event = self.get(event);
            }
        }
    }
}

fn input(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("user/message" | "tool/result"))
}

pub(crate) fn select(
    events: &[Value],
    mut count: usize,
    include: impl Fn(u64) -> bool,
) -> io::Result<Option<Value>> {
    let (surface, offloads) = ImageOffloads::surface(events)?;
    let mut targets = Vec::new();
    for event in surface.into_iter().filter(|event| input(event)) {
        if count == 0 {
            break;
        }
        let Some(seq) = event["seq"].as_u64().filter(|&seq| include(seq)) else {
            continue;
        };
        let image_indexes = blocks(offloads.get(event))
            .iter()
            .filter(|block| block["type"] == "image")
            .enumerate()
            .filter(|(_, block)| block["offloaded"] != true)
            .take(count)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if !image_indexes.is_empty() {
            count -= image_indexes.len();
            targets.push(json!({"seq":seq,"imageIndexes":image_indexes}));
        }
    }
    Ok((!targets.is_empty()).then(|| json!({"type":EVENT,"data":{"targets":targets}})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_keep_occurrence_indexes_and_filter_to_the_request_surface() -> io::Result<()> {
        let mut events = vec![
            json!({"seq":0,"type":"user/message","surfaceOp":"append","data":{"content":[{"type":"image"},{"type":"text"},{"type":"image"}]}}),
            json!({"seq":1,"type":"assistant/message","surfaceOp":"append","data":{"message":{"content":[{"type":"image"}]}}}),
            json!({"seq":2,"type":"tool/result","surfaceOp":"append","data":{"message":{"content":[{"type":"image"}]}}}),
            json!({"seq":3,"type":EVENT,"data":{"targets":[{"seq":0,"imageIndexes":[0]}]}}),
        ];
        assert_eq!(
            select(&events, 2, |_| true)?.unwrap()["data"],
            json!({"targets":[
                {"seq":0,"imageIndexes":[1]}, {"seq":2,"imageIndexes":[0]}
            ]})
        );
        assert_eq!(
            select(&events, 2, |seq| seq >= 1)?.unwrap()["data"],
            json!({"targets":[
                {"seq":2,"imageIndexes":[0]}
            ]})
        );
        assert!(events[0]["data"]["content"][0].get("offloaded").is_none());
        events
            .push(json!({"seq":4,"type":EVENT,"data":{"targets":[{"seq":0,"imageIndexes":[0]}]}}));
        assert!(ImageOffloads::surface(&events).is_err());
        Ok(())
    }
}
