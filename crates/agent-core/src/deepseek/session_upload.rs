use std::io::{self, Write};

use serde_json::{Map, Value, json};

use crate::{Cancellation, invalid};

const ACCEPTED: &str = "session-log-deepseek/delivery-accepted";
const END_EVENTS: &[u8] = b"],\"throughSeq\":";
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

pub(super) struct SessionUpload {
    max_bytes: usize,
    cursor: Option<Cursor>,
    pub(super) accepted: Option<Value>,
}

struct Cursor {
    id: String,
    version: u64,
    created_at: u64,
    read: usize,
    through: Option<u64>,
    blocked_at: Option<u64>,
}

pub(super) struct Delivery {
    bytes: Vec<u8>,
    receipt: Value,
}

impl Delivery {
    pub(super) fn include(&self, body: &mut Vec<u8>) -> io::Result<()> {
        if body.pop() != Some(b'}') {
            return Err(invalid("DeepSeek request must be a JSON object"));
        }
        body.extend_from_slice(b",\"dsh_session_log\":");
        body.extend_from_slice(&self.bytes);
        body.push(b'}');
        Ok(())
    }

    pub(super) fn receipt(self) -> Value {
        self.receipt
    }
}

impl SessionUpload {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            cursor: None,
            accepted: None,
        }
    }

    pub(super) fn prepare(
        &mut self,
        header: &Value,
        events: &[Value],
        cancel: &Cancellation,
    ) -> io::Result<Option<Delivery>> {
        cancel.check()?;
        let id = header["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("session log upload requires a session ID"))?;
        let version = safe_integer(&header["version"])?;
        let created_at = safe_integer(&header["createdAt"])?;
        if self.cursor.as_ref().is_none_or(|cursor| {
            cursor.id != id
                || cursor.version != version
                || cursor.created_at != created_at
                || cursor.read > events.len()
        }) {
            self.cursor = Some(Cursor {
                id: id.to_owned(),
                version,
                created_at,
                read: 0,
                through: None,
                blocked_at: None,
            });
        }
        let cursor = self.cursor.as_mut().expect("initialized upload cursor");
        cursor.restore(events, cancel)?;
        let after = cursor.through.map_or(-1, |seq| seq as i64);
        let pending = events
            .get((after + 1) as usize..)
            .ok_or_else(|| invalid("session log upload watermark exceeds the event count"))?;
        if pending.is_empty() {
            return Ok(None);
        }

        let mut bytes = serde_json::to_vec(&json!({
            "version":1, "sessionFormatVersion":version, "session":wire_header(header, events)?, "afterSeq":after,
        }))?;
        bytes.pop();
        bytes.extend_from_slice(b",\"events\":[");
        let mut through = None;
        for (offset, event) in pending.iter().enumerate() {
            cancel.check()?;
            let seq = safe_integer(&event["seq"])?;
            if seq != (after + 1) as u64 + offset as u64 {
                return Err(invalid("session log upload requires consecutive events"));
            }
            let digits = seq.checked_ilog10().unwrap_or(0) as usize + 1;
            let Some(limit) = self.max_bytes.checked_sub(END_EVENTS.len() + digits + 1) else {
                break;
            };
            let before = bytes.len();
            if before + usize::from(through.is_some()) >= limit {
                break;
            }
            if through.is_some() {
                bytes.push(b',');
            }
            match serde_json::to_writer(
                Bounded {
                    bytes: &mut bytes,
                    limit,
                },
                event,
            ) {
                Ok(()) => through = Some(seq),
                Err(error) if error.io_error_kind() == Some(io::ErrorKind::WriteZero) => {
                    bytes.truncate(before);
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        let Some(through) = through else {
            let seq = (after + 1) as u64;
            if cursor.blocked_at != Some(seq) {
                cursor.blocked_at = Some(seq);
                eprintln!(
                    "dshr: session log upload is blocked at event {seq} by maxBytes {}",
                    self.max_bytes
                );
            }
            return Ok(None);
        };
        bytes.extend_from_slice(END_EVENTS);
        write!(&mut bytes, "{through}}}")?;
        Ok(Some(Delivery {
            bytes,
            receipt: json!({"type":ACCEPTED,"data":{
                "sessionId":id, "sessionFormatVersion":version, "throughSeq":through,
            }}),
        }))
    }
}

impl Cursor {
    fn restore(&mut self, events: &[Value], cancel: &Cancellation) -> io::Result<()> {
        let mut through = self.through;
        for event in &events[self.read..] {
            if event["type"] != ACCEPTED {
                continue;
            }
            cancel.check()?;
            let data = &event["data"];
            let version = data
                .get("sessionFormatVersion")
                .map_or(Ok(0), safe_integer)?;
            if version != self.version {
                continue;
            }
            let seq = safe_integer(&data["throughSeq"])?;
            if seq >= safe_integer(&event["seq"])? {
                return Err(invalid(
                    "session log receipt references an unaccepted event",
                ));
            }
            if data["sessionId"] == self.id {
                through = through.max(Some(seq));
            }
        }
        self.read = events.len();
        self.through = through;
        Ok(())
    }
}

fn wire_header(header: &Value, events: &[Value]) -> io::Result<Map<String, Value>> {
    let mut wire: Map<_, _> = [
        "version",
        "id",
        "createdAt",
        "cwd",
        "parentSession",
        "origin",
        "delegationDepth",
        "agentPreset",
    ]
    .into_iter()
    .filter_map(|key| header.get(key).map(|value| (key.to_owned(), value.clone())))
    .collect();
    if header["isSeeded"] == true {
        let cut = events
            .iter()
            .rposition(|event| {
                event["type"] == "session/end-seed" && event["data"]["inherited"] == true
            })
            .ok_or_else(|| invalid("seeded session log upload requires its boundary"))?;
        wire.insert("seedLength".into(), json!(cut));
    }
    Ok(wire)
}

fn safe_integer(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|&number| number <= MAX_SAFE_INTEGER)
        .ok_or_else(|| invalid("session log upload requires a safe nonnegative integer"))
}

struct Bounded<'a> {
    bytes: &'a mut Vec<u8>,
    limit: usize,
}

impl Write for Bounded<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.bytes.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_uses_its_own_highest_commit_in_the_current_format() {
        let current = 4;
        let header = json!({"id":"child","version":current,"createdAt":1,"isSeeded":true,"parentSession":"parent"});
        let receipt = |seq, id: &str, version, through| {
            json!({"type":ACCEPTED,"seq":seq,"time":3,
            "data":{"sessionId":id,"sessionFormatVersion":version,"throughSeq":through}})
        };
        let mut events = vec![
            json!({"type":"session/title","seq":0,"time":1,"data":{"title":"fixture"}}),
            receipt(1, "parent", current, 0),
            json!({"type":"session/end-seed","seq":2,"time":4,"data":{"inherited":true}}),
            receipt(3, "child", current - 1, 2),
        ];
        let cancel = Cancellation::default();
        let mut upload = SessionUpload::new(8 * 1024);
        let first = upload.prepare(&header, &events, &cancel).unwrap().unwrap();
        let first: Value = serde_json::from_slice(&first.bytes).unwrap();
        assert_eq!(first["session"]["seedLength"], 2);
        assert_eq!(first["afterSeq"], -1);
        assert_eq!(first["events"], json!(events));

        events.extend([
            receipt(4, "child", current, 2),
            receipt(5, "child", current, 1),
        ]);
        let next = upload.prepare(&header, &events, &cancel).unwrap().unwrap();
        let next: Value = serde_json::from_slice(&next.bytes).unwrap();
        assert_eq!(next["afterSeq"], 2);
        assert_eq!(next["throughSeq"], 5);
        assert_eq!(next["events"], json!(&events[3..]));
    }
}
