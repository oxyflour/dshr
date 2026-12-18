use dshr_agent_core::{FileDiffLine, chat_file_diff};
use gpui::SharedString;
use serde_json::Value;

use crate::file_preview;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Path,
    Gap,
    Context,
    Added,
    Removed,
}

struct Line {
    kind: Kind,
    text: SharedString,
}

struct Hunk<'a> {
    path: &'a str,
    old_text: &'a str,
    new_text: &'a str,
}

impl<'a> Hunk<'a> {
    fn parse(value: &'a Value) -> Option<Self> {
        let old_text = match value.get("oldText")? {
            Value::Null => "",
            Value::String(text) => text,
            _ => return None,
        };
        Some(Self {
            path: value["path"].as_str()?,
            old_text,
            new_text: value["newText"].as_str()?,
        })
    }
}

#[derive(Default)]
pub(super) struct FileChange {
    lines: Vec<Line>,
    #[cfg(test)]
    added: usize,
    #[cfg(test)]
    removed: usize,
}

impl FileChange {
    pub(super) fn result(name: &str, arguments: &str, meta: &Value) -> Option<Self> {
        if !matches!(name, "write" | "edit" | "apply_patch") || meta["stopped"] == true {
            return None;
        }
        let args: Value = serde_json::from_str(arguments).ok()?;
        let path = file_preview::tool_path(&args);
        let recorded = file_preview::recorded_path(meta);
        let applied = meta["diffs"]
            .as_array()
            .filter(|hunks| !hunks.is_empty())
            .and_then(|hunks| hunks.iter().map(Hunk::parse).collect::<Option<Vec<_>>>());
        let mut change = Self::default();
        if let Some(hunks) = applied {
            let mut previous = None;
            for hunk in hunks {
                let path = path
                    .filter(|_| Some(hunk.path) == recorded)
                    .unwrap_or(hunk.path);
                change.push_hunk(path, previous == Some(path), hunk.old_text, hunk.new_text);
                previous = Some(path);
            }
        } else if name == "write" {
            change.push_hunk(path?, false, "", args["content"].as_str()?);
        }
        (!change.lines.is_empty()).then_some(change)
    }

    fn push_hunk(&mut self, path: &str, same_path: bool, before: &str, after: &str) {
        self.lines.push(if same_path {
            Line {
                kind: Kind::Gap,
                text: "⋯".into(),
            }
        } else {
            Line {
                kind: Kind::Path,
                text: path.to_owned().into(),
            }
        });
        for line in chat_file_diff(before, after) {
            let (kind, text) = match line {
                FileDiffLine::Added(text) => {
                    #[cfg(test)]
                    {
                        self.added += 1;
                    }
                    (Kind::Added, text)
                }
                FileDiffLine::Removed(text) => {
                    #[cfg(test)]
                    {
                        self.removed += 1;
                    }
                    (Kind::Removed, text)
                }
                FileDiffLine::Context(text) => (Kind::Context, text),
                FileDiffLine::Gap => (Kind::Gap, "⋯"),
            };
            self.lines.push(Line {
                kind,
                text: text.to_owned().into(),
            });
        }
    }

    pub(super) fn copy(&self) -> String {
        self.lines
            .iter()
            .map(|line| match line.kind {
                Kind::Added => format!("+ {}", line.text),
                Kind::Removed => format!("- {}", line.text),
                Kind::Context => format!("  {}", line.text),
                Kind::Path | Kind::Gap => line.text.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mutation_diff_uses_applied_hunks_and_keeps_separate_paths() {
        let meta = json!({"diffs":[
            {"path":"a.txt","oldText":null,"newText":"added\n"},
            {"path":"b.txt","oldText":"before","newText":"after"},
            {"path":"b.txt","oldText":"removed","newText":""}
        ]});
        let diff = FileChange::result("apply_patch", "{}", &meta).unwrap();
        assert_eq!(
            diff.copy(),
            "a.txt\n+ added\nb.txt\n- before\n+ after\n⋯\n- removed"
        );
        assert_eq!((diff.added, diff.removed), (2, 2));
        assert!(
            FileChange::result(
                "edit",
                "{}",
                &json!({"diffs":[{"path":"p","oldText":false,"newText":"after"}]})
            )
            .is_none()
        );
        assert!(
            FileChange::result(
                "apply_patch",
                "{}",
                &json!({"stopped":true, "diffs":meta["diffs"]})
            )
            .is_none()
        );
    }
}
