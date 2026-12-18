use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
#[cfg(test)]
use std::path::Path;
#[cfg(test)]
use std::sync::Arc;

use dshr_agent_core::{
    AssistantDelta, ModelDelta, SessionHistory, TextKind, ToolArguments, TurnOutlineEntry,
};
use gpui::{AnyElement, App, Div, Entity, IntoElement, div, prelude::*, px};
use rok_ui::prelude::{ActiveTheme, Button, IconName};
use serde_json::{Value, json};

use crate::file_preview::{FeedbackRating, FilePreview};
use crate::ui_preferences::{TranscriptView, UiPreferences};

use super::{
    Conversation, Message, MessageAttachment, MessageRole,
    markdown_view::Markdown,
    react_tool_cards::{self, CardSource},
    session_plugins::SessionResourceTarget,
    session_subagents::{self, SubagentActivation, SubagentEntry},
};

#[cfg(test)]
use super::{
    session_file_diff::FileChange,
    session_terminal::{ShellCommand, TerminalResult},
    session_web::{WebResult, WebTool},
};
#[cfg(test)]
use crate::file_preview::FileToolPreview;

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
        | "tool-workflow/run-start"
        | "tool-workflow/agent-start"
        | "tool-workflow/agent-end"
        | "tool-workflow/run-end"
        | "step/end"
        | "turn/end" => Some(event.clone()),
        _ => None,
    }
}

pub(super) fn goal_command_run(event: &Value) -> Option<u64> {
    event["seq"].as_u64().filter(|_| {
        event["type"] == "command/run"
            && event["data"]["name"] == "goal"
            && event["data"]["commandId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
    })
}

#[derive(Default)]
pub(super) struct TranscriptRows {
    rows: Vec<Row>,
    display: Vec<DisplayRow>,
    process_disclosure: HashMap<u64, bool>,
    pub(super) stats: dshr_agent_core::SessionStats,
    pub(super) outline: dshr_agent_core::TurnOutline,
    turn_anchors: Vec<usize>,
    live: Option<LiveAssistant>,
    tools: HashMap<ToolKey, usize>,
    running_tools: HashSet<ToolKey>,
    ptc_roots: HashMap<String, (usize, u64)>,
    active_retry: Option<usize>,
    deliveries: Option<(u64, Vec<PresentedFile>)>,
    schedule_calls: HashMap<ToolKey, Value>,
    schedule_results: HashMap<u64, Vec<Value>>,
    submitted_plans: HashMap<u64, Vec<Value>>,
    has_deliverables: bool,
    has_message_content: bool,
    subagents: Vec<SubagentEntry>,
    team_enabled: Option<bool>,
    team_tasks: BTreeMap<String, Value>,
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
    GoalCommandInput {
        seq: u64,
        event: Value,
    },
    TurnAnchor,
    Reasoning {
        hosted_id: u64,
        hosted_revision: u64,
        text: String,
        markdown: Markdown,
        running: bool,
        open: bool,
    },
    Tool(ToolRow),
    Retry(ModelRetryRow),
    TurnFailure {
        seq: u64,
        failure: ModelFailure,
    },
    WorkflowRun(WorkflowRun),
    Deliverables {
        turn: u64,
        files: Vec<PresentedFile>,
    },
    ScheduleCreated {
        turn: u64,
        end_seq: u64,
        events: Vec<Value>,
    },
    SubmittedPlans {
        turn: u64,
        end_seq: u64,
        events: Vec<Value>,
    },
    WorkspaceReview {
        seq: u64,
        turn: u64,
    },
}

pub(super) struct WorkflowRun {
    id: String,
    pub(super) anchor: u64,
    pub(super) events: Vec<Value>,
    pub(super) revision: u64,
}

impl WorkflowRun {
    pub(super) fn member_ids(&self) -> impl Iterator<Item = &str> {
        let finished: HashSet<_> = self
            .events
            .iter()
            .filter(|event| event["type"] == "tool-workflow/agent-end")
            .filter_map(|event| event["data"]["seq"].as_u64())
            .collect();
        self.events
            .iter()
            .filter(|event| event["type"] == "tool-workflow/agent-start")
            .filter(move |event| {
                event["data"]["seq"]
                    .as_u64()
                    .is_some_and(|seq| !finished.contains(&seq))
            })
            .filter_map(|event| event["data"]["childId"].as_str())
    }

    pub(super) fn is_ended(&self) -> bool {
        self.events
            .last()
            .is_some_and(|event| event["type"] == "tool-workflow/run-end")
    }
}

impl TranscriptRows {
    pub(super) fn has_hosted_content(&self) -> bool {
        self.has_message_content
            || self.has_deliverables
            || !self.tools.is_empty()
            || self
                .rows
                .iter()
                .any(|row| matches!(row, Row::WorkflowRun(_) | Row::SubmittedPlans { .. }))
            || self
                .live
                .as_ref()
                .is_some_and(|live| !live.blocks.is_empty())
    }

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
        ReplaceRows {
            range: first..old_end,
            count: self.display.len() - first,
        }
    }

    pub(super) fn has_current_turn_output(&self) -> bool {
        let start = self.turn_anchors.last().copied().unwrap_or(0);
        self.rows[start..].iter().any(|row| match row {
            Row::Message(message) => message.role == MessageRole::Assistant,
            Row::Reasoning { .. }
            | Row::Tool(_)
            | Row::Retry(_)
            | Row::TurnFailure { .. }
            | Row::WorkflowRun(_) => true,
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
    pub(super) turn: u64,
    first_row: usize,
    pub(super) copy_text: Option<String>,
    pub(super) fork_at: Option<u64>,
}

pub(super) struct PresentedFile {
    pub(super) file: FilePreview,
    description: Option<String>,
    seq: u64,
    index: usize,
}

impl PresentedFile {
    pub(super) fn has_coordinates(&self, seq: u64, index: usize) -> bool {
        self.seq == seq && self.index == index
    }

    pub(super) fn hosted(&self) -> Value {
        let mut file = json!({"path":self.file.path, "seq":self.seq, "index":self.index});
        if let Some(description) = &self.description {
            file["description"] = description.clone().into();
        }
        file
    }
}

#[derive(serde::Serialize)]
pub(super) struct ModelFailure {
    pub(super) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetryState {
    Waiting,
    Started,
    Cancelled,
}

pub(super) struct ModelRetryRow {
    turn: u64,
    step: u64,
    id: String,
    attempt: u64,
    maximum: Option<u64>,
    mode: String,
    delay_ms: f64,
    seq: u64,
    hosted_revision: u64,
    state: RetryState,
    failure: ModelFailure,
}

impl ModelRetryRow {
    fn scheduled(event: &Value) -> Option<Self> {
        let data = &event["data"];
        let id = data["retryId"].as_str()?.to_owned();
        let delay_ms = data["delayMs"].as_f64()?;
        if delay_ms < 0.0 {
            return None;
        }
        let attempt = data["retry"].as_u64()?;
        let maximum = data["maxRetries"].as_u64();
        Some(Self {
            turn: data["turn"].as_u64()?,
            step: data["step"].as_u64()?,
            id,
            attempt,
            maximum,
            mode: data["mode"]
                .as_str()
                .unwrap_or(if maximum.is_some() {
                    "normal"
                } else {
                    "overload"
                })
                .to_owned(),
            delay_ms,
            seq: event["seq"].as_u64().unwrap_or(attempt),
            hosted_revision: next_hosted_revision(),
            state: RetryState::Waiting,
            failure: ModelFailure::from_event(&data["failure"])?,
        })
    }

    fn hosted_key(&self) -> String {
        format!("retry:{}:{}:{}", self.turn, self.step, self.id)
    }

    fn hosted_node(&self) -> Value {
        let state = match self.state {
            RetryState::Waiting => "scheduled",
            RetryState::Started => "started",
            RetryState::Cancelled => "cancelled",
        };
        json!({"kind":"model-retry", "data":{"current":{
            "seq":self.seq, "retry":self.attempt, "mode":self.mode,
            "maxRetries":self.maximum, "delayMs":self.delay_ms,
            "retryState":state, "failure":self.failure,
        }}})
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
    pub(super) id: String,
    name: String,
    arguments: String,
    state: ToolState,
    pub(super) hosted_revision: u64,
    hosted_result: Option<HostedResult>,
    #[cfg(test)]
    error: Option<String>,
    #[cfg(test)]
    output: Option<Box<Message>>,
    #[cfg(test)]
    web_result: Option<Box<WebResult>>,
    #[cfg(test)]
    terminal_result: Option<Box<TerminalResult>>,
    #[cfg(test)]
    file_preview: Option<FileToolPreview>,
    subagent: Option<SubagentActivation>,
    #[cfg(test)]
    file_change: Option<Arc<FileChange>>,
    #[cfg(test)]
    inspect_details: bool,
    #[cfg(test)]
    open: bool,
    subcalls: Option<Box<ToolSubcalls>>,
}

struct HostedResult {
    seq: Option<u64>,
    content: Value,
    meta: Value,
    error: Option<Value>,
}

fn next_hosted_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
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
    fn dispatch(&mut self, root: &str, event: &Value) -> Option<()> {
        let data = &event["data"];
        let started = event["type"] == "tool/ptc-dispatch-start";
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
            call.row.finish(event, data);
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
            row.finish(event, data);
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
    pub(super) fn has_file_target(&self, workspace: &std::path::Path, target: &str) -> bool {
        use std::path::Path;
        fn recorded_path(value: &Value, matches: &impl Fn(&str) -> bool) -> bool {
            match value {
                Value::Object(entries) => entries.iter().any(|(key, value)| {
                    (matches!(
                        key.as_str(),
                        "path" | "file_path" | "filePath" | "absolutePath" | "input"
                    ) && value.as_str().is_some_and(matches))
                        || recorded_path(value, matches)
                }),
                Value::Array(items) => items.iter().any(|item| recorded_path(item, matches)),
                _ => false,
            }
        }
        let matches = |path: &str| {
            path == target || workspace.join(path) == workspace.join(Path::new(target))
        };
        serde_json::from_str(&self.arguments).is_ok_and(|args| recorded_path(&args, &matches))
            || self
                .hosted_result
                .as_ref()
                .is_some_and(|result| recorded_path(&result.meta, &matches))
            || self.subcalls.as_ref().is_some_and(|tree| {
                tree.calls
                    .iter()
                    .any(|call| call.row.has_file_target(workspace, target))
            })
    }

    pub(super) fn image_attachment(&self, id: &str) -> Option<MessageAttachment> {
        fn own_image(row: &ToolRow, id: &str) -> Option<MessageAttachment> {
            row.hosted_result
                .as_ref()?
                .content
                .as_array()?
                .iter()
                .find_map(|block| {
                    (block["type"] == "image"
                        && block["attachment"]["attachmentId"].as_str() == Some(id))
                    .then(|| MessageAttachment::from_wire(block))
                    .flatten()
                })
        }
        own_image(self, id).or_else(|| {
            self.subcalls
                .as_ref()?
                .calls
                .iter()
                .find_map(|call| own_image(&call.row, id))
        })
    }

    fn new(id: String, name: String, arguments: String) -> Self {
        Self {
            id,
            name,
            arguments,
            state: ToolState::Waiting,
            hosted_revision: next_hosted_revision(),
            hosted_result: None,
            #[cfg(test)]
            error: None,
            #[cfg(test)]
            output: None,
            #[cfg(test)]
            web_result: None,
            #[cfg(test)]
            terminal_result: None,
            #[cfg(test)]
            file_preview: None,
            subagent: None,
            #[cfg(test)]
            file_change: None,
            #[cfg(test)]
            inspect_details: false,
            #[cfg(test)]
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

    fn finish(&mut self, event: &Value, message: &Value) {
        let data = &event["data"];
        self.hosted_revision = next_hosted_revision();
        self.hosted_result = Some(HostedResult {
            seq: event["seq"].as_u64(),
            content: message
                .get("content")
                .filter(|content| content.is_array())
                .cloned()
                .unwrap_or_else(|| json!([])),
            meta: data["meta"].clone(),
            error: data.get("error").filter(|error| error.is_object()).cloned(),
        });
        let error = data["error"]["code"].as_str();
        self.state = match error {
            Some("TOOL_NOT_STARTED") => ToolState::NotStarted,
            Some("TOOL_OUTCOME_UNKNOWN") => ToolState::Unknown,
            _ if message["isError"] == true
                || error.is_some()
                || data["meta"]["stopped"] == true =>
            {
                ToolState::Failed
            }
            _ => ToolState::Succeeded,
        };
        self.subagent = (self.state == ToolState::Succeeded
            && session_subagents::tool_label(&self.name).is_some())
        .then(|| SubagentActivation::recorded(data, message))
        .flatten();
        #[cfg(test)]
        self.capture_native_fixture(data, message, error);
    }

    #[cfg(test)]
    fn capture_native_fixture(&mut self, data: &Value, message: &Value, error: Option<&str>) {
        self.error = error.map(str::to_owned);
        self.output = Message::from_wire(MessageRole::Assistant, message).map(Box::new);
        self.web_result = None;
        self.terminal_result = None;
        self.file_preview = None;
        self.file_change = None;
        if self.state != ToolState::Succeeded {
            return;
        }
        let nested = data.get("parentCallId").is_some();
        self.file_preview = FilePreview::tool(&self.name, &self.arguments, &data["meta"], nested);
        if let Some(command) = ShellCommand::parse(&self.name, &self.arguments) {
            self.terminal_result =
                TerminalResult::parse(&command, message, &data["meta"]).map(Box::new);
        }
        if !nested {
            self.file_change =
                FileChange::result(&self.name, &self.arguments, &data["meta"]).map(Arc::new);
            if let Some(tool) = WebTool::from_name(&self.name) {
                self.web_result = tool.result(&self.arguments, &data["meta"]).map(Box::new);
            }
        }
    }

    pub(super) fn hosted_block(&self, parent: Option<&str>) -> Value {
        self.hosted_tree(parent, true)
    }

    fn hosted_tree(&self, parent: Option<&str>, results: bool) -> Value {
        let children: Vec<_> = self
            .subcalls
            .as_ref()
            .map(|tree| {
                tree.roots
                    .iter()
                    .map(|&index| tree.hosted_branch(index, &self.id, results))
                    .collect()
            })
            .unwrap_or_default();
        self.hosted_block_with_children(parent, children, results)
    }

    fn hosted_block_with_children(
        &self,
        parent: Option<&str>,
        children: Vec<Value>,
        results: bool,
    ) -> Value {
        let mut block = json!({"callId":self.id, "name":self.name, "argsRaw":self.arguments,
            "time":self.hosted_revision, "subCalls":children});
        if let Some(parent) = parent {
            block["parentCallId"] = parent.into();
        }
        match self.state {
            ToolState::Preparing => block["phase"] = "preparing".into(),
            ToolState::Waiting | ToolState::Running => block["phase"] = "start".into(),
            state => {
                block["kind"] = "tool-result".into();
                // The stock process summary counts every non-null settled call as completed work.
                block["call"] = if results || state == ToolState::Succeeded {
                    json!({"name":self.name,"argsRaw":self.arguments})
                } else {
                    Value::Null
                };
                if !results {
                    return block;
                }
                block["isError"] = (state != ToolState::Succeeded).into();
                block["content"] = self
                    .hosted_result
                    .as_ref()
                    .map_or_else(|| json!([]), |result| result.content.clone());
                if let Some(result) = &self.hosted_result {
                    if let Some(seq) = result.seq {
                        block["seq"] = seq.into();
                    }
                    block["meta"] = result.meta.clone();
                    if let Some(error) = &result.error {
                        block["error"] = error.clone();
                    }
                }
                if matches!(state, ToolState::NotStarted | ToolState::Unknown) {
                    let text = if state == ToolState::NotStarted {
                        "未执行"
                    } else {
                        "执行结果未知"
                    };
                    if block["content"].as_array().is_some_and(Vec::is_empty) {
                        block["content"] = json!([{"type":"text","text":text}]);
                    }
                    if block.get("error").is_none() {
                        block["error"] = json!({"name":"Interrupted", "code":"interrupted"});
                    }
                }
            }
        }
        block
    }

    pub(super) fn hosted_child<'a>(&self, view: &'a Conversation) -> Option<&'a str> {
        self.subagent
            .as_ref()?
            .child(view.messages.subagents())
            .map(|child| child.id.as_str())
    }
}

impl ToolSubcalls {
    fn hosted_branch(&self, index: usize, parent: &str, results: bool) -> Value {
        let branch = &self.calls[index];
        let children = branch
            .children
            .iter()
            .map(|&index| self.hosted_branch(index, &branch.row.id, results))
            .collect();
        branch
            .row
            .hosted_block_with_children(Some(parent), children, results)
    }
}

impl TranscriptRows {
    pub(super) fn apply_outline(
        &mut self,
        event: dshr_agent_core::TurnOutlineEvent,
    ) -> Option<ReplaceRows> {
        let count = self.outline.entries().len();
        let active = self.outline.active_turn();
        let old_len = self.len();
        self.outline.apply(event);
        if self.outline.entries().len() > count {
            self.insert_turn_anchor();
            let start = self
                .turn_anchors
                .iter()
                .rev()
                .nth(1)
                .copied()
                .unwrap_or(old_len);
            return Some(ReplaceRows {
                range: start..old_len,
                count: self.len() - start,
            });
        }
        if active.is_some() && self.outline.active_turn().is_none() {
            let start = *self.turn_anchors.last()?;
            return Some(ReplaceRows {
                range: start..old_len,
                count: old_len - start,
            });
        }
        None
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

    pub(super) fn hosted_team_board(&self) -> Value {
        json!({"enabled":self.has_team_board(), "tasks":self.team_tasks.values().collect::<Vec<_>>()})
    }

    pub(super) fn set_team_enabled(&mut self, enabled: bool) {
        self.team_enabled = Some(enabled);
    }

    pub(super) fn team_enabled(&self, default: bool) -> bool {
        self.team_enabled
            .unwrap_or(!self.team_tasks.is_empty() || default)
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
                self.team_tasks.insert(id.to_owned(), task.clone());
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
    pub(super) fn ends_with_failure(&self, through: Option<u64>, message: &str) -> bool {
        matches!(self.rows.last(), Some(Row::TurnFailure { seq, failure })
            if Some(*seq) == through && failure.message == message)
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

    fn last_streaming_block(&self) -> Option<usize> {
        let live = self.live.as_ref()?;
        Some(live.anchor + live.blocks.len().checked_sub(1)?)
    }

    fn schedule_retry(&mut self, event: &Value) -> Option<ReplaceRows> {
        let retry = ModelRetryRow::scheduled(event)?;
        if let Some(index) = self.active_retry
            && let Row::Retry(previous) = &mut self.rows[index]
            && (previous.turn, previous.step, &previous.id) == (retry.turn, retry.step, &retry.id)
        {
            if retry.attempt <= previous.attempt {
                return None;
            }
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
            retry.hosted_revision = next_hosted_revision();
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
        if retry.state == RetryState::Waiting {
            retry.state = RetryState::Cancelled;
            retry.hosted_revision = next_hosted_revision();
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
            Some("command/run") => {
                let Some(seq) = goal_command_run(event) else {
                    return Vec::new();
                };
                self.has_message_content = true;
                vec![self.push_row(Row::GoalCommandInput {
                    seq,
                    event: event.clone(),
                })]
            }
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
                self.presented(event);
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
            Some("llm/retry") => self.schedule_retry(event).into_iter().collect(),
            Some("llm/retry-started") => self.start_retry(data).into_iter().collect(),
            Some(
                "tool-workflow/run-start"
                | "tool-workflow/agent-start"
                | "tool-workflow/agent-end"
                | "tool-workflow/run-end",
            ) => self.workflow_event(event).into_iter().collect(),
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
                    let seq = event["seq"].as_u64().unwrap_or_else(next_hosted_revision);
                    changes.push(self.push_row(Row::TurnFailure { seq, failure }));
                }
                if turn_end
                    && let Some((turn, files)) = self.deliveries.take()
                    && data["turn"] == turn
                    && data["reason"]["kind"] == "completed"
                {
                    self.has_deliverables = true;
                    changes.push(self.push_row(Row::Deliverables { turn, files }));
                }
                if turn_end && let Some(turn) = data["turn"].as_u64() {
                    self.schedule_calls.retain(|key, _| key.turn > turn);
                    let schedule = self.schedule_results.remove(&turn);
                    let plans = self.submitted_plans.remove(&turn);
                    if let Some(end_seq) = event["seq"].as_u64() {
                        if let Some(events) = schedule {
                            changes.push(self.push_row(Row::ScheduleCreated {
                                turn,
                                end_seq,
                                events,
                            }));
                        }
                        if let Some(events) = plans {
                            changes.push(self.push_row(Row::SubmittedPlans {
                                turn,
                                end_seq,
                                events,
                            }));
                        }
                    }
                }
                changes
            }
            _ => vec![],
        }
    }

    fn presented(&mut self, event: &Value) {
        let data = &event["data"];
        let seq = event["seq"].as_u64().unwrap_or_default();
        let (Some(turn), Some(files)) = (data["turn"].as_u64(), data["files"].as_array()) else {
            return;
        };
        if turn == 0 || !data["callId"].as_str().is_some_and(|id| !id.is_empty()) {
            return;
        }
        let parsed = files.iter().enumerate().filter_map(|(index, value)| {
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
                seq,
                index,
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
        if message.role == MessageRole::User {
            self.has_message_content |= message.job_notice.is_none()
                && (!message.text.is_empty() || !message.attachments.is_empty());
            if let Some(reply) = &mut self.pending_reply {
                reply.branchable = false;
            }
        }
        self.push_row(Row::Message(message))
    }

    fn workflow_event(&mut self, event: &Value) -> Option<ReplaceRows> {
        let id = event["data"]["runId"].as_str()?;
        let seq = event["seq"].as_u64()?;
        if id.is_empty() {
            return None;
        }
        let existing = self
            .rows
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(index, row)| match row {
                Row::WorkflowRun(run) if run.id == id => Some((index, run)),
                _ => None,
            });
        if event["type"] == "tool-workflow/run-start" {
            return existing.is_none().then(|| {
                self.push_row(Row::WorkflowRun(WorkflowRun {
                    id: id.to_owned(),
                    anchor: seq,
                    events: vec![event.clone()],
                    revision: seq,
                }))
            });
        }
        let (index, run) = existing?;
        if seq <= run.revision || run.is_ended() {
            return None;
        }
        run.events.push(event.clone());
        run.revision = seq;
        Some(ReplaceRows::one(index))
    }

    pub(super) fn set_session_references(&mut self, labels: Vec<String>) -> Option<ReplaceRows> {
        let index = self.len().checked_sub(1)?;
        let Row::Message(message) = self.rows.get_mut(index)? else {
            return None;
        };
        if message.role != MessageRole::User || message.session_references == labels {
            return None;
        }
        message.session_references = labels;
        message.hosted_text_id = super::next_hosted_text_id();
        Some(ReplaceRows {
            range: index..index + 1,
            count: 1,
        })
    }

    pub(super) fn record_skill_name(&mut self, messages: &[u64], name: &str) -> Vec<ReplaceRows> {
        let Some(first) = messages.first() else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        for (index, row) in self.rows.iter_mut().enumerate().rev() {
            let Row::Message(message) = row else { continue };
            let Some(seq) = message.skill_message_seq else {
                continue;
            };
            if seq < *first {
                break;
            }
            if messages.binary_search(&seq).is_ok()
                && !message.skill_names.iter().any(|skill| skill == name)
            {
                message.skill_names.push(name.to_owned());
                message.hosted_text_revision += 1;
                changes.push(ReplaceRows::one(index));
            }
        }
        changes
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
            #[cfg(test)]
            Row::Tool(tool) => &mut tool.open,
            #[cfg(not(test))]
            Row::Tool(_) => return None,
            Row::Message(_)
            | Row::GoalCommandInput { .. }
            | Row::TurnAnchor
            | Row::Retry(_)
            | Row::TurnFailure { .. }
            | Row::WorkflowRun(_)
            | Row::Deliverables { .. }
            | Row::ScheduleCreated { .. }
            | Row::SubmittedPlans { .. }
            | Row::WorkspaceReview { .. } => {
                return None;
            }
        };
        *open = !*open;
        Some(ReplaceRows::one(index))
    }

    #[cfg(test)]
    fn toggle_subcall(&mut self, index: usize, subcall: usize) -> Option<ReplaceRows> {
        let row = self.tool_row_mut(index, Some(subcall))?;
        row.open = !row.open;
        Some(ReplaceRows::one(index))
    }

    #[cfg(test)]
    fn toggle_tool_details(&mut self, index: usize, subcall: Option<usize>) -> Option<ReplaceRows> {
        let row = self.tool_row_mut(index, subcall)?;
        if row.terminal_result.is_none() && row.file_change.is_none() {
            return None;
        }
        row.inspect_details = !row.inspect_details;
        Some(ReplaceRows::one(index))
    }

    #[cfg(test)]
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
                        message.hosted_text_revision += 1;
                    }
                    (
                        Row::Reasoning {
                            text,
                            markdown,
                            hosted_revision,
                            ..
                        },
                        DeltaKind::Text(TextKind::Reasoning),
                    ) => {
                        text.push_str(&delta.text);
                        markdown.clear();
                        *hosted_revision += 1;
                    }
                    (Row::Tool(tool), DeltaKind::Tool { id, name, complete }) if tool.id == id => {
                        tool.hosted_revision = next_hosted_revision();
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
                        hosted_id: super::next_hosted_text_id(),
                        hosted_revision: 0,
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
        let mut live_reasoning = self.rows[start..old_end]
            .iter()
            .filter_map(|row| match row {
                Row::Reasoning {
                    hosted_id,
                    hosted_revision,
                    open,
                    ..
                } => Some((*hosted_id, *hosted_revision + 1, *open)),
                _ => None,
            });
        let mut live_text = self.rows[start..old_end]
            .iter()
            .filter_map(|row| match row {
                Row::Message(message) => {
                    Some((message.hosted_text_id, message.hosted_text_revision + 1))
                }
                _ => None,
            });
        #[cfg(test)]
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
                        self.has_message_content = true;
                        let mut message = Message::assistant(text.into());
                        if let Some((id, revision)) = live_text.next() {
                            message.hosted_text_id = id;
                            message.hosted_text_revision = revision;
                        }
                        rows.push(Row::Message(message));
                    }
                }
                Some("reasoning") => {
                    let (hosted_id, hosted_revision, open) = live_reasoning
                        .next()
                        .unwrap_or_else(|| (super::next_hosted_text_id(), 0, false));
                    if let Some(text) = block["text"]
                        .as_str()
                        .filter(|text| !reasoning_text(text).trim().is_empty())
                    {
                        self.has_message_content = true;
                        rows.push(Row::Reasoning {
                            hosted_id,
                            hosted_revision,
                            text: text.into(),
                            markdown: Markdown::default(),
                            running: false,
                            open,
                        });
                    }
                }
                Some("tool-call") => {
                    if let Some(key) = ToolKey::new(event, &block["id"]) {
                        let tool = ToolRow::from_started(&key.id, block);
                        #[cfg(test)]
                        let tool = ToolRow {
                            open: open_tools.contains(key.id.as_str()),
                            ..tool
                        };
                        self.tools.insert(key.clone(), start + rows.len());
                        self.running_tools.insert(key);
                        rows.push(Row::Tool(tool));
                    }
                }
                Some("file" | "image") => {
                    if let Some(attachment) = MessageAttachment::from_wire(block) {
                        self.has_message_content |=
                            matches!(attachment, MessageAttachment::Image { .. });
                        let mut message = Message::assistant(String::new());
                        message.attachments.push(attachment);
                        rows.push(Row::Message(message));
                    }
                }
                _ => (),
            }
        }
        if event["data"]["interrupted"] == true
            && let Some(message) = rows.iter_mut().rev().find_map(|row| match row {
                Row::Message(message) if !message.text.is_empty() => Some(message),
                _ => None,
            })
        {
            message.interrupted = true;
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
        let first_row = reply.rows.start;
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
            turn: reply.turn,
            first_row,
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
        self.record_schedule_call(&key, event);
        self.record_submitted_plan(key.turn, event);
        let (id, turn) = (key.id.clone(), key.turn);
        let change = self.update_started(key, &event["data"]);
        self.ptc_roots.insert(id, (change.range.start, turn));
        Some(change)
    }

    fn update_started(&mut self, key: ToolKey, data: &Value) -> ReplaceRows {
        let mut details = ToolRow::from_started(&key.id, data);
        details.state = ToolState::Running;
        self.running_tools.insert(key.clone());
        if let Some(&index) = self.tools.get(&key) {
            if let Row::Tool(row) = &mut self.rows[index] {
                #[cfg(test)]
                {
                    details.open = row.open;
                }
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
        if event["surfaceOp"] == "append"
            && data["message"]["isError"] != true
            && let Some(call) = self.schedule_calls.get(&key)
        {
            self.schedule_results
                .entry(key.turn)
                .or_default()
                .extend([call.clone(), event.clone()]);
        }
        self.running_tools.remove(&key);
        if let Some(&index) = self.tools.get(&key) {
            if let Row::Tool(row) = &mut self.rows[index] {
                row.finish(event, &data["message"]);
            }
            Some(ReplaceRows::one(index))
        } else {
            let mut row = ToolRow::new(key.id.clone(), "工具".into(), String::new());
            row.finish(event, &data["message"]);
            Some(self.push_tool(key, row))
        }
    }

    fn record_schedule_call(&mut self, key: &ToolKey, event: &Value) {
        if event["data"]["name"] == "schedule_create" {
            self.schedule_calls.insert(key.clone(), event.clone());
        }
    }

    fn record_submitted_plan(&mut self, turn: u64, event: &Value) {
        if event["data"]["name"] == "exit_plan_mode" {
            self.submitted_plans
                .entry(turn)
                .or_default()
                .push(event.clone());
        }
    }

    fn ptc_dispatch(&mut self, event: &Value) -> Option<ReplaceRows> {
        let root_id = event["data"]["rootCallId"].as_str()?;
        let &(index, turn) = self.ptc_roots.get(root_id)?;
        self.record_submitted_plan(turn, event);
        self.attach_subcall(index, event)?;
        Some(ReplaceRows::one(index))
    }

    fn attach_subcall(&mut self, index: usize, event: &Value) -> Option<()> {
        let Row::Tool(tool) = self.rows.get_mut(index)? else {
            return None;
        };
        let applied = tool
            .subcalls
            .get_or_insert_with(Default::default)
            .dispatch(&tool.id, event);
        if applied.is_some() {
            tool.hosted_revision = next_hosted_revision();
        }
        applied
    }

    fn settle_subcalls(&mut self) -> Vec<ReplaceRows> {
        self.ptc_roots
            .drain()
            .filter_map(|(_, (index, _))| {
                let Row::Tool(tool) = self.rows.get_mut(index)? else {
                    return None;
                };
                tool.subcalls.as_mut()?.settle().then(|| {
                    tool.hosted_revision = next_hosted_revision();
                    ReplaceRows::one(index)
                })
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
                tool.hosted_revision = next_hosted_revision();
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
            PlanDispatch { turn: u64, event: &'a Value },
            Turn,
        }
        let root_turns: HashMap<_, _> = history
            .tool_calls
            .iter()
            .filter_map(|event| Some((event["seq"].as_u64()?, event["data"]["turn"].as_u64()?)))
            .collect();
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
                .chain(history.goal_command_runs.iter().filter_map(|event| {
                    Some((goal_command_run(event)?, SavedRow::Activity(event)))
                }))
                .chain(
                    history
                        .model_activity
                        .iter()
                        .chain(&history.workflow_events)
                        .filter_map(|event| {
                            Some((event["seq"].as_u64()?, SavedRow::Activity(event)))
                        }),
                )
                .chain(
                    history.tool_calls.iter().filter_map(|event| {
                        Some((event["seq"].as_u64()?, SavedRow::ToolCall(event)))
                    }),
                )
                .chain(history.tool_subcalls.iter().filter_map(|subcall| {
                    let event = &subcall.event;
                    if event["data"]["name"] != "exit_plan_mode" {
                        return None;
                    }
                    let turn = *root_turns.get(&subcall.root_dispatch_seq)?;
                    Some((
                        event["seq"].as_u64()?,
                        SavedRow::PlanDispatch { turn, event },
                    ))
                }))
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
                    if let Some(key) = ToolKey::new(event, &event["data"]["callId"]) {
                        transcript.record_schedule_call(&key, event);
                        transcript.record_submitted_plan(key.turn, event);
                    }
                    continue;
                }
                SavedRow::PlanDispatch { turn, event } => {
                    transcript.record_submitted_plan(turn, event);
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
                    let evidence = event["seq"]
                        .as_u64()
                        .and_then(|seq| history.job_notices.get(&seq));
                    if let Some(mut message) = Message::visible_user(event, evidence) {
                        if let Some(names) = message
                            .skill_message_seq
                            .and_then(|seq| history.skill_names_by_message.get(&seq))
                        {
                            message.skill_names.clone_from(names);
                        }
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

pub(super) fn reasoning_text(raw: &str) -> &str {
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

impl Row {
    fn is_process_activity(&self) -> bool {
        matches!(
            self,
            Self::Reasoning { .. } | Self::Tool(_) | Self::Retry(_)
        )
    }

    fn process_member_key(&self) -> Option<String> {
        match self {
            Self::Reasoning { hosted_id, .. } => Some(format!("reasoning:{hosted_id}")),
            Self::Tool(tool) => Some(format!("tool:{}", tool.id)),
            Self::Retry(retry) => Some(retry.hosted_key()),
            _ => None,
        }
    }

    fn hosted_process_member(
        &self,
        index: usize,
        active_reasoning: Option<usize>,
    ) -> Option<Value> {
        let key = self.process_member_key()?;
        let slot = format!("{index}/{key}");
        match self {
            Self::Reasoning { text, running, .. } if !reasoning_text(text).trim().is_empty() => {
                Some(
                    json!({"key":key, "slot":slot, "reasoning":reasoning_text(text),
                    "running":*running && active_reasoning == Some(index)}),
                )
            }
            Self::Tool(tool) => {
                Some(json!({"key":key, "slot":slot, "block":tool.hosted_tree(None, false)}))
            }
            Self::Retry(_) => Some(json!({"key":key, "slot":slot})),
            _ => None,
        }
    }

    pub(super) fn render_activity(
        &self,
        index: usize,
        entity: &Entity<Conversation>,
        font_size: f32,
        cx: &App,
    ) -> Option<AnyElement> {
        let activity = match self {
            Self::Message(_) => return None,
            Self::GoalCommandInput { seq, event } => {
                return Some(react_tool_cards::render_card(
                    CardSource::GoalCommandInput { seq: *seq, event },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::TurnAnchor => return Some(div().h(px(6.)).into_any_element()),
            Self::WorkspaceReview { seq, turn } => {
                return Some(react_tool_cards::render_card(
                    CardSource::WorkspaceReview {
                        seq: *seq,
                        turn: *turn,
                    },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::Deliverables { turn, files } => {
                return Some(super::react_tool_cards::render_card(
                    super::react_tool_cards::CardSource::Deliverables { turn: *turn, files },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::ScheduleCreated {
                turn,
                end_seq,
                events,
            } => {
                return Some(react_tool_cards::render_card(
                    CardSource::ScheduleCreated {
                        turn: *turn,
                        end_seq: *end_seq,
                        events,
                    },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::SubmittedPlans {
                turn,
                end_seq,
                events,
            } => {
                return Some(react_tool_cards::render_card(
                    CardSource::SubmittedPlans {
                        turn: *turn,
                        end_seq: *end_seq,
                        events,
                    },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::WorkflowRun(run) => {
                return Some(react_tool_cards::render_card(
                    CardSource::WorkflowRun(run),
                    index,
                    entity,
                    cx,
                ));
            }
            Self::Tool(tool) => {
                return Some(super::react_tool_cards::render_card(
                    super::react_tool_cards::CardSource::Tool(tool),
                    index,
                    entity,
                    cx,
                ));
            }
            Self::Retry(retry) => {
                return Some(react_tool_cards::render_card(
                    CardSource::ModelStatus {
                        key: retry.hosted_key(),
                        revision: retry.hosted_revision,
                        node: retry.hosted_node(),
                    },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::TurnFailure { seq, failure } => {
                return Some(react_tool_cards::render_card(
                    CardSource::ModelStatus {
                        key: format!("turn-error:{seq}"),
                        revision: *seq,
                        node: json!({"kind":"turn-error", "data":failure}),
                    },
                    index,
                    entity,
                    cx,
                ));
            }
            Self::Reasoning {
                hosted_id,
                hosted_revision,
                text,
                markdown,
                running,
                open,
            } => {
                let visible = reasoning_text(text);
                if visible.trim().is_empty() {
                    return Some(div().into_any_element());
                }
                if let Some(card) = super::react_tool_cards::render_message_text(
                    super::react_tool_cards::CardSource::Assistant {
                        id: *hosted_id,
                        revision: *hosted_revision,
                        text,
                        reasoning: true,
                        running: *running
                            && entity.read(cx).messages.last_streaming_block() == Some(index),
                        interrupted: false,
                    },
                    index,
                    None,
                    entity,
                    cx,
                ) {
                    return Some(card);
                }
                let preview: String = visible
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
                            visible,
                            index,
                            (font_size - 1.).max(12.),
                            SessionResourceTarget::new(entity, cx),
                            *running,
                            Some(entity),
                            cx,
                        ))
                });
                ActivityCard {
                    label: label.to_owned(),
                    preview,
                    open: *open,
                    body,
                }
            }
        };
        Some(activity.render(index, entity, cx).into_any_element())
    }
}

impl TranscriptRows {
    fn process_window(&self, row: usize) -> Option<(&TurnOutlineEntry, Range<usize>)> {
        let index = self.turn_index_at(row)?;
        let turn = self.outline.entries().get(index)?;
        let end = self
            .turn_anchors
            .get(index + 1)
            .copied()
            .unwrap_or(self.len());
        Some((turn, self.turn_anchors[index]..end))
    }

    fn process_can_fold(
        &self,
        turn: &TurnOutlineEntry,
        rows: &Range<usize>,
        preferences: UiPreferences,
    ) -> bool {
        preferences.transcript_view != TranscriptView::Verbose
            && turn.ending.as_ref().is_some_and(|ending| {
                !matches!(ending.reason.as_str(), "aborted" | "interrupted" | "error")
            })
            && !self.rows[rows.clone()]
                .iter()
                .skip_while(|row| {
                    !row.is_process_activity()
                        && !matches!(row, Row::Message(message) if message.role == MessageRole::Assistant)
                })
                .any(|row| matches!(row, Row::Message(message) if message.role == MessageRole::User))
    }

    fn process_open(&self, turn: u64, preferences: UiPreferences) -> bool {
        self.process_disclosure
            .get(&turn)
            .copied()
            .unwrap_or_else(|| {
                preferences.defer_process_collapse
                    && self
                        .outline
                        .entries()
                        .last()
                        .is_some_and(|entry| entry.turn == turn)
            })
    }

    pub(super) fn set_process_open(
        &mut self,
        row: usize,
        turn: u64,
        open: bool,
        preferences: UiPreferences,
    ) -> Option<Range<usize>> {
        if !matches!(self.display_row(self.display_index(row)), Some(DisplayRow::Process(range)) if range.start == row)
        {
            return None;
        }
        let (entry, rows) = self.process_window(row)?;
        if entry.turn != turn
            || !self.process_can_fold(entry, &rows, preferences)
            || self.process_open(turn, preferences) == open
        {
            return None;
        }
        self.process_disclosure.insert(turn, open);
        Some(self.display_index(rows.start)..self.display_index(rows.end))
    }

    pub(super) fn hides_process_reply(
        &self,
        row: usize,
        message: &Message,
        preferences: UiPreferences,
    ) -> bool {
        if !preferences.keep_final_reply
            || message.role != MessageRole::Assistant
            || message.reply_actions.is_some()
        {
            return false;
        }
        let Some((turn, rows)) = self.process_window(row) else {
            return false;
        };
        self.process_can_fold(turn, &rows, preferences)
            && !self.process_open(turn.turn, preferences)
            && self.rows[row + 1..rows.end]
                .iter()
                .find_map(|row| match row {
                    Row::Message(message) => message.reply_actions.as_ref(),
                    _ => None,
                })
                .is_some_and(|reply| reply.fork_at.is_some() && row < reply.first_row)
            && self.display[self.display_index(rows.start)..self.display_index(rows.end)]
                .iter()
                .any(|item| matches!(item, DisplayRow::Process(_)))
    }

    pub(super) fn render_reply_turn_process(
        &self,
        row: usize,
        entity: &Entity<Conversation>,
        cx: &App,
    ) -> Option<AnyElement> {
        if !entity.read(cx).can_render_process_control() {
            return None;
        }
        let (turn, rows) = self.process_window(row)?;
        let ending = turn.ending.as_ref()?;
        if self.rows[rows].iter().any(Row::is_process_activity) {
            return None;
        }
        react_tool_cards::render_message_text(
            CardSource::Process {
                turn: turn.turn,
                projection: json!({
                    "open": true,
                    "foldable": false,
                    "hasContent": false,
                    "startTime": turn.started_at,
                    "end": ending,
                    "messageCount": 0,
                    "toolCallCount": 0,
                    "subagentCount": 0,
                }),
            },
            row,
            None,
            entity,
            cx,
        )
    }

    pub(super) fn render_process(
        &self,
        range: &Range<usize>,
        entity: &Entity<Conversation>,
        font_size: f32,
        viewport_height: f32,
        cx: &App,
    ) -> AnyElement {
        let preferences = entity.read(cx).ui_preferences;
        let mut open = true;
        let mut header = None;
        let process = entity
            .read(cx)
            .can_render_process_control()
            .then(|| self.process_window(range.start))
            .flatten();
        if let Some((turn, rows)) = &process
            && let Some(ending) = &turn.ending
        {
            let foldable = self.process_can_fold(turn, rows, preferences);
            open = !foldable || self.process_open(turn.turn, preferences);
            let first = self.display[self.display_index(rows.start)..self.display_index(rows.end)]
                .iter()
                .find_map(|row| match row {
                    DisplayRow::Process(range) => Some(range.start),
                    _ => None,
                });
            if first == Some(range.start) {
                let tools = self.rows[rows.clone()].iter().filter_map(|row| match row {
                    Row::Tool(tool) => Some(tool.name.as_str()),
                    _ => None,
                });
                let total = tools.clone().count();
                let subagents = tools
                    .filter(|name| *name == "subagent" || name.starts_with("subagent_"))
                    .count();
                let messages = self.rows[rows.clone()].iter().filter(|row| {
                    matches!(row, Row::Message(message) if message.role == MessageRole::Assistant
                        && message.reply_actions.is_none() && (!message.text.is_empty() || !message.attachments.is_empty()))
                }).count();
                header = react_tool_cards::render_message_text(
                    CardSource::Process {
                        turn: turn.turn,
                        projection: json!({
                            "open":open, "foldable":foldable, "startTime":turn.started_at, "end":ending,
                            "messageCount":messages, "toolCallCount":total - subagents, "subagentCount":subagents,
                        }),
                    },
                    range.start,
                    None,
                    entity,
                    cx,
                );
                if header.is_none() && foldable && !open {
                    header = Some(div().h(px(24.)).into_any_element());
                } else {
                    open |= header.is_none();
                }
            }
        }
        let grouped = process.and_then(|(turn, _)| {
            let key = format!(
                "{}:{}",
                turn.turn,
                self.rows[range.start].process_member_key()?
            );
            let members: Vec<_> = if open {
                let active_reasoning = self.last_streaming_block();
                range
                    .clone()
                    .filter_map(|index| {
                        self.rows[index].hosted_process_member(index, active_reasoning)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let projection = json!({"turn":turn.turn, "members":members,
                "ended":turn.ending.as_ref().map(|ending| ending.reason.as_str()),
                "maxHeight":(viewport_height / 2.).min(400.),
                "followed":range.end < self.rows.len()});
            react_tool_cards::render_step_process(key, projection, range, entity, cx)
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .children(header.map(|header| div().px_5().child(header)))
            .when(open, |group| match grouped {
                Some(process) => group.child(div().w_full().min_w_0().px_5().child(process)),
                None => group.children(range.clone().filter_map(|index| {
                    self.rows[index].render_activity(index, entity, font_size, cx)
                })),
            })
            .into_any_element()
    }

    pub(super) fn render_process_member(
        &self,
        range: &Range<usize>,
        slot: &str,
        entity: &Entity<Conversation>,
        font_size: f32,
        cx: &App,
    ) -> Option<AnyElement> {
        let (index, key) = slot.split_once('/')?;
        let index = index.parse().ok()?;
        let row = range
            .contains(&index)
            .then(|| self.rows.get(index))
            .flatten()?;
        (row.process_member_key()?.as_str() == key)
            .then(|| row.render_activity(index, entity, font_size, cx))
            .flatten()
    }
}

struct ActivityCard {
    label: String,
    preview: String,
    open: bool,
    body: Option<Div>,
}

impl ActivityCard {
    fn render(self, index: usize, entity: &Entity<Conversation>, cx: &App) -> Div {
        let entity = entity.clone();
        let toggle = Button::new(("activity", index))
            .small()
            .ghost()
            .icon(if self.open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label(self.label)
            .on_click(move |_, _, cx| {
                entity.update(cx, |conversation, cx| {
                    if let Some(change) = conversation.messages.toggle(index) {
                        conversation.update_transcript(change);
                        cx.notify();
                    }
                });
            });
        div()
            .w_full()
            .min_w_0()
            .px_5()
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
                    .child(toggle)
                    .when(!self.preview.is_empty(), |row| {
                        row.child(div().min_w_0().truncate().child(self.preview))
                    }),
            )
            .children(self.body.map(|body| {
                body.id(("activity-body", index))
                    .max_h(px(320.))
                    .overflow_y_scroll()
            }))
    }
}

#[test]
fn only_the_current_committed_failure_replaces_a_status_message() {
    let mut transcript = TranscriptRows::default();
    let message = "Model credentials missing";
    assert!(!transcript.ends_with_failure(Some(9), message));
    transcript.committed(&json!({
        "type": "turn/end", "seq": 9,
        "data": {"turn": 1, "reason": {"kind": "error", "error": {
            "code": "MISSING_CREDENTIAL", "message": message
        }}}
    }));
    assert!(transcript.ends_with_failure(Some(9), message));
    assert!(!transcript.ends_with_failure(Some(10), message));
    assert!(!transcript.ends_with_failure(None, message));
    assert!(!transcript.ends_with_failure(Some(9), "Write failed"));
}

#[cfg(test)]
pub(crate) fn assert_native_model_status(events: &[Value], history: &SessionHistory) {
    let mut live = TranscriptRows::default();
    for event in events.iter().filter_map(capture) {
        let changed = live.committed(&event);
        if event["type"] == "llm/retry" {
            let index = changed[0].range.start;
            let Some(Row::Retry(retry)) = live.get(index) else {
                panic!("missing retry row")
            };
            assert_eq!(retry.state, RetryState::Waiting);
            assert_eq!(retry.failure.code.as_deref(), Some("SERVER"));
            let node = retry.hosted_node();
            assert_eq!(node["data"]["current"]["retry"], retry.attempt);
            assert_eq!(node["data"]["current"]["retryState"], "scheduled");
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
        let failures: Vec<_> = transcript
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::TurnFailure { failure, .. } => Some(failure),
                _ => None,
            })
            .collect();
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].code.as_deref(), Some("INVALID_REQUEST"));
        assert!(failures[0].message.contains("HTTP 400"));
        assert_eq!(failures[1].code.as_deref(), Some("QUOTA"));
        assert!(failures[1].message.contains("HTTP 402"));
        assert!(transcript.active_retry.is_none());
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
                    .any(|row| matches!(row, Row::Deliverables { .. }))
            );
        }
        live.committed(&event);
    }
    for projected in [live, TranscriptRows::restore(history)] {
        let [.., Row::Message(closing), Row::Deliverables { files, .. }] =
            projected.rows.as_slice()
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
    #[cfg(test)] output: &[&str],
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
            hosted_id: super::super::next_hosted_text_id(),
            hosted_revision: 0,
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
    fn process_disclosure_spans_separate_activity_rows_and_is_scoped_to_its_turn() {
        let mut rows = TranscriptRows::default();
        let outline = |rows: &mut TranscriptRows, event: Value| {
            if let Some(change) =
                rows.apply_outline(dshr_agent_core::TurnOutlineEvent::capture(&event).unwrap())
            {
                rows.update_layout(change);
            }
        };
        outline(
            &mut rows,
            json!({"seq":1,"time":100,"type":"turn/start","data":{"turn":1}}),
        );
        for row in [
            Row::Tool(ToolRow::new("one".into(), "read".into(), "{}".into())),
            Row::Message(Message::assistant("intermediate".into())),
            Row::Tool(ToolRow::new("two".into(), "read".into(), "{}".into())),
        ] {
            let change = rows.push_row(row);
            rows.update_layout(change);
        }
        let preferences = UiPreferences {
            defer_process_collapse: true,
            ..UiPreferences::default()
        };
        assert!(rows.set_process_open(1, 1, false, preferences).is_none());
        outline(
            &mut rows,
            json!({"seq":5,"time":400,"type":"turn/end","data":{"reason":{"kind":"completed"}}}),
        );
        assert!(rows.process_open(1, preferences));
        assert_eq!(rows.set_process_open(1, 1, false, preferences), Some(0..4));
        assert!(!rows.process_open(1, preferences));
        outline(
            &mut rows,
            json!({"seq":6,"type":"turn/start","data":{"turn":2}}),
        );
        assert!(rows.set_process_open(1, 2, true, preferences).is_none());
        assert_eq!(rows.set_process_open(1, 1, true, preferences), Some(0..4));
        let change = rows.push_row(Row::Tool(ToolRow::new(
            "three".into(),
            "read".into(),
            "{}".into(),
        )));
        rows.update_layout(change);
        outline(
            &mut rows,
            json!({"seq":7,"type":"turn/end","data":{"reason":{"kind":"aborted"}}}),
        );
        assert!(rows.set_process_open(5, 2, false, preferences).is_none());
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
    fn workflow_rows_follow_anchor_order_in_live_and_reopened_transcripts() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        fs::create_dir(&workspace)?;
        let event = |seq, kind, data| json!({"seq":seq, "time":seq, "type":kind, "data":data});
        let events = [
            event(0, "turn/start", json!({"turn":1})),
            event(1, "step/start", json!({"turn":1,"step":1})),
            event(
                2,
                "tool-workflow/run-start",
                json!({"runId":"alpha","name":"Alpha"}),
            ),
            event(
                3,
                "tool-workflow/agent-start",
                json!({"runId":"alpha","seq":1,"phase":"Prepare","childId":"reader","label":"Reader"}),
            ),
            event(
                4,
                "tool-workflow/run-start",
                json!({"runId":"beta","name":"Beta"}),
            ),
            event(
                5,
                "tool-workflow/agent-start",
                json!({"runId":"alpha","seq":2,"phase":"Check","childId":"verifier","label":"Verifier"}),
            ),
            event(
                6,
                "tool-workflow/agent-end",
                json!({"runId":"alpha","seq":1,"outcome":"completed"}),
            ),
            event(
                7,
                "tool-workflow/run-end",
                json!({"runId":"beta","stopReason":"completed"}),
            ),
            event(8, "step/end", json!({"turn":1,"step":1})),
            event(
                9,
                "turn/end",
                json!({"turn":1,"reason":{"kind":"completed"}}),
            ),
            event(
                10,
                "tool-workflow/agent-end",
                json!({"runId":"alpha","seq":2,"outcome":"cancelled"}),
            ),
            event(
                11,
                "tool-workflow/run-end",
                json!({"runId":"alpha","stopReason":"cancelled"}),
            ),
        ];
        let mut live = TranscriptRows::default();
        for event in &events[..7] {
            if let Some(activity) = capture(event) {
                live.committed(&activity);
            }
        }
        let [Row::WorkflowRun(alpha), Row::WorkflowRun(beta)] = live.rows.as_slice() else {
            panic!("expected two workflow cards at their start records");
        };
        assert_eq!(alpha.member_ids().collect::<Vec<_>>(), ["verifier"]);
        assert_eq!((alpha.anchor, beta.anchor), (2, 4));
        assert!(live.committed(&events[6]).is_empty());
        for event in &events[7..] {
            if let Some(activity) = capture(event) {
                live.committed(&activity);
            }
        }
        assert!(live.has_hosted_content());

        let header = json!({"type":"session", "version":4, "id":"workflow-test", "cwd":workspace,
            "createdAt":1, "isSeeded":false, "delegationDepth":0});
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &events,
        )?);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "workflow-test")?;
        let reopened = TranscriptRows::restore(&history);
        for transcript in [&live, &reopened] {
            let runs: Vec<_> = transcript
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::WorkflowRun(run) => Some(run),
                    _ => None,
                })
                .collect();
            assert_eq!(
                runs.iter().map(|run| run.anchor).collect::<Vec<_>>(),
                [2, 4]
            );
            assert_eq!(
                runs[0].events,
                [2, 3, 5, 6, 10, 11].map(|index| events[index].clone())
            );
            assert_eq!(runs[1].events, [events[4].clone(), events[7].clone()]);
            assert!(
                runs.iter()
                    .all(|run| run.is_ended() && run.member_ids().next().is_none())
            );
        }
        Ok(())
    }

    #[test]
    fn schedule_creation_stays_in_its_turn_tail_on_live_and_restored_transcripts() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        fs::create_dir(&workspace)?;
        let text = json!({"id":"task-one", "title":"Team reminder", "prompt":"Check notes",
            "kind":"after", "afterSeconds":60, "scheduledAt":"2099-01-01T00:00:00Z"})
        .to_string();
        let call = |id| {
            json!({"type":"tool/call", "data":{"turn":1, "step":1,
            "callId":id, "name":"schedule_create", "arguments":"{}"}})
        };
        let result = |id, failed| {
            json!({"type":"tool/result", "surfaceOp":"append", "data":{"turn":1, "step":1,
            "message":{"id":format!("result-{id}"), "role":"tool", "toolCallId":id, "source":{"kind":"tool", "callId":id},
                "isError":failed, "content":[{"type":"text", "text":text}]}}})
        };
        let mut events = [
            json!({"type":"turn/start", "data":{"turn":1}}),
            json!({"type":"step/start", "data":{"turn":1, "step":1}}),
            json!({"type":"assistant/message", "surfaceOp":"append", "data":{"turn":1, "step":1,
            "stream":[], "message":{"id":"call-schedule", "role":"assistant",
                "source":{"kind":"model", "provider":"scripted", "model":"fixture"},
                "content":[
                    {"type":"tool-call", "id":"ok", "name":"schedule_create", "arguments":"{}"},
                    {"type":"tool-call", "id":"failed", "name":"schedule_create", "arguments":"{}"}
                ]}}}),
            call("ok"),
            result("ok", false),
            call("failed"),
            result("failed", true),
            json!({"type":"step/end", "data":{"turn":1, "step":1}}),
            json!({"type":"turn/end", "data":{"turn":1, "reason":{"kind":"completed"}}}),
        ];
        let mut live = TranscriptRows::default();
        for (seq, event) in events.iter_mut().enumerate() {
            event["seq"] = json!(seq);
            event["time"] = json!(seq + 1);
            if let Some(event) = capture(event) {
                live.committed(&event);
            }
            if seq < 8 {
                assert!(
                    !live
                        .rows
                        .iter()
                        .any(|row| matches!(row, Row::ScheduleCreated { .. }))
                );
            }
        }
        let header = json!({"type":"session", "version":4, "id":"schedule-tail", "cwd":workspace,
            "createdAt":1, "isSeeded":false, "delegationDepth":0});
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &events,
        )?);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "schedule-tail")?;
        for transcript in [live, TranscriptRows::restore(&history)] {
            let [
                ..,
                Row::ScheduleCreated {
                    turn,
                    end_seq,
                    events: stored,
                },
            ] = transcript.rows.as_slice()
            else {
                panic!("expected a Schedule card outside the tool process");
            };
            assert_eq!((*turn, *end_seq), (1, 8));
            assert_eq!(stored.as_slice(), &events[3..5]);
        }
        Ok(())
    }

    #[test]
    fn submitted_plan_tail_uses_the_owning_tool_turn_in_live_and_restored_transcripts()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let data = root.path().join("sessions");
        fs::create_dir(&workspace)?;
        let mut events = nested_tool_fixture();
        let mut nested = Vec::new();
        let mut direct = None;
        let arguments = json!({"plan":"# Direct plan\n\nStandard plan."}).to_string();
        for event in &mut events {
            if event["data"]["subCallId"] == "branch" {
                event["data"]["name"] = "exit_plan_mode".into();
                event["data"]["arguments"] = json!({"plan":"# PTC plan\n\nNested plan."});
                nested.push(event.clone());
            } else if event["type"] == "tool/call" && event["data"]["turn"] == 2 {
                event["data"]["name"] = "exit_plan_mode".into();
                event["data"]["arguments"] = arguments.clone().into();
                direct = Some(event.clone());
            } else if event["type"] == "assistant/message" && event["data"]["turn"] == 2 {
                let call = &mut event["data"]["message"]["content"][0];
                call["name"] = "exit_plan_mode".into();
                call["arguments"] = arguments.clone().into();
            }
        }
        let mut live = TranscriptRows::default();
        let mut settled = 0;
        for event in &events {
            if let Some(event) = capture(event) {
                live.committed(&event);
            }
            if event["type"] == "turn/end" {
                settled += 1;
            }
            assert_eq!(
                live.rows
                    .iter()
                    .filter(|row| matches!(row, Row::SubmittedPlans { .. }))
                    .count(),
                settled
            );
        }
        let header = json!({"type":"session", "version":4, "id":"plan-tail", "cwd":workspace,
            "createdAt":1, "isSeeded":false, "delegationDepth":0});
        drop(V4SessionWriter::create(
            &data,
            Encoding::Zstandard,
            &header,
            &events,
        )?);
        let history = InteractiveSessions::open(&data)?.history(&workspace, "plan-tail")?;
        for transcript in [live, TranscriptRows::restore(&history)] {
            let cards: Vec<_> = transcript
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::SubmittedPlans { turn, events, .. } => Some((*turn, events.as_slice())),
                    _ => None,
                })
                .collect();
            assert_eq!(cards, vec![(1, nested.as_slice()), (2, direct.as_slice())]);
        }
        Ok(())
    }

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
            let root_result = events
                .iter()
                .find(|event| event["type"] == "tool/result")
                .unwrap();
            assert_eq!(first.hosted_block(None)["seq"], root_result["seq"]);
            let read_result = events
                .iter()
                .find(|event| {
                    event["type"] == "tool/ptc-dispatch" && event["data"]["subCallId"] == "read-ok"
                })
                .unwrap();
            assert_eq!(
                read.hosted_block(Some(&first.id))["seq"],
                read_result["seq"]
            );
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
        for (tool, name) in [(first, "read"), (second, "glob")] {
            assert_eq!(tool.hosted_tree(None, false)["call"], Value::Null);
            assert_eq!(tool.hosted_block(None)["call"]["name"], name);
            assert_eq!(tool.hosted_block(None)["isError"], true);
        }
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
