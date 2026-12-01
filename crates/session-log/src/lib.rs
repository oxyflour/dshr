//! On-disk session log codec for the locked DeepSeek Harness release.

mod frames;
#[cfg(windows)]
mod generation;
mod layout;
mod migration;
#[cfg(windows)]
mod query;
#[cfg(windows)]
mod resume;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod windows_lease;
#[cfg(windows)]
mod windows_publish;
#[cfg(all(windows, feature = "phase-timings"))]
#[doc(hidden)]
pub mod write_timings;
#[cfg(windows)]
mod writer;

#[cfg(windows)]
macro_rules! measure_read {
    ($phase:ident, $action:expr) => {{
        #[cfg(feature = "phase-timings")]
        {
            $crate::write_timings::measure($crate::write_timings::Phase::$phase, || $action)
        }
        #[cfg(not(feature = "phase-timings"))]
        {
            $action
        }
    }};
}

#[cfg(windows)]
pub(crate) use measure_read;

pub use layout::artifact_path;
pub use migration::{ChildCatalogEvidence, migrate_v0, migrate_v1, migrate_v2, migrate_v3};
#[cfg(windows)]
pub use migration::{empty_system_message, export_headless};
#[cfg(windows)]
pub use migration::{upgrade_v0, upgrade_v1, upgrade_v2, upgrade_v3};
#[cfg(windows)]
pub use query::{SessionArtifact, SessionSnapshot};
#[cfg(windows)]
pub use store::{SessionPersistence, SessionWriteHandle};
#[cfg(windows)]
pub use windows_lease::SessionWriteLease;
#[cfg(windows)]
pub use writer::V4SessionWriter;

use std::io::{self, Write};

use serde_json::Value;

pub const VERSION: u64 = 4;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    Jsonl,
    Zstandard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tail {
    Complete,
    IncompleteRecord,
    IncompleteFrame,
    InvalidRecords,
}

impl Tail {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::IncompleteRecord => "incomplete-record",
            Self::IncompleteFrame => "incomplete-frame",
            Self::InvalidRecords => "invalid-final-records",
        }
    }
}

/// Physical JSON records. Payload interpretation belongs to the session runtime.
#[derive(Debug)]
pub struct SessionLog {
    header: Value,
    events: Vec<Value>,
    tail: Tail,
}

impl SessionLog {
    /// Reconstruct the logical snapshot returned by a persistence provider.
    pub fn from_snapshot(header: Value, events: Vec<Value>) -> io::Result<Self> {
        validate_header(&header)?;
        if !events
            .iter()
            .enumerate()
            .all(|(seq, event)| valid_event(event, seq as u64))
        {
            return Err(invalid("invalid event sequence in persistence snapshot"));
        }
        Ok(Self {
            header,
            events,
            tail: Tail::Complete,
        })
    }

    pub fn decode(bytes: &[u8], encoding: Encoding) -> io::Result<Self> {
        match encoding {
            Encoding::Jsonl => Self::decode_records(bytes, false),
            Encoding::Zstandard => {
                let (plaintext, incomplete_frame) = frames::decode(bytes)?;
                Self::decode_records(&plaintext, incomplete_frame)
            }
        }
    }

    fn decode_records(bytes: &[u8], incomplete_frame: bool) -> io::Result<Self> {
        decode_rows(bytes, incomplete_frame, validate_header)
    }

    pub fn header(&self) -> &Value {
        &self.header
    }

    pub fn events(&self) -> &[Value] {
        &self.events
    }

    pub fn inherited_event_count(&self) -> io::Result<usize> {
        migration::inherited_cut(&self.header, &self.events)
    }

    pub fn into_events(self) -> Vec<Value> {
        self.events
    }

    pub fn tail(&self) -> Tail {
        self.tail
    }

    /// Write the header and complete event prefix in the selected V4 encoding.
    pub fn write(&self, mut output: impl Write, encoding: Encoding) -> io::Result<()> {
        write_header(&mut output, encoding, &self.header)?;
        for events in self.events.chunks(128) {
            write_events(&mut output, encoding, events)?;
        }
        Ok(())
    }
}

fn decode_rows(
    bytes: &[u8],
    incomplete_frame: bool,
    check_header: impl FnOnce(&Value) -> io::Result<()>,
) -> io::Result<SessionLog> {
    let mut lines = bytes.split_inclusive(|byte| *byte == b'\n');
    let header = lines
        .next()
        .and_then(|line| line.strip_suffix(b"\n"))
        .ok_or_else(|| invalid("session log is missing a complete header"))?;
    let header: Value = serde_json::from_slice(header)
        .map_err(|error| invalid(format!("invalid session header JSON: {error}")))?;
    check_header(&header)?;
    let mut events = Vec::new();
    let mut tail = Tail::Complete;
    for (index, line) in lines.enumerate() {
        let Some(line) = line.strip_suffix(b"\n") else {
            tail = Tail::IncompleteRecord;
            break;
        };
        let event: Value = serde_json::from_slice(line).map_err(|error| {
            invalid(format!("invalid event JSON at line {}: {error}", index + 2))
        })?;
        if !valid_event(&event, index as u64) {
            return Err(invalid(format!(
                "invalid event envelope at line {}",
                index + 2
            )));
        }
        events.push(event);
    }
    if incomplete_frame {
        tail = Tail::IncompleteFrame;
    }
    Ok(SessionLog {
        header,
        events,
        tail,
    })
}

fn write_header(output: &mut impl Write, encoding: Encoding, header: &Value) -> io::Result<()> {
    match encoding {
        Encoding::Jsonl => write_record(output, header),
        Encoding::Zstandard => frames::write(output, |frame| write_record(frame, header)),
    }
}

fn write_events(output: &mut impl Write, encoding: Encoding, events: &[Value]) -> io::Result<()> {
    match encoding {
        Encoding::Jsonl => write_event_records(output, events),
        Encoding::Zstandard => frames::write(output, |frame| write_event_records(frame, events)),
    }
}

fn write_event_records(output: &mut dyn Write, events: &[Value]) -> io::Result<()> {
    for event in events {
        write_record(&mut *output, event)?;
    }
    Ok(())
}

fn valid_event(event: &Value, seq: u64) -> bool {
    number(event, "seq") == Some(seq)
        && event["time"]
            .as_i64()
            .is_some_and(|time| time.unsigned_abs() <= MAX_SAFE_INTEGER)
        && event.get("type").and_then(Value::as_str).is_some()
        && event.get("data").is_some()
}

fn write_record(mut output: impl Write, record: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut output, record)?;
    output.write_all(b"\n")
}

fn number(record: &Value, name: &str) -> Option<u64> {
    record
        .get(name)?
        .as_u64()
        .filter(|n| *n <= MAX_SAFE_INTEGER)
}

fn validate_header(header: &Value) -> io::Result<()> {
    let version = number(header, "version").ok_or_else(|| invalid("invalid session version"))?;
    if version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "session format v{version} requires a different reader; this codec handles v{VERSION}"
            ),
        ));
    }
    if header.get("type").and_then(Value::as_str) != Some("session")
        || header.get("id").and_then(Value::as_str).is_none()
        || number(header, "createdAt").is_none()
        || number(header, "delegationDepth").is_none()
        || header.get("isSeeded").and_then(Value::as_bool).is_none()
    {
        return Err(invalid("invalid v4 session header"));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zstandard_decodes_across_multiple_output_buffers() {
        let header = json!({
            "type": "session", "version": 4, "id": "large",
            "createdAt": 0, "isSeeded": false, "delegationDepth": 0,
        });
        let event = json!({
            "type": "dshr/test", "seq": 0, "time": 0, "ignorable": true,
            "data": { "text": "汉".repeat(200_000) },
        });
        let log = SessionLog {
            header,
            events: vec![event.clone()],
            tail: Tail::Complete,
        };
        let mut bytes = Vec::new();
        log.write(&mut bytes, Encoding::Zstandard).unwrap();
        let decoded = SessionLog::decode(&bytes, Encoding::Zstandard).unwrap();
        assert_eq!(decoded.events(), &[event]);
        assert_eq!(decoded.tail(), Tail::Complete);
    }

    #[test]
    fn zstandard_requires_a_whole_header_frame() {
        let mut bytes = Vec::new();
        frames::write(&mut bytes, |frame| frame.write_all(b"{}\n{}\n")).unwrap();
        let error = SessionLog::decode(&bytes, Encoding::Zstandard).unwrap_err();
        assert!(error.to_string().contains("exactly one header record"));
    }
}
