use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
#[cfg(test)]
use std::{
    io,
    sync::{atomic::AtomicBool, mpsc},
};

use dshr_agent_core::{AssistantDelta, ModelDelta, TextKind, ToolArguments};
use serde::Serialize;
use serde_json::Value;

#[cfg(test)]
use super::child_turns::ActiveSession;

#[cfg(test)]
#[derive(Clone)]
pub(super) struct JournalSender {
    sender: mpsc::SyncSender<Value>,
    refresh: Arc<AtomicBool>,
    assistant: AssistantLink,
}

#[cfg(test)]
pub(super) struct JournalReceiver {
    receiver: mpsc::Receiver<Value>,
    refresh: Arc<AtomicBool>,
    assistant: AssistantLink,
}

#[derive(Clone)]
pub(super) struct TurnJournal {
    revision: Arc<AtomicU64>,
    #[cfg(test)]
    sender: Arc<Mutex<Option<JournalSender>>>,
    assistant: AssistantFeed,
}

type AssistantFeed = Arc<Mutex<Option<AssistantAttempt>>>;
#[cfg(test)]
type AssistantLink = Arc<Mutex<Option<AssistantFeed>>>;

struct AssistantAttempt {
    turn: u64,
    step: u64,
    started_after_seq: usize,
    chunks: Vec<AssistantChunk>,
}

#[derive(Clone, Serialize)]
struct AssistantChunk {
    time: u64,
    index: usize,
    #[serde(flatten)]
    content: AssistantChunkContent,
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum AssistantChunkContent {
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallDelta {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(rename = "argumentsDelta")]
        arguments_delta: String,
    },
    BlockEnd {
        block: AssistantToolBlock,
    },
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum AssistantToolBlock {
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AssistantBatch {
    turn: u64,
    step: u64,
    started_after_seq: usize,
    first: usize,
    chunks: Vec<AssistantChunk>,
}

impl AssistantBatch {
    pub(super) fn replay(&self, mut receive: impl FnMut(AssistantDelta<'_>)) {
        for chunk in &self.chunks {
            let index = chunk.index;
            let block = match &chunk.content {
                AssistantChunkContent::TextDelta { text } => ModelDelta::Text {
                    index,
                    text,
                    kind: TextKind::Text,
                },
                AssistantChunkContent::ReasoningDelta { text } => ModelDelta::Text {
                    index,
                    text,
                    kind: TextKind::Reasoning,
                },
                AssistantChunkContent::ToolCallDelta {
                    id,
                    name,
                    arguments_delta,
                } => ModelDelta::ToolCall {
                    index,
                    id,
                    name: name.as_deref(),
                    arguments: ToolArguments::Fragment(arguments_delta),
                },
                AssistantChunkContent::BlockEnd {
                    block:
                        AssistantToolBlock::ToolCall {
                            id,
                            name,
                            arguments,
                        },
                } => ModelDelta::ToolCall {
                    index,
                    id,
                    name: Some(name),
                    arguments: ToolArguments::Complete(arguments),
                },
            };
            receive(AssistantDelta {
                turn: self.turn,
                step: self.step,
                time: chunk.time,
                started_after_seq: self.started_after_seq,
                block,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct AssistantCursor(Option<(usize, usize)>);

impl TurnJournal {
    pub(super) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub(super) fn same_feed(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.assistant, &other.assistant)
    }

    pub(super) fn take_assistant(
        &self,
        cursor: &mut AssistantCursor,
        next: usize,
    ) -> Option<AssistantBatch> {
        take_assistant(&self.assistant, cursor, next)
    }
    pub(super) fn new() -> Self {
        Self {
            revision: Arc::default(),
            #[cfg(test)]
            sender: Arc::default(),
            assistant: Arc::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn linked(sender: JournalSender) -> Self {
        let journal = Self::new();
        journal.bind(Some(sender));
        journal
    }

    #[cfg(test)]
    pub(super) fn bind(&self, sender: Option<JournalSender>) {
        let mut current = self
            .sender
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(old) = current.take() {
            *old.assistant
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
        if let Some(sender) = &sender {
            *sender
                .assistant
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(self.assistant.clone());
        }
        *current = sender;
    }

    pub(super) fn assistant_delta(&self, delta: AssistantDelta<'_>) {
        let (index, content) = match delta.block {
            ModelDelta::Text { index, kind, text } => (
                index,
                match kind {
                    TextKind::Text => AssistantChunkContent::TextDelta { text: text.into() },
                    TextKind::Reasoning => {
                        AssistantChunkContent::ReasoningDelta { text: text.into() }
                    }
                },
            ),
            ModelDelta::ToolCall {
                index,
                id,
                name,
                arguments: ToolArguments::Fragment(fragment),
            } => (
                index,
                AssistantChunkContent::ToolCallDelta {
                    id: id.into(),
                    name: name.map(str::to_owned),
                    arguments_delta: fragment.into(),
                },
            ),
            ModelDelta::ToolCall {
                index,
                id,
                name: Some(name),
                arguments: ToolArguments::Complete(arguments),
            } => (
                index,
                AssistantChunkContent::BlockEnd {
                    block: AssistantToolBlock::ToolCall {
                        id: id.into(),
                        name: name.into(),
                        arguments: arguments.into(),
                    },
                },
            ),
            ModelDelta::ToolCall {
                arguments: ToolArguments::Complete(_),
                ..
            } => return,
        };
        let mut active = self
            .assistant
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if active
            .as_ref()
            .is_none_or(|attempt| attempt.started_after_seq != delta.started_after_seq)
        {
            *active = Some(AssistantAttempt {
                turn: delta.turn,
                step: delta.step,
                started_after_seq: delta.started_after_seq,
                chunks: Vec::new(),
            });
        }
        if let Some(attempt) = active.as_mut() {
            attempt.chunks.push(AssistantChunk {
                time: delta.time,
                index,
                content,
            });
        }
    }

    pub(super) fn committed(&self, event: &Value) {
        self.revision.fetch_add(1, Ordering::Release);
        if matches!(
            event["type"].as_str(),
            Some("assistant/message" | "assistant/attempt")
        ) {
            let mut active = self
                .assistant
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if active.as_ref().is_some_and(|attempt| {
                event["data"]["turn"] == attempt.turn && event["data"]["step"] == attempt.step
            }) {
                *active = None;
            }
        }
        #[cfg(test)]
        if let Some(sender) = &*self
            .sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            sender.committed(event);
        }
    }

    pub(super) fn finish(&self) {
        self.assistant
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        #[cfg(test)]
        if let Some(sender) = &*self
            .sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            sender.refresh();
        }
    }
}

#[cfg(test)]
pub(super) fn channel() -> (JournalSender, JournalReceiver) {
    let (sender, receiver) = mpsc::sync_channel(128);
    let refresh = Arc::new(AtomicBool::new(true));
    let assistant = Arc::default();
    (
        JournalSender {
            sender,
            refresh: refresh.clone(),
            assistant: Arc::clone(&assistant),
        },
        JournalReceiver {
            receiver,
            refresh,
            assistant,
        },
    )
}

#[cfg(test)]
impl JournalSender {
    pub(super) fn committed(&self, event: &Value) {
        if let Err(mpsc::TrySendError::Full(_)) = self.sender.try_send(event.clone()) {
            self.refresh();
        }
    }

    pub(super) fn refresh(&self) {
        self.refresh.store(true, Ordering::Release);
    }
}

#[cfg(test)]
impl JournalReceiver {
    pub(super) fn take_assistant(
        &self,
        cursor: &mut AssistantCursor,
        next: usize,
    ) -> Option<AssistantBatch> {
        let feed = self
            .assistant
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()?;
        take_assistant(&feed, cursor, next)
    }

    pub(super) fn drain(
        &self,
        session: &ActiveSession,
        next: &mut usize,
        mut send: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.refresh.swap(false, Ordering::AcqRel) {
            self.sync(session, next, &mut send)?;
        }
        for event in self.receiver.try_iter().take(128) {
            let seq = event["seq"]
                .as_u64()
                .and_then(|seq| usize::try_from(seq).ok())
                .ok_or_else(|| io::Error::other("missing committed event sequence"))?;
            if seq > *next {
                self.sync(session, next, &mut send)?;
            }
            if seq == *next {
                if !self.send_next(&event, next, &mut send)? {
                    break;
                }
            } else if seq > *next {
                self.refresh.store(true, Ordering::Release);
                break;
            }
        }
        Ok(())
    }

    pub(super) fn sync(
        &self,
        session: &ActiveSession,
        next: &mut usize,
        mut send: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<()> {
        let log = match session.store.committed_log(&session.workspace, &session.id) {
            Ok(log) => log,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.refresh.store(true, Ordering::Release);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let pending = log
            .events()
            .get(*next..)
            .ok_or_else(|| io::Error::other("selected session journal moved backwards"))?;
        for event in pending {
            if !self.send_next(event, next, &mut send)? {
                break;
            }
        }
        Ok(())
    }

    fn send_next(
        &self,
        event: &Value,
        next: &mut usize,
        send: &mut impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<bool> {
        match send(event) {
            Ok(()) => {
                *next += 1;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.refresh.store(true, Ordering::Release);
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

fn take_assistant(
    feed: &AssistantFeed,
    cursor: &mut AssistantCursor,
    next: usize,
) -> Option<AssistantBatch> {
    let active = feed.lock().unwrap_or_else(|error| error.into_inner());
    let attempt = active
        .as_ref()
        .filter(|attempt| attempt.started_after_seq < next)?;
    let first = cursor
        .0
        .filter(|(seq, _)| *seq == attempt.started_after_seq)
        .map_or(0, |(_, index)| index);
    let end = (first + 128).min(attempt.chunks.len());
    if first >= end {
        return None;
    }
    cursor.0 = Some((attempt.started_after_seq, end));
    Some(AssistantBatch {
        turn: attempt.turn,
        step: attempt.step,
        started_after_seq: attempt.started_after_seq,
        first,
        chunks: attempt.chunks[first..end].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconnect_replays_tool_arguments_using_the_original_stream_schema() {
        let journal = TurnJournal::new();
        let (sender, initial) = channel();
        journal.bind(Some(sender));
        let emit = |name, arguments| {
            journal.assistant_delta(AssistantDelta {
                turn: 1,
                step: 2,
                started_after_seq: 5,
                time: 100,
                block: ModelDelta::ToolCall {
                    index: 1,
                    id: "read-1",
                    name,
                    arguments,
                },
            });
        };
        emit(Some("read"), ToolArguments::Fragment("{\"file"));
        let mut cursor = AssistantCursor::default();
        let first = initial.take_assistant(&mut cursor, 6).unwrap();
        let first = serde_json::to_value(first).unwrap();
        assert_eq!(
            first["chunks"],
            json!([
                {"time":100,"index":1,"type":"tool-call-delta","id":"read-1","name":"read","argumentsDelta":"{\"file"}
            ])
        );
        emit(None, ToolArguments::Fragment("_path\":\"文档.txt\"}"));
        let (sender, reopened) = channel();
        journal.bind(Some(sender));
        assert!(initial.take_assistant(&mut cursor, 6).is_none());
        let mut reconnect = AssistantCursor::default();
        let current =
            serde_json::to_value(reopened.take_assistant(&mut reconnect, 6).unwrap()).unwrap();
        assert_eq!(current["first"], 0);
        assert_eq!(current["chunks"][0], first["chunks"][0]);
        assert_eq!(
            current["chunks"][1],
            json!(
                {"time":100,"index":1,"type":"tool-call-delta","id":"read-1","argumentsDelta":"_path\":\"文档.txt\"}"}
            )
        );
        emit(
            Some("read"),
            ToolArguments::Complete("{\"file_path\":\"文档.txt\"}"),
        );
        let tail =
            serde_json::to_value(reopened.take_assistant(&mut reconnect, 6).unwrap()).unwrap();
        assert_eq!(tail["first"], 2);
        assert_eq!(
            tail["chunks"],
            json!([
                {"time":100,"index":1,"type":"block-end","block":{
                    "type":"tool-call","id":"read-1","name":"read","arguments":"{\"file_path\":\"文档.txt\"}"
                }}
            ])
        );
        journal.committed(&json!({"type":"assistant/attempt","data":{"turn":1,"step":2}}));
        assert!(
            reopened
                .take_assistant(&mut AssistantCursor::default(), 6)
                .is_none()
        );
    }
}
