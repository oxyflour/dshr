use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde_json::Value;

use crate::image_offload::{self, ImageOffloads};
use crate::session::{surface_operation, surface_replacement};
use crate::{Cancellation, Model, invalid};

#[derive(Default)]
pub(crate) struct TokenMeter {
    seen: usize,
    header: Option<usize>,
    tools: u64,
    surface: u64,
    anchor: Option<Anchor>,
    images: BTreeSet<usize>,
    image_deltas: BTreeMap<usize, i64>,
    offloads: ImageOffloads,
    pub(crate) nodes: Vec<Node>,
}

struct Anchor {
    header: usize,
    heuristic: u64,
    usage: u64,
    images: BTreeSet<usize>,
}

pub(crate) struct Node {
    pub(crate) index: usize,
    pub(crate) tokens: u64,
    has_images: bool,
}

impl TokenMeter {
    pub(crate) fn estimated_pressure(&self) -> u64 {
        (self.tools + self.surface).saturating_add_signed(self.image_delta(&self.images))
    }

    pub(crate) fn route_tokens(&self, node: &Node) -> u64 {
        node.tokens
            .saturating_add_signed(self.image_deltas.get(&node.index).copied().unwrap_or(0))
    }

    pub(crate) fn measure_model(
        &mut self,
        events: &[Value],
        model: &mut dyn Model,
        cancel: &Cancellation,
    ) -> io::Result<u64> {
        self.update(events)?;
        let anchor_images = self.matching_anchor(events).map(|anchor| &anchor.images);
        let unresolved = match anchor_images {
            Some(images) if !images.is_empty() => {
                self.images.union(images).copied().collect::<Vec<_>>()
            }
            _ => self.images.iter().copied().collect(),
        };
        let priced = unresolved
            .into_iter()
            .filter(|index| !self.image_deltas.contains_key(index))
            .flat_map(|index| {
                blocks(self.offloads.get(&events[index]))
                    .iter()
                    .filter(|block| block["type"] == "image")
                    .map(move |block| (index, block))
            })
            .collect::<Vec<_>>();
        if !priced.is_empty() {
            let inputs = priced.iter().map(|(_, block)| *block).collect::<Vec<_>>();
            let prices = model.image_token_prices(&inputs, cancel)?;
            if prices.len() != inputs.len() {
                return Err(invalid(
                    "the model returned an incomplete image price batch",
                ));
            }
            for ((index, block), price) in priced.into_iter().zip(prices) {
                let delta = i64::try_from(price)
                    .map_err(|_| invalid("invalid image token price"))?
                    - image_structural_tokens(block) as i64;
                let total = self.image_deltas.entry(index).or_default();
                *total = total.saturating_add(delta);
            }
        }
        Ok(self.pressure(events))
    }

    pub(crate) fn update(&mut self, events: &[Value]) -> io::Result<()> {
        let latest_assistant = events
            .get(self.seen..)
            .and_then(|fresh| {
                fresh.iter().rposition(|event| {
                    event["type"] == "assistant/message" && surface_operation(event).is_some()
                })
            })
            .map(|position| self.seen + position);
        for (index, event) in events.iter().enumerate().skip(self.seen) {
            let kind = event["type"].as_str();
            if kind == Some(image_offload::EVENT) {
                self.offloads.apply(event, events, |seq| {
                    self.nodes.iter().any(|node| node.index as u64 == seq)
                })?;
                self.anchor = None;
                for target in event["data"]["targets"]
                    .as_array()
                    .expect("validated targets")
                {
                    self.image_deltas
                        .remove(&(target["seq"].as_u64().expect("validated sequence") as usize));
                }
            }
            if kind == Some("request/header") {
                let tools = &event["data"]["header"]["tools"];
                self.tools = if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
                    density(&tools.to_string()) + 4
                } else {
                    0
                };
                self.header = Some(index);
            }
            if let Some(operation) = surface_operation(event) {
                let blocks = blocks(event);
                let is_system = kind == Some("system/message");
                let tokens = content_tokens(blocks, is_system);
                let has_images = !is_system && blocks.iter().any(|block| block["type"] == "image");
                let node = Node {
                    index,
                    tokens,
                    has_images,
                };
                if operation == "append" {
                    self.nodes.push(node);
                } else {
                    let span = surface_replacement(operation, |seq| {
                        self.nodes.iter().position(|node| node.index as u64 == seq)
                    })?;
                    for old in &self.nodes[span.clone()] {
                        self.surface -= old.tokens;
                        if old.has_images {
                            self.images.remove(&old.index);
                        }
                    }
                    self.nodes.splice(span, [node]);
                }
                self.surface += tokens;
                if has_images {
                    self.images.insert(index);
                }
                if latest_assistant == Some(index) {
                    self.anchor = self.header.map(|header| {
                        let usage = &event["data"]["usage"];
                        let usage = [
                            "inputTokens",
                            "outputTokens",
                            "cacheReadTokens",
                            "cacheWriteTokens",
                        ]
                        .into_iter()
                        .filter_map(|key| usage[key].as_u64())
                        .fold(0, u64::saturating_add);
                        Anchor {
                            header,
                            heuristic: self.tools + self.surface,
                            usage,
                            images: self.images.clone(),
                        }
                    });
                }
            }
            self.seen = index + 1;
        }
        Ok(())
    }

    fn matching_anchor(&self, events: &[Value]) -> Option<&Anchor> {
        self.anchor.as_ref().filter(|anchor| {
            self.header.is_some_and(|header| {
                header == anchor.header
                    || events[header]["data"]["header"] == events[anchor.header]["data"]["header"]
            })
        })
    }

    fn image_delta(&self, images: &BTreeSet<usize>) -> i64 {
        images
            .iter()
            .filter_map(|index| self.image_deltas.get(index))
            .copied()
            .fold(0, i64::saturating_add)
    }

    fn pressure(&self, events: &[Value]) -> u64 {
        let extra = self.matching_anchor(events).map_or(0, |anchor| {
            anchor.usage.saturating_sub(
                anchor
                    .heuristic
                    .saturating_add_signed(self.image_delta(&anchor.images)),
            )
        });
        self.estimated_pressure().saturating_add(extra)
    }

    #[cfg(test)]
    pub(crate) fn measure(&mut self, events: &[Value]) -> io::Result<u64> {
        self.update(events)?;
        Ok(self.pressure(events))
    }
}

pub(crate) fn blocks(event: &Value) -> &[Value] {
    let data = &event["data"];
    let content = if event["type"] == "user/message" {
        &data["content"]
    } else {
        &data["message"]["content"]
    };
    content.as_array().map_or(&[], Vec::as_slice)
}

fn density(text: &str) -> u64 {
    utf16_len(text).div_ceil(4) as u64
}

pub(crate) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

fn image_structural_tokens(block: &Value) -> u64 {
    if block.get("offloaded").is_none() {
        return 4 + density(&block.to_string());
    }
    let mut reference = block.clone();
    reference
        .as_object_mut()
        .expect("image block")
        .remove("offloaded");
    4 + density(&reference.to_string())
}

pub(crate) fn content_tokens(blocks: &[Value], system: bool) -> u64 {
    if blocks.is_empty() {
        return 0;
    }
    if system {
        let chars: usize = blocks
            .iter()
            .map(|block| match block["text"].as_str() {
                Some(text) if block["type"] == "text" => utf16_len(text),
                _ => utf16_len(&block.to_string()),
            })
            .sum();
        return chars.div_ceil(4) as u64 + 4;
    }
    4 + blocks
        .iter()
        .map(|block| {
            4 + match block["type"].as_str() {
                Some("text" | "reasoning") => density(block["text"].as_str().unwrap_or_default()),
                Some("tool-call") => {
                    density(block["name"].as_str().unwrap_or_default())
                        + density(block["arguments"].as_str().unwrap_or_default())
                }
                Some("image") => image_structural_tokens(block) - 4,
                _ => density(&block.to_string()),
            }
        })
        .sum::<u64>()
}

pub(crate) fn balanced_cut(
    nodes: &[Node],
    events: &[Value],
    candidate: usize,
) -> io::Result<usize> {
    let mut pending = 0_usize;
    let mut balanced = 0;
    for (index, node) in nodes[..candidate].iter().enumerate() {
        let event = &events[node.index];
        match event["type"].as_str() {
            Some("assistant/message") => {
                pending += blocks(event)
                    .iter()
                    .filter(|block| block["type"] == "tool-call")
                    .count()
            }
            Some("tool/result") => {
                pending = pending
                    .checked_sub(1)
                    .ok_or_else(|| invalid("tool result has no open call in compactable history"))?
            }
            _ => (),
        }
        if pending == 0 {
            balanced = index + 1;
        }
    }
    Ok(balanced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matching_usage_anchor_follows_appends_and_replacements() -> io::Result<()> {
        let mut events = vec![
            json!({"type":"request/header","data":{"header":{"config":{"model":"flash"}}}}),
            json!({"type":"system/message","surfaceOp":"append","data":{"message":{"content":[{"type":"text","text":"a 😀"}]}}}),
            json!({"type":"user/message","surfaceOp":"append","data":{"content":[{"type":"text","text":"𠮷"}]}}),
            json!({"type":"assistant/message","surfaceOp":"append","data":{"usage":{"inputTokens":300,"cacheReadTokens":100,
              "cacheWriteTokens":50,"outputTokens":50},"message":{"content":[{"type":"text","text":"answer"}]}}}),
        ];
        let mut meter = TokenMeter::default();
        assert_eq!(meter.measure(&events)?, 500);
        assert_eq!(
            meter
                .nodes
                .iter()
                .map(|node| node.tokens)
                .collect::<Vec<_>>(),
            [5, 9, 10]
        );
        events.push(json!({"type":"user/message","surfaceOp":"append","data":{"content":[{"type":"text","text":"next"}]}}));
        assert_eq!(meter.measure(&events)?, 509);
        events.push(
            json!({"type":"user/message","surfaceOp":{"op":"replace","startSeq":2,"endSeq":3},
            "data":{"content":[{"type":"text","text":"summary"}]}}),
        );
        assert_eq!(meter.measure(&events)?, 500);
        events.push(json!({"type":"request/header","data":{"header":{"config":{"model":"pro"}}}}));
        assert_eq!(meter.measure(&events)?, 24);
        Ok(())
    }
}
