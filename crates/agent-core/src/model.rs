use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Session, invalid, new_id};

#[derive(Clone, Default)]
pub struct Cancellation {
    cancelled: Arc<AtomicBool>,
    deadline: Option<Instant>,
    parent: Option<Arc<Cancellation>>,
}

impl Cancellation {
    pub fn with_timeout(timeout: Duration) -> io::Result<Self> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| invalid("cancellation timeout is too large"))?;
        Ok(Self {
            deadline: Some(deadline),
            ..Self::default()
        })
    }

    pub(crate) fn limited(&self, timeout: Duration) -> io::Result<Self> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| invalid("cancellation timeout is too large"))?;
        let deadline = self
            .deadline
            .map_or(deadline, |current| deadline.min(current));
        Ok(Self {
            cancelled: self.cancelled.clone(),
            deadline: Some(deadline),
            parent: self.parent.clone(),
        })
    }

    /// The parent can stop delegated work. Stopping that work leaves the parent running.
    pub fn child(&self) -> Self {
        Self {
            parent: Some(Arc::new(self.clone())),
            ..Self::default()
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            || self
                .parent
                .as_ref()
                .is_some_and(|parent| parent.is_cancelled())
    }

    pub fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "turn cancelled"));
        }
        Ok(())
    }

    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[derive(Clone, Copy)]
pub struct ModelInput<'a> {
    pub events: &'a [Value],
    pub workspace: &'a Path,
    pub tools: &'a [&'a ToolDefinition],
    /// Canonical session identity for an adapter preparing a session-scoped request.
    pub session_header: Option<&'a Value>,
    /// Emit transient tool argument previews for interactive subscribers.
    pub live_tool_arguments: bool,
}

impl<'a> ModelInput<'a> {
    pub fn visible_events(&self) -> io::Result<Vec<&'a Value>> {
        crate::session::visible_surface(self.events)
    }
}

#[derive(Clone, Copy)]
pub struct SummaryInput<'a> {
    pub conversation: ModelInput<'a>,
    pub surface: &'a [&'a Value],
    pub saved_header: Option<&'a Value>,
    pub provider: &'a str,
    pub model: &'a str,
    pub max_tokens: u64,
}

#[derive(Clone, Serialize)]
pub struct ToolDefinition {
    pub name: Cow<'static, str>,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone)]
pub struct ModelRequestMetadata {
    pub reasoning_effort: Option<Cow<'static, str>>,
    pub uses_default_effort: bool,
    pub max_tokens: Option<u64>,
    pub context_window: u64,
    pub system_prompt_in_history: bool,
    pub tool_update: ToolUpdate,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ToolUpdate {
    LeadingOnly,
    AdditionOnly,
    InHistory,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ModelFinish {
    Stop,
    ToolCalls,
    MaxTokens,
}

impl ModelFinish {
    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::ToolCalls => "tool-calls",
            Self::MaxTokens => "max-tokens",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: u64,
}

pub struct ModelOutput {
    pub blocks: Vec<ModelBlock>,
    pub finish: ModelFinish,
    pub usage: Option<TokenUsage>,
    pub replay_state: Option<Value>,
}

impl ModelOutput {
    pub fn calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.blocks.iter().filter_map(|block| match block {
            ModelBlock::Tool(call) => Some(call),
            ModelBlock::Text { .. } => None,
        })
    }
}

pub enum ModelBlock {
    Text { index: usize, kind: TextKind },
    Tool(ToolCall),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Text,
    Reasoning,
}

impl TextKind {
    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
        }
    }

    pub(crate) fn packed_name(self) -> &'static str {
        match self {
            Self::Text => "text-chunks",
            Self::Reasoning => "reasoning-chunks",
        }
    }
}

#[derive(Clone, Copy)]
pub enum ModelDelta<'a> {
    Text {
        index: usize,
        kind: TextKind,
        text: &'a str,
    },
    ToolCall {
        index: usize,
        id: &'a str,
        name: Option<&'a str>,
        arguments: ToolArguments<'a>,
    },
}

#[derive(Clone, Copy)]
pub enum ToolArguments<'a> {
    Fragment(&'a str),
    /// The provider closed the block. Dispatch still depends on settled output.
    Complete(&'a str),
}

pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImageLimits {
    pub max_bytes: u64,
    pub media_types: Vec<String>,
}

/// The adapter streams content deltas and returns the settled block order.
pub trait Model {
    fn provider(&self) -> &str;
    fn name(&self) -> &str;
    fn request_metadata(&self) -> Option<ModelRequestMetadata> {
        None
    }
    fn attach_images(
        &mut self,
        paths: &[PathBuf],
        _cancellation: &Cancellation,
    ) -> io::Result<Vec<Value>> {
        if paths.is_empty() {
            Ok(Vec::new())
        } else {
            Err(invalid(
                "this model adapter does not accept image attachments",
            ))
        }
    }
    fn image_token_prices(
        &mut self,
        _blocks: &[&Value],
        _cancellation: &Cancellation,
    ) -> io::Result<Vec<u64>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "model does not provide image token prices",
        ))
    }
    fn tool_image_limits(&mut self, _cancel: &Cancellation) -> io::Result<Option<ToolImageLimits>> {
        Ok(None)
    }

    fn save_tool_image(
        &mut self,
        _bytes: Vec<u8>,
        _name: &str,
        _media_type: &str,
        _cancel: &Cancellation,
    ) -> io::Result<Value> {
        Err(invalid(
            "this model adapter does not accept image attachments",
        ))
    }

    fn stream(
        &mut self,
        input: ModelInput<'_>,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput>;

    /// Take an accepted provider delivery to be persisted with its request settlement.
    fn take_session_delivery_receipt(&mut self) -> Option<Value> {
        None
    }

    fn stream_session(
        &mut self,
        session: &Session,
        tools: &[&ToolDefinition],
        live_tool_arguments: bool,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        self.stream(
            ModelInput {
                events: session.events(),
                workspace: session.workspace(),
                tools,
                session_header: Some(session.header()),
                live_tool_arguments,
            },
            cancellation,
            emit,
        )
    }

    fn summarize(
        &mut self,
        _input: SummaryInput<'_>,
        _cancellation: &Cancellation,
        _emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "model does not support compaction",
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptStep {
    #[serde(default)]
    reasoning: Vec<String>,
    #[serde(default)]
    text: Vec<String>,
    #[serde(default)]
    calls: Vec<ScriptCall>,
    #[serde(default)]
    delay_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptCall {
    name: String,
    arguments: Value,
}

pub struct ScriptedModel {
    steps: VecDeque<ScriptStep>,
}

impl ScriptedModel {
    pub fn read(input: impl Read) -> io::Result<Self> {
        let steps: VecDeque<_> = serde_json::from_reader(input)?;
        if steps.is_empty() {
            return Err(invalid("script requires at least one model step"));
        }
        Ok(Self { steps })
    }
}

impl Model for ScriptedModel {
    fn provider(&self) -> &str {
        "scripted"
    }

    fn name(&self) -> &str {
        "fixture"
    }

    fn stream(
        &mut self,
        _input: ModelInput<'_>,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        let step = self
            .steps
            .pop_front()
            .ok_or_else(|| invalid("script exhausted before the turn ended"))?;
        let mut blocks = Vec::new();
        let text_index = usize::from(step.reasoning.iter().any(|text| !text.is_empty()));
        for (index, kind, texts) in [
            (0, TextKind::Reasoning, step.reasoning),
            (text_index, TextKind::Text, step.text),
        ] {
            if texts.iter().any(|text| !text.is_empty()) {
                blocks.push(ModelBlock::Text { index, kind });
            }
            for text in texts {
                cancellation.check()?;
                emit(ModelDelta::Text {
                    index,
                    kind,
                    text: &text,
                })?;
                let until = Instant::now()
                    .checked_add(Duration::from_millis(step.delay_ms))
                    .ok_or_else(|| invalid("script delay is too large"))?;
                while let Some(remaining) = until.checked_duration_since(Instant::now()) {
                    cancellation.check()?;
                    thread::sleep(remaining.min(Duration::from_millis(10)));
                }
            }
        }
        cancellation.check()?;
        let finish = if step.calls.is_empty() {
            ModelFinish::Stop
        } else {
            ModelFinish::ToolCalls
        };
        for call in step.calls {
            blocks.push(ModelBlock::Tool(ToolCall {
                id: new_id()?,
                name: call.name,
                arguments: serde_json::to_string(&call.arguments)?,
            }));
        }
        Ok(ModelOutput {
            blocks,
            finish,
            usage: None,
            replay_state: None,
        })
    }
}
