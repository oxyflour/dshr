use std::sync::Arc;

use dshr_agent_core::{FileDiffLine, chat_file_diff};
use gpui::{App, ClipboardItem, Div, SharedString, div, prelude::*, px, uniform_list};
use rok_ui::prelude::{ActiveTheme, Button, IconName};
use serde_json::Value;

use crate::file_preview;

const PREVIEW_LINES: usize = 9;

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
    added: usize,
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
                    self.added += 1;
                    (Kind::Added, text)
                }
                FileDiffLine::Removed(text) => {
                    self.removed += 1;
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

    pub(super) fn counts(&self, cx: &App) -> Div {
        div()
            .flex()
            .gap_1()
            .text_xs()
            .child(
                div()
                    .text_color(added_color(cx))
                    .child(format!("+{}", self.added)),
            )
            .child(
                div()
                    .text_color(cx.theme().colors.destructive_text)
                    .child(format!("−{}", self.removed)),
            )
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

    pub(super) fn render(
        self: &Arc<Self>,
        index: usize,
        full: bool,
        toggle: impl Fn(&mut App) + 'static,
        cx: &App,
    ) -> Div {
        let diff = Arc::clone(self);
        let hidden = self.lines.len().saturating_sub(PREVIEW_LINES);
        let body = div().w_full().min_w_0().font_family("Consolas").text_xs();
        let body = if full && hidden > 0 {
            let diff = Arc::clone(self);
            body.child(
                uniform_list(
                    ("file-diff-lines", index),
                    self.lines.len(),
                    move |range, _, cx| {
                        diff.lines[range]
                            .iter()
                            .map(|line| line.render(cx))
                            .collect()
                    },
                )
                .h(px((self.lines.len().min(14) * 18) as f32)),
            )
        } else if hidden > 0 {
            let top = PREVIEW_LINES.div_ceil(2);
            let tail = PREVIEW_LINES / 2;
            body.children(self.lines[..top].iter().map(|line| line.render(cx)))
                .child(div().px_2().child("⋯"))
                .children(
                    self.lines[self.lines.len() - tail..]
                        .iter()
                        .map(|line| line.render(cx)),
                )
        } else {
            body.children(self.lines.iter().map(|line| line.render(cx)))
        };
        div()
            .min_w_0()
            .ml_3()
            .border_1()
            .border_color(cx.theme().colors.border)
            .rounded_md()
            .overflow_hidden()
            .child(
                div().flex().justify_end().px_1().child(
                    Button::new(("copy-file-diff", index))
                        .small()
                        .ghost()
                        .icon(IconName::Copy)
                        .tooltip("复制文件差异")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(diff.copy()))
                        }),
                ),
            )
            .child(body)
            .when(hidden > 0, |panel| {
                panel.child(
                    Button::new(("expand-file-diff", index))
                        .small()
                        .ghost()
                        .label(if full {
                            "收起差异".to_owned()
                        } else {
                            format!("显示其余 {hidden} 行")
                        })
                        .on_click(move |_, _, cx| toggle(cx)),
                )
            })
    }
}

impl Line {
    fn render(&self, cx: &App) -> Div {
        let colors = &cx.theme().colors;
        let (prefix, color) = match self.kind {
            Kind::Added => ("+", added_color(cx)),
            Kind::Removed => ("−", colors.destructive_text),
            Kind::Context => (" ", colors.foreground),
            Kind::Path | Kind::Gap => ("", colors.muted_foreground),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .h(px(18.))
            .text_color(color)
            .when(!prefix.is_empty(), |row| {
                row.child(div().w_2().flex_none().child(prefix))
            })
            .child(div().min_w_0().truncate().child(self.text.clone()))
    }
}

fn added_color(cx: &App) -> gpui::Hsla {
    let background = cx.theme().colors.background;
    gpui::hsla(0.39, 0.70, if background.l < 0.5 { 0.68 } else { 0.32 }, 1.)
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
