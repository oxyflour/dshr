#[cfg(test)]
use std::path::Path;
use std::sync::LazyLock;

use percent_encoding::percent_decode_str;
use regex::Regex;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct FilePreview {
    pub(super) path: String,
    pub(super) line: Option<u64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SidebarRequest {
    pub(super) session_id: String,
    #[serde(flatten)]
    pub(super) item: SidebarItem,
}

#[derive(Clone, Serialize)]
#[serde(untagged)]
pub(super) enum SidebarItem {
    File(FilePreview),
    Review {
        seq: u64,
        turn: u64,
        index: usize,
    },
    ScheduleTask {
        #[serde(rename = "scheduleTaskId")]
        task_id: String,
    },
    Subagent {
        #[serde(rename = "childSessionId")]
        child_session_id: String,
        #[serde(rename = "parentSessionId", skip_serializing_if = "Option::is_none")]
        parent_session_id: Option<String>,
        #[serde(rename = "openInConversation")]
        open_in_conversation: bool,
        mode: &'static str,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum FeedbackRating {
    Positive,
    Negative,
}

#[cfg(test)]
pub(super) struct FileToolPreview {
    pub(super) label: String,
    pub(super) file: FilePreview,
}

// The locked Markdown client recognizes both path:line[:column] and path#Lline.
static POSITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":([0-9]+)(?::[0-9]+|-([0-9]+))?$\z").expect("file line suffix"));
static FRAGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^L([0-9]+)(?:-L([0-9]+))?$\z").expect("file line fragment"));

impl FilePreview {
    pub(super) fn uses_browser_preview(&self) -> bool {
        self.path.rsplit(['/', '\\']).next().and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(_, suffix)| matches!(suffix.to_ascii_lowercase().as_str(),
                "pdf" | "doc" | "docx" | "ppt" | "pptx" | "xls" | "xlsx"))
    }

    pub(super) fn session_resource(address: &str, session_id: &str) -> Option<Self> {
        let (owner, path) = address
            .strip_prefix("dsh-resource://file/session/")?
            .split_once('/')?;
        if decode_path(owner)? != session_id || path.contains(['?', '#']) {
            return None;
        }
        Self::new(decode_path(path)?, None)
    }

    pub(super) fn markdown(destination: &str) -> Option<Self> {
        let (raw, fragment) = destination
            .split_once('#')
            .map_or((destination, None), |(path, fragment)| {
                (path, Some(fragment))
            });
        if raw.contains('?') {
            return None;
        }
        let decoded = decode_path(raw)?;
        let drive = matches!(decoded.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
        let explicit = drive
            || decoded.starts_with(['/', '\\'])
            || ["./", "../", ".\\", "..\\"]
                .iter()
                .any(|prefix| decoded.starts_with(prefix));
        if !explicit && url::Url::parse(&decoded).is_ok() {
            return None;
        }
        let (path, position) = match fragment {
            Some(fragment) => (decoded, FRAGMENT.captures(fragment)),
            None => match POSITION.captures(raw) {
                Some(position) => (
                    decode_path(&raw[..position.get(0)?.start()])?,
                    Some(position),
                ),
                None => (decoded, None),
            },
        };
        let line = position.and_then(|position| {
            let start = position.get(1)?.as_str().parse::<u64>().ok()?;
            let end = position
                .get(2)
                .map_or(Some(start), |value| value.as_str().parse().ok())?;
            (start > 0 && start <= end && end < 1 << 53).then_some(start)
        });
        Self::new(path, line)
    }

    pub(super) fn new(path: String, line: Option<u64>) -> Option<Self> {
        (!path.is_empty()
            && path.len() <= 32 * 1024
            && !path.chars().any(|character| character.is_ascii_control()))
        .then_some(Self {
            path,
            line: line.filter(|line| (1..1 << 53).contains(line)),
        })
    }

    #[cfg(test)]
    pub(super) fn tool(
        name: &str,
        arguments: &str,
        meta: &Value,
        nested: bool,
    ) -> Option<FileToolPreview> {
        if office_title(name).is_some() {
            let args: Value = serde_json::from_str(arguments).ok()?;
            let input = office_input(&args)?;
            let path = recorded_path(meta).or_else(|| absolute(input).then_some(input))?;
            return Some(FileToolPreview {
                label: input.to_owned(),
                file: Self::new(path.to_owned(), None)?,
            });
        }
        if !matches!(name, "read" | "write" | "edit") {
            return None;
        }
        let args: Value = serde_json::from_str(arguments).ok()?;
        let argument_path = tool_path(&args)?;
        let path = recorded_path(meta)
            .or_else(|| (!nested || absolute(argument_path)).then_some(argument_path))?;
        let line = (name == "read")
            .then(|| args["offset"].as_f64())
            .flatten()
            .filter(|value| value.fract() == 0. && *value >= 1. && *value < (1u64 << 53) as f64)
            .map(|line| line as u64);
        Some(FileToolPreview {
            label: argument_path.to_owned(),
            file: Self::new(path.to_owned(), line)?,
        })
    }
}

#[cfg(test)]
pub(super) fn office_title(name: &str) -> Option<&'static str> {
    match name {
        "office_render" => Some("渲染文档"),
        "office_convert" => Some("转换文档"),
        "office_recalculate" => Some("重算工作簿"),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn office_summary(
    name: &str,
    arguments: &str,
    workspace: Option<&Path>,
) -> Option<String> {
    office_title(name)?;
    let args: Value = serde_json::from_str(arguments).ok()?;
    let input = office_input(&args)?;
    let path = Path::new(input);
    let relative = workspace.and_then(|root| path.strip_prefix(root).ok());
    let path = relative
        .and_then(Path::to_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(input);
    match args["format"]
        .as_str()
        .filter(|format| !format.is_empty() && name != "office_render")
    {
        Some(format) => Some(format!("{path} → {format}")),
        None => Some(path.to_owned()),
    }
}

#[cfg(test)]
fn office_input(arguments: &Value) -> Option<&str> {
    arguments["input"]
        .as_str()
        .filter(|input| !input.is_empty())
}

#[cfg(test)]
pub(super) fn tool_path(arguments: &Value) -> Option<&str> {
    ["path", "file_path"]
        .into_iter()
        .filter_map(|key| arguments[key].as_str())
        .find(|path| !path.is_empty())
}

#[cfg(test)]
pub(super) fn recorded_path(meta: &Value) -> Option<&str> {
    meta["path"].as_str().filter(|path| absolute(path))
}

#[cfg(test)]
fn absolute(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("\\\\")
        || matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

fn decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%'
            && !bytes
                .get(index + 1..index + 3)
                .is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit))
        {
            return None;
        }
    }
    percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .map(|value| value.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_locked_markdown_file_positions_without_navigating_to_urls() {
        for (raw, path, line) in [
            ("C:/work/notes.md:9:2", "C:/work/notes.md", Some(9)),
            ("../notes.md#L5-L8", "../notes.md", Some(5)),
            ("./notes.md:8-5", "./notes.md", None),
            ("src/file.rs#details", "src/file.rs", None),
            ("./foo%3A22.md", "./foo:22.md", None),
            ("a%2520b.md#L9007199254740992", "a%20b.md", None),
        ] {
            assert_eq!(
                FilePreview::markdown(raw),
                FilePreview::new(path.into(), line),
                "{raw}"
            );
        }
        for invalid in [
            "#L2",
            "file:///C:/work/a.md",
            "https://example.test/a",
            "src/x?token=value",
            "a%0Ab.md",
            "a%XX.md",
            "javascript%3Aalert(1)",
        ] {
            assert!(FilePreview::markdown(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn file_tool_links_use_raw_arguments_and_preserve_read_offset() {
        assert_eq!(
            FilePreview::tool(
                "read",
                r#"{"file_path":"notes/a#b%.md","offset":5.0}"#,
                &Value::Null,
                false
            )
            .map(|tool| tool.file),
            FilePreview::new("notes/a#b%.md".into(), Some(5))
        );
        assert_eq!(
            FilePreview::tool(
                "edit",
                r#"{"path":"notes/a.md","offset":1}"#,
                &Value::Null,
                false
            )
            .map(|tool| tool.file),
            FilePreview::new("notes/a.md".into(), None)
        );
        assert!(
            FilePreview::tool(
                "read",
                r#"{"url":"https://example.test"}"#,
                &Value::Null,
                false
            )
            .is_none()
        );
        assert!(
            FilePreview::tool("pwsh", r#"{"path":"notes/a.md"}"#, &Value::Null, false).is_none()
        );
        let args = r#"{"file_path":"a.md","offset":2}"#;
        assert_eq!(
            FilePreview::tool("read", args, &json!({"path":"C:/work/old/a.md"}), true)
                .map(|tool| tool.file),
            FilePreview::new("C:/work/old/a.md".into(), Some(2))
        );
        assert!(FilePreview::tool("read", args, &json!({"path":"relative/a.md"}), true).is_none());
    }

    #[test]
    fn office_rows_display_the_format_and_open_the_recorded_input() {
        let arguments = r#"{"input":"C:/work/notes/说明 #1.docx","format":"pdf"}"#;
        let meta =
            json!({"path":"C:/work/notes/说明 #1.docx","file":"C:/profile/output/说明 #1.pdf"});
        let input = FilePreview::new("C:/work/notes/说明 #1.docx".into(), None);
        assert_eq!(
            office_summary(
                "office_convert",
                arguments,
                Some(Path::new("C:/work/notes"))
            )
            .as_deref(),
            Some("说明 #1.docx → pdf")
        );
        assert_eq!(
            FilePreview::tool("office_convert", arguments, &meta, true).map(|tool| tool.file),
            input
        );
        assert_eq!(
            FilePreview::tool("office_convert", arguments, &Value::Null, false)
                .map(|tool| tool.file),
            input
        );
        let relative = r#"{"input":"说明 #1.docx","pages":[1]}"#;
        assert!(FilePreview::tool("office_render", relative, &Value::Null, false).is_none());
        assert_eq!(
            FilePreview::tool("office_render", relative, &meta, false).map(|tool| tool.file),
            input
        );
    }
}
