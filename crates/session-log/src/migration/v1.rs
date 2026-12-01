mod stream;

use std::collections::HashMap;
use std::io;
use std::ops::Range;

use serde_json::{Value, json};

use crate::{Encoding, SessionLog, Tail, frames, invalid, number, valid_event};

use super::{
    references, unsupported, v0, v2, validate_delivery, validate_envelope, validate_header,
};
use stream::{PackedRow, Stream};

pub(super) fn decode(bytes: &[u8], encoding: Encoding, version: u64) -> io::Result<SessionLog> {
    let plain;
    let bytes = if encoding == Encoding::Zstandard {
        let (decoded, incomplete) = frames::decode(bytes)?;
        if incomplete {
            return Err(invalid(format!(
                "V{version} migration source has an incomplete frame"
            )));
        }
        plain = decoded;
        &plain
    } else {
        bytes
    };
    let mut rows = bytes.split_inclusive(|byte| *byte == b'\n');
    let header = read_row(
        rows.next()
            .ok_or_else(|| invalid("missing legacy session header"))?,
    )?;
    let (header, cut) = normalize_header(header, version)?;
    let mut stage = Stage::new(&header, cut);
    let mut normalizer = (version == 0).then(v0::Normalization::default);
    let mut next_seq = 0;
    for (index, row) in rows.enumerate() {
        let decoded = (|| {
            let mut row = read_row(row)?;
            if stream::is_packed(&row["type"]) {
                let packed = PackedRow::read(row)?;
                if packed.seq != next_seq {
                    return Err(invalid("V1 packed Assistant row has a sequence gap"));
                }
                next_seq += packed.count;
                stage.packed(packed)
            } else {
                if !valid_event(&row, next_seq) {
                    return Err(invalid("invalid V1 event envelope or sequence"));
                }
                validate_envelope(&row)?;
                references::expand_source_references(&mut row, next_seq)?;
                if let Some(normalizer) = &mut normalizer {
                    normalizer.apply(&mut row, &header, cut)?;
                }
                next_seq += 1;
                stage.event(row)
            }
        })();
        decoded.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("V{version} row {}: {error}", index + 2),
            )
        })?;
    }
    if cut > next_seq {
        return Err(invalid(format!(
            "V{version} inherited event count exceeds the log"
        )));
    }
    let events = stage.finish()?;
    Ok(SessionLog {
        header,
        events,
        tail: Tail::Complete,
    })
}

fn read_row(line: &[u8]) -> io::Result<Value> {
    let line = line
        .strip_suffix(b"\n")
        .ok_or_else(|| invalid("legacy migration source has an incomplete record"))?;
    serde_json::from_slice(line).map_err(|error| invalid(format!("invalid legacy JSON: {error}")))
}

pub(super) fn normalize_header(mut header: Value, version: u64) -> io::Result<(Value, u64)> {
    let fields = header
        .as_object_mut()
        .ok_or_else(|| invalid("legacy session header must be an object"))?;
    if fields.contains_key("isSeeded") {
        return Err(invalid("legacy physical header uses seedLength"));
    }
    let seed_len = if fields.contains_key("seedLength") {
        Some(number(&header, "seedLength").ok_or_else(|| invalid("invalid legacy seedLength"))?)
    } else {
        None
    };
    header
        .as_object_mut()
        .expect("validated header object")
        .remove("seedLength");
    header["isSeeded"] = json!(seed_len.is_some());
    validate_header(&header, version)?;
    header["version"] = json!(2);
    Ok((header, seed_len.unwrap_or_default()))
}

struct Stage<'a> {
    header: &'a Value,
    cut: u64,
    cut_emitted: bool,
    last_time: i64,
    turn: Option<u64>,
    step_open: bool,
    next_turn_queued: bool,
    pending: Option<Attempt>,
    events: Vec<Value>,
    mapping: HashMap<u64, u64>,
}

#[derive(Default)]
struct Attempt {
    turn: u64,
    step: u64,
    spans: Vec<Range<u64>>,
    last_time: i64,
    terminal: bool,
    stream: Stream,
    buffered: Vec<Value>,
}

impl Stage<'_> {
    fn new(header: &Value, cut: u64) -> Stage<'_> {
        Stage {
            header,
            cut,
            cut_emitted: header["isSeeded"] == false,
            last_time: header["createdAt"]
                .as_i64()
                .expect("validated creation time"),
            turn: None,
            step_open: false,
            next_turn_queued: false,
            pending: None,
            events: Vec::new(),
            mapping: HashMap::new(),
        }
    }

    fn event(&mut self, mut event: Value) -> io::Result<()> {
        let kind = event["type"].as_str().expect("validated type").to_owned();
        if !v2::known_in_v1(&kind) {
            return Err(unsupported(format!("unclassified V1 event type {kind:?}")));
        }
        let seq = event["seq"].as_u64().expect("validated sequence");
        let time = event["time"].as_i64().expect("validated timestamp");
        self.last_time = time;
        let data = &event["data"];
        if !data.is_object() {
            return Err(invalid("V1 event data must be an object"));
        }
        if kind == "session/end-seed" && data.as_object().is_some_and(|fields| !fields.is_empty()) {
            return Err(invalid("V1 source end-seed must have an empty payload"));
        }
        if kind == "assistant/message" && data.get("stream").is_some() {
            return Err(invalid(
                "V1 Assistant stream must be stored in separate chunk records",
            ));
        }
        if kind == "session-log-deepseek/delivery-accepted" && data["sessionFormatVersion"] == 1 {
            validate_delivery(&event, self.header, self.cut, 1)?;
        }

        match kind.as_str() {
            "turn/start" => {
                let turn = coordinate(data, "turn")?;
                if let Some(previous) = self.turn {
                    if self.step_open || !self.next_turn_queued || previous + 1 != turn {
                        return Err(unsupported("V1 turn/start leaves the prior turn open"));
                    }
                    self.finish_attempt()?;
                    self.emit_generated(json!({"type": "turn/end", "seq": seq, "time": time,
                        "data": {"turn": previous, "reason": {"kind": "interrupted"}}}));
                }
                self.turn = Some(turn);
                self.step_open = false;
            }
            "turn/end" => {
                self.turn = None;
                self.step_open = false;
            }
            "step/start" => self.step_open = true,
            "step/end" => self.step_open = false,
            _ => (),
        }
        self.next_turn_queued = kind == "agent/inbox/spliced"
            && data["target"] == "next-turn"
            && data["inserted"]
                .as_array()
                .is_some_and(|items| !items.is_empty());

        match kind.as_str() {
            "assistant/chunk" => {
                let turn = coordinate(data, "turn")?;
                let step = coordinate(data, "step")?;
                let chunk = event["data"]
                    .as_object_mut()
                    .expect("validated data")
                    .remove("chunk")
                    .ok_or_else(|| invalid("V1 chunk event lacks chunk"))?;
                let terminal = chunk["type"] == "finish";
                let group = self.resume_attempt(turn, step, seq..seq + 1, time)?;
                group.stream.push_chunk(time, chunk)?;
                group.terminal = terminal;
            }
            "assistant/message" => self.message(event)?,
            "turn/end" | "step/end" | "llm/retry" | "llm/retry-started" => {
                self.finish_attempt()?;
                self.emit_source(event)?;
            }
            "user/message"
                if data["source"]["kind"] == "goal" && data["source"].get("change").is_some() =>
            {
                let change = data["source"]["change"].clone();
                self.emit_generated(
                    json!({"type": "goal/change", "seq": seq, "time": time, "data": change}),
                );
                event["data"]["source"] = json!({"kind": "plugin", "plugin": "goal"});
                self.emit_source(event)?;
            }
            _ => {
                if let Some(group) = &mut self.pending {
                    group.buffered.push(event);
                } else {
                    self.emit_source(event)?;
                }
            }
        }
        Ok(())
    }

    fn packed(&mut self, packed: PackedRow) -> io::Result<()> {
        self.next_turn_queued = false;
        self.last_time = packed.record.last_time;
        let group = self.resume_attempt(
            packed.turn,
            packed.step,
            packed.seq..packed.seq + packed.count,
            packed.record.last_time,
        )?;
        group.stream.push(packed.record);
        Ok(())
    }

    fn resume_attempt(
        &mut self,
        turn: u64,
        step: u64,
        span: Range<u64>,
        time: i64,
    ) -> io::Result<&mut Attempt> {
        if self
            .pending
            .as_ref()
            .is_some_and(|group| group.terminal || group.turn != turn || group.step != step)
        {
            self.finish_attempt()?;
        } else if let Some(group) = &mut self.pending {
            let buffered = std::mem::take(&mut group.buffered);
            for event in buffered {
                self.emit_source(event)?;
            }
        }
        let group = self.pending.get_or_insert_with(|| Attempt {
            turn,
            step,
            ..Attempt::default()
        });
        let first = group.spans.first().map_or(span.start, |first| first.start);
        check_cut(self.cut, first, span.end - 1)?;
        if let Some(previous) = group
            .spans
            .last_mut()
            .filter(|previous| previous.end == span.start)
        {
            previous.end = span.end;
        } else {
            group.spans.push(span);
        }
        group.last_time = time;
        Ok(group)
    }

    fn message(&mut self, mut event: Value) -> io::Result<()> {
        let turn = coordinate(&event["data"], "turn")?;
        let step = coordinate(&event["data"], "step")?;
        let on_same_step = self
            .pending
            .as_ref()
            .is_some_and(|group| (turn, step) == (group.turn, group.step));
        let sources = event
            .as_object_mut()
            .expect("validated event")
            .remove("sourceEventSeqs");
        let sources = sources.as_ref().and_then(Value::as_array);
        let stream =
            if self.pending.is_some() && !on_same_step || sources.is_some_and(Vec::is_empty) {
                self.finish_attempt()?;
                Stream::default()
            } else if let Some(sources) = sources {
                let attempt = self
                    .pending
                    .take()
                    .filter(|group| {
                        group
                            .spans
                            .iter()
                            .cloned()
                            .flatten()
                            .map(Some)
                            .eq(sources.iter().map(Value::as_u64))
                    })
                    .ok_or_else(|| {
                        unsupported(
                            "V1 assistant/message does not cite one complete ordered chunk attempt",
                        )
                    })?;
                check_cut(
                    self.cut,
                    attempt.spans[0].start,
                    event["seq"].as_u64().expect("validated sequence"),
                )?;
                for buffered in attempt.buffered {
                    self.emit_source(buffered)?;
                }
                attempt.stream
            } else if self.pending.is_some() {
                return Err(unsupported(
                    "V1 assistant/message does not cite its pending chunk attempt",
                ));
            } else {
                Stream::default()
            };
        event["data"]["stream"] = stream.into_json();
        self.emit_source(event)
    }

    fn finish_attempt(&mut self) -> io::Result<()> {
        if let Some(attempt) = self.pending.take() {
            let last = attempt.spans.last().expect("attempt has chunks").end - 1;
            self.emit_generated(json!({"type": "assistant/attempt", "seq": last, "time": attempt.last_time,
                "data": {"turn": attempt.turn, "step": attempt.step, "stream": attempt.stream.into_json()}}));
            for event in attempt.buffered {
                self.emit_source(event)?;
            }
        }
        Ok(())
    }

    fn emit_source(&mut self, mut event: Value) -> io::Result<()> {
        let seq = event["seq"].as_u64().expect("validated sequence");
        let time = event["time"].as_i64().expect("validated timestamp");
        let kind = event["type"].as_str().expect("validated type").to_owned();
        let mark = seq == self.cut && kind == "session/end-seed";
        self.ensure_cut(seq, time, mark);
        if mark && self.header["isSeeded"] == true {
            event["data"]["inherited"] = json!(true);
        }
        references::remap_v1(&mut event, &kind, &self.mapping)?;
        let target = self.events.len() as u64;
        self.mapping.insert(seq, target);
        event["seq"] = json!(target);
        self.events.push(event);
        Ok(())
    }

    fn emit_generated(&mut self, mut event: Value) {
        self.ensure_cut(
            event["seq"].as_u64().expect("generated origin"),
            event["time"].as_i64().expect("generated timestamp"),
            false,
        );
        event["seq"] = json!(self.events.len());
        self.events.push(event);
    }

    fn ensure_cut(&mut self, origin: u64, time: i64, reuses_marker: bool) {
        if !self.cut_emitted && origin >= self.cut {
            self.cut_emitted = true;
            if !reuses_marker {
                self.events
                    .push(json!({"type": "session/end-seed", "seq": self.events.len(),
                    "time": time, "data": {"inherited": true}}));
            }
        }
    }

    fn finish(mut self) -> io::Result<Vec<Value>> {
        self.finish_attempt()?;
        self.ensure_cut(self.cut, self.last_time, false);
        Ok(self.events)
    }
}

fn coordinate(data: &Value, key: &str) -> io::Result<u64> {
    number(data, key).ok_or_else(|| invalid(format!("V1 event requires coordinate {key}")))
}

fn check_cut(cut: u64, first: u64, last: u64) -> io::Result<()> {
    if first < cut && cut <= last {
        return Err(unsupported(format!(
            "V1 inherited cut {cut} splits one Assistant attempt"
        )));
    }
    Ok(())
}
