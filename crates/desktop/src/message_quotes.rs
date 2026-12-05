use std::{ops::Range, sync::LazyLock};

use gpui::{AnyElement, Pixels, div, prelude::*};
use regex::Regex;
use rok_ui::prelude::{ActiveTheme, Tooltip};

static QUOTED_LINES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\A|[\r\n\u{2028}\u{2029}])( {0,3}>[^\r\n]*(?:\r?\n {0,3}>[^\r\n]*)*)")
        .expect("explicit Markdown quote lines")
});
static QUOTE_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\A|[\n\u{2028}\u{2029}]) {0,3}>[ \t]?").expect("Markdown quote marker")
});

pub(super) fn ranges(text: &str) -> impl Iterator<Item = (Range<usize>, String)> + '_ {
    QUOTED_LINES.captures_iter(text).filter_map(|capture| {
        let quoted = capture.get(1)?;
        let normalized = quoted.as_str().replace("\r\n", "\n").replace('\r', "\n");
        let excerpt = QUOTE_MARKER.replace_all(&normalized, "$1");
        (!excerpt.trim().is_empty()).then(|| (quoted.range(), excerpt.into_owned()))
    })
}

pub(super) fn preview(
    index: usize,
    excerpt: String,
    max_width: Pixels,
    cx: &gpui::App,
) -> AnyElement {
    let label = excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    let colors = &cx.theme().colors;
    div()
        .id(("message-quote", index))
        .flex_none()
        .max_w(max_width)
        .min_w_0()
        .border_l_2()
        .border_color(colors.muted_foreground)
        .text_color(colors.muted_foreground)
        .px_1()
        .tooltip(Tooltip::text(excerpt))
        .child(div().truncate().child(label))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_nonblank_quote_lines_are_decoded() {
        let text = "比较 3 > 2\n\n  > **字面**\r\n>\t@file.md\r\n> > nested\n\n    > code\n> \n\n正文\n> 🐈";
        let excerpts = ranges(text)
            .map(|(range, excerpt)| (&text[range], excerpt))
            .collect::<Vec<_>>();
        assert_eq!(
            excerpts,
            [
                (
                    "  > **字面**\r\n>\t@file.md\r\n> > nested",
                    "**字面**\n@file.md\n> nested".into()
                ),
                ("> 🐈", "🐈".into())
            ]
        );
    }
}
