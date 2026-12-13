use std::{io, path::Path, time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::Executor;

pub struct DesktopCodeHighlighter(Executor);

/// Byte offsets in the submitted UTF-8 source, CSS token name and Shiki font flags.
pub type CodeSpan = (usize, usize, String, u8);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CodeDiffKind {
    Add,
    Del,
    Context,
    Hunk,
    Meta,
}

#[derive(Debug, Deserialize)]
pub struct CodeDiffRow {
    pub kind: CodeDiffKind,
    pub marker: Option<char>,
    #[serde(default)]
    pub spans: Vec<CodeSpan>,
}

impl CodeDiffRow {
    pub fn body<'a>(&self, line: &'a str) -> &'a str {
        self.marker
            .and_then(|marker| line.strip_prefix(marker))
            .unwrap_or(line)
    }
}

pub fn code_diff_lines(code: &str) -> impl Iterator<Item = &str> {
    code.strip_suffix('\n').unwrap_or(code).split('\n')
}

impl DesktopCodeHighlighter {
    pub async fn open(desktop: &Path) -> io::Result<Self> {
        let source = concat!(
            include_str!("syntax-projection.js"),
            "\n",
            include_str!("code_highlight.mjs"),
            "\n",
            include_str!("executor-protocol.mjs")
        );
        Executor::open_desktop_source(source, desktop, Duration::from_secs(8))
            .await
            .map(Self)
    }

    pub async fn highlight(&self, code: &str, language: &str) -> io::Result<Vec<CodeSpan>> {
        let value = self
            .0
            .request("code/highlight", json!({"code":code,"language":language}))
            .await?;
        decode_syntax(code, value)
    }

    pub async fn diff(&self, code: &str) -> io::Result<Option<Vec<CodeDiffRow>>> {
        let value = self.0.request("code/diff", json!({"code":code})).await?;
        decode_diff(code, value)
    }

    pub async fn mathml(&self, tex: &str, display: bool) -> io::Result<Option<String>> {
        let value = self
            .0
            .request("code/math", json!({"tex":tex,"display":display}))
            .await?;
        Ok(serde_json::from_value(value)?)
    }
}

fn validate_spans(code: &str, spans: &[CodeSpan]) -> io::Result<()> {
    let mut end = 0;
    for (start, next, _, _) in spans {
        if *start < end
            || next <= start
            || !code.is_char_boundary(*start)
            || !code.is_char_boundary(*next)
        {
            return Err(io::Error::other("invalid original syntax span"));
        }
        end = *next;
    }
    Ok(())
}

pub fn decode_syntax(code: &str, value: Value) -> io::Result<Vec<CodeSpan>> {
    let spans: Vec<CodeSpan> = serde_json::from_value(value)?;
    validate_spans(code, &spans)?;
    Ok(spans)
}

pub fn decode_diff(code: &str, value: Value) -> io::Result<Option<Vec<CodeDiffRow>>> {
    let Some(rows): Option<Vec<CodeDiffRow>> = serde_json::from_value(value)? else {
        return Ok(None);
    };
    let mut lines = code_diff_lines(code);
    for row in &rows {
        let line = lines
            .next()
            .ok_or_else(|| io::Error::other("unexpected original diff row"))?;
        let expected = match row.kind {
            CodeDiffKind::Add => Some('+'),
            CodeDiffKind::Del => Some('-'),
            CodeDiffKind::Context => line.starts_with(' ').then_some(' '),
            CodeDiffKind::Hunk | CodeDiffKind::Meta => None,
        };
        if row.marker != expected || row.marker.is_some_and(|marker| !line.starts_with(marker)) {
            return Err(io::Error::other("invalid original diff row marker"));
        }
        validate_spans(row.body(line), &row.spans)?;
    }
    if lines.next().is_some() {
        return Err(io::Error::other("missing original diff rows"));
    }
    Ok(Some(rows))
}
