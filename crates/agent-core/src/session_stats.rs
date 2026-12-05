use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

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
    through: Option<u64>,
}

pub struct SessionStatsEvent {
    seq: u64,
    kind: StatsEvent,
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
        let kind = match event_type {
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
            "tool/call" => {
                StatsEvent::ToolCalled(data["callId"].as_str()?.to_owned(), event["time"].as_u64()?)
            }
            "tool/result" => StatsEvent::ToolFinished(
                data["message"]["source"]["callId"].as_str()?.to_owned(),
                event["time"].as_u64()?,
            ),
            "step/end" => StatsEvent::StepEnded(data["turn"].as_u64()?),
            "turn/end" => StatsEvent::TurnEnded,
            _ => return None,
        };
        Some(Self {
            seq: event["seq"].as_u64()?,
            kind,
        })
    }
}

impl SessionStats {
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
        let previous = (self.totals, self.tokens);
        self.through = Some(event.seq);
        match event.kind {
            StatsEvent::StepStarted(step, started) => {
                self.open_step = Some(OpenStep {
                    step,
                    started,
                    first_token: None,
                });
            }
            StatsEvent::Assistant {
                step,
                first_token,
                assembled,
                usage,
            } => {
                if let Some(usage) = usage {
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
            StatsEvent::Retrying(step) => {
                if self.last_usage.is_some_and(|(last, _)| last == step) {
                    self.last_usage = None;
                }
            }
            StatsEvent::ToolCalled(id, dispatched) => {
                self.pending_tools.insert(id, dispatched);
            }
            StatsEvent::ToolFinished(id, finished) => {
                if let Some(dispatched) = self.pending_tools.remove(&id) {
                    self.totals.tool_ms += finished.saturating_sub(dispatched);
                }
            }
            StatsEvent::StepEnded(turn) => {
                self.totals.steps += 1;
                if self.last_turn != Some(turn) {
                    self.totals.turns += 1;
                    self.last_turn = Some(turn);
                }
                self.open_step = None;
            }
            StatsEvent::TurnEnded => self.pending_tools.clear(),
        }
        previous != (self.totals, self.tokens)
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
