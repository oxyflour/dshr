use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TurnOutlineEntry {
    pub turn: u64,
    pub seq: u64,
    pub prompt: String,
    pub response: String,
    #[serde(skip)]
    pub started_at: Option<u64>,
    #[serde(skip)]
    pub ending: Option<TurnOutlineEnding>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TurnOutlineEnding {
    pub time: Option<u64>,
    pub reason: String,
}

#[derive(Clone, Default)]
pub struct TurnOutline {
    entries: Vec<TurnOutlineEntry>,
    draft: String,
    active_turn: Option<u64>,
    through: Option<u64>,
}

pub struct TurnOutlineEvent {
    seq: u64,
    kind: OutlineEvent,
}

enum OutlineEvent {
    Start(u64, Option<u64>),
    Prompt(String),
    Response(String),
    End(TurnOutlineEnding),
}

impl TurnOutlineEvent {
    pub fn capture(event: &Value) -> Option<Self> {
        let data = &event["data"];
        let kind = match event["type"].as_str()? {
            "turn/start" => OutlineEvent::Start(data["turn"].as_u64()?, event["time"].as_u64()),
            "user/message" if data["source"]["kind"] == "user" => {
                let text = preview(&data["content"], 50);
                if text.is_empty() {
                    return None;
                }
                OutlineEvent::Prompt(text)
            }
            "assistant/message" => {
                let text = preview(&data["message"]["content"], 120);
                if text.is_empty() {
                    return None;
                }
                OutlineEvent::Response(text)
            }
            "turn/end" => OutlineEvent::End(TurnOutlineEnding {
                time: event["time"].as_u64(),
                reason: data["reason"]["kind"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            }),
            _ => return None,
        };
        Some(Self {
            seq: event["seq"].as_u64()?,
            kind,
        })
    }
}

impl TurnOutline {
    pub(crate) fn restore(events: &[Value]) -> Self {
        let mut outline = Self::default();
        for event in events.iter().filter_map(TurnOutlineEvent::capture) {
            outline.apply(event);
        }
        outline.through = events.last().and_then(|event| event["seq"].as_u64());
        outline
    }

    pub fn entries(&self) -> &[TurnOutlineEntry] {
        &self.entries
    }

    pub fn active_turn(&self) -> Option<u64> {
        self.active_turn
    }

    pub fn apply(&mut self, event: TurnOutlineEvent) {
        if self.through.is_some_and(|last| event.seq <= last) {
            return;
        }
        self.through = Some(event.seq);
        match event.kind {
            OutlineEvent::Start(turn, started_at) => {
                if self.entries.last().is_some_and(|last| last.turn >= turn) {
                    return;
                }
                self.entries.push(TurnOutlineEntry {
                    turn,
                    seq: event.seq,
                    prompt: String::new(),
                    response: String::new(),
                    started_at,
                    ending: None,
                });
                self.active_turn = Some(turn);
                self.draft.clear();
            }
            OutlineEvent::Prompt(prompt) => {
                if let Some(entry) = self
                    .entries
                    .last_mut()
                    .filter(|entry| entry.prompt.is_empty())
                {
                    entry.prompt = prompt;
                }
            }
            OutlineEvent::Response(response) => self.draft = response,
            OutlineEvent::End(ending) => {
                if let Some(entry) = self.entries.last_mut() {
                    if !self.draft.is_empty() {
                        entry.response = std::mem::take(&mut self.draft);
                    }
                    entry.ending = Some(ending);
                }
                self.active_turn = None;
            }
        }
    }
}

fn preview(content: &Value, limit: usize) -> String {
    let mut sample = String::new();
    let mut measured = 0;
    let mut truncated = false;
    for block in content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
    {
        let Some(text) = block["text"].as_str() else {
            continue;
        };
        if measured >= 2 * limit {
            truncated = true;
            break;
        }
        if !sample.is_empty() {
            sample.push(' ');
            measured += 1;
        }
        let (prefix, length) = prefix_utf16(text, 2 * limit);
        sample.push_str(prefix);
        measured += length;
        if prefix.len() < text.len() {
            truncated = true;
            break;
        }
    }
    let normalized = sample
        .split(chat_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let (prefix, _) = prefix_utf16(&normalized, limit - 1);
    if truncated || prefix.len() < normalized.len() {
        format!("{}…", prefix.trim_end())
    } else {
        normalized
    }
}

fn prefix_utf16(text: &str, limit: usize) -> (&str, usize) {
    let mut length = 0;
    for (byte, ch) in text.char_indices() {
        let next = length + ch.len_utf16();
        if next > limit {
            return (&text[..byte], length);
        }
        length = next;
    }
    (text, length)
}

fn chat_whitespace(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
