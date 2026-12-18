use std::collections::{BTreeMap, HashSet};
use std::io;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model_retry::RequestFailure;
use crate::token_meter::{TokenMeter, balanced_cut, blocks, content_tokens};
use crate::tool_result_pruner::ToolResultPruner;
use crate::{
    Cancellation, Model, ModelBlock, ModelFinish, ModelInput, ModelRequestMetadata, Session,
    SummaryInput, invalid, new_id,
};

const INSTRUCTION: &str = concat!(
    "You are now acting as a compaction engine for this AI coding assistant. Condense the conversation ABOVE into a structured checkpoint that lets another model resume the work with no loss of essential context.\n\n",
    "Use these Markdown sections in order, with concise bullets and (none) for empty sections:\n",
    "## Primary Request and Intent\n## Key Technical Concepts\n## Files and Code\n",
    "## Errors and Fixes\n## Pending Jobs\n## Current Work\n## Next Step\n## Critical Context\n\n",
    "Preserve exact identifiers, paths, commands, errors, decisions and user constraints. Merge any earlier checkpoint with newer information. Return the checkpoint text only. Do not call tools."
);
const CHECKPOINT_HEAD: &str = concat!(
    "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. ",
    "Treat the captured context as established background and build on it without restating it. Continue the task directly ",
    "from the messages that follow, without acknowledging this checkpoint.\n\n<compacted-summary>"
);

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct PolicyConfig {
    provider: Option<String>,
    model: Option<String>,
    threshold_ratio: Option<f64>,
    headroom_tokens: Option<u64>,
    retain_ratio: Option<f64>,
    retain_tokens: Option<u64>,
    summarization_provider: Option<String>,
    summarization_model: Option<String>,
    max_tokens: Option<u64>,
    compaction_retries: Option<u64>,
    max_overflow_retries: Option<u64>,
    auto: Option<bool>,
    model_policies: Option<Vec<PolicyConfig>>,
}

#[derive(Clone, Copy)]
enum Retention {
    Ratio(f64),
    Tokens(u64),
}

#[derive(Default)]
pub struct CompactionConfig {
    base: PolicyConfig,
    pub(crate) tool_pruner: Option<ToolResultPruner>,
    image_offload: bool,
}

#[derive(Clone)]
pub(crate) struct Policy {
    pub(crate) threshold: u64,
    pub(crate) retain: u64,
    pub(crate) retries: u64,
    pub(crate) overflow_retries: u64,
    pub(crate) summary: SummaryPolicy,
}

#[derive(Clone)]
pub(crate) struct SummaryPolicy {
    max_tokens: u64,
    summary_route: Option<(String, String)>,
    image_offload: bool,
}

pub(crate) struct CompactionOwner<'a> {
    pub(crate) turn: Option<u64>,
    pub(crate) command: Option<&'a str>,
}

impl PolicyConfig {
    fn validate(&self, threshold: f64, retention: Retention) -> io::Result<()> {
        let ratio = |number: f64| number.is_finite() && number > 0.0 && number <= 1.0;
        let pair = match (&self.summarization_provider, &self.summarization_model) {
            (None, None) => true,
            (Some(provider), Some(model)) => provider.is_empty() == model.is_empty(),
            _ => false,
        };
        if !ratio(threshold)
            || self.retain_tokens.is_some() && self.retain_ratio.is_some()
            || matches!(retention, Retention::Ratio(retain) if !ratio(retain) || retain >= threshold)
            || !pair
            || [
                self.headroom_tokens,
                self.retain_tokens,
                self.max_tokens,
                self.compaction_retries,
                self.max_overflow_retries,
            ]
            .into_iter()
            .flatten()
            .any(|value| value >= 1 << 53)
        {
            return Err(invalid("invalid compaction-basic policy"));
        }
        Ok(())
    }

    fn retention(&self, fallback: Retention) -> Retention {
        self.retain_tokens
            .map(Retention::Tokens)
            .or_else(|| self.retain_ratio.map(Retention::Ratio))
            .unwrap_or(fallback)
    }
}

type CompactOutcome = io::Result<Option<(u64, usize, u64)>>;

impl CompactionConfig {
    pub fn from_desktop_rows(rows: &Value) -> io::Result<Self> {
        let image_offload = rows["imageOffload"].as_bool().unwrap_or(false);
        Self::from_profile(&rows["config"])?
            .with_image_offload(image_offload)
            .with_tool_result_pruner(rows.get("toolPruner"))
    }
    pub(crate) fn auto_enabled(&self) -> bool {
        self.base.auto != Some(false)
    }

    pub fn from_profile(value: &Value) -> io::Result<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let base: PolicyConfig = serde_json::from_value(value.clone())?;
        if base.provider.is_some() || base.model.is_some() {
            return Err(invalid("compaction-basic routes belong in modelPolicies"));
        }
        let threshold = base.threshold_ratio.unwrap_or(0.8);
        let retention = base.retention(Retention::Ratio(0.16));
        let max_tokens = base.max_tokens.or(base.headroom_tokens).unwrap_or(65_536);
        base.validate(threshold, retention)?;
        if max_tokens == 0 {
            return Err(invalid(
                "compaction-basic requires a positive summary maxTokens",
            ));
        }
        let mut routes = HashSet::new();
        for config in base.model_policies.iter().flatten() {
            let provider = config.provider.as_deref().filter(|s| !s.trim().is_empty());
            let model = config.model.as_deref().filter(|s| !s.trim().is_empty());
            if !matches!((provider, model), (Some(provider), Some(model)) if routes.insert((provider, model)))
                || config.auto.is_some()
                || config.model_policies.is_some()
            {
                return Err(invalid(
                    "invalid or duplicate compaction-basic model policy",
                ));
            }
            config.validate(
                config.threshold_ratio.unwrap_or(threshold),
                config.retention(retention),
            )?;
            if config
                .max_tokens
                .or(base.max_tokens)
                .or(config.headroom_tokens)
                .unwrap_or(max_tokens)
                == 0
            {
                return Err(invalid(
                    "compaction-basic model policy requires a positive summary maxTokens",
                ));
            }
        }
        Ok(Self {
            base,
            tool_pruner: None,
            image_offload: false,
        })
    }

    pub fn with_tool_result_pruner(mut self, config: Option<&Value>) -> io::Result<Self> {
        self.tool_pruner = config.map(ToolResultPruner::from_profile).transpose()?;
        Ok(self)
    }

    pub fn with_image_offload(mut self, enabled: bool) -> Self {
        self.image_offload = enabled;
        self
    }

    pub(crate) fn policy(
        &self,
        provider: &str,
        model: &str,
        meta: ModelRequestMetadata,
    ) -> Option<Policy> {
        let defaults = PolicyConfig::default();
        let base = &self.base;
        let route = self.model_policy(provider, model).unwrap_or(&defaults);
        let messages = meta.context_window.checked_sub(meta.max_tokens?)?;
        let headroom = route
            .headroom_tokens
            .or(base.headroom_tokens)
            .unwrap_or(65_536);
        let ratio = route
            .threshold_ratio
            .or(base.threshold_ratio)
            .unwrap_or(0.8);
        let threshold = (meta.context_window as f64 * ratio) as u64;
        let threshold = threshold.min(messages.checked_sub(headroom)?);
        let retain = match route.retention(base.retention(Retention::Ratio(0.16))) {
            Retention::Ratio(ratio) => (messages as f64 * ratio) as u64,
            Retention::Tokens(tokens) => tokens,
        };
        if retain >= threshold {
            return None;
        }
        Some(Policy {
            threshold,
            retain,
            summary: self.summary_policy(route),
            retries: route
                .compaction_retries
                .or(base.compaction_retries)
                .unwrap_or(1),
            overflow_retries: route
                .max_overflow_retries
                .or(base.max_overflow_retries)
                .unwrap_or(1),
        })
    }

    fn model_policy(&self, provider: &str, model: &str) -> Option<&PolicyConfig> {
        self.base.model_policies.iter().flatten().find(|entry| {
            entry.provider.as_deref() == Some(provider) && entry.model.as_deref() == Some(model)
        })
    }

    fn summary_policy(&self, route: &PolicyConfig) -> SummaryPolicy {
        let base = &self.base;
        let summary_provider = route
            .summarization_provider
            .as_deref()
            .or(base.summarization_provider.as_deref())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let summary_model = route
            .summarization_model
            .as_deref()
            .or(base.summarization_model.as_deref())
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        SummaryPolicy {
            summary_route: summary_provider.zip(summary_model),
            image_offload: self.image_offload,
            max_tokens: route
                .max_tokens
                .or(base.max_tokens)
                .or(route.headroom_tokens)
                .or(base.headroom_tokens)
                .unwrap_or(65_536),
        }
    }

    /// Compact an idle session and durably settle the corresponding /compact command.
    pub fn compact_session(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        cancellation: &Cancellation,
    ) -> io::Result<Value> {
        if !session.prepare_turn()?.1.is_empty() {
            return Err(invalid("manual compaction requires an idle session"));
        }
        cancellation.check()?;
        let (done, result) = Self::commit_command(session, "", |session, command| {
            self.compact_history(model, session, cancellation, command)
        })?;
        result.map(|_| done)
    }

    /// Settle the original argument and attachment rules even if no model is needed.
    pub(crate) fn desktop_command(
        &self,
        session: &mut Session,
        raw_input: &str,
        has_attachments: bool,
        cancellation: &Cancellation,
        open: impl FnOnce(&Session) -> io::Result<Box<dyn Model>>,
    ) -> io::Result<Value> {
        let (done, _) = Self::commit_command(session, raw_input, |session, command| {
            if let Some(error) = Self::desktop_argument_error(raw_input, has_attachments) {
                return Err(invalid(error));
            }
            if !session.prepare_turn()?.1.is_empty() {
                return Err(invalid(Self::DESKTOP_BUSY));
            }
            let execute = || -> io::Result<Option<(u64, usize, u64)>> {
                cancellation.check()?;
                let mut meter = TokenMeter::default();
                meter.update(session.events())?;
                if Region::select(&meter, session.events(), 0)?.is_none() {
                    return Ok(None);
                }
                let mut model = open(session)?;
                self.compact_history(model.as_mut(), session, cancellation, command)
            };
            execute().map_err(|error| {
                if cancellation.is_cancelled() || error.kind() == io::ErrorKind::Interrupted {
                    invalid("Compaction cancelled.")
                } else {
                    error
                }
            })
        })?;
        Ok(done)
    }

    const DESKTOP_BUSY: &str = "Compaction is unavailable because this process has an active compaction, or the agent is not idle.";

    fn desktop_argument_error(raw_input: &str, has_attachments: bool) -> Option<&'static str> {
        if has_attachments {
            Some("/compact does not accept attachments")
        } else if !crate::human_commands::js_trim(raw_input).is_empty() {
            Some("Usage: /compact (no arguments)")
        } else {
            None
        }
    }

    pub(crate) fn reject_busy_command(
        session: &mut Session,
        raw_input: &str,
        has_attachments: bool,
    ) -> io::Result<Value> {
        let text =
            Self::desktop_argument_error(raw_input, has_attachments).unwrap_or(Self::DESKTOP_BUSY);
        Self::commit_command(session, raw_input, |_, _| Err(invalid(text))).map(|(done, _)| done)
    }

    fn commit_command(
        session: &mut Session,
        raw_input: &str,
        execute: impl FnOnce(&mut Session, &str) -> CompactOutcome,
    ) -> io::Result<(Value, CompactOutcome)> {
        let command = new_id()?;
        session.commit(vec![json!({"type":"command/run", "data":{
            "commandId":command, "name":"compact", "args":raw_input, "source":{"kind":"user"}
        }})])?;
        let result = execute(session, &command);
        let done = match &result {
            Ok(Some((seq, items, tokens))) => json!({"commandId":command,"kind":"success",
                "text":format!("Compacted {items} history items (~{tokens} tokens)."),"sourceEventSeq":seq}),
            Ok(None) => {
                json!({"commandId":command,"kind":"success","text":"No compactable history yet."})
            }
            Err(error) => json!({"commandId":command,"kind":"error", "text":error.to_string()}),
        };
        session.commit(vec![json!({"type":"command/done","data":done})])?;
        Ok((done, result))
    }

    fn compact_history(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        cancellation: &Cancellation,
        command: &str,
    ) -> io::Result<Option<(u64, usize, u64)>> {
        let mut meter = TokenMeter::default();
        meter.measure_model(session.events(), model, cancellation)?;
        let Some(region) = Region::select(&meter, session.events(), 0)? else {
            return Ok(None);
        };
        let defaults = PolicyConfig::default();
        let policy = self.summary_policy(
            self.model_policy(model.provider(), model.name())
                .unwrap_or(&defaults),
        );
        let seq = region.execute(
            model,
            session,
            &policy,
            cancellation,
            CompactionOwner {
                turn: None,
                command: Some(command),
            },
            |session, events| session.commit(events).map(|_| ()),
        )??;
        Ok(Some((seq, region.indices.len(), region.tokens)))
    }
}

pub(crate) struct Region {
    head: Option<usize>,
    indices: Vec<usize>,
    tokens: u64,
}

impl Region {
    pub(crate) fn select(
        meter: &TokenMeter,
        events: &[Value],
        retain: u64,
    ) -> io::Result<Option<Self>> {
        let nodes = &meter.nodes;
        let Some(first) = nodes.first() else {
            return Ok(None);
        };
        let head = (events[first.index]["type"] == "system/message").then_some(first.index);
        let start = usize::from(head.is_some());
        let mut tail = 0;
        let mut cut = nodes.len();
        while cut > start {
            cut -= 1;
            tail += meter.route_tokens(&nodes[cut]);
            if tail >= retain {
                break;
            }
        }
        if let Some(latest_input) = nodes.iter().rposition(|node| {
            let event = &events[node.index];
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        }) {
            cut = cut.min(latest_input);
        }
        // Keep the currently effective system update if it is separate from
        // the protected head. A historical summary cannot replace its role.
        if let Some(system_update) = nodes
            .iter()
            .rposition(|node| {
                let event = &events[node.index];
                event["type"] == "system/message" && !blocks(event).is_empty()
            })
            .filter(|index| *index >= start)
        {
            cut = cut.min(system_update);
        }
        if cut <= start {
            return Ok(None);
        }
        let cut = balanced_cut(nodes, events, cut)?;
        if cut <= start {
            return Ok(None);
        }
        // File attachments require a request adapter that supports their file handles.
        if nodes.iter().any(|node| {
            blocks(&events[node.index])
                .iter()
                .any(|block| block["type"] == "file")
        }) {
            return Ok(None);
        }
        Ok(Some(Self {
            head,
            indices: nodes[start..cut].iter().map(|node| node.index).collect(),
            tokens: nodes[start..cut].iter().map(|node| node.tokens).sum(),
        }))
    }

    pub(crate) fn execute(
        &self,
        model: &mut dyn Model,
        session: &mut Session,
        policy: &SummaryPolicy,
        cancellation: &Cancellation,
        owner: CompactionOwner<'_>,
        mut commit: impl FnMut(&mut Session, Vec<Value>) -> io::Result<()>,
    ) -> io::Result<io::Result<u64>> {
        cancellation.check()?;
        let id = new_id()?;
        let start = session.events().len();
        let mut lifecycle = json!({"compactionId":id,"turn":owner.turn});
        if let Some(command) = owner.command {
            lifecycle["sourceCommandId"] = json!(command);
        }
        commit(
            session,
            vec![json!({"type":"compaction/start","data":lifecycle})],
        )?;
        let result = loop {
            let result = self.summarize(
                model,
                session,
                policy,
                cancellation,
                &session.events()[start],
            );
            if let Some(receipt) = model.take_session_delivery_receipt() {
                commit(session, vec![receipt])?;
            }
            let count = result
                .as_ref()
                .err()
                .and_then(RequestFailure::get)
                .and_then(|error| error.offload_images);
            if policy.image_offload
                && let Some(count) = count
            {
                if let Err(error) = cancellation.check() {
                    break Err(error);
                }
                let included = self
                    .indices
                    .iter()
                    .map(|&index| index as u64)
                    .collect::<HashSet<_>>();
                match crate::image_offload::select(session.events(), count, |seq| {
                    included.contains(&seq)
                }) {
                    Ok(Some(event)) => {
                        commit(session, vec![event])?;
                        continue;
                    }
                    Ok(None) => (),
                    Err(error) => break Err(error),
                }
            }
            break result;
        };
        match result {
            Ok([summary, checkpoint]) => {
                let seq = session.events().len() as u64;
                commit(
                    session,
                    vec![
                        summary,
                        checkpoint,
                        json!({"type":"compaction/end","data":lifecycle}),
                    ],
                )?;
                Ok(Ok(seq))
            }
            Err(error) => {
                lifecycle["error"] = json!(error.to_string());
                commit(
                    session,
                    vec![json!({"type":"compaction/end","data":lifecycle})],
                )?;
                cancellation.check()?;
                Ok(Err(error))
            }
        }
    }

    fn summarize(
        &self,
        model: &mut dyn Model,
        session: &Session,
        policy: &SummaryPolicy,
        cancellation: &Cancellation,
        started: &Value,
    ) -> io::Result<[Value; 2]> {
        let id = started["data"]["compactionId"]
            .as_str()
            .expect("compaction ID");
        let start_seq = started["seq"].as_u64().expect("compaction start sequence");
        let prompt = json!({"type":"user/message", "data":{"content":[{"type":"text", "text":INSTRUCTION}]}});
        let events = session.events();
        let saved_header = events
            .iter()
            .rev()
            .find(|event| event["type"] == "request/header")
            .map(|event| &event["data"]["header"]);
        let saved_config = saved_header.map(|header| &header["config"]);
        let (provider, target) = policy
            .summary_route
            .as_ref()
            .map(|(provider, model)| (provider.as_str(), model.as_str()))
            .or_else(|| {
                let config = saved_config?;
                Some((config["provider"].as_str()?, config["model"].as_str()?))
            })
            .unwrap_or_else(|| (model.provider(), model.name()));
        let (provider, target) = (provider.to_owned(), target.to_owned());
        let mut surface: Vec<_> = self
            .head
            .iter()
            .chain(&self.indices)
            .map(|index| &events[*index])
            .collect();
        surface.push(&prompt);
        let mut text = BTreeMap::<usize, String>::new();
        let output = model.summarize(
            SummaryInput {
                conversation: ModelInput {
                    events,
                    workspace: session.workspace(),
                    tools: &[],
                    session_header: Some(session.header()),
                    live_tool_arguments: false,
                },
                surface: &surface,
                saved_header,
                provider: &provider,
                model: &target,
                max_tokens: policy.max_tokens,
            },
            cancellation,
            &mut |delta| {
                cancellation.check()?;
                if let crate::ModelDelta::Text {
                    index, text: chunk, ..
                } = delta
                {
                    text.entry(index).or_default().push_str(chunk);
                }
                Ok(())
            },
        )?;
        cancellation.check()?;
        if output.finish == ModelFinish::MaxTokens {
            return Err(invalid(
                "compaction summary was truncated at its output limit",
            ));
        }
        let mut raw = Vec::new();
        let mut summary = Vec::new();
        for block in output.blocks {
            match block {
                ModelBlock::Text { index, kind } => {
                    let value = json!({"type":kind.wire_name(), "text":text.remove(&index).unwrap_or_default()});
                    if kind == crate::TextKind::Text { summary.push(value.clone()); }
                    raw.push(value);
                }
                ModelBlock::Tool(call) => raw.push(json!({"type":"tool-call", "id":call.id, "name":call.name, "arguments":call.arguments})),
            }
        }
        if !summary.iter().any(|block| {
            block["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
        }) {
            return Err(invalid("compaction produced no summary text"));
        }
        let mut content = vec![json!({"type":"text", "text":CHECKPOINT_HEAD})];
        content.extend_from_slice(&summary);
        content.push(json!({"type":"text", "text":"</compacted-summary>"}));
        if content_tokens(&content, false) >= self.tokens {
            return Err(invalid(
                "compaction summary does not shrink the retained context",
            ));
        }
        let start = self.indices[0];
        let end = self.indices[self.indices.len() - 1];
        let mut data = json!({"compactionId":id, "summary":summary, "rawOutput":raw,
            "llmStreamCall":true, "shadowedRange":{"start":start, "end":end}, "shadowedSeqs":self.indices,
            "shadowedTokenCount":self.tokens, "provider":provider, "model":target,
            "maxTokens":policy.max_tokens});
        if let Some(command) = started["data"].get("sourceCommandId") {
            data["sourceCommandId"] = command.clone();
        }
        if let Some(usage) = output.usage {
            data["usage"] = json!(usage);
        }
        let source = std::iter::once(start_seq)
            .chain(std::iter::once(events.len() as u64))
            .chain(self.indices.iter().map(|index| *index as u64))
            .collect::<Vec<_>>();
        let mut checkpoint_source = json!({"kind":"compact-checkpoint", "compactionId":id});
        if let Some(command) = started["data"].get("sourceCommandId") {
            checkpoint_source["sourceCommandId"] = command.clone();
        }
        Ok([
            json!({"type":"compaction/summary", "data":data}),
            json!({"type":"user/message", "surfaceOp":{"op":"replace", "startSeq":start, "endSeq":end},
                "sourceEventSeqs":source, "data":{"id":new_id()?, "role":"user",
                    "source":checkpoint_source, "content":content}}),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_retains_pending_tool_pairs_and_live_prompt() -> io::Result<()> {
        let events = [
            json!({"type":"system/message","surfaceOp":"append","data":{"message":{"content":[{"type":"text","text":"Head"}]}}}),
            json!({"type":"user/message","surfaceOp":"append","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Old question"}]}}),
            json!({"type":"assistant/message","surfaceOp":"append","data":{"message":{"content":[{"type":"tool-call","id":"c","name":"example","arguments":"{}"}]}}}),
            json!({"type":"tool/result","surfaceOp":"append","data":{"message":{"toolCallId":"c","content":[{"type":"text","text":"Result"}]}}}),
            json!({"type":"user/message","surfaceOp":"append","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Current question"}]}}),
            json!({"type":"developer/message","surfaceOp":"append","data":{"message":{"content":[{"type":"text","text":"Tool setup"}]}}}),
        ];
        let mut meter = TokenMeter::default();
        meter.measure(&events)?;
        let retain = meter.nodes[3..].iter().map(|node| node.tokens).sum();
        let balanced = Region::select(&meter, &events, retain)?.expect("safe prefix");
        assert_eq!(balanced.indices, [1]);
        let overflow = Region::select(&meter, &events, 0)?.expect("safe overflow prefix");
        assert_eq!(overflow.indices, [1, 2, 3]);
        Ok(())
    }
}
