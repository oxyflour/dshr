use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dshr_agent_core::{AssistantDelta, ModelDelta, SessionHistory, TextKind, ToolArguments};
use gpui::{AnyElement, App, Div, Entity, IntoElement, SharedString, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName};
use serde_json::{Value, json};

use crate::file_preview::{FeedbackRating, FilePreview, FileToolPreview};

use super::{
    Conversation, Message, MessageAttachment, MessageRole,
    markdown_view::Markdown,
    session_file_diff::FileChange,
    session_plugins::SessionResourceTarget,
    session_subagents::{self, SubagentActivation, SubagentEntry},
    session_terminal::{ShellCommand, TerminalResult, shell_label},
    session_web::{self, WebResult, WebTool},
};

pub(super) fn capture(event: &Value) -> Option<Value> {
    let data = &event["data"];
    match event["type"].as_str()? {
        "assistant/message" => Some(json!({"type":"assistant/message", "data":{
            "turn": data["turn"], "step":data["step"], "interrupted":data["interrupted"],
            "message":{"id":data["message"]["id"],"content":data["message"]["content"]},
        }})),
        "assistant/attempt" => Some(json!({"type":"assistant/attempt"})),
        "tool/call"
        | "tool/result"
        | "tool/ptc-dispatch-start"
        | "tool/ptc-dispatch"
        | "deliverables/presented"
        | "subagent/catalog"
        | "team/mode"
        | "team/task"
        | "workspace/changes"
        | "llm/retry"
        | "llm/retry-started"
        | "step/end"
        | "turn/end" => Some(event.clone()),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct TranscriptRows {
    rows: Vec<Row>,
    display: Vec<DisplayRow>,
    open_processes: HashSet<usize>,
    pub(super) stats: dshr_agent_core::SessionStats,
    pub(super) outline: dshr_agent_core::TurnOutline,
    turn_anchors: Vec<usize>,
    live: Option<LiveAssistant>,
    tools: HashMap<ToolKey, usize>,
    running_tools: HashSet<ToolKey>,
    ptc_roots: HashMap<String, usize>,
    active_retry: Option<usize>,
    deliveries: Option<(u64, Vec<PresentedFile>)>,
    subagents: Vec<SubagentEntry>,
    team_enabled: Option<bool>,
    team_tasks: HashSet<String>,
    pending_feedback: Option<(u64, usize, String)>,
    pending_reply: Option<PendingReply>,
    feedback: HashMap<String, FeedbackRating>,
    feedback_through: Option<u64>,
}

pub(super) enum DisplayRow {
    Content(usize),
    Process(Range<usize>),
}

impl DisplayRow {
    fn start(&self) -> usize {
        match self {
            Self::Content(index) => *index,
            Self::Process(range) => range.start,
        }
    }

    fn end(&self) -> usize {
        match self {
            Self::Content(index) => index + 1,
            Self::Process(range) => range.end,
        }
    }
}

pub(super) enum Row {
    Message(Message),
    TurnAnchor,
    Reasoning {
        text: String,
        markdown: Markdown,
        running: bool,
        open: bool,
    },
    Tool(ToolRow),
    Retry(ModelRetryRow),
    TurnFailure(ModelFailure),
    Deliverables(Vec<PresentedFile>),
    WorkspaceReview {
        seq: u64,
        turn: u64,
    },
}

impl TranscriptRows {
    pub(super) fn display_len(&self) -> usize {
        self.display.len()
    }

    pub(super) fn display_row(&self, index: usize) -> Option<&DisplayRow> {
        self.display.get(index)
    }

    pub(super) fn display_index(&self, row: usize) -> usize {
        self.display.partition_point(|item| item.end() <= row)
    }

    pub(super) fn source_index(&self, item: usize) -> usize {
        self.display
            .get(item)
            .map_or(self.rows.len(), DisplayRow::start)
    }

    pub(super) fn reset_layout(&mut self) {
        self.display.clear();
        self.project_from(0);
    }

    fn project_from(&mut self, start: usize) {
        for (index, row) in self.rows.iter().enumerate().skip(start) {
            if row.is_process_activity() {
                if let Some(DisplayRow::Process(group)) = self.display.last_mut() {
                    group.end = index + 1;
                } else {
                    self.display.push(DisplayRow::Process(index..index + 1));
                }
            } else {
                self.display.push(DisplayRow::Content(index));
            }
        }
    }

    pub(super) fn update_layout(&mut self, changed: ReplaceRows) -> ReplaceRows {
        let index = self.display_index(changed.range.start);
        let previous_len = self.display.last().map_or(0, DisplayRow::end);
        if previous_len == self.rows.len()
            && changed.range.len() == 1
            && changed.count == 1
            && let (Some(item), Some(row)) =
                (self.display.get(index), self.rows.get(changed.range.start))
            && matches!(item, DisplayRow::Process(_)) == row.is_process_activity()
        {
            return ReplaceRows::one(index);
        }

        // The predecessor can join the replaced span when an intervening live row disappears.
        let first = index.saturating_sub(1);
        let from = self.display.get(first).map_or(0, DisplayRow::start);
        let old_end = self.display.len();
        self.display.truncate(first);
        self.project_from(from);
        self.open_processes.retain(|start| {
            self.display
                .get(self.display.partition_point(|item| item.end() <= *start))
                .is_some_and(
                    |item| matches!(item, DisplayRow::Process(group) if group.start == *start),
                )
        });
        ReplaceRows {
            range: first..old_end,
            count: self.display.len() - first,
        }
    }

    pub(super) fn has_current_turn_output(&self) -> bool {
        let start = self.turn_anchors.last().copied().unwrap_or(0);
        self.rows[start..].iter().any(|row| match row {
            Row::Message(message) => message.role == MessageRole::Assistant,
            Row::Reasoning { .. } | Row::Tool(_) | Row::Retry(_) | Row::TurnFailure(_) => true,
            _ => false,
        })
    }
}

struct PendingReply {
    turn: u64,
    rows: Range<usize>,
    anchor: usize,
    branchable: bool,
}

pub(super) struct ReplyActions {
    pub(super) copy_text: Option<String>,
    pub(super) fork_at: Option<u64>,
}

pub(super) struct PresentedFile {
    file: FilePreview,
    description: Option<String>,
}

pub(super) struct ModelFailure {
    message: String,
    code: Option<String>,
}

impl ModelFailure {
    fn from_event(error: &Value) -> Option<Self> {
        Some(Self {
            message: error["message"].as_str()?.to_owned(),
            code: error["code"].as_str().map(str::to_owned),
        })
    }

    fn from_turn_end(data: &Value) -> Option<Self> {
        let reason = &data["reason"];
        match reason["kind"].as_str()? {
            "error" => Self::from_event(&reason["error"]),
            "interrupted" => Some(Self {
                message: "上次运行退出时，此回合仍未结束。".into(),
                code: Some("INTERRUPTED".into()),
            }),
            _ => None,
        }
    }

    fn display(&self) -> &str {
        match self.code.as_deref() {
            Some("AUTH") => "模型身份验证失败，请检查连接设置。",
            Some("QUOTA" | "ACCOUNT_QUOTA") => "模型账户额度不足。",
            Some("ACCOUNT_SIGN_IN_REQUIRED") => "请登录 DeepSeek 账户。",
            _ => &self.message,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetryState {
    Waiting(Instant),
    Started,
    Cancelled,
}

pub(super) struct ModelRetryRow {
    turn: u64,
    step: u64,
    id: String,
    attempt: u64,
    maximum: Option<u64>,
    delay: Duration,
    state: RetryState,
    failure: ModelFailure,
    open: bool,
}

impl ModelRetryRow {
    fn scheduled(data: &Value) -> Option<Self> {
        let id = data["retryId"].as_str()?.to_owned();
        let delay = Duration::try_from_secs_f64(data["delayMs"].as_f64()? / 1000.).ok()?;
        let until = Instant::now().checked_add(delay)?;
        Some(Self {
            turn: data["turn"].as_u64()?,
            step: data["step"].as_u64()?,
            id,
            attempt: data["retry"].as_u64()?,
            maximum: data["maxRetries"].as_u64(),
            delay,
            state: RetryState::Waiting(until),
            failure: ModelFailure::from_event(&data["failure"])?,
            open: false,
        })
    }

    fn label(&self) -> String {
        let (label, duration) = match self.state {
            RetryState::Waiting(until) => (
                "正在重试模型请求",
                until.saturating_duration_since(Instant::now()),
            ),
            RetryState::Started => ("已重试模型请求", self.delay),
            RetryState::Cancelled => ("模型请求重试已取消", self.delay),
        };
        let seconds = duration.as_secs_f64().ceil().max(1.) as u64;
        let maximum = self.maximum.map_or_else(|| "∞".into(), |n| n.to_string());
        format!("{label}（{}/{maximum}） · {seconds}s", self.attempt)
    }
}

pub(super) struct ReplaceRows {
    pub(super) range: Range<usize>,
    pub(super) count: usize,
}

impl ReplaceRows {
    pub(super) fn one(index: usize) -> Self {
        Self {
            range: index..index + 1,
            count: 1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Attempt {
    turn: u64,
    step: u64,
    first: usize,
}

pub(super) struct Delta {
    pub(super) attempt: Attempt,
    pub(super) index: usize,
    kind: DeltaKind,
    pub(super) text: String,
}

#[derive(PartialEq, Eq)]
enum DeltaKind {
    Text(TextKind),
    Tool {
        id: String,
        name: Option<String>,
        complete: bool,
    },
}

impl From<&AssistantDelta<'_>> for Delta {
    fn from(delta: &AssistantDelta<'_>) -> Self {
        let (index, kind, text) = match delta.block {
            ModelDelta::Text { index, kind, text } => (index, DeltaKind::Text(kind), text),
            ModelDelta::ToolCall {
                index,
                id,
                name,
                arguments,
            } => {
                let (complete, text) = match arguments {
                    ToolArguments::Complete(text) => (true, text),
                    ToolArguments::Fragment(text) => (false, text),
                };
                (
                    index,
                    DeltaKind::Tool {
                        id: id.into(),
                        name: name.map(str::to_owned),
                        complete,
                    },
                    text,
                )
            }
        };
        Self {
            attempt: Attempt {
                turn: delta.turn,
                step: delta.step,
                first: delta.started_after_seq,
            },
            index,
            kind,
            text: text.into(),
        }
    }
}

impl Delta {
    pub(super) fn same_block(&self, other: &Self) -> bool {
        self.attempt == other.attempt
            && self.index == other.index
            && self.kind == other.kind
            && !matches!(self.kind, DeltaKind::Tool { complete: true, .. })
    }
}

struct LiveAssistant {
    anchor: usize,
    attempt: Attempt,
    blocks: Vec<usize>,
}

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
struct ToolKey {
    turn: u64,
    step: u64,
    id: String,
}

impl ToolKey {
    fn new(event: &Value, id: &Value) -> Option<Self> {
        Some(Self {
            turn: event["data"]["turn"].as_u64()?,
            step: event["data"]["step"].as_u64()?,
            id: id.as_str()?.into(),
        })
    }

    fn result(event: &Value) -> Option<Self> {
        let message = &event["data"]["message"];
        let id = message
            .get("toolCallId")
            .filter(|id| id.is_string())
            .unwrap_or(&message["source"]["callId"]);
        Self::new(event, id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolState {
    Preparing,
    Waiting,
    Running,
    Succeeded,
    Failed,
    NotStarted,
    Unknown,
}

pub(super) struct ToolRow {
    id: String,
    name: String,
    arguments: String,
    state: ToolState,
    error: Option<String>,
    output: Option<Message>,
    web_result: Option<Box<WebResult>>,
    terminal_result: Option<Box<TerminalResult>>,
    file_preview: Option<FileToolPreview>,
    subagent: Option<SubagentActivation>,
    file_change: Option<Arc<FileChange>>,
    full_diff: bool,
    inspect_details: bool,
    open: bool,
    subcalls: Option<Box<ToolSubcalls>>,
}

const MAX_TOOL_DEPTH: usize = 256;

#[derive(Default)]
struct ToolSubcalls {
    roots: Vec<usize>,
    by_id: HashMap<String, usize>,
    calls: Vec<ToolSubcall>,
    running: HashSet<usize>,
}

struct ToolSubcall {
    row: ToolRow,
    parent: Option<usize>,
    children: Vec<usize>,
    depth: usize,
}

impl ToolSubcalls {
    fn dispatch(&mut self, root: &str, data: &Value, started: bool) -> Option<()> {
        let id = data["subCallId"]
            .as_str()
            .filter(|id| !id.is_empty() && *id != root)?;
        let parent_id = data["parentCallId"].as_str()?;
        let parent = if parent_id == root {
            None
        } else {
            Some(*self.by_id.get(parent_id)?)
        };
        if let Some(&at) = self.by_id.get(id) {
            let call = &mut self.calls[at];
            if started || call.parent != parent || call.row.state != ToolState::Running {
                return None;
            }
            call.row.finish(data, data);
            self.running.remove(&at);
            return Some(());
        }
        let depth = parent.map_or(2, |parent| self.calls[parent].depth + 1);
        if depth > MAX_TOOL_DEPTH {
            return None;
        }
        let mut row = ToolRow::new(
            id.into(),
            data["name"].as_str().unwrap_or("工具").into(),
            data.get("arguments")
                .map(Value::to_string)
                .unwrap_or_default(),
        );
        let index = self.calls.len();
        if started {
            row.state = ToolState::Running;
            self.running.insert(index);
        } else {
            row.finish(data, data);
        }
        self.calls.push(ToolSubcall {
            row,
            parent,
            children: Vec::new(),
            depth,
        });
        self.by_id.insert(id.into(), index);
        match parent {
            Some(parent) => self.calls[parent].children.push(index),
            None => self.roots.push(index),
        }
        Some(())
    }

    fn settle(&mut self) -> bool {
        let changed = !self.running.is_empty();
        for index in self.running.drain() {
            self.calls[index].row.state = ToolState::Unknown;
        }
        changed
    }
}

impl ToolRow {
    fn new(id: String, name: String, arguments: String) -> Self {
        Self {
            id,
            name,
            arguments,
            state: ToolState::Waiting,
            error: None,
            output: None,
            web_result: None,
            terminal_result: None,
            file_preview: None,
            subagent: None,
            file_change: None,
            full_diff: false,
            inspect_details: false,
            open: false,
            subcalls: None,
        }
    }

    fn from_started(id: &str, data: &Value) -> Self {
        Self::new(
            id.into(),
            data["name"].as_str().unwrap_or("工具").into(),
            data["arguments"].as_str().unwrap_or_default().into(),
        )
    }

    fn finish(&mut self, data: &Value, message: &Value) {
        self.error = data["error"]["code"].as_str().map(str::to_owned);
        self.state = match self.error.as_deref() {
            Some("TOOL_NOT_STARTED") => ToolState::NotStarted,
            Some("TOOL_OUTCOME_UNKNOWN") => ToolState::Unknown,
            _ if message["isError"] == true
                || self.error.is_some()
                || data["meta"]["stopped"] == true =>
            {
                ToolState::Failed
            }
            _ => ToolState::Succeeded,
        };
        self.output = Message::from_wire(MessageRole::Assistant, message);
        self.web_result = None;
        self.terminal_result = None;
        self.file_preview = None;
        self.file_change = None;
        self.subagent = None;
        if self.state == ToolState::Succeeded {
            if session_subagents::tool_label(&self.name).is_some() {
                self.subagent = SubagentActivation::recorded(data, message);
            }
            let nested = data.get("parentCallId").is_some();
            self.file_preview =
                FilePreview::tool(&self.name, &self.arguments, &data["meta"], nested);
            if !nested {
                self.file_change =
                    FileChange::result(&self.name, &self.arguments, &data["meta"]).map(Arc::new);
            }
        }
        if self.state == ToolState::Succeeded
            && let Some(command) = ShellCommand::parse(&self.name, &self.arguments)
        {
            self.terminal_result =
                TerminalResult::parse(&command, message, &data["meta"]).map(Box::new);
        }
        if self.state == ToolState::Succeeded
            && data.get("parentCallId").is_none()
            && let Some(tool) = WebTool::from_name(&self.name)
        {
            self.web_result = tool.result(&self.arguments, &data["meta"]).map(Box::new);
        }
    }
}

impl TranscriptRows {
    pub(super) fn apply_outline(
        &mut self,
        event: dshr_agent_core::TurnOutlineEvent,
    ) -> Option<ReplaceRows> {
        let count = self.outline.entries().len();
        self.outline.apply(event);
        (self.outline.entries().len() > count).then(|| self.insert_turn_anchor())
    }

    fn insert_turn_anchor(&mut self) -> ReplaceRows {
        self.turn_anchors.push(self.len());
        self.push_row(Row::TurnAnchor)
    }

    pub(super) fn turn_anchor(&self, turn: u64) -> Option<usize> {
        let index = self
            .outline
            .entries()
            .binary_search_by_key(&turn, |entry| entry.turn)
            .ok()?;
        self.turn_anchors.get(index).copied()
    }

    pub(super) fn turn_index_at(&self, row: usize) -> Option<usize> {
        self.turn_anchors
            .partition_point(|anchor| *anchor <= row)
            .checked_sub(1)
    }

    pub(super) fn has_team_board(&self) -> bool {
        self.team_enabled != Some(false) && !self.team_tasks.is_empty()
    }

    pub(super) fn set_team_enabled(&mut self, enabled: bool) {
        self.team_enabled = Some(enabled);
    }

    fn record_team_event(&mut self, event: &Value) {
        if event["type"] == "team/mode" {
            if let Some(enabled) = event["data"]["enabled"].as_bool() {
                self.set_team_enabled(enabled);
            }
            return;
        }
        let task = &event["data"]["task"];
        if let Some(id) = task["id"].as_str() {
            if task["status"] == "deleted" {
                self.team_tasks.remove(id);
            } else {
                self.team_tasks.insert(id.to_owned());
            }
        }
    }

    pub(super) fn subagents(&self) -> &[SubagentEntry] {
        &self.subagents
    }

    fn record_subagent(&mut self, data: &Value) {
        if let Some(child) = SubagentEntry::recorded(data)
            && !self.subagents.iter().any(|entry| entry.id == child.id)
        {
            self.subagents.push(child);
        }
    }
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }
    pub(super) fn get(&self, index: usize) -> Option<&Row> {
        self.rows.get(index)
    }

    pub(super) fn is_streaming(&self, index: usize) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| (live.anchor..live.anchor + live.blocks.len()).contains(&index))
    }

    pub(super) fn retry_countdown_active(&self) -> bool {
        let Some(Row::Retry(retry)) = self.active_retry.and_then(|index| self.rows.get(index))
        else {
            return false;
        };
        matches!(retry.state, RetryState::Waiting(until) if until.saturating_duration_since(Instant::now()) > Duration::from_secs(1))
    }

    fn schedule_retry(&mut self, data: &Value) -> Option<ReplaceRows> {
        let mut retry = ModelRetryRow::scheduled(data)?;
        if let Some(index) = self.active_retry
            && let Row::Retry(previous) = &mut self.rows[index]
            && (previous.turn, previous.step, &previous.id) == (retry.turn, retry.step, &retry.id)
        {
            if retry.attempt <= previous.attempt {
                return None;
            }
            retry.open = previous.open;
            *previous = retry;
            return Some(ReplaceRows::one(index));
        }
        self.active_retry = Some(self.len());
        Some(self.push_row(Row::Retry(retry)))
    }

    fn start_retry(&mut self, data: &Value) -> Option<ReplaceRows> {
        let index = self.active_retry?;
        let Row::Retry(retry) = &mut self.rows[index] else {
            return None;
        };
        if data["turn"] == retry.turn
            && data["step"] == retry.step
            && data["retry"] == retry.attempt
            && data["retryId"] == retry.id
        {
            retry.state = RetryState::Started;
            return Some(ReplaceRows::one(index));
        }
        None
    }

    fn close_retry(&mut self, boundary: Option<&Value>) -> Option<ReplaceRows> {
        let index = self.active_retry?;
        let Row::Retry(retry) = &mut self.rows[index] else {
            return None;
        };
        if boundary.is_some_and(|data| {
            data["turn"].as_u64().is_some_and(|turn| turn != retry.turn)
                || data["step"].as_u64().is_some_and(|step| step != retry.step)
        }) {
            return None;
        }
        self.active_retry = None;
        if matches!(retry.state, RetryState::Waiting(_)) {
            retry.state = RetryState::Cancelled;
            return Some(ReplaceRows::one(index));
        }
        None
    }

    pub(super) fn settle_turn(&mut self) -> Vec<ReplaceRows> {
        let mut changes = self.settle_tools();
        changes.extend(self.close_retry(None));
        changes
    }

    fn observe_reply_activity(&mut self, event: &Value) {
        let data = &event["data"];
        if (matches!(event["type"].as_str(), Some("tool/call" | "llm/retry"))
            || event["type"] == "tool/result" && event["surfaceOp"] == "append")
            && let Some(reply) = &mut self.pending_reply
            && data["turn"] == reply.turn
        {
            reply.branchable = false;
        }
    }

    pub(super) fn committed(&mut self, event: &Value) -> Vec<ReplaceRows> {
        self.observe_reply_activity(event);
        let data = &event["data"];
        match event["type"].as_str() {
            Some("assistant/message") => vec![self.assistant(event)],
            Some("assistant/attempt") => self.discard_live().into_iter().collect(),
            Some("tool/call") => self.tool_call(event).into_iter().collect(),
            Some("tool/result") => self.tool_result(event).into_iter().collect(),
            Some("subagent/catalog") => {
                self.record_subagent(data);
                Vec::new()
            }
            Some("team/mode" | "team/task") => {
                self.record_team_event(event);
                Vec::new()
            }
            Some("feedback/message-put" | "feedback/message-delete") => {
                self.apply_feedback(event);
                Vec::new()
            }
            Some("deliverables/presented") => {
                self.presented(data);
                Vec::new()
            }
            Some("workspace/changes") if data["dshrArchive"].is_string() => {
                match (event["seq"].as_u64(), data["turn"].as_u64()) {
                    (Some(seq), Some(turn)) => {
                        vec![self.push_row(Row::WorkspaceReview { seq, turn })]
                    }
                    _ => Vec::new(),
                }
            }
            Some("tool/ptc-dispatch-start" | "tool/ptc-dispatch") => {
                self.ptc_dispatch(event).into_iter().collect()
            }
            Some("llm/retry") => self.schedule_retry(data).into_iter().collect(),
            Some("llm/retry-started") => self.start_retry(data).into_iter().collect(),
            Some("step/end" | "turn/end") => {
                let turn_end = event["type"] == "turn/end";
                let mut changes = if turn_end {
                    self.settle_tools()
                } else {
                    self.settle_subcalls()
                };
                changes.extend(self.close_retry(Some(data)));
                if turn_end && let Some(change) = self.settle_reply(event) {
                    changes.push(change);
                }
                if turn_end
                    && let Some((turn, row, id)) = self.pending_feedback.take()
                    && data["turn"] == turn
                    && data["reason"]["kind"] == "completed"
                    && let Some(Row::Message(message)) = self.rows.get_mut(row)
                {
                    message.feedback_id = Some(id);
                    changes.push(ReplaceRows::one(row));
                }
                if turn_end && let Some(failure) = ModelFailure::from_turn_end(data) {
                    changes.push(self.push_row(Row::TurnFailure(failure)));
                }
                if turn_end
                    && let Some((turn, files)) = self.deliveries.take()
                    && data["turn"] == turn
                    && data["reason"]["kind"] == "completed"
                {
                    changes.push(self.push_row(Row::Deliverables(files)));
                }
                changes
            }
            _ => vec![],
        }
    }

    fn presented(&mut self, data: &Value) {
        let (Some(turn), Some(files)) = (data["turn"].as_u64(), data["files"].as_array()) else {
            return;
        };
        if turn == 0 || !data["callId"].as_str().is_some_and(|id| !id.is_empty()) {
            return;
        }
        let parsed = files.iter().filter_map(|value| {
            let path = value["path"].as_str()?.to_owned();
            if path.trim().is_empty() {
                return None;
            }
            let description = value.get("description").map(Value::as_str);
            if description == Some(None) {
                return None;
            }
            Some(PresentedFile {
                file: FilePreview::new(path, None)?,
                description: description.flatten().map(str::to_owned),
            })
        });
        if self
            .deliveries
            .as_ref()
            .is_none_or(|(owner, _)| *owner != turn)
        {
            self.deliveries = Some((turn, Vec::new()));
        }
        let Some((_, stored)) = &mut self.deliveries else {
            return;
        };
        for file in parsed {
            if let Some(previous) = stored
                .iter_mut()
                .find(|previous| previous.file.path == file.file.path)
            {
                *previous = file;
            } else {
                stored.push(file);
            }
        }
        if stored.is_empty() {
            self.deliveries = None;
        }
    }

    pub(super) fn push(&mut self, message: Message) -> ReplaceRows {
        if message.role == MessageRole::User
            && let Some(reply) = &mut self.pending_reply
        {
            reply.branchable = false;
        }
        self.push_row(Row::Message(message))
    }

    pub(super) fn set_session_references(&mut self, labels: Vec<String>) -> Option<ReplaceRows> {
        let index = self.len().checked_sub(1)?;
        let Row::Message(message) = self.rows.get_mut(index)? else {
            return None;
        };
        if message.role != MessageRole::User {
            return None;
        }
        message.session_references = labels;
        Some(ReplaceRows {
            range: index..index + 1,
            count: 1,
        })
    }

    fn push_row(&mut self, row: Row) -> ReplaceRows {
        let index = self.len();
        self.rows.push(row);
        ReplaceRows {
            range: index..index,
            count: 1,
        }
    }

    pub(super) fn toggle(&mut self, index: usize) -> Option<ReplaceRows> {
        let open = match self.rows.get_mut(index)? {
            Row::Reasoning { open, .. } => open,
            Row::Tool(tool) => &mut tool.open,
            Row::Message(message) => &mut message.job_notice.as_mut()?.open,
            Row::Retry(retry) => &mut retry.open,
            Row::TurnAnchor
            | Row::TurnFailure(_)
            | Row::Deliverables(_)
            | Row::WorkspaceReview { .. } => {
                return None;
            }
        };
        *open = !*open;
        Some(ReplaceRows::one(index))
    }

    fn toggle_subcall(&mut self, index: usize, subcall: usize) -> Option<ReplaceRows> {
        let row = self.tool_row_mut(index, Some(subcall))?;
        row.open = !row.open;
        Some(ReplaceRows::one(index))
    }

    fn toggle_tool_details(&mut self, index: usize, subcall: Option<usize>) -> Option<ReplaceRows> {
        let row = self.tool_row_mut(index, subcall)?;
        if row.terminal_result.is_none() && row.file_change.is_none() {
            return None;
        }
        row.inspect_details = !row.inspect_details;
        Some(ReplaceRows::one(index))
    }

    fn tool_row_mut(&mut self, index: usize, subcall: Option<usize>) -> Option<&mut ToolRow> {
        let Row::Tool(tool) = self.rows.get_mut(index)? else {
            return None;
        };
        match subcall {
            Some(subcall) => Some(&mut tool.subcalls.as_mut()?.calls.get_mut(subcall)?.row),
            None => Some(tool),
        }
    }

    pub(super) fn delta(&mut self, delta: Delta) -> Vec<ReplaceRows> {
        let mut changes = Vec::with_capacity(2);
        if self
            .live
            .as_ref()
            .is_some_and(|live| live.attempt != delta.attempt)
        {
            changes.extend(self.discard_live());
        }
        let live = self.live.get_or_insert_with(|| LiveAssistant {
            anchor: self.rows.len(),
            attempt: delta.attempt,
            blocks: Vec::new(),
        });
        let change = match live.blocks.binary_search(&delta.index) {
            Ok(block) => {
                let index = live.anchor + block;
                match (&mut self.rows[index], delta.kind) {
                    (Row::Message(message), DeltaKind::Text(TextKind::Text)) => {
                        message.text.push_str(&delta.text);
                        message.markdown.clear();
                    }
                    (
                        Row::Reasoning { text, markdown, .. },
                        DeltaKind::Text(TextKind::Reasoning),
                    ) => {
                        text.push_str(&delta.text);
                        markdown.clear();
                    }
                    (Row::Tool(tool), DeltaKind::Tool { id, name, complete }) if tool.id == id => {
                        if let Some(name) = name {
                            tool.name = name;
                        }
                        if complete {
                            tool.arguments = delta.text;
                        } else {
                            tool.arguments.push_str(&delta.text);
                        }
                    }
                    _ => return changes,
                }
                ReplaceRows::one(index)
            }
            Err(block) => {
                let index = live.anchor + block;
                let row = match delta.kind {
                    DeltaKind::Text(TextKind::Text) => Row::Message(Message::assistant(delta.text)),
                    DeltaKind::Text(TextKind::Reasoning) => Row::Reasoning {
                        text: delta.text,
                        markdown: Markdown::default(),
                        running: true,
                        open: false,
                    },
                    DeltaKind::Tool {
                        id,
                        name: Some(name),
                        ..
                    } => {
                        let mut row = ToolRow::new(id, name, delta.text);
                        row.state = ToolState::Preparing;
                        Row::Tool(row)
                    }
                    DeltaKind::Tool { name: None, .. } => return changes,
                };
                live.blocks.insert(block, delta.index);
                self.rows.insert(index, row);
                ReplaceRows {
                    range: index..index,
                    count: 1,
                }
            }
        };
        changes.push(change);
        changes
    }

    pub(super) fn discard_live(&mut self) -> Option<ReplaceRows> {
        let live = self.live.take()?;
        let range = live.anchor..live.anchor + live.blocks.len();
        self.rows.drain(range.clone());
        Some(ReplaceRows { range, count: 0 })
    }

    pub(super) fn assistant(&mut self, event: &Value) -> ReplaceRows {
        let live = self.live.take();
        let end = self.rows.len();
        let start = live.as_ref().map_or(end, |live| live.anchor);
        let old_end = live.as_ref().map_or(end, |live| start + live.blocks.len());
        let open_reasoning: Vec<_> = self.rows[start..old_end]
            .iter()
            .filter_map(|row| match row {
                Row::Reasoning { open, .. } => Some(*open),
                _ => None,
            })
            .collect();
        let mut open = open_reasoning.into_iter();
        let open_tools: HashSet<_> = self.rows[start..old_end]
            .iter()
            .filter_map(|row| match row {
                Row::Tool(tool) if tool.open => Some(tool.id.as_str()),
                _ => None,
            })
            .collect();
        let content = event["data"]["message"]["content"]
            .as_array()
            .into_iter()
            .flatten();
        let mut rows = Vec::new();
        for block in content {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(text) = block["text"].as_str().filter(|text| !text.is_empty()) {
                        rows.push(Row::Message(Message::assistant(text.into())));
                    }
                }
                Some("reasoning") => {
                    let open = open.next().unwrap_or(false);
                    if let Some(text) = block["text"]
                        .as_str()
                        .filter(|text| !reasoning_text(text).trim().is_empty())
                    {
                        rows.push(Row::Reasoning {
                            text: text.into(),
                            markdown: Markdown::default(),
                            running: false,
                            open,
                        });
                    }
                }
                Some("tool-call") => {
                    if let Some(key) = ToolKey::new(event, &block["id"]) {
                        let mut tool = ToolRow::from_started(&key.id, block);
                        tool.open = open_tools.contains(key.id.as_str());
                        self.tools.insert(key.clone(), start + rows.len());
                        self.running_tools.insert(key);
                        rows.push(Row::Tool(tool));
                    }
                }
                Some("file" | "image") => {
                    if let Some(attachment) = MessageAttachment::from_wire(block) {
                        let mut message = Message::assistant(String::new());
                        message.attachments.push(attachment);
                        rows.push(Row::Message(message));
                    }
                }
                _ => (),
            }
        }
        let count = rows.len();
        if let Some(turn) = event["data"]["turn"].as_u64() {
            if let Some(anchor) = rows.iter().rposition(
                |row| matches!(row, Row::Message(message) if !message.text.trim().is_empty()),
            ) {
                self.pending_reply = Some(PendingReply {
                    turn,
                    rows: start..start + count,
                    anchor: start + anchor,
                    branchable: !rows[anchor + 1..]
                        .iter()
                        .any(|row| matches!(row, Row::Tool(_))),
                });
            } else if let Some(reply) = &mut self.pending_reply
                && reply.turn == turn
            {
                reply.branchable = false;
            }
        }
        self.pending_feedback = event["data"]["turn"]
            .as_u64()
            .zip(event["data"]["message"]["id"].as_str())
            .filter(|_| event["data"]["interrupted"] != true)
            .and_then(|(turn, id)| {
                let row = rows
                    .iter()
                    .rposition(|row| matches!(row, Row::Message(_)))?;
                (!rows[row + 1..]
                    .iter()
                    .any(|row| matches!(row, Row::Tool(_))))
                .then(|| (turn, start + row, id.to_owned()))
            });
        self.rows.splice(start..old_end, rows);
        ReplaceRows {
            range: start..old_end,
            count,
        }
    }

    fn settle_reply(&mut self, event: &Value) -> Option<ReplaceRows> {
        let reply = self.pending_reply.take()?;
        let data = &event["data"];
        if data["turn"] != reply.turn {
            return None;
        }
        let texts = self
            .rows
            .get(reply.rows)?
            .iter()
            .filter_map(|row| match row {
                Row::Message(message) if !message.text.is_empty() => Some(message.text.as_str()),
                _ => None,
            });
        let copy_text = (texts.clone().count() > 1).then(|| texts.collect());
        let Row::Message(anchor) = self.rows.get_mut(reply.anchor)? else {
            return None;
        };
        anchor.reply_actions = Some(ReplyActions {
            copy_text,
            fork_at: if reply.branchable && data["reason"]["kind"] != "error" {
                event["seq"].as_u64()
            } else {
                None
            },
        });
        Some(ReplaceRows::one(reply.anchor))
    }

    pub(super) fn tool_call(&mut self, event: &Value) -> Option<ReplaceRows> {
        let key = ToolKey::new(event, &event["data"]["callId"])?;
        let id = key.id.clone();
        let change = self.update_started(key, &event["data"]);
        self.ptc_roots.insert(id, change.range.start);
        Some(change)
    }

    fn update_started(&mut self, key: ToolKey, data: &Value) -> ReplaceRows {
        let mut details = ToolRow::from_started(&key.id, data);
        details.state = ToolState::Running;
        self.running_tools.insert(key.clone());
        if let Some(&index) = self.tools.get(&key) {
            if let Row::Tool(row) = &mut self.rows[index] {
                details.open = row.open;
                details.subcalls = row.subcalls.take();
                *row = details;
            }
            ReplaceRows::one(index)
        } else {
            self.push_tool(key, details)
        }
    }

    fn push_tool(&mut self, key: ToolKey, tool: ToolRow) -> ReplaceRows {
        let index = self.rows.len();
        self.tools.insert(key, index);
        self.rows.push(Row::Tool(tool));
        ReplaceRows {
            range: index..index,
            count: 1,
        }
    }

    pub(super) fn tool_result(&mut self, event: &Value) -> Option<ReplaceRows> {
        let key = ToolKey::result(event)?;
        let data = &event["data"];
        self.running_tools.remove(&key);
        if let Some(&index) = self.tools.get(&key) {
            if let Row::Tool(row) = &mut self.rows[index] {
                row.finish(data, &data["message"]);
            }
            Some(ReplaceRows::one(index))
        } else {
            let mut row = ToolRow::new(key.id.clone(), "工具".into(), String::new());
            row.finish(data, &data["message"]);
            Some(self.push_tool(key, row))
        }
    }

    fn ptc_dispatch(&mut self, event: &Value) -> Option<ReplaceRows> {
        let root_id = event["data"]["rootCallId"].as_str()?;
        let index = *self.ptc_roots.get(root_id)?;
        self.attach_subcall(index, event)?;
        Some(ReplaceRows::one(index))
    }

    fn attach_subcall(&mut self, index: usize, event: &Value) -> Option<()> {
        let Row::Tool(tool) = self.rows.get_mut(index)? else {
            return None;
        };
        tool.subcalls.get_or_insert_with(Default::default).dispatch(
            &tool.id,
            &event["data"],
            event["type"] == "tool/ptc-dispatch-start",
        )
    }

    fn settle_subcalls(&mut self) -> Vec<ReplaceRows> {
        self.ptc_roots
            .drain()
            .filter_map(|(_, index)| {
                let Row::Tool(tool) = self.rows.get_mut(index)? else {
                    return None;
                };
                tool.subcalls
                    .as_mut()?
                    .settle()
                    .then(|| ReplaceRows::one(index))
            })
            .collect()
    }

    pub(super) fn settle_tools(&mut self) -> Vec<ReplaceRows> {
        let mut changes = self.settle_subcalls();
        changes.extend(self.running_tools.drain().filter_map(|key| {
            let index = *self.tools.get(&key)?;
            if let Row::Tool(tool) = &mut self.rows[index] {
                tool.state = match tool.state {
                    ToolState::Waiting => ToolState::NotStarted,
                    ToolState::Running => ToolState::Unknown,
                    _ => return None,
                };
                return Some(ReplaceRows::one(index));
            }
            None
        }));
        changes
    }

    pub(super) fn restore(history: &SessionHistory) -> Self {
        let mut transcript = Self {
            stats: history.stats.clone(),
            outline: history.turn_outline.clone(),
            ..Self::default()
        };
        for child in &history.subagent_catalog {
            transcript.record_subagent(child);
        }
        for event in &history.team_events {
            transcript.record_team_event(event);
        }
        let calls: HashMap<_, _> = history
            .tool_calls
            .iter()
            .filter_map(|event| {
                Some((
                    ToolKey::new(event, &event["data"]["callId"])?,
                    &event["data"],
                ))
            })
            .collect();
        enum SavedRow<'a> {
            Message(&'a Value),
            Command(&'a Value),
            Activity(&'a Value),
            ToolCall(&'a Value),
            Turn,
        }
        let mut rows =
            history
                .surface
                .iter()
                .chain(&history.shadowed_transcript)
                .filter_map(|event| Some((event["seq"].as_u64()?, SavedRow::Message(event))))
                .chain(
                    history.command_results.iter().filter_map(|event| {
                        Some((event["seq"].as_u64()?, SavedRow::Command(event)))
                    }),
                )
                .chain(
                    history.model_activity.iter().filter_map(|event| {
                        Some((event["seq"].as_u64()?, SavedRow::Activity(event)))
                    }),
                )
                .chain(
                    history.tool_calls.iter().filter_map(|event| {
                        Some((event["seq"].as_u64()?, SavedRow::ToolCall(event)))
                    }),
                )
                .chain(
                    history
                        .turn_outline
                        .entries()
                        .iter()
                        .map(|entry| (entry.seq, SavedRow::Turn)),
                )
                .collect::<Vec<_>>();
        rows.sort_unstable_by_key(|(seq, _)| *seq);
        for (_, row) in rows {
            let event = match row {
                SavedRow::Message(event) => event,
                SavedRow::Command(event) => {
                    if let Some(message) = command_message(event) {
                        transcript.push(message);
                    }
                    continue;
                }
                SavedRow::Activity(event) => {
                    transcript.committed(event);
                    continue;
                }
                SavedRow::ToolCall(event) => {
                    transcript.observe_reply_activity(event);
                    continue;
                }
                SavedRow::Turn => {
                    transcript.insert_turn_anchor();
                    continue;
                }
            };
            match event["type"].as_str() {
                Some("assistant/message") => {
                    transcript.assistant(event);
                }
                Some("tool/result") => {
                    transcript.observe_reply_activity(event);
                    if let Some(key) = ToolKey::result(event)
                        && let Some(data) = calls.get(&key)
                    {
                        transcript.update_started(key, data);
                    }
                    transcript.tool_result(event);
                }
                Some("user/message") if event["data"]["source"]["kind"] == "session-reference" => {
                    transcript.set_session_references(
                        super::file_references::session_reference_labels(event),
                    );
                }
                Some("user/message") => {
                    if let Some(message) = Message::visible_user(&event["data"]) {
                        transcript.push(message);
                    }
                }
                _ => (),
            }
        }
        for (key, data) in calls {
            if let Some(&index) = transcript.tools.get(&key)
                && let Row::Tool(row) = &transcript.rows[index]
                && row.state == ToolState::Waiting
            {
                transcript.update_started(key, data);
            }
        }
        transcript.restore_subcalls(history);
        transcript.settle_tools();
        transcript.feedback_through = history.through_seq;
        transcript
    }

    pub(super) fn feedback_rating(&self, id: &str) -> Option<FeedbackRating> {
        self.feedback.get(id).copied()
    }

    pub(super) fn restore_feedback(&mut self, id: &str, events: &[Value]) {
        let through = events.last().and_then(|event| event["seq"].as_u64());
        if through < self.feedback_through {
            return;
        }
        self.feedback.clear();
        for event in events
            .iter()
            .filter(|event| event["data"]["sessionId"] == id)
        {
            self.apply_feedback(event);
        }
        self.feedback_through = through;
    }

    fn apply_feedback(&mut self, event: &Value) {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("feedback/message-put") => {
                let item = &data["item"];
                let rating = match item["rating"].as_str() {
                    Some("positive") => FeedbackRating::Positive,
                    Some("negative") => FeedbackRating::Negative,
                    _ => return,
                };
                if let Some(id) = item["messageId"].as_str() {
                    self.feedback.insert(id.to_owned(), rating);
                }
            }
            Some("feedback/message-delete") => {
                if let Some(id) = data["messageId"].as_str() {
                    self.feedback.remove(id);
                }
            }
            _ => (),
        }
    }

    fn restore_subcalls(&mut self, history: &SessionHistory) {
        if history.tool_subcalls.is_empty() {
            return;
        }
        // Resolve persisted dispatches against the tool roots in the conversation.
        let roots: HashMap<_, _> = history
            .tool_calls
            .iter()
            .filter_map(|root| {
                let key = ToolKey::new(root, &root["data"]["callId"])?;
                Some((root["seq"].as_u64()?, *self.tools.get(&key)?))
            })
            .collect();
        for subcall in &history.tool_subcalls {
            if let Some(&index) = roots.get(&subcall.root_dispatch_seq) {
                self.attach_subcall(index, &subcall.event);
            }
        }
        for &index in roots.values() {
            if let Row::Tool(tool) = &mut self.rows[index]
                && let Some(subcalls) = tool.subcalls.as_mut()
            {
                subcalls.settle();
            }
        }
    }
}

fn command_message(event: &Value) -> Option<Message> {
    Message::command_event(event, Message::command_name(&event["data"]["name"])?)
}

fn reasoning_text(raw: &str) -> &str {
    const OPEN: &str = "<signature>";
    const CLOSE: &str = "</signature>";
    if !raw.starts_with('<') {
        return raw;
    }
    if OPEN.starts_with(raw) {
        return "";
    }
    raw.strip_prefix(OPEN).map_or(raw, |tail| {
        tail.split_once(CLOSE)
            .map_or("", |(_, text)| text.trim_start_matches(['\n', '\r']))
    })
}

impl ToolRow {
    fn render_tree(
        &self,
        index: usize,
        entity: &Entity<Conversation>,
        image_home: Option<&Path>,
        cx: &App,
    ) -> AnyElement {
        div()
            .id(("tool-tree", index))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                self.activity(image_home, entity.read(cx).workspace.as_deref().ok(), cx)
                    .render(index, None, entity, cx),
            )
            .when_some(
                self.subcalls
                    .as_deref()
                    .filter(|tree| !tree.roots.is_empty()),
                |body, tree| {
                    body.child(div().mx_5().child(tree.render_branches(
                        &tree.roots,
                        index,
                        entity,
                        image_home,
                        cx,
                    )))
                },
            )
            .into_any_element()
    }

    fn activity(
        &self,
        image_home: Option<&Path>,
        workspace: Option<&Path>,
        cx: &App,
    ) -> ActivityCard {
        let status = match self.state {
            ToolState::Preparing => "正在生成参数",
            ToolState::Waiting => "等待执行",
            ToolState::Running => "运行中",
            ToolState::Succeeded => "已完成",
            ToolState::Failed => "失败",
            ToolState::NotStarted => "未执行",
            ToolState::Unknown => "执行结果未知",
        };
        let shell = ShellCommand::parse(&self.name, &self.arguments);
        let office = crate::file_preview::office_title(&self.name);
        let subagent_label = session_subagents::tool_label(&self.name);
        let task = subagent_label.and_then(|_| serde_json::from_str::<Value>(&self.arguments).ok());
        let description = task.as_ref().and_then(|task| task["description"].as_str());
        let prompt = task.as_ref().and_then(|task| task["prompt"].as_str());
        let task_summary = description
            .map(str::trim_start)
            .filter(|text| !text.is_empty())
            .or_else(|| {
                prompt
                    .filter(|_| self.state != ToolState::Preparing)
                    .map(str::trim_start)
            });
        let output = self
            .output
            .as_ref()
            .map(|output| output.text.as_str())
            .filter(|text| !text.is_empty());
        let body = (self.open
            && (self.file_change.is_none() || self.inspect_details)
            && (office.is_none() || output.is_some()))
        .then(|| {
            if let Some(activation) = &self.subagent {
                let fields = [
                    (
                        "智能体任务描述",
                        description.filter(|text| !text.trim().is_empty()),
                    ),
                    ("智能体名称", activation.name.as_deref()),
                    ("ID", activation.id.as_deref()),
                    ("任务 ID", activation.job_id.as_deref()),
                    ("任务内容", prompt.filter(|text| !text.trim().is_empty())),
                ];
                return div()
                    .ml_3()
                    .px_3()
                    .py_2()
                    .min_w_0()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().colors.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(cx.theme().colors.foreground)
                            .child("已启动"),
                    )
                    .children(fields.into_iter().filter_map(|(label, value)| {
                        let value = value?;
                        Some(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_xs().child(label))
                                .child(
                                    div()
                                        .text_color(cx.theme().colors.foreground)
                                        .child(value.to_owned()),
                                ),
                        )
                    }));
            }
            if let Some(text) = output.filter(|_| office.is_some()) {
                return div().pl_3().py_1().child(text.to_owned());
            }
            if let Some(web) = &self.web_result {
                return div().pl_3().child(web.render(cx));
            }
            if let Some(shell) = &shell
                && (self.terminal_result.is_some() || self.state == ToolState::Running)
            {
                let terminal = shell.render(
                    self.terminal_result.as_deref(),
                    self.output.as_ref().map_or("", |output| &output.text),
                    workspace,
                    cx,
                );
                return div().child(terminal).when(self.inspect_details, |body| {
                    body.child(self.raw_result(image_home))
                });
            }
            self.raw_result(image_home)
        });
        let tool = WebTool::from_name(&self.name);
        let shell_label = shell_label(&self.name);
        let summary = tool.and_then(|tool| tool.summary(&self.arguments));
        let summary = summary.or_else(|| {
            crate::file_preview::office_summary(&self.name, &self.arguments, workspace)
                .map(|summary| (summary, None))
        });
        let summary = summary.or_else(|| {
            task_summary
                .and_then(|description| description.lines().next())
                .filter(|line| !line.is_empty())
                .map(|line| (line.to_owned(), None))
        });
        let summary = summary.or_else(|| {
            shell
                .as_ref()
                .and_then(|shell| shell.description.clone())
                .map(|text| (text, None))
        });
        let show_status = summary.is_some()
            && matches!(
                self.state,
                ToolState::Preparing | ToolState::Waiting | ToolState::Running
            );
        let (preview, href) =
            if self.state == ToolState::Failed && (tool.is_some() || shell_label.is_some()) {
                let error = self
                    .output
                    .as_ref()
                    .and_then(|output| output.text.lines().next());
                (error.unwrap_or(status).to_owned(), None)
            } else {
                summary.unwrap_or_else(|| {
                    (
                        self.file_preview
                            .as_ref()
                            .map_or_else(|| status.to_owned(), |tool| tool.label.clone()),
                        None,
                    )
                })
            };
        ActivityCard {
            label: shell_label
                .or_else(|| tool.map(WebTool::label))
                .or(office)
                .or(subagent_label)
                .unwrap_or(&self.name)
                .to_owned(),
            icon: tool
                .map(WebTool::icon)
                .or_else(|| match self.name.as_str() {
                    "read" | "office_render" | "office_convert" | "office_recalculate" => {
                        Some(IconName::FileText)
                    }
                    "write" | "edit" | "apply_patch" => Some(IconName::Pencil),
                    "subagent" | "subagent_fork" => Some(IconName::User),
                    _ => None,
                }),
            preview,
            href: href.filter(|_| matches!(self.state, ToolState::Running | ToolState::Succeeded)),
            subagent: self.subagent.clone(),
            file_preview: self
                .file_preview
                .as_ref()
                .map(|tool| tool.file.clone())
                .or_else(|| {
                    office
                        .and_then(|_| {
                            FilePreview::tool(&self.name, &self.arguments, &Value::Null, false)
                        })
                        .map(|tool| tool.file)
                }),
            file_change: self
                .file_change
                .as_ref()
                .map(|change| (Arc::clone(change), self.full_diff)),
            status: (show_status || office.is_some() && self.state == ToolState::Failed)
                .then_some(status),
            summary_in_toggle: shell_label.is_some() || subagent_label.is_some(),
            tool_details: (self.terminal_result.is_some() || self.file_change.is_some())
                .then_some(self.inspect_details),
            exit_badge: self
                .terminal_result
                .as_ref()
                .and_then(|result| result.status.failure_badge()),
            open: self.open,
            body,
        }
    }

    fn raw_result(&self, image_home: Option<&Path>) -> Div {
        div()
            .pl_3()
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .when(!self.arguments.is_empty(), |body| {
                body.child(div().text_xs().child("参数"))
                    .child(div().child(self.arguments.clone()))
            })
            .when_some(self.error.clone(), |body, error| {
                body.child(div().text_xs().child(error))
            })
            .when_some(self.output.as_ref(), |body, output| {
                body.child(div().text_xs().child("结果"))
                    .when(!output.text.is_empty(), |body| {
                        body.child(div().child(output.text.clone()))
                    })
                    .child(
                        div().flex().flex_wrap().gap_2().children(
                            output
                                .attachments
                                .iter()
                                .enumerate()
                                .map(|(index, item)| item.render(index, image_home, true)),
                        ),
                    )
            })
    }
}

impl ToolSubcalls {
    fn render_branches(
        &self,
        branches: &[usize],
        root: usize,
        entity: &Entity<Conversation>,
        image_home: Option<&Path>,
        cx: &App,
    ) -> Div {
        div()
            .ml_3()
            .pl_3()
            .min_w_0()
            .border_l_1()
            .border_color(cx.theme().colors.border)
            .flex()
            .flex_col()
            .children(branches.iter().map(|&index| {
                let call = &self.calls[index];
                div()
                    .id(("tool-subcall", index))
                    .flex()
                    .flex_col()
                    .child(call.row.activity(image_home, None, cx).render(
                        root,
                        Some(index),
                        entity,
                        cx,
                    ))
                    .when(!call.children.is_empty(), |row| {
                        row.child(self.render_branches(
                            &call.children,
                            root,
                            entity,
                            image_home,
                            cx,
                        ))
                    })
            }))
    }
}

impl Row {
    fn is_process_activity(&self) -> bool {
        matches!(self, Self::Reasoning { .. } | Self::Tool(_))
    }

    pub(super) fn render_activity(
        &self,
        index: usize,
        entity: &Entity<Conversation>,
        image_home: Option<&Path>,
        font_size: f32,
        cx: &App,
    ) -> Option<AnyElement> {
        let activity = match self {
            Self::Message(_) => return None,
            Self::TurnAnchor => return Some(div().h(px(6.)).into_any_element()),
            Self::WorkspaceReview { seq, turn } => {
                let target = SessionResourceTarget::new(entity, cx)?;
                let (seq, turn) = (*seq, *turn);
                return Some(
                    div()
                        .px_5()
                        .pb_2()
                        .child(
                            Button::new(("review-workspace-changes", index))
                                .small()
                                .outline()
                                .icon(IconName::FileText)
                                .label("审阅工作区变更")
                                .on_click(move |_, _, cx| target.review(seq, turn, cx)),
                        )
                        .into_any_element(),
                );
            }
            Self::Deliverables(files) => {
                let target = SessionResourceTarget::new(entity, cx);
                return Some(
                    div()
                        .w_full()
                        .px_5()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(files.iter().enumerate().map(|(file_index, file)| {
                            let label = file
                                .file
                                .path
                                .rsplit(['/', '\\'])
                                .next()
                                .unwrap_or(&file.file.path);
                            div()
                                .flex()
                                .flex_col()
                                .items_start()
                                .min_w_0()
                                .rounded_md()
                                .border_1()
                                .border_color(cx.theme().colors.border)
                                .p_2()
                                .child(if let Some(target) = target.clone() {
                                    let preview = file.file.clone();
                                    div().child(
                                        Button::new(("present-file", file_index))
                                            .small()
                                            .ghost()
                                            .icon(IconName::File)
                                            .label(label.to_owned())
                                            .tooltip(file.file.path.clone())
                                            .on_click(move |_, _, cx| {
                                                target.open(preview.clone(), cx)
                                            }),
                                    )
                                } else {
                                    div().child(label.to_owned())
                                })
                                .when_some(file.description.as_ref(), |card, text| {
                                    card.child(
                                        div()
                                            .pl_2()
                                            .text_sm()
                                            .text_color(cx.theme().colors.muted_foreground)
                                            .child(text.clone()),
                                    )
                                })
                        }))
                        .into_any_element(),
                );
            }
            Self::Tool(tool) => return Some(tool.render_tree(index, entity, image_home, cx)),
            Self::Retry(retry) => ActivityCard {
                label: retry.label(),
                icon: None,
                preview: String::new(),
                href: None,
                file_preview: None,
                subagent: None,
                file_change: None,
                status: None,
                summary_in_toggle: false,
                tool_details: None,
                exit_badge: None,
                open: retry.open,
                body: retry.open.then(|| {
                    div()
                        .pl_3()
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(format!(
                            "重试延迟：{:.0} 毫秒",
                            retry.delay.as_secs_f64() * 1000.
                        ))
                        .child(format!("失败原因：{}", retry.failure.display()))
                }),
            },
            Self::TurnFailure(failure) => {
                return Some(
                    div()
                        .w_full()
                        .min_w_0()
                        .px_5()
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_sm()
                        .child(div().text_color(cx.theme().colors.destructive_text).child(
                            if failure.code.as_deref() == Some("INTERRUPTED") {
                                "任务已停止"
                            } else {
                                "回合失败"
                            },
                        ))
                        .child(failure.display().to_owned())
                        .when_some(
                            failure.code.clone().filter(|code| code != "INTERRUPTED"),
                            |row, code| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().colors.muted_foreground)
                                        .child(code),
                                )
                            },
                        )
                        .into_any_element(),
                );
            }
            Self::Reasoning {
                text,
                markdown,
                running,
                open,
            } => {
                let text = reasoning_text(text);
                if text.trim().is_empty() {
                    return Some(div().into_any_element());
                }
                let preview: String = text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or_default()
                    .trim()
                    .chars()
                    .take(80)
                    .collect();
                let label = if *running {
                    "思考中"
                } else {
                    "思考过程"
                };
                let body = open.then(|| {
                    div()
                        .min_w_0()
                        .pl_3()
                        .py_1()
                        .child(markdown.render_with_files(
                            text,
                            index,
                            (font_size - 1.).max(12.),
                            SessionResourceTarget::new(entity, cx),
                            *running,
                            cx,
                        ))
                });
                ActivityCard {
                    label: label.to_owned(),
                    icon: None,
                    preview,
                    href: None,
                    file_preview: None,
                    subagent: None,
                    file_change: None,
                    status: None,
                    summary_in_toggle: false,
                    tool_details: None,
                    exit_badge: None,
                    open: *open,
                    body,
                }
            }
        };
        Some(activity.render(index, None, entity, cx).into_any_element())
    }
}

impl TranscriptRows {
    pub(super) fn render_process(
        &self,
        range: &Range<usize>,
        entity: &Entity<Conversation>,
        image_home: Option<&Path>,
        font_size: f32,
        cx: &App,
    ) -> AnyElement {
        let start = range.start;
        let open = self.open_processes.contains(&start);
        let members = &self.rows[range.clone()];
        let mut thinking = false;
        let mut reasoning = false;
        let mut tool_count = 0;
        let mut running_tool = None;
        for row in members {
            match row {
                Row::Reasoning { running, .. } => {
                    reasoning = true;
                    thinking |= *running;
                }
                Row::Tool(tool) => {
                    tool_count += 1;
                    if matches!(
                        tool.state,
                        ToolState::Preparing | ToolState::Waiting | ToolState::Running
                    ) {
                        running_tool = Some(tool.name.as_str());
                    }
                }
                _ => (),
            }
        }
        let label = if let Some(tool) = running_tool {
            format!("正在调用 {tool}")
        } else if thinking {
            "思考中".to_owned()
        } else if tool_count == 0 {
            "思考过程".to_owned()
        } else if reasoning {
            format!("思考过程 · {tool_count} 次工具调用")
        } else {
            format!("{tool_count} 次工具调用")
        };
        let view = entity.clone();
        let colors = &cx.theme().colors;
        div()
            .w_full()
            .px_5()
            .py_1()
            .flex()
            .flex_col()
            .child(
                Button::new(("process-group", start))
                    .w_full()
                    .justify_start()
                    .ghost()
                    .small()
                    .icon(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                    .label(label)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |conversation, cx| {
                            let messages = &mut conversation.messages;
                            let position = messages.display_index(start);
                            if !matches!(messages.display_row(position), Some(DisplayRow::Process(group)) if group.start == start) {
                                return;
                            }
                            if !messages.open_processes.remove(&start) {
                                messages.open_processes.insert(start);
                            }
                            conversation.transcript.splice(position..position + 1, 1);
                            cx.notify();
                        });
                    }),
            )
            .when(open, |group| {
                group.child(
                    div()
                        .id(("process-members", start))
                        .ml_2()
                        .border_l_1()
                        .border_color(colors.border)
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .children(members.iter().enumerate().filter_map(|(offset, row)| {
                            row.render_activity(start + offset, entity, image_home, font_size, cx)
                        })),
                )
            })
            .into_any_element()
    }
}

struct ActivityCard {
    label: String,
    icon: Option<IconName>,
    preview: String,
    href: Option<url::Url>,
    file_preview: Option<FilePreview>,
    subagent: Option<SubagentActivation>,
    file_change: Option<(Arc<FileChange>, bool)>,
    status: Option<&'static str>,
    summary_in_toggle: bool,
    tool_details: Option<bool>,
    exit_badge: Option<String>,
    open: bool,
    body: Option<Div>,
}

impl ActivityCard {
    fn render(
        self,
        index: usize,
        subcall: Option<usize>,
        entity: &Entity<Conversation>,
        cx: &App,
    ) -> Div {
        let Self {
            label,
            icon,
            preview,
            href,
            file_preview,
            subagent,
            file_change,
            status,
            summary_in_toggle,
            tool_details,
            exit_badge,
            open,
            body,
        } = self;
        let entity = entity.clone();
        let target = SessionResourceTarget::new(&entity, cx);
        let file_link = file_preview.zip(target.clone());
        let child_link = subagent
            .as_ref()
            .and_then(|receipt| {
                receipt
                    .child(entity.read(cx).messages.subagents())
                    .map(|child| child.id.clone())
            })
            .zip(target);
        let can_open_child = child_link.is_some() && entity.read(cx).can_open_session_plugins();
        let details_entity = entity.clone();
        let diff_entity = entity.clone();
        let counts = file_change.as_ref().map(|(change, _)| change.counts(cx));
        let mut preview = Some(preview);
        let mut toggle = Button::new(("activity", index))
            .small()
            .ghost()
            .icon(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label(label)
            .on_click(move |_, _, cx| {
                entity.update(cx, |conversation, cx| {
                    let change = match subcall {
                        Some(subcall) => conversation.messages.toggle_subcall(index, subcall),
                        None => conversation.messages.toggle(index),
                    };
                    if let Some(change) = change {
                        conversation.update_transcript(change);
                    }
                    cx.notify();
                });
            });
        if summary_in_toggle {
            toggle = toggle.flex_1().min_w_0().justify_start().child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(cx.theme().colors.muted_foreground)
                            .child(preview.take().unwrap_or_default()),
                    )
                    .when_some(exit_badge, |row, badge| {
                        row.child(
                            div()
                                .flex_none()
                                .px_2()
                                .rounded_full()
                                .border_1()
                                .border_color(cx.theme().colors.destructive_text)
                                .text_color(cx.theme().colors.destructive_text)
                                .text_xs()
                                .child(badge),
                        )
                    }),
            );
        }
        div()
            .w_full()
            .min_w_0()
            .when(subcall.is_none(), |row| row.px_5())
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .text_color(cx.theme().colors.muted_foreground)
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .when_some(icon, |row, icon| {
                        row.child(
                            Icon::new(icon)
                                .size(px(14.))
                                .color(cx.theme().colors.muted_foreground),
                        )
                    })
                    .child(toggle)
                    .when_some(child_link, |row, (child, target)| {
                        row.child(
                            Button::new(SharedString::from(format!(
                                "open-tool-subagent-{index}-{subcall:?}"
                            )))
                            .label("在侧栏打开")
                            .icon(IconName::ArrowRight)
                            .tooltip("在侧栏打开子会话")
                            .disabled(!can_open_child)
                            .ghost()
                            .small()
                            .on_click(move |_, _, cx| target.open_subagent(&child, cx)),
                        )
                    })
                    .when_some(preview, |row, preview| {
                        if let Some((file, target)) = file_link {
                            row.child(
                                Button::new(("open-tool-file", index))
                                    .label(preview)
                                    .tooltip("在工作区预览中打开文件")
                                    .ghost()
                                    .small()
                                    .on_click(move |_, _, cx| target.open(file.clone(), cx)),
                            )
                        } else {
                            row.child(session_web::link(preview, href))
                        }
                    })
                    .when_some(status, |row, status| {
                        row.child(div().flex_none().text_xs().child(status))
                    })
                    .children(counts),
            )
            .when_some(file_change.filter(|_| open), |row, (change, full)| {
                row.child(change.render(
                    index,
                    full,
                    move |cx| {
                        diff_entity.update(cx, |conversation, cx| {
                            if let Some(Row::Tool(tool)) = conversation.messages.rows.get_mut(index)
                            {
                                tool.full_diff = !tool.full_diff;
                                conversation.update_transcript(ReplaceRows::one(index));
                                cx.notify();
                            }
                        });
                    },
                    cx,
                ))
            })
            .children(body.map(|body| {
                body.id(("activity-body", index))
                    .max_h(px(320.))
                    .overflow_y_scroll()
            }))
            .when_some(tool_details.filter(|_| open), |row, visible| {
                row.child(
                    div().flex().child(
                        Button::new(("tool-details", index))
                            .small()
                            .ghost()
                            .label(if visible {
                                "隐藏调用详情"
                            } else {
                                "查看调用详情"
                            })
                            .on_click(move |_, _, cx| {
                                details_entity.update(cx, |conversation, cx| {
                                    if let Some(change) =
                                        conversation.messages.toggle_tool_details(index, subcall)
                                    {
                                        conversation.update_transcript(change);
                                    }
                                    cx.notify();
                                });
                            }),
                    ),
                )
            })
    }
}

#[cfg(test)]
pub(crate) fn assert_native_model_status(events: &[Value], history: &SessionHistory) {
    let mut live = TranscriptRows::default();
    let waiting = |retry: &ModelRetryRow| matches!(retry.state, RetryState::Waiting(_));
    for event in events.iter().filter_map(capture) {
        let changed = live.committed(&event);
        if event["type"] == "llm/retry" {
            let index = changed[0].range.start;
            let Some(Row::Retry(retry)) = live.get(index) else {
                panic!("missing retry row")
            };
            assert!(waiting(retry));
            assert_eq!(retry.failure.code.as_deref(), Some("SERVER"));
            assert!(live.retry_countdown_active());
            if retry.attempt == 1 {
                live.toggle(index).unwrap();
            } else {
                assert!(
                    retry.open,
                    "the next attempt should preserve disclosure state"
                );
            }
        }
    }
    fn assert_settled(transcript: &TranscriptRows) {
        let statuses: Vec<_> = transcript
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Retry(retry) => Some((retry.turn, retry.attempt, retry.state)),
                _ => None,
            })
            .collect();
        assert_eq!(
            statuses,
            [
                (1, 2, RetryState::Started),
                (2, 1, RetryState::Cancelled),
                (3, 1, RetryState::Started),
            ]
        );
        assert!(
            matches!(transcript.rows.last(), Some(Row::TurnFailure(failure))
                if failure.code.as_deref() == Some("INVALID_REQUEST") && failure.message.contains("HTTP 400"))
        );
        assert!(!transcript.retry_countdown_active());
    }
    assert_settled(&live);
    assert_settled(&TranscriptRows::restore(history));
}

#[cfg(test)]
pub(crate) fn assert_native_deliverables(events: &[Value], history: &SessionHistory, path: &str) {
    let mut live = TranscriptRows::default();
    for event in events.iter().filter_map(capture) {
        if event["type"] == "turn/end" {
            assert!(
                !live
                    .rows
                    .iter()
                    .any(|row| matches!(row, Row::Deliverables(_)))
            );
        }
        live.committed(&event);
    }
    for projected in [live, TranscriptRows::restore(history)] {
        let [.., Row::Message(closing), Row::Deliverables(files)] = projected.rows.as_slice()
        else {
            panic!("expected delivery beneath the closing reply");
        };
        assert_eq!(closing.text, "The report is ready.");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file.path, path);
        assert_eq!(files[0].description.as_deref(), Some("Latest description"));
    }
}

#[cfg(test)]
pub(crate) fn assert_native_terminal_card(
    events: &[Value],
    history: &SessionHistory,
    id: &str,
    cwd: &Path,
    badge: &str,
    output: &[&str],
) {
    let mut live = TranscriptRows::default();
    let mut location = None;
    for event in events.iter().filter_map(capture) {
        let changed = live.committed(&event);
        let data = &event["data"];
        if event["type"] == "tool/call" && data["callId"] == id {
            let root = changed[0].range.start;
            live.toggle(root).unwrap();
            location = Some((root, None));
        } else if event["type"] == "tool/ptc-dispatch-start" && data["subCallId"] == id {
            let root = changed[0].range.start;
            let Some(Row::Tool(tool)) = live.get(root) else {
                panic!("missing terminal's parent")
            };
            let index = tool.subcalls.as_ref().unwrap().by_id[id];
            live.toggle_subcall(root, index).unwrap();
            location = Some((root, Some(index)));
        }
    }
    let (root, index) = location.expect("missing command dispatch");
    live.toggle_tool_details(root, index).unwrap();
    let tool = live.tool_row_mut(root, index).unwrap();
    assert!(tool.open && tool.inspect_details);
    let restored = TranscriptRows::restore(history);
    let tool_matches = |tool: &ToolRow| tool.id == id;
    let restored_tool = restored
        .rows
        .iter()
        .find_map(|row| {
            let Row::Tool(tool) = row else { return None };
            if tool_matches(tool) {
                return Some(tool);
            }
            tool.subcalls
                .as_ref()?
                .calls
                .iter()
                .find(|call| tool_matches(&call.row))
                .map(|call| &call.row)
        })
        .expect("missing restored terminal card");
    assert!(!restored_tool.open && !restored_tool.inspect_details);
    for tool in [&*tool, restored_tool] {
        assert_eq!(
            tool.state,
            ToolState::Succeeded,
            "nonzero exit is shell result data"
        );
        let command = ShellCommand::parse(&tool.name, &tool.arguments).unwrap();
        let terminal = tool.terminal_result.as_deref().unwrap();
        assert_eq!(
            command.cwd(Some(terminal), None).as_deref().map(Path::new),
            Some(cwd)
        );
        assert_eq!(terminal.status.failure_badge().as_deref(), Some(badge));
        let text = tool.output.as_ref().unwrap().text.as_str();
        let body = terminal.output(text).unwrap();
        for line in output {
            assert!(body.contains(line), "missing {line} in {body}");
        }
        assert!(!body.contains("[exit code:"));
        assert!(
            text.contains("[exit code:"),
            "inspect retains original output"
        );
    }
}

#[cfg(test)]
pub(crate) fn assert_native_reply_feedback(
    history: &SessionHistory,
    events: &[Value],
    id: &str,
    rating: Option<&str>,
) {
    let mut live = TranscriptRows::default();
    for event in events {
        live.committed(&capture(event).unwrap_or_else(|| event.clone()));
    }
    for rows in [live, TranscriptRows::restore(history)] {
        assert_eq!(
            rows.rows
                .iter()
                .filter(|row| matches!(row,
            Row::Message(message) if message.feedback_id.as_deref() == Some(id)))
                .count(),
            1
        );
        assert_eq!(
            rows.feedback_rating(id).map(|rating| match rating {
                FeedbackRating::Positive => "positive",
                FeedbackRating::Negative => "negative",
            }),
            rating
        );
    }
}

#[cfg(test)]
pub(crate) fn assert_native_team_board(history: &SessionHistory, events: &[Value], visible: bool) {
    let mut live = TranscriptRows::default();
    for event in events.iter().filter_map(capture) {
        live.committed(&event);
    }
    assert_eq!(live.has_team_board(), visible);
    assert_eq!(TranscriptRows::restore(history).has_team_board(), visible);
}

#[cfg(test)]
pub(crate) fn assert_native_subagent_cards(
    history: &SessionHistory,
    events: &[Value],
    expected: &[(&str, &str, &str)],
) {
    let mut live = TranscriptRows::default();
    for event in events.iter().filter_map(capture) {
        live.committed(&event);
    }
    for transcript in [live, TranscriptRows::restore(history)] {
        let mut cards = transcript
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Tool(tool) => Some(tool),
                _ => None,
            })
            .flat_map(|tool| {
                std::iter::once(tool).chain(
                    tool.subcalls
                        .iter()
                        .flat_map(|tree| tree.calls.iter().map(|call| &call.row)),
                )
            })
            .filter_map(|tool| {
                let activation = tool.subagent.as_ref()?;
                let child = activation
                    .child(transcript.subagents())
                    .expect("catalogued activation");
                assert_eq!(child.sidebar_mode, Some("continuable"));
                Some((
                    tool.name.as_str(),
                    activation.name.as_deref().expect("named child"),
                    child.id.as_str(),
                ))
            })
            .collect::<Vec<_>>();
        cards.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(cards, expected);
    }
}

#[cfg(test)]
pub(crate) fn nested_tool_fixture() -> Vec<Value> {
    let mut events = Vec::new();
    let mut add = |kind: &str, data: Value| {
        let seq = events.len();
        let mut event = json!({"seq":seq,"time":seq + 1,"type":kind,"data":data});
        if matches!(kind, "assistant/message" | "tool/result") {
            event["surfaceOp"] = json!("append");
        }
        events.push(event);
    };
    for turn in [1, 2] {
        add("turn/start", json!({"turn":turn}));
        add("step/start", json!({"turn":turn,"step":1}));
        add(
            "assistant/message",
            json!({"turn":turn,"step":1,"stream":[],"message":{
                "role":"assistant","id":format!("reply-{turn}"),"source":{"kind":"model","provider":"scripted","model":"fixture"},
                "content":[{"type":"tool-call","id":"program","name":"run_code","arguments":"{}"}]
            }}),
        );
        add(
            "tool/call",
            json!({"turn":turn,"step":1,"callId":"program","name":"run_code","arguments":"{}"}),
        );
        if turn == 1 {
            let parent = json!({"rootCallId":"program","parentCallId":"program","subCallId":"branch","name":"workflow","arguments":{}});
            let read = json!({"rootCallId":"program","parentCallId":"branch","subCallId":"read-ok","name":"read",
                "arguments":{"file_path":"文档.txt"}});
            let missing = json!({"rootCallId":"program","parentCallId":"program","subCallId":"read-missing","name":"read",
                "arguments":{"file_path":"absent.txt"}});
            let pending = json!({"rootCallId":"program","parentCallId":"branch","subCallId":"read-pending","name":"read",
                "arguments":{"file_path":"pending.txt"}});
            add("tool/ptc-dispatch-start", parent.clone());
            add("tool/ptc-dispatch-start", read.clone());
            add("tool/ptc-dispatch-start", missing.clone());
            let mut missing_result = missing;
            missing_result["content"] = json!([{"type":"text","text":"Not found"}]);
            missing_result["isError"] = json!(true);
            missing_result["error"] = json!({"name":"FileError","code":"ENOENT"});
            add("tool/ptc-dispatch", missing_result);
            let mut read_result = read;
            read_result["content"] = json!([{"type":"text","text":"文档内容"}]);
            read_result["isError"] = json!(false);
            add("tool/ptc-dispatch", read_result);
            add("tool/ptc-dispatch-start", pending);
            let mut parent_result = parent;
            parent_result["content"] = json!([{"type":"text","text":"Workflow finished"}]);
            parent_result["isError"] = json!(false);
            add("tool/ptc-dispatch", parent_result);
        }
        add(
            "tool/result",
            json!({"turn":turn,"step":1,"message":{
                "role":"tool","id":format!("result-{turn}"),"source":{"kind":"tool","callId":"program"},
                "toolCallId":"program","content":[{"type":"text","text":"Program finished"}]
            }}),
        );
        add("step/end", json!({"turn":turn,"step":1}));
        add(
            "turn/end",
            json!({"turn":turn,"reason":{"kind":"completed"}}),
        );
    }
    events
}

#[cfg(test)]
mod tests {
    fn visible_rows(transcript: &TranscriptRows) -> Vec<&Row> {
        transcript
            .rows
            .iter()
            .filter(|row| !matches!(row, Row::TurnAnchor))
            .collect()
    }
    use super::*;

    #[test]
    fn display_groups_adjacent_reasoning_and_tools_across_steps() {
        let mut rows = TranscriptRows::default();
        let reasoning = || Row::Reasoning {
            text: "reasoning".into(),
            markdown: Markdown::default(),
            running: true,
            open: false,
        };
        for row in [
            Row::TurnAnchor,
            reasoning(),
            Row::Tool(ToolRow::new("first".into(), "read".into(), "{}".into())),
            reasoning(),
            Row::Tool(ToolRow::new("second".into(), "read".into(), "{}".into())),
            Row::Message(Message::assistant("reply".into())),
            reasoning(),
            Row::TurnAnchor,
            reasoning(),
        ] {
            let change = rows.push_row(row);
            rows.update_layout(change);
        }
        let check = |rows: &TranscriptRows| {
            assert_eq!(rows.display_len(), 6);
            assert!(
                matches!(rows.display_row(1), Some(DisplayRow::Process(group)) if *group == (1..5))
            );
            assert!(matches!(rows.display_row(2), Some(DisplayRow::Content(5))));
            assert!(
                matches!(rows.display_row(3), Some(DisplayRow::Process(group)) if *group == (6..7))
            );
            assert!(
                matches!(rows.display_row(5), Some(DisplayRow::Process(group)) if *group == (8..9))
            );
            assert_eq!(rows.display_index(4), 1);
            assert_eq!(rows.source_index(4), 7);
        };
        check(&rows);
        rows.reset_layout();
        check(&rows);
    }

    #[test]
    fn final_reply_actions_copy_only_text_and_target_the_committed_end() {
        let mut rows = TranscriptRows::default();
        rows.committed(&serde_json::json!({
            "type":"assistant/message","seq":11,"data":{"turn":1,"step":1,"message":{
                "id":"reply","content":[
                    {"type":"text","text":"**Alpha**"},
                    {"type":"reasoning","text":"internal note"},
                    {"type":"text","text":"\n\nBeta"}
                ]
            }}
        }));
        assert!(
            rows.rows.iter().all(
                |row| !matches!(row, Row::Message(message) if message.reply_actions.is_some())
            )
        );
        rows.committed(&serde_json::json!({
            "type":"turn/end","seq":13,"data":{"turn":1,"reason":{"kind":"completed"}}
        }));
        let Some(Row::Message(message)) = rows.rows.last() else {
            panic!("expected the closing message");
        };
        let actions = message.reply_actions.as_ref().unwrap();
        assert_eq!(actions.copy_text.as_deref(), Some("**Alpha**\n\nBeta"));
        assert_eq!(actions.fork_at, Some(13));

        rows.committed(&serde_json::json!({
            "type":"assistant/message","seq":20,"data":{"turn":2,"step":1,"message":{
                "id":"partial","content":[{"type":"text","text":"Partial reply"}]
            }}
        }));
        rows.observe_reply_activity(&serde_json::json!({
            "type":"tool/call","seq":21,"data":{"turn":2}
        }));
        rows.committed(&serde_json::json!({
            "type":"turn/end","seq":23,"data":{"turn":2,"reason":{"kind":"aborted"}}
        }));
        let Some(Row::Message(message)) = rows.rows.last() else {
            panic!("expected the earlier reply to remain copyable");
        };
        assert_eq!(message.text, "Partial reply");
        assert!(message.reply_actions.as_ref().unwrap().fork_at.is_none());
    }

    #[test]
    #[ignore = "uses the local Windows Rust Core file tools"]
    fn file_cards_preserve_committed_locations_and_diffs_after_directory_switch()
    -> std::io::Result<()> {
        use std::fs;

        use dshr_agent_core::{
            Cancellation, InteractivePermissionPreset, InteractiveSessions, InteractiveTurn,
            Notification, TurnOutcome, run_interactive_turn,
        };

        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        let workspace = root.join("workspace");
        let data = root.join("sessions");
        let script = root.join("model.json");
        fs::create_dir_all(workspace.join("first"))?;
        fs::create_dir_all(workspace.join("second"))?;
        fs::write(
            workspace.join("first/example.txt"),
            "context\nbefore\ntail\n",
        )?;
        fs::write(workspace.join("second/example.txt"), "different file\n")?;
        fs::write(
            &script,
            r#"[
          {"calls":[{"name":"working_directory","arguments":{"cd":"first"}}]},
          {"calls":[{"name":"read","arguments":{"file_path":"example.txt","offset":2}}]},
          {"calls":[{"name":"edit","arguments":{"file_path":"example.txt","old_string":"before","new_string":"after"}}]},
          {"calls":[{"name":"write","arguments":{"file_path":"new.txt","content":"new line\n"}}]},
          {"calls":[{"name":"working_directory","arguments":{"cd":"../second"}}]},
          {"text":["Fixture complete."]}
        ]"#,
        )?;
        let mut live = TranscriptRows::default();
        let completed = run_interactive_turn(
            InteractiveTurn {
                data_dir: data.clone(),
                dsh_home: root.to_owned(),
                workspace: workspace.clone(),
                session_id: "file-card".into(),
                prompt: "Run the isolated file fixture.".into(),
                model: None,
                default_model: None,
                default_permission: Some(InteractivePermissionPreset::WorkspaceWrite),
                input: None,
                submitted_prompt: None,
                managed_provider_home: None,
                desktop_image_runtime: None,
                scripted_model: Some(script),
                allowed_tools: ["working_directory", "read", "write", "edit"]
                    .map(str::to_owned)
                    .into_iter()
                    .collect(),
            },
            &Cancellation::default(),
            &mut |notice| {
                if let Notification::Committed { event, .. } = notice
                    && let Some(event) = capture(event)
                {
                    live.committed(&event);
                }
                Ok(())
            },
            None,
        )?;
        assert_eq!(completed, TurnOutcome::Completed);
        let store = InteractiveSessions::open(&data)?;
        let log = store.committed_log(&workspace, "file-card")?;
        let working_directory = log
            .events()
            .iter()
            .rev()
            .find(|event| event["type"] == "working-directory/change");
        assert!(
            working_directory
                .and_then(|event| event["data"]["cwd"].as_str())
                .is_some_and(|cwd| Path::new(cwd).ends_with("second")),
            "{working_directory:?}"
        );
        let restored = store.history(&workspace, "file-card")?;
        let reopened = TranscriptRows::restore(&restored);
        for transcript in [&live, &reopened] {
            for (name, label, line, diff) in [
                ("read", "example.txt", Some(2), None),
                (
                    "edit",
                    "example.txt",
                    None,
                    Some("  context\n- before\n+ after\n  tail"),
                ),
                ("write", "new.txt", None, Some("new.txt\n+ new line")),
            ] {
                let tool = transcript
                    .rows
                    .iter()
                    .find_map(|row| match row {
                        Row::Tool(tool) if tool.name == name => Some(tool),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(
                    tool.state,
                    ToolState::Succeeded,
                    "{name}: {:?}",
                    tool.output.as_ref().map(|message| &message.text)
                );
                let preview = tool.file_preview.as_ref().unwrap();
                assert_eq!(preview.label, label);
                assert_eq!(preview.file.line, line);
                assert!(
                    Path::new(&preview.file.path).ends_with(Path::new("first").join(label)),
                    "{}",
                    preview.file.path
                );
                if let Some(expected) = diff {
                    let change = tool.file_change.as_ref().unwrap().copy();
                    assert!(change.ends_with(expected), "{change}");
                } else {
                    assert!(tool.file_change.is_none());
                }
            }
        }
        assert_eq!(
            fs::read_to_string(workspace.join("first/example.txt"))?,
            "context\nafter\ntail\n"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("second/example.txt"))?,
            "different file\n"
        );
        Ok(())
    }
    use dshr_agent_core::{
        Cancellation, InteractiveInput, InteractiveSessions, InteractiveTurn, Notification,
        run_interactive_turn,
    };
    use dshr_session_log::{Encoding, V4SessionWriter};
    use std::{fs, io};

    #[test]
    fn web_cards_follow_live_results_and_replay_from_original_metadata() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        fs::create_dir(&workspace)?;
        let url = "https://example.test/articles";
        let resolved = "https://example.test/articles/index.html";
        let fetch = json!({"url": url}).to_string();
        let search = json!({"queries": ["中文网页", "source"]}).to_string();
        let attempts = [
            (
                "fetch",
                "web_fetch",
                fetch.as_str(),
                false,
                json!({"url":resolved,"statusCode":206,"truncated":true}),
            ),
            (
                "search",
                "web_search",
                search.as_str(),
                false,
                json!({"answer":"**摘要**","sources":[{"url":url}],"truncated":false}),
            ),
            (
                "denied",
                "web_fetch",
                fetch.as_str(),
                true,
                json!({"url":resolved,"statusCode":206,"truncated":true}),
            ),
            ("old", "web_fetch", fetch.as_str(), false, Value::Null),
        ];
        let mut records = vec![
            json!({"type":"turn/start","data":{"turn":1}}),
            json!({"type":"step/start","data":{"turn":1,"step":1}}),
            json!({"type":"assistant/message","surfaceOp":"append","data":{"turn":1,"step":1,"stream":[],"message":{
                "id":"reply", "role":"assistant", "source":{"kind":"model","provider":"scripted","model":"fixture"},
                "content":attempts.iter().map(|(id,name,args,_,_)| json!({"type":"tool-call","id":id,"name":name,"arguments":args})).collect::<Vec<_>>()
            }}}),
        ];
        for (id, name, args, failed, meta) in attempts {
            records.extend([
                json!({"type":"tool/call","data":{"turn":1,"step":1,"callId":id,"name":name,"arguments":args}}),
                json!({"type":"tool/result","surfaceOp":"append","data":{"turn":1,"step":1,"meta":meta,"message":{
                    "id":format!("result-{id}"),"role":"tool","toolCallId":id,"source":{"kind":"tool","callId":id},
                    "isError":failed,"content":[{"type":"text","text":"原始工具结果"}]
                }}}),
            ]);
        }
        records.extend([
            json!({"type":"step/end","data":{"turn":1,"step":1}}),
            json!({"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
        ]);
        let mut live = TranscriptRows::default();
        for (seq, record) in records.iter_mut().enumerate() {
            record["seq"] = json!(seq);
            record["time"] = json!(seq + 1);
            if let Some(record) = capture(record) {
                live.committed(&record);
            }
            if record["type"] == "tool/call" && record["data"]["callId"] == "fetch" {
                assert!(live.toggle(0).is_some());
            }
        }
        let header = json!({"type":"session","version":4,"id":"web-cards","cwd":workspace,
            "createdAt":1,"isSeeded":false,"delegationDepth":0});
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &records,
        )?);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "web-cards")?;
        let restored = TranscriptRows::restore(&history);
        for (transcript, expanded) in [(live, true), (restored, false)] {
            let rows = visible_rows(&transcript);
            let [
                Row::Tool(fetch),
                Row::Tool(search),
                Row::Tool(denied),
                Row::Tool(old),
            ] = rows.as_slice()
            else {
                panic!("expected the four web calls");
            };
            assert_eq!(fetch.open, expanded);
            assert!(
                matches!(fetch.web_result.as_deref(), Some(WebResult::Fetch { url, status: 206, truncated: true }) if url == resolved)
            );
            assert!(
                matches!(search.web_result.as_deref(), Some(WebResult::Search { answer: Some(answer), sources, truncated: false, .. }) if answer == "**摘要**" && sources.len() == 1)
            );
            assert_eq!(denied.state, ToolState::Failed);
            for generic in [denied, old] {
                assert!(generic.web_result.is_none());
                assert_eq!(generic.output.as_ref().unwrap().text, "原始工具结果");
            }
        }
        Ok(())
    }

    #[test]
    fn nested_tool_tree_preserves_parent_order_results_and_step_boundaries_on_reopen()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        fs::create_dir(&workspace)?;
        let events = nested_tool_fixture();
        let mut live = TranscriptRows::default();
        for event in &events {
            if let Some(activity) = capture(event) {
                live.committed(&activity);
            }
            if event["type"] == "tool/ptc-dispatch-start" && event["data"]["subCallId"] == "read-ok"
            {
                assert!(live.toggle_subcall(0, 1).is_some());
                let Row::Tool(tool) = &live.rows[0] else {
                    panic!("expected a root tool")
                };
                assert!(!tool.open);
                let subcalls = tool.subcalls.as_deref().unwrap();
                assert!(subcalls.calls[1].row.open);
                assert_eq!(subcalls.calls[1].row.state, ToolState::Running);
            }
        }
        let header = json!({"type":"session","version":4,"id":"nested","cwd":workspace,
            "createdAt":1,"isSeeded":false,"delegationDepth":0});
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &events,
        )?);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "nested")?;
        assert_eq!(history.tool_subcalls.len(), 7);
        assert!(
            history
                .tool_subcalls
                .iter()
                .all(|call| call.root_dispatch_seq == 3)
        );
        let restored = TranscriptRows::restore(&history);
        for (transcript, opened) in [(live, true), (restored, false)] {
            let rows = visible_rows(&transcript);
            let [Row::Tool(first), Row::Tool(second)] = rows.as_slice() else {
                panic!("each turn contains one root tool row");
            };
            assert_eq!(first.state, ToolState::Succeeded);
            assert_eq!(second.state, ToolState::Succeeded);
            assert!(second.subcalls.is_none(), "reused raw ID has its own root");
            let tree = first.subcalls.as_deref().unwrap();
            assert_eq!(tree.roots, [0, 2]);
            assert_eq!(tree.calls[0].children, [1, 3]);
            let read = &tree.calls[1].row;
            assert_eq!(read.state, ToolState::Succeeded);
            assert_eq!(read.open, opened);
            assert_eq!(read.arguments, r#"{"file_path":"文档.txt"}"#);
            assert_eq!(read.output.as_ref().unwrap().text, "文档内容");
            assert_eq!(tree.calls[2].row.state, ToolState::Failed);
            assert_eq!(tree.calls[2].row.error.as_deref(), Some("ENOENT"));
            assert_eq!(tree.calls[3].row.state, ToolState::Unknown);
        }
        Ok(())
    }

    #[test]
    fn projects_live_reasoning_and_tool_results_like_reopened_desktop_history() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        let script = root.path().join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(
            workspace.join("facts.txt"),
            "The text from the tool result.\n",
        )?;
        fs::write(
            &script,
            serde_json::to_vec(&json!([
                {"reasoning":["<sign", "ature>provider-only</signature>\r\n", "Inspect the named file."],
                 "text":["Checking."], "calls":[
                    {"name":"read","arguments":{"file_path":"facts.txt"}},
                    {"name":"read","arguments":{"file_path":"missing.txt"}}
                 ]},
                {"text":["Done."]}
            ]))?,
        )?;
        let request = InteractiveTurn {
            data_dir: data.clone(),
            dsh_home: root.path().join("home"),
            workspace: workspace.clone(),
            session_id: "trace".into(),
            prompt: "Read the two paths.".into(),
            model: None,
            default_model: None,
            default_permission: None,
            input: Some(InteractiveInput::default()),
            submitted_prompt: None,
            managed_provider_home: None,
            desktop_image_runtime: None,
            scripted_model: Some(script),
            allowed_tools: ["read".to_owned()].into(),
        };
        let mut live = TranscriptRows::default();
        let mut saw_hidden_signature = false;
        let mut started = 0;
        run_interactive_turn(
            request,
            &Cancellation::default(),
            &mut |notification| {
                match notification {
                    Notification::AssistantDelta(delta) => {
                        let signature =
                            matches!(delta.block, ModelDelta::Text { text: "<sign", .. });
                        live.delta(Delta::from(&delta));
                        if signature {
                            assert!(
                                matches!(live.rows.last(), Some(Row::Reasoning {text, running:true, ..}) if reasoning_text(text).is_empty())
                            );
                            saw_hidden_signature = true;
                        }
                    }
                    Notification::Committed { event, .. } => match event["type"].as_str() {
                        Some("user/message") if event["data"]["source"]["kind"] == "user" => {
                            if let Some(message) =
                                Message::from_wire(MessageRole::User, &event["data"])
                            {
                                live.push(message);
                            }
                        }
                        Some("tool/call") => {
                            let key = ToolKey::new(event, &event["data"]["callId"]).unwrap();
                            let index = live.tools[&key];
                            assert!(
                                matches!(&live.rows[index], Row::Tool(row) if row.state == ToolState::Waiting)
                            );
                            live.committed(&capture(event).unwrap());
                            assert!(
                                matches!(&live.rows[index], Row::Tool(row) if row.state == ToolState::Running)
                            );
                            started += 1;
                        }
                        _ => {
                            if let Some(event) = capture(event) {
                                live.committed(&event);
                            }
                        }
                    },
                    _ => (),
                }
                Ok(())
            },
            None,
        )?;
        assert!(saw_hidden_signature);
        assert_eq!(started, 2);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "trace")?;
        let restored = TranscriptRows::restore(&history);
        for transcript in [live, restored] {
            let rows = visible_rows(&transcript);
            let [
                Row::Message(user),
                Row::Reasoning {
                    text: thinking,
                    running: false,
                    ..
                },
                Row::Message(checking),
                Row::Tool(read),
                Row::Tool(missing),
                Row::Message(done),
            ] = rows.as_slice()
            else {
                panic!(
                    "expected one row for each committed assistant block and one for each tool call, got {}",
                    rows.len()
                );
            };
            assert_eq!(user.text, "Read the two paths.");
            assert_eq!(reasoning_text(thinking), "Inspect the named file.");
            assert_eq!(checking.text, "Checking.");
            assert_eq!(
                (read.name.as_str(), read.state),
                ("read", ToolState::Succeeded)
            );
            assert!(read.arguments.contains("facts.txt"));
            assert!(
                read.output
                    .as_ref()
                    .is_some_and(|output| output.text.contains("The text from the tool result."))
            );
            assert_eq!(missing.state, ToolState::Failed);
            assert_eq!(done.text, "Done.");
        }
        Ok(())
    }

    #[test]
    fn failed_attempt_drops_preview_and_unfinished_tool_statuses_remain_distinct() {
        let mut transcript = TranscriptRows::default();
        let attempt = Attempt {
            turn: 1,
            step: 1,
            first: 17,
        };
        transcript.delta(Delta {
            attempt,
            index: 0,
            kind: DeltaKind::Text(TextKind::Reasoning),
            text: "Uncommitted draft".into(),
        });
        transcript.committed(&json!({"type":"assistant/attempt"}));
        assert_eq!(transcript.len(), 0);
        transcript.assistant(
            &json!({"type":"assistant/message","data":{"turn":1,"step":1,"message":{"content":[
                {"type":"tool-call","id":"running","name":"read","arguments":"{}"},
                {"type":"tool-call","id":"waiting","name":"glob","arguments":"{}"}
            ]}}}),
        );
        transcript.tool_call(&json!({"type":"tool/call","data":{"turn":1,"step":1,"callId":"running","name":"read","arguments":"{}"}}));
        transcript.committed(&json!({"type":"turn/end"}));
        let [Row::Tool(first), Row::Tool(second)] = transcript.rows.as_slice() else {
            panic!("expected two calls")
        };
        assert_eq!(first.state, ToolState::Unknown);
        assert_eq!(second.state, ToolState::NotStarted);
    }

    #[test]
    fn live_argument_fragments_replace_one_tool_card_and_disappear_on_retry() {
        let mut transcript = TranscriptRows::default();
        let send = |transcript: &mut TranscriptRows, name: Option<&str>, arguments| {
            transcript.delta(Delta::from(&AssistantDelta {
                turn: 1,
                step: 1,
                started_after_seq: 4,
                time: 1,
                block: ModelDelta::ToolCall {
                    index: 0,
                    id: "read-1",
                    name,
                    arguments,
                },
            }));
        };
        send(
            &mut transcript,
            Some("read"),
            ToolArguments::Fragment("{\"file"),
        );
        transcript
            .toggle(0)
            .expect("tool can be opened before dispatch");
        send(
            &mut transcript,
            None,
            ToolArguments::Fragment("_path\":\"文档.txt\"}"),
        );
        const RAW: &str = "{\"file_path\":\"文档.txt\"}";
        const SETTLED: &str = "{ \"file_path\": \"文档.txt\" }";
        assert!(matches!(transcript.rows.as_slice(), [Row::Tool(row)]
            if row.state == ToolState::Preparing && row.open && row.arguments == RAW));
        send(
            &mut transcript,
            Some("read"),
            ToolArguments::Complete(SETTLED),
        );
        assert!(matches!(transcript.rows.as_slice(), [Row::Tool(row)]
            if row.state == ToolState::Preparing && row.arguments == SETTLED));
        transcript.committed(&json!({"type":"assistant/attempt"}));
        assert!(transcript.rows.is_empty());
        send(&mut transcript, Some("read"), ToolArguments::Fragment(RAW));
        transcript.toggle(0);
        transcript.committed(
            &json!({"type":"assistant/message","data":{"turn":1,"step":1,"message":{"content":[
                {"type":"tool-call","id":"read-1","name":"read","arguments":SETTLED}
            ]}}}),
        );
        assert!(matches!(transcript.rows.as_slice(), [Row::Tool(row)]
            if row.state == ToolState::Waiting && row.open && row.arguments == SETTLED));
        transcript.committed(&json!({"type":"tool/call","data":{"turn":1,"step":1,"callId":"read-1","name":"read","arguments":SETTLED}}));
        assert!(matches!(transcript.rows.as_slice(), [Row::Tool(row)]
            if row.state == ToolState::Running && row.open && row.arguments == SETTLED));
        transcript.committed(&json!({"type":"tool/result","data":{"turn":1,"step":1,"message":{"toolCallId":"read-1","content":[{"type":"text","text":"content"}]}}}));
        assert!(matches!(transcript.rows.as_slice(), [Row::Tool(row)]
            if row.state == ToolState::Succeeded && row.open
                && row.output.as_ref().is_some_and(|output| output.text == "content")));
    }
}
