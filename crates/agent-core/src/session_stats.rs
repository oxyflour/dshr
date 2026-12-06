use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::{session::surface_operation, token_meter};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatsTotals {
    pub turns: u64,
    pub steps: u64,
    pub llm_ms: u64,
    pub tool_ms: u64,
    pub ttft_ms: u64,
    pub ttft_steps: u64,
    pub decode_ms: u64,
    pub decode_tokens: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTokenTotals {
    pub uncached_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl SessionTokenTotals {
    fn from_usage(usage: &Value) -> Option<Self> {
        Some(Self {
            uncached_input_tokens: usage["inputTokens"].as_u64()?,
            output_tokens: usage["outputTokens"].as_u64()?,
            cache_read_tokens: usage["cacheReadTokens"].as_u64().unwrap_or_default(),
            cache_write_tokens: usage["cacheWriteTokens"].as_u64().unwrap_or_default(),
        })
    }

    fn replace(&mut self, previous: Self, next: Self) {
        let replace =
            |total: u64, previous, next| total.saturating_sub(previous).saturating_add(next);
        self.uncached_input_tokens = replace(
            self.uncached_input_tokens,
            previous.uncached_input_tokens,
            next.uncached_input_tokens,
        );
        self.output_tokens = replace(
            self.output_tokens,
            previous.output_tokens,
            next.output_tokens,
        );
        self.cache_read_tokens = replace(
            self.cache_read_tokens,
            previous.cache_read_tokens,
            next.cache_read_tokens,
        );
        self.cache_write_tokens = replace(
            self.cache_write_tokens,
            previous.cache_write_tokens,
            next.cache_write_tokens,
        );
    }
}

type Step = (u64, u64);

#[derive(Clone)]
struct OpenStep {
    step: Step,
    started: u64,
    first_token: Option<u64>,
}

#[derive(Clone, Default)]
pub struct SessionStats {
    pub totals: SessionStatsTotals,
    pub tokens: SessionTokenTotals,
    last_turn: Option<u64>,
    open_step: Option<OpenStep>,
    pending_tools: HashMap<String, u64>,
    last_usage: Option<(Step, SessionTokenTotals)>,
    context: ContextProjection,
    through: Option<u64>,
}

pub struct SessionStatsEvent {
    seq: u64,
    kind: Option<StatsEvent>,
    context: Option<ContextEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionContextUsage {
    pub used: u64,
    pub capacity: u64,
    pub system: u64,
    pub tools: u64,
    pub messages: u64,
}

#[derive(Clone, Default)]
struct ContextProjection {
    capacity: Option<u64>,
    route: Option<(String, String)>,
    sample: Option<(u64, u64)>,
    surface: u64,
    tools: u64,
    systems: Vec<(u64, u64)>,
    shadow: Option<(u64, RangePrice)>,
}

#[derive(Clone, Copy)]
struct RangePrice {
    first: u64,
    last: u64,
    tokens: u64,
}

enum ContextEvent {
    Capacity(Option<u64>, Option<(String, String)>),
    Tools(u64),
    Shadow(RangePrice),
    Surface {
        tokens: u64,
        system: bool,
        replaced: Option<(u64, u64)>,
    },
}

impl ContextEvent {
    fn capture(event: &Value) -> Option<Self> {
        let data = &event["data"];
        match event["type"].as_str()? {
            "request/context" => {
                let route = data["provider"]
                    .as_str()
                    .zip(data["model"].as_str())
                    .map(|(provider, model)| (provider.to_owned(), model.to_owned()));
                return Some(Self::Capacity(
                    data["contextWindow"].as_u64().filter(|size| *size > 0),
                    route,
                ));
            }
            "request/header" => {
                let tools = &data["header"]["tools"];
                let tokens = if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
                    token_meter::utf16_len(&tools.to_string()).div_ceil(4) as u64 + 4
                } else {
                    0
                };
                return Some(Self::Tools(tokens));
            }
            "compaction/summary" | "compaction/prune" => {
                return Some(Self::Shadow(RangePrice {
                    first: data["shadowedRange"]["start"].as_u64()?,
                    last: data["shadowedRange"]["end"].as_u64()?,
                    tokens: data["shadowedTokenCount"].as_u64()?,
                }));
            }
            _ => {}
        }
        let op = surface_operation(event)?;
        let replaced = if op == "append" {
            None
        } else {
            Some((op["startSeq"].as_u64()?, op["endSeq"].as_u64()?))
        };
        let system = event["type"] == "system/message";
        let tokens = token_meter::content_tokens(token_meter::blocks(event), system);
        Some(Self::Surface {
            tokens,
            system,
            replaced,
        })
    }
}

impl ContextProjection {
    fn reading(&self) -> Option<SessionContextUsage> {
        let (sample, sampled_surface) = self.sample?;
        let system = self
            .systems
            .iter()
            .rev()
            .find(|(_, price)| *price > 0)
            .map_or(0, |(_, price)| *price);
        Some(SessionContextUsage {
            used: (i128::from(sample) + i128::from(self.surface) - i128::from(sampled_surface))
                .clamp(0, i128::from(u64::MAX)) as u64,
            capacity: self.capacity?,
            system,
            tools: self.tools,
            messages: self.surface.saturating_sub(system),
        })
    }

    fn apply(&mut self, seq: u64, event: ContextEvent) {
        match event {
            ContextEvent::Capacity(value, route) => {
                self.capacity = value;
                self.route = route;
            }
            ContextEvent::Tools(value) => self.tools = value,
            ContextEvent::Shadow(claim) => self.shadow = Some((seq, claim)),
            ContextEvent::Surface {
                tokens,
                system,
                replaced,
            } => {
                if let Some((first, last)) = replaced {
                    let price = self
                        .shadow
                        .take()
                        .filter(|(source, claim)| {
                            source.checked_add(1) == Some(seq)
                                && (claim.first, claim.last) == (first, last)
                        })
                        .map(|(_, claim)| claim.tokens);
                    if let Some(price) = price {
                        self.systems
                            .retain(|(seq, _)| !(first..=last).contains(seq));
                        self.surface = self.surface.saturating_sub(price).saturating_add(tokens);
                    } else if first == last
                        && let Some(index) = self.systems.iter().position(|(seq, _)| *seq == first)
                    {
                        self.surface = self
                            .surface
                            .saturating_sub(self.systems[index].1)
                            .saturating_add(tokens);
                        if system {
                            self.systems[index] = (seq, tokens);
                        } else {
                            self.systems.remove(index);
                        }
                    }
                } else {
                    self.surface = self.surface.saturating_add(tokens);
                    if system {
                        self.systems.push((seq, tokens));
                    }
                }
            }
        }
    }
}

enum StatsEvent {
    StepStarted(Step, u64),
    Assistant {
        step: Step,
        first_token: Option<u64>,
        assembled: Option<(u64, Option<u64>)>,
        usage: Option<SessionTokenTotals>,
    },
    Retrying(Step),
    ToolCalled(String, u64),
    ToolFinished(String, u64),
    StepEnded(u64),
    TurnEnded,
}

impl SessionStatsEvent {
    pub fn capture(event: &Value) -> Option<Self> {
        let data = &event["data"];
        let event_type = event["type"].as_str()?;
        let step = || Some((data["turn"].as_u64()?, data["step"].as_u64()?));
        let kind = (|| {
            Some(match event_type {
                "step/start" => StatsEvent::StepStarted(step()?, event["time"].as_u64()?),
                "assistant/attempt" | "assistant/message" => {
                    let stream = data["stream"].as_array().map_or(&[][..], Vec::as_slice);
                    let explicit = data.get("usage");
                    let assembled = if event_type == "assistant/message" {
                        Some((
                            event["time"].as_u64()?,
                            data["usage"]["outputTokens"].as_u64(),
                        ))
                    } else {
                        None
                    };
                    let usage = explicit.or_else(|| {
                        stream.iter().rev().find_map(|item| {
                            (item["type"] == "chunk" && item["chunk"]["type"] == "usage")
                                .then(|| item["chunk"].get("usage"))?
                        })
                    });
                    StatsEvent::Assistant {
                        step: step()?,
                        first_token: stream.iter().find_map(first_token_time),
                        assembled,
                        usage: usage.and_then(SessionTokenTotals::from_usage),
                    }
                }
                "llm/retry-started" => StatsEvent::Retrying(step()?),
                "tool/call" => StatsEvent::ToolCalled(
                    data["callId"].as_str()?.to_owned(),
                    event["time"].as_u64()?,
                ),
                "tool/result" => StatsEvent::ToolFinished(
                    data["message"]["source"]["callId"].as_str()?.to_owned(),
                    event["time"].as_u64()?,
                ),
                "step/end" => StatsEvent::StepEnded(data["turn"].as_u64()?),
                "turn/end" => StatsEvent::TurnEnded,
                _ => return None,
            })
        })();
        let context = ContextEvent::capture(event);
        if kind.is_none() && context.is_none() {
            return None;
        }
        Some(Self {
            seq: event["seq"].as_u64()?,
            kind,
            context,
        })
    }
}

impl SessionStats {
    pub fn context_usage(&self) -> Option<SessionContextUsage> {
        self.context.reading()
    }

    pub fn context_usage_for(&self, provider: &str, model: &str) -> Option<SessionContextUsage> {
        if self
            .context
            .route
            .as_ref()
            .is_some_and(|(saved_provider, saved_model)| {
                saved_provider != provider || saved_model != model
            })
        {
            return None;
        }
        self.context_usage()
    }

    pub(crate) fn restore(events: &[Value]) -> Self {
        let mut stats = Self::default();
        for event in events.iter().filter_map(SessionStatsEvent::capture) {
            stats.apply(event);
        }
        stats.through = events.last().and_then(|event| event["seq"].as_u64());
        stats
    }

    pub fn apply(&mut self, event: SessionStatsEvent) -> bool {
        if self.through.is_some_and(|seq| seq >= event.seq) {
            return false;
        }
        let previous = (self.totals, self.tokens, self.context.reading());
        self.through = Some(event.seq);
        match event.kind {
            Some(StatsEvent::StepStarted(step, started)) => {
                self.open_step = Some(OpenStep {
                    step,
                    started,
                    first_token: None,
                });
            }
            Some(StatsEvent::Assistant {
                step,
                first_token,
                assembled,
                usage,
            }) => {
                if let Some(usage) = usage {
                    let input = usage
                        .uncached_input_tokens
                        .saturating_add(usage.cache_read_tokens)
                        .saturating_add(usage.cache_write_tokens);
                    self.context.sample = Some((input, self.context.surface));
                    let previous = self
                        .last_usage
                        .filter(|(last, _)| *last == step)
                        .map_or(SessionTokenTotals::default(), |(_, usage)| usage);
                    self.tokens.replace(previous, usage);
                    self.last_usage = Some((step, usage));
                }
                if let Some(open) = self.open_step.as_mut().filter(|open| open.step == step) {
                    open.first_token = open.first_token.or(first_token);
                    if let Some((finished, output)) = assembled {
                        self.totals.llm_ms += finished.saturating_sub(open.started);
                        if let Some(first) = open.first_token {
                            self.totals.ttft_ms += first.saturating_sub(open.started);
                            self.totals.ttft_steps += 1;
                            if let Some(output) = output {
                                self.totals.decode_ms += finished.saturating_sub(first);
                                self.totals.decode_tokens += output;
                            }
                        }
                        self.open_step = None;
                    }
                }
            }
            Some(StatsEvent::Retrying(step)) => {
                if self.last_usage.is_some_and(|(last, _)| last == step) {
                    self.last_usage = None;
                }
            }
            Some(StatsEvent::ToolCalled(id, dispatched)) => {
                self.pending_tools.insert(id, dispatched);
            }
            Some(StatsEvent::ToolFinished(id, finished)) => {
                if let Some(dispatched) = self.pending_tools.remove(&id) {
                    self.totals.tool_ms += finished.saturating_sub(dispatched);
                }
            }
            Some(StatsEvent::StepEnded(turn)) => {
                self.totals.steps += 1;
                if self.last_turn != Some(turn) {
                    self.totals.turns += 1;
                    self.last_turn = Some(turn);
                }
                self.open_step = None;
            }
            Some(StatsEvent::TurnEnded) => self.pending_tools.clear(),
            None => {}
        }
        if let Some(context) = event.context {
            self.context.apply(event.seq, context);
        }
        previous != (self.totals, self.tokens, self.context.reading())
    }
}

fn first_token_time(record: &Value) -> Option<u64> {
    let nonempty = |value: &Value| value.as_str().is_some_and(|value| !value.is_empty());
    if record["type"] == "chunk" {
        let chunk = &record["chunk"];
        let token = match chunk["type"].as_str()? {
            "text-delta" | "reasoning-delta" => nonempty(&chunk["text"]),
            "tool-call-delta" => nonempty(&chunk["argumentsDelta"]) || chunk.get("name").is_some(),
            _ => false,
        };
        return token.then(|| record["time"].as_u64()).flatten();
    }
    let mut time = record["time0"].as_u64()?;
    let fragments = match record["type"].as_str()? {
        "tool-call-chunks" if record.get("name").is_some() => return Some(time),
        "tool-call-chunks" => record["args"].as_array()?,
        "text-chunks" | "reasoning-chunks" => record["texts"].as_array()?,
        _ => return None,
    };
    for (index, fragment) in fragments.iter().enumerate() {
        if index > 0 {
            time = time.saturating_add(record["dt"][index - 1].as_u64()?);
        }
        if nonempty(fragment) {
            return Some(time);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn context_uses_prompt_usage_and_reprices_the_surface_after_compaction() {
        let events = [
            json!({"seq":0,"type":"request/context","data":{"provider":"fixture","model":"first","contextWindow":4096}}),
            json!({"seq":1,"type":"user/message","surfaceOp":"append","data":{"content":[{"type":"text","text":"abcd"}]}}),
            json!({"seq":2,"time":2,"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,
                "usage":{"inputTokens":100,"cacheReadTokens":20,"outputTokens":70},
                "message":{"content":[{"type":"text","text":"abcd"}]}}}),
            json!({"seq":3,"type":"user/message","surfaceOp":"append","data":{"content":[{"type":"text","text":"abcd"}]}}),
            json!({"seq":4,"type":"compaction/summary","data":{"shadowedRange":{"start":1,"end":2},"shadowedTokenCount":18}}),
            json!({"seq":5,"type":"developer/message","surfaceOp":{"op":"replace","startSeq":1,"endSeq":2},"data":{"message":{"content":[{"type":"text","text":"abcd"}]}}}),
        ];
        let mut live = SessionStats::default();
        for (event, used) in
            events
                .iter()
                .zip([None, None, Some(129), Some(138), Some(138), Some(129)])
        {
            live.apply(SessionStatsEvent::capture(event).unwrap());
            assert_eq!(live.context_usage().map(|reading| reading.used), used);
        }
        let restored = SessionStats::restore(&events);
        assert_eq!(restored.context_usage(), live.context_usage());
        assert_eq!(restored.context_usage().unwrap().capacity, 4096);
        assert_eq!(
            restored.context_usage_for("fixture", "first"),
            live.context_usage()
        );
        assert_eq!(restored.context_usage_for("fixture", "second"), None);
        assert_eq!(restored.tokens.output_tokens, 70);
    }
}
