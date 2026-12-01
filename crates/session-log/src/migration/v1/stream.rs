use std::io;

use serde_json::{Value, json};

use crate::{MAX_SAFE_INTEGER, invalid, number};

use super::super::assistant::safe_time;

pub(super) struct PackedRow {
    pub seq: u64,
    pub count: u64,
    pub turn: u64,
    pub step: u64,
    pub record: TimedRecord,
}

impl PackedRow {
    pub(super) fn read(mut row: Value) -> io::Result<Self> {
        let object = row.as_object_mut().expect("packed row has a type");
        if object.len() != 4
            || !["type", "seq0", "time0", "data"]
                .iter()
                .all(|key| object.contains_key(*key))
        {
            return Err(invalid("invalid V1 packed Assistant row envelope"));
        }
        let mut data = object.remove("data").expect("checked data");
        let kind = row["type"].as_str().expect("packed type");
        let tool = kind == "tool-call-chunks";
        let member_key = if tool { "args" } else { "texts" };
        let fields = data
            .as_object()
            .ok_or_else(|| invalid("V1 packed Assistant data must be an object"))?;
        let required = ["turn", "step", "index", "dt", member_key];
        let allowed_count = required.len()
            + if tool {
                1 + usize::from(fields.contains_key("name"))
            } else {
                0
            };
        if fields.len() != allowed_count || !required.iter().all(|key| fields.contains_key(*key)) {
            return Err(invalid("invalid V1 packed Assistant row fields"));
        }
        if tool
            && (data["id"].as_str().is_none_or(str::is_empty)
                || fields
                    .get("name")
                    .is_some_and(|name| name.as_str().is_none_or(str::is_empty)))
        {
            return Err(invalid("invalid V1 packed tool call identity"));
        }
        let seq = count(&row, "seq0")?;
        let turn = count(&data, "turn")?;
        let step = count(&data, "step")?;
        count(&data, "index")?;
        let start = safe_time(&row["time0"])?;
        let members = data[member_key]
            .as_array()
            .filter(|members| !members.is_empty())
            .ok_or_else(|| invalid("V1 packed Assistant row requires a nonempty member list"))?;
        if members.iter().any(|member| !member.is_string()) {
            return Err(invalid("V1 packed Assistant member must be a string"));
        }
        let member_count = members.len() as u64;
        if seq + member_count - 1 > MAX_SAFE_INTEGER {
            return Err(invalid("V1 packed Assistant row sequence overflows"));
        }
        let gaps = data["dt"]
            .as_array()
            .filter(|gaps| gaps.len() + 1 == members.len())
            .ok_or_else(|| {
                invalid("V1 packed Assistant time gap count does not match its members")
            })?;
        let mut last_time = start;
        for gap in gaps {
            last_time += safe_time(gap)?;
            if last_time.unsigned_abs() > MAX_SAFE_INTEGER {
                return Err(invalid("V1 packed Assistant timestamp overflows"));
            }
        }
        let fields = data.as_object_mut().expect("checked fields");
        fields.remove("turn");
        fields.remove("step");
        fields.insert("type".into(), json!(kind));
        fields.insert("time0".into(), json!(start));
        Ok(Self {
            seq,
            count: member_count,
            turn,
            step,
            record: TimedRecord {
                value: data,
                last_time,
            },
        })
    }
}

#[derive(Default)]
pub(super) struct Stream(Vec<TimedRecord>);

pub(super) struct TimedRecord {
    value: Value,
    pub last_time: i64,
}

impl Stream {
    pub(super) fn push_chunk(&mut self, timestamp: i64, chunk: Value) -> io::Result<()> {
        let kind = chunk["type"]
            .as_str()
            .ok_or_else(|| invalid("V1 Assistant chunk requires a type"))?;
        let record = match kind {
            "text-delta" | "reasoning-delta" => {
                let compact = if kind == "text-delta" {
                    "text-chunks"
                } else {
                    "reasoning-chunks"
                };
                let index = count(&chunk, "index")?;
                let text = string(&chunk, "text")?;
                json!({"type": compact, "time0": timestamp, "index": index, "dt": [], "texts": [text]})
            }
            "tool-call-delta" => {
                let index = count(&chunk, "index")?;
                let id = string(&chunk, "id")?;
                let name = chunk
                    .get("name")
                    .map(|_| string(&chunk, "name"))
                    .transpose()?;
                let fragment = string(&chunk, "argumentsDelta")?;
                if id.is_empty() || name == Some("") {
                    json!({"type": "chunk", "time": timestamp, "chunk": chunk})
                } else {
                    let mut compact = json!({"type": "tool-call-chunks", "time0": timestamp, "index": index,
                        "id": id, "dt": [], "args": [fragment]});
                    if let Some(name) = name {
                        compact["name"] = json!(name);
                    }
                    compact
                }
            }
            "block-start" | "block-end" | "usage" | "finish" => {
                validate_raw(&chunk, kind)?;
                json!({"type": "chunk", "time": timestamp, "chunk": chunk})
            }
            _ => return Err(invalid(format!("unknown V1 Assistant chunk type {kind:?}"))),
        };
        self.push(TimedRecord {
            value: record,
            last_time: timestamp,
        });
        Ok(())
    }

    pub(super) fn push(&mut self, mut next: TimedRecord) {
        if let Some(previous) = self.0.last_mut()
            && next.value["type"] != "chunk"
            && previous.value["type"] == next.value["type"]
            && previous.value["index"] == next.value["index"]
            && previous.value.get("id") == next.value.get("id")
            && previous.value.get("name") == next.value.get("name")
        {
            let start = next.value["time0"]
                .as_i64()
                .expect("validated compact time");
            let gap = start - previous.last_time;
            if gap.unsigned_abs() <= MAX_SAFE_INTEGER {
                let key = if next.value["type"] == "tool-call-chunks" {
                    "args"
                } else {
                    "texts"
                };
                let gaps = previous.value["dt"]
                    .as_array_mut()
                    .expect("compact time gaps");
                gaps.push(json!(gap));
                gaps.append(next.value["dt"].as_array_mut().expect("compact time gaps"));
                previous.value[key]
                    .as_array_mut()
                    .expect("compact members")
                    .append(next.value[key].as_array_mut().expect("compact members"));
                previous.last_time = next.last_time;
                return;
            }
        }
        self.0.push(next);
    }

    pub(super) fn into_json(self) -> Value {
        Value::Array(self.0.into_iter().map(|record| record.value).collect())
    }
}

fn validate_raw(chunk: &Value, kind: &str) -> io::Result<()> {
    match kind {
        "block-start" => {
            count(chunk, "index")?;
            string(chunk, "blockType")?;
        }
        "block-end" => {
            count(chunk, "index")?;
            string(&chunk["block"], "type")?;
        }
        "usage" => {
            count(&chunk["usage"], "inputTokens")?;
            count(&chunk["usage"], "outputTokens")?;
        }
        "finish" => {
            string(&chunk["reason"], "kind")?;
        }
        _ => unreachable!("non-delta tag checked by caller"),
    }
    Ok(())
}

pub(super) fn is_packed(tag: &Value) -> bool {
    matches!(
        tag.as_str(),
        Some("text-chunks" | "reasoning-chunks" | "tool-call-chunks")
    )
}

fn count(value: &Value, key: &str) -> io::Result<u64> {
    number(value, key).ok_or_else(|| {
        invalid(format!(
            "V1 Assistant field {key} must be a nonnegative count"
        ))
    })
}

fn string<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid(format!("V1 Assistant field {key} must be a string")))
}
