use std::fmt::Write;
use std::fs::File;
use std::io::{self, Read, Take};

use dshr_agent_core::{Cancellation, Session, ToolDefinition, ToolReply};
use memchr::{memchr, memchr_iter};
use serde::Serialize;
use serde_json::{Value, json};

use super::read::{self, FileKind, FsFailure, Settings};
use super::{
    Failure,
    observation::{FileObservations, FileVersion, Observation},
    paths, read_language,
};

pub(super) fn definition(caps: &Settings) -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        description: "Read a UTF-8 text file and return line-numbered content.".to_owned(),
        input_schema: json!({
            "type": "object",
            "required": ["file_path"],
            "properties": {
                "file_path": {"type": "string", "description": "Path to read, resolved by the filesystem backend."},
                "offset": {"type": "number", "description": "1-based first line to return. Defaults to 1."},
                "limit": {"type": "number", "description": format!("Maximum number of lines to return. Defaults to {}.", caps.limit)},
            },
        }),
    }
}

pub(super) fn execute(
    directory: &paths::SearchDirectory,
    session: &Session,
    sources: read::Sources<'_>,
    raw: &str,
    caps: &Settings,
    cancellation: &Cancellation,
    observations: Option<&FileObservations>,
) -> io::Result<ToolReply> {
    let value: Value = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_str(raw).unwrap_or(Value::Null)
    };
    let range = match Range::from_args(&value, caps) {
        Ok(range) => range,
        Err(failure) => return Ok(failure.reply()),
    };
    let target = match read::open(directory, session, sources, range.path, cancellation) {
        Ok(target) => target,
        Err(failure) => return Ok(failure.reply()),
    };
    let file = match target.kind {
        FileKind::Regular(file) => file,
        FileKind::Missing => {
            if let Some(observations) = observations {
                observations.record(&target.canonical, Observation::Absent);
            }
            return Ok(read_error(&target.display, "FS_NOT_FOUND", "not found").reply());
        }
        FileKind::Other => {
            return Ok(
                read_error(&target.display, "FS_NOT_REGULAR_FILE", "not a regular file").reply(),
            );
        }
    };
    let version = if observations.is_some() {
        match FileVersion::read(file.get_ref()) {
            Ok(version) => Some(version),
            Err(error) => return Ok(read::io_failure("stat", &target.display, error).reply()),
        }
    } else {
        None
    };
    let mut window = Window::new(range, caps);
    if let Some(failure) = window.scan(file, &target.display, cancellation)? {
        return Ok(failure.reply());
    }
    if let (Some(observations), Some(version)) = (observations, version) {
        cancellation.check()?;
        observations.record(&target.canonical, Observation::Present(version));
    }
    Ok(window.finish(&target.display, &target.canonical))
}

struct Range<'a> {
    path: &'a str,
    offset: f64,
    limit: usize,
}

impl<'a> Range<'a> {
    fn from_args(input: &'a Value, caps: &Settings) -> Result<Self, Failure> {
        let args = input
            .as_object()
            .ok_or_else(|| Failure::args("\"arguments\" must be an object"))?;
        let mut errors = Vec::new();
        match args.get("file_path") {
            None => errors.push("missing required property \"file_path\""),
            Some(value) if !value.is_string() => errors.push("\"file_path\" must be a string"),
            _ => (),
        }
        for (key, error) in [
            ("offset", "\"offset\" must be a number"),
            ("limit", "\"limit\" must be a number"),
        ] {
            if args.get(key).is_some_and(|value| !value.is_number()) {
                errors.push(error);
            }
        }
        if !errors.is_empty() {
            return Err(Failure::args(errors.join("; ")));
        }
        let path = args["file_path"].as_str().expect("validated path");
        if path.trim_matches(|character: char| {
            matches!(character, '\u{feff}' | ' ' | '\u{0009}'..='\u{000d}' | '\u{00a0}' | '\u{1680}'
                | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
        }).is_empty() {
            return Err(Failure::args("file_path must be a non-empty string"));
        }
        let number = |name, default| {
            let value = args.get(name).and_then(Value::as_f64).unwrap_or(default);
            if value.is_finite() && value >= 1.0 && value.fract() == 0.0 {
                Ok(value)
            } else {
                Err(Failure::args(format!("{name} must be a positive integer")))
            }
        };
        let offset = number("offset", 1.0)?;
        let limit = number("limit", caps.limit as f64)?;
        if limit > caps.limit as f64 {
            return Err(Failure::args(format!(
                "limit must be less than or equal to {}",
                caps.limit
            )));
        }
        Ok(Self {
            path,
            offset,
            limit: limit as usize,
        })
    }
}

#[derive(Serialize)]
struct Line {
    number: usize,
    text: String,
}

struct Window<'a> {
    range: Range<'a>,
    caps: &'a Settings,
    lines: Vec<Line>,
    line_buffer: Vec<u16>,
    total: usize,
    output_bytes: usize,
    capped: bool,
    pending_line: bool,
}

impl<'a> Window<'a> {
    fn new(range: Range<'a>, caps: &'a Settings) -> Self {
        Self {
            range,
            caps,
            lines: Vec::new(),
            line_buffer: Vec::new(),
            total: 0,
            output_bytes: 0,
            capped: false,
            pending_line: false,
        }
    }

    fn scan(
        &mut self,
        mut input: Take<File>,
        display: &str,
        cancellation: &Cancellation,
    ) -> io::Result<Option<FsFailure>> {
        let capacity = input.limit().saturating_add(1).min(256 * 1024) as usize;
        let mut buffer = vec![0; capacity];
        let mut trailing = 0;
        let mut sample_remaining = 8192;
        let mut first_text = true;
        loop {
            cancellation.check()?;
            let count = match input.read(&mut buffer[trailing..]) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Ok(Some(read::io_failure("read", display, error))),
            };
            if count == 0 {
                if trailing != 0 {
                    return Ok(Some(read_error(
                        display,
                        "FS_NOT_TEXT",
                        "invalid UTF-8 text",
                    )));
                }
                if self.pending_line {
                    self.end_line();
                }
                return Ok(None);
            }
            let end = trailing + count;
            let binary_sample = count.min(sample_remaining);
            if memchr(0, &buffer[trailing..trailing + binary_sample]).is_some() {
                return Ok(Some(read_error(display, "FS_NOT_TEXT", "binary file")));
            }
            sample_remaining -= binary_sample;
            let (text, consumed) = match std::str::from_utf8(&buffer[..end]) {
                Ok(text) => (text, end),
                Err(error) if error.error_len().is_none() => {
                    let consumed = error.valid_up_to();
                    (
                        std::str::from_utf8(&buffer[..consumed]).expect("valid UTF-8 prefix"),
                        consumed,
                    )
                }
                Err(_) => {
                    return Ok(Some(read_error(
                        display,
                        "FS_NOT_TEXT",
                        "invalid UTF-8 text",
                    )));
                }
            };
            if !text.is_empty() {
                let text = if first_text {
                    text.strip_prefix('\u{feff}').unwrap_or(text)
                } else {
                    text
                };
                first_text = false;
                self.consume(text);
            }
            trailing = end - consumed;
            buffer.copy_within(consumed..end, 0);
        }
    }

    fn consume(&mut self, text: &str) {
        let mut start = 0;
        for newline in memchr_iter(b'\n', text.as_bytes()) {
            self.append(&text[start..newline]);
            self.end_line();
            start = newline + 1;
        }
        self.append(&text[start..]);
    }

    fn append(&mut self, segment: &str) {
        self.pending_line |= !segment.is_empty();
        if self.retains(self.total + 1) {
            let room = (self.caps.max_line_length + 1).saturating_sub(self.line_buffer.len());
            self.line_buffer.extend(segment.encode_utf16().take(room));
        }
    }

    fn retains(&self, line: usize) -> bool {
        !self.capped && line as f64 >= self.range.offset && self.lines.len() < self.range.limit
    }

    fn end_line(&mut self) {
        self.total += 1;
        if self.retains(self.total) {
            if self.line_buffer.last() == Some(&13) {
                self.line_buffer.pop();
            }
            let text = if self.line_buffer.len() > self.caps.max_line_length {
                let mut text =
                    String::from_utf16_lossy(&self.line_buffer[..self.caps.max_line_length]);
                let _ = write!(
                    text,
                    "... (line truncated to {} chars)",
                    self.caps.max_line_length
                );
                text
            } else {
                String::from_utf16_lossy(&self.line_buffer)
            };
            let length = text.len() + usize::from(!self.lines.is_empty());
            if length > self.caps.max_bytes - self.output_bytes {
                self.capped = true;
            } else {
                self.output_bytes += length;
                self.lines.push(Line {
                    number: self.total,
                    text,
                });
            }
        }
        self.line_buffer.clear();
        self.pending_line = false;
    }

    fn finish(self, display: &str, canonical: &str) -> ToolReply {
        let total = self.total;
        if self.range.offset > total as f64 && !(total == 0 && self.range.offset == 1.0) {
            let offset = if self.range.offset >= 1e21 {
                format!("{:e}", self.range.offset).replace('e', "e+")
            } else {
                self.range.offset.to_string()
            };
            return FsFailure::new(
                "FS_NOT_FOUND",
                format!("offset {offset} is out of range for \"{display}\" ({total} lines)"),
            )
            .reply();
        }
        let offset = self.range.offset as usize;
        let end = self.lines.last().map_or(offset - 1, |line| line.number);
        let mut text = format!("<path>{canonical}</path>\n<type>file</type>\n<content>\n");
        for line in &self.lines {
            let _ = writeln!(text, "{}: {}", line.number, line.text);
        }
        if !self.lines.is_empty() {
            text.push('\n');
        }
        if end >= total {
            let _ = write!(text, "(End of file - total {total} lines)");
        } else if self.lines.len() < self.range.limit {
            let _ = write!(
                text,
                "(Output capped. Showing lines {offset}-{end}. Use offset={} to continue.)",
                end + 1
            );
        } else {
            let _ = write!(
                text,
                "(Showing lines {offset}-{end} of {total}. Use offset={} to continue.)",
                end + 1
            );
        }
        text.push_str("\n</content>");
        let mut meta =
            json!({"path": canonical, "offset": offset, "lines": self.lines, "totalLines": total});
        if let Some(lang) = read_language::hint(canonical) {
            meta["lang"] = json!(lang);
        }
        ToolReply::text(text, Some(meta))
    }
}

fn read_error(display: &str, code: &'static str, detail: &str) -> FsFailure {
    FsFailure::new(code, format!("cannot read \"{display}\": {detail}"))
}
