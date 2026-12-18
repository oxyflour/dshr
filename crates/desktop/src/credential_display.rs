use std::{
    borrow::Cow,
    ops::Range,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui::{
    AnyElement, App, Div, Entity, Font, Hsla, PathBuilder, Pixels, TextRun, Window, canvas, div,
    point, prelude::*, px,
};
use regex::Regex;
use rok_ui::prelude::{ActiveTheme, Button, Icon, IconName};

use crate::file_preview::FilePreview;

use super::{
    Conversation, Message, file_references, message_quotes, session_plugins::SessionResourceTarget,
};

static MATCH_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"-----BEGIN |://|sk-|AIza|gh[opusr]_|github_pat_|glpat-|npm_|hf_|",
        r"AKIA|ASIA|LTAI|AKID|xox[abprs]-|[sr]k_(?:live|test)_|whsec_|eyJ",
    ))
    .expect("credential format prefixes")
});
static KEY_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^-----BEGIN [A-Z0-9 ]{0,40}PRIVATE KEY-----").expect("private key header")
});
static KEY_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----END [A-Z0-9 ]{0,40}PRIVATE KEY-----").expect("private key footer")
});
static WHOLE_URL_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)[a-z][a-z0-9+.-]{1,15}$").expect("credential address scheme")
});
static NEXT_DISPLAY_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    PrivateKey,
    Password,
    Token,
}

struct Match {
    range: Range<usize>,
    format: Format,
}

enum InlineItem<'a> {
    File(&'a str),
    Session(&'a str),
    Quote(String),
}

fn intersects(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn inline_items<'a>(
    message: &'a Message,
    credentials: &[Match],
    show_references: bool,
    show_quotes: bool,
) -> Vec<(Range<usize>, InlineItem<'a>)> {
    let mut items = if show_quotes {
        message_quotes::ranges(&message.text)
            .map(|(range, excerpt)| (range, InlineItem::Quote(excerpt)))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if show_references {
        items.extend(inline_references(message, &items));
    }
    // Keep the existing credential toggles when a quote contains a credential.
    items.retain(|(range, _)| {
        credentials
            .iter()
            .all(|item| !intersects(range, &item.range))
    });
    items.sort_unstable_by_key(|(range, _)| range.start);
    items
}

fn inline_references<'a>(
    message: &'a Message,
    quotes: &[(Range<usize>, InlineItem<'_>)],
) -> Vec<(Range<usize>, InlineItem<'a>)> {
    let mut labels = message.session_references.iter().collect::<Vec<_>>();
    labels.sort_unstable_by_key(|label| std::cmp::Reverse(label.len()));
    let mut references = Vec::new();
    for label in labels {
        let mention = format!("@{label}");
        for (start, _) in message.text.match_indices(&mention) {
            let range = start..start + mention.len();
            if message.text[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_whitespace())
                || references
                    .iter()
                    .chain(quotes)
                    .any(|(existing, _)| intersects(&range, existing))
            {
                continue;
            }
            references.push((range, InlineItem::Session(label.as_str())));
        }
    }
    let files = file_references::sent_references(&message.text)
        .filter(|(range, _)| {
            references
                .iter()
                .chain(quotes)
                .all(|(existing, _)| !intersects(range, existing))
        })
        .map(|(range, path)| (range, InlineItem::File(path)))
        .collect::<Vec<_>>();
    references.extend(files);
    references
}

pub(super) struct CredentialDisplay {
    id: u64,
    matches: Vec<Match>,
}

impl CredentialDisplay {
    pub(super) fn new(text: &str) -> Self {
        Self {
            id: NEXT_DISPLAY_ID.fetch_add(1, Ordering::Relaxed),
            matches: credential_matches(text),
        }
    }

    fn value<'a>(&self, raw: &'a str, index: usize, revealed: bool) -> Cow<'a, str> {
        let item = &self.matches[index];
        let original = &raw[item.range.clone()];
        if revealed {
            Cow::Borrowed(original)
        } else {
            Cow::Owned(mask(original, item.format))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_user_text(
    message: &Message,
    row: usize,
    font_size: f32,
    max_width: Pixels,
    mask_credentials: bool,
    view: &Entity<Conversation>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let display = mask_credentials.then(|| {
        message
            .credentials
            .get_or_init(|| CredentialDisplay::new(&message.text))
    });
    let credentials = display.map_or(&[][..], |display| display.matches.as_slice());
    let conversation = view.read(cx);
    let items = inline_items(
        message,
        credentials,
        conversation.ui_preferences.references.ui,
        conversation.ui_preferences.message_quotes,
    );
    if credentials.is_empty() && items.is_empty() {
        return message.text.clone().into_any_element();
    }
    let id = display.map_or(0, |display| display.id);
    let revealed = &conversation.revealed_credentials;
    let color = cx.theme().colors.muted_foreground;
    let line_height = px(font_size * (22. / 14.));
    let icon_size = px(font_size * 0.875);
    let button_size = icon_size + px(5.);
    let layout = InlineTextLayout {
        window,
        line_height,
        max_width,
        font_size: px(font_size),
    };
    let mut mono = window.text_style().font();
    mono.family = "Consolas".into();
    let mut rows = Vec::new();
    let mut line = Vec::new();
    let mut offset = 0;
    let mut items = items.into_iter().enumerate().peekable();
    let resources = SessionResourceTarget::new(view, cx);
    let mut prose_until =
        |end: usize, offset: &mut usize, rows: &mut Vec<Div>, line: &mut Vec<AnyElement>| {
            while let Some((index, (range, item))) =
                items.next_if(|(_, (range, _))| range.start < end)
            {
                let preceding = &message.text[*offset..range.start];
                if matches!(item, InlineItem::Quote(_))
                    && let Some(prose) = preceding.strip_suffix("\n\n")
                {
                    layout.append_prose(prose, rows, line);
                    layout.append_prose(" ", rows, line);
                } else {
                    layout.append_prose(preceding, rows, line);
                }
                *offset = range.end;
                let path = match item {
                    InlineItem::Quote(excerpt) => {
                        line.push(message_quotes::preview(index, excerpt, max_width, cx));
                        if message.text[*offset..end].starts_with("\n\n") {
                            layout.append_prose(" ", rows, line);
                            *offset += 2;
                        }
                        continue;
                    }
                    InlineItem::Session(label) => {
                        line.push(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_1()
                                .px_1()
                                .max_w(max_width)
                                .child(Icon::new(IconName::Link).size(icon_size))
                                .child(div().truncate().child(label.to_owned()))
                                .into_any_element(),
                        );
                        continue;
                    }
                    InlineItem::File(path) => path,
                };
                let label = path
                    .rsplit(['/', '\\'])
                    .find(|part| !part.is_empty())
                    .unwrap_or(path);
                let folder = path.ends_with('/');
                let icon = if folder {
                    IconName::Folder
                } else {
                    IconName::File
                };
                let control = Button::new(("sent-file-reference", index))
                    .ghost()
                    .small()
                    .h(line_height)
                    .px_1()
                    .flex_none()
                    .max_w(max_width)
                    .icon(icon)
                    .label(if folder {
                        format!("{label}/")
                    } else {
                        label.to_owned()
                    })
                    .tooltip(path.to_owned());
                line.push(
                    match (
                        folder,
                        resources.clone(),
                        FilePreview::new(path.to_owned(), None),
                    ) {
                        (false, Some(target), Some(file)) => control
                            .on_click(move |_, _, cx| {
                                target.open(file.clone(), cx);
                            })
                            .into_any_element(),
                        _ => control.disabled(true).into_any_element(),
                    },
                );
            }
            layout.append_prose(&message.text[*offset..end], rows, line);
            *offset = end;
        };
    for (index, item) in credentials.iter().enumerate() {
        prose_until(item.range.start, &mut offset, &mut rows, &mut line);
        let is_revealed = revealed.contains(&(id, index));
        let reveal_view = view.downgrade();
        let toggle = Button::new(("credential-toggle", index))
            .ghost()
            .small()
            .w(button_size)
            .h(button_size)
            .p_0()
            .flex_none()
            .tooltip(if is_revealed {
                "隐藏密钥"
            } else {
                "显示密钥"
            })
            .child(visibility_icon(is_revealed, icon_size, color))
            .on_click(move |_, _, cx| {
                let _ = reveal_view.update(cx, |this, cx| {
                    this.toggle_credential(row, id, index, cx);
                });
            });
        let value = display
            .expect("the credential display owns its matches")
            .value(&message.text, index, is_revealed)
            .into_owned();
        let width = measured_width(window, &value, &mono, icon_size)
            .min((max_width - button_size).max(px(8.)));
        line.push(
            div()
                .flex()
                .flex_none()
                .items_center()
                .child(
                    div()
                        .w(width)
                        .flex_none()
                        .font_family("Consolas")
                        .text_size(icon_size)
                        .child(value),
                )
                .child(toggle)
                .into_any_element(),
        );
        offset = item.range.end;
    }
    prose_until(message.text.len(), &mut offset, &mut rows, &mut line);
    rows.push(inline_line(line, line_height));

    div()
        .id(("credential-display", id as usize))
        .flex()
        .flex_col()
        .items_end()
        .gap_1()
        .child(div().min_w_0().flex().flex_col().children(rows))
        .into_any_element()
}

fn inline_line(items: Vec<AnyElement>, line_height: Pixels) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .min_w_0()
        .min_h(line_height)
        .children(items)
}

struct InlineTextLayout<'a> {
    window: &'a Window,
    line_height: Pixels,
    max_width: Pixels,
    font_size: Pixels,
}

impl InlineTextLayout<'_> {
    fn append_prose(&self, text: &str, rows: &mut Vec<Div>, line: &mut Vec<AnyElement>) {
        let font = self.window.text_style().font();
        for part in text.split_inclusive('\n') {
            let chunk = part.strip_suffix('\n').map_or(part, |content| {
                content.strip_suffix('\r').unwrap_or(content)
            });
            let mut start = 0;
            for (end, _) in unicode_linebreak::linebreaks(chunk) {
                if end > start {
                    let piece = &chunk[start..end];
                    let width = measured_width(self.window, piece, &font, self.font_size);
                    line.push(
                        div()
                            .flex_none()
                            .w(width.min(self.max_width))
                            .child(piece.to_owned())
                            .into_any_element(),
                    );
                }
                start = end;
            }
            if part.ends_with('\n') {
                rows.push(inline_line(std::mem::take(line), self.line_height));
            }
        }
    }
}

fn measured_width(window: &Window, text: &str, font: &Font, font_size: Pixels) -> Pixels {
    text.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let run = TextRun {
                len: line.len(),
                font: font.clone(),
                color: window.text_style().color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .layout_line(line, font_size, &[run], None)
                .width
        })
        .fold(px(0.), Pixels::max)
        .ceil()
}

fn visibility_icon(revealed: bool, size: Pixels, color: Hsla) -> Div {
    div()
        .relative()
        .size(size)
        .child(Icon::new(IconName::Eye).size(size).color(color))
        .when(revealed, |icon| {
            icon.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let mut slash = PathBuilder::stroke(px(1.4));
                        slash.move_to(point(bounds.left() + px(1.), bounds.top() + px(1.)));
                        slash.line_to(point(bounds.right() - px(1.), bounds.bottom() - px(1.)));
                        if let Ok(slash) = slash.build() {
                            window.paint_path(slash, color);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        })
}

impl Conversation {
    fn toggle_credential(
        &mut self,
        row: usize,
        id: u64,
        index: usize,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.ui_preferences.mask_credentials
            && matches!(self.messages.get(row), Some(super::session_transcript::Row::Message(message))
                if message.credentials.get().is_some_and(|display| display.id == id))
        {
            if !self.revealed_credentials.remove(&(id, index)) {
                self.revealed_credentials.insert((id, index));
            }
            self.update_transcript(super::session_transcript::ReplaceRows::one(row));
            cx.notify();
        }
    }
}

pub(super) fn mask_text(text: &str) -> String {
    let mut masked = String::new();
    let mut cursor = 0;
    for item in credential_matches(text) {
        masked.push_str(&text[cursor..item.range.start]);
        masked.push_str(&mask(&text[item.range.clone()], item.format));
        cursor = item.range.end;
    }
    masked.push_str(&text[cursor..]);
    masked
}

fn credential_matches(text: &str) -> Vec<Match> {
    let mut cursor = 0;
    let mut matches = Vec::new();
    let mut key_footer: Option<Range<usize>> = None;
    while let Some(prefix) = MATCH_START.find_at(text, cursor) {
        // A key header can start at the last hyphen of a preceding format.
        cursor = prefix.start() + 1;
        let at = prefix.start();
        let range = match prefix.as_str() {
            "-----BEGIN " => {
                let Some(header) = KEY_HEADER.find(&text[at..]) else {
                    continue;
                };
                let after_header = at + header.end();
                if key_footer
                    .as_ref()
                    .is_none_or(|end| end.start < after_header)
                {
                    key_footer = Some(
                        KEY_END
                            .find_at(text, after_header)
                            .map_or(text.len()..text.len(), |end| end.range()),
                    );
                }
                at..key_footer.as_ref().expect("key block end").end
            }
            "://" => {
                let Some(range) = password_range(text, at, prefix.end()) else {
                    continue;
                };
                range
            }
            token => {
                if at > 0 && word(text.as_bytes()[at - 1]) {
                    continue;
                }
                let Some(end) = token_end(text.as_bytes(), token, prefix.end()) else {
                    continue;
                };
                at..end
            }
        };
        let format = match prefix.as_str() {
            "-----BEGIN " => Format::PrivateKey,
            "://" => Format::Password,
            _ => Format::Token,
        };
        matches.push(Match { range, format });
    }
    matches.sort_by_key(|item| (item.range.start, item.format));
    let mut merged: Vec<Match> = Vec::with_capacity(matches.len());
    for item in matches {
        if let Some(previous) = merged.last_mut()
            && item.range.start < previous.range.end
        {
            previous.range.end = previous.range.end.max(item.range.end);
        } else {
            merged.push(item);
        }
    }
    merged
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn key_char(byte: u8) -> bool {
    word(byte) || byte == b'-'
}

fn run_end(text: &[u8], start: usize, accepts: impl Fn(u8) -> bool) -> usize {
    start
        + text[start..]
            .iter()
            .take_while(|&&byte| accepts(byte))
            .count()
}

fn token_end(text: &[u8], prefix: &str, start: usize) -> Option<usize> {
    let alnum = |byte: u8| byte.is_ascii_alphanumeric();
    let upper = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    let dash = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    let (accepts, min, max): (fn(u8) -> bool, usize, Option<usize>) = match prefix {
        "sk-" | "glpat-" => (key_char, 20, None),
        "AIza" => (key_char, 35, None),
        "eyJ" => (key_char, 8, Some(2048)),
        "github_pat_" => (word, 22, None),
        "hf_" => (alnum, 30, None),
        "AKIA" | "ASIA" => (upper, 16, Some(16)),
        "LTAI" => (alnum, 12, Some(20)),
        "AKID" => (alnum, 28, Some(36)),
        "xoxa-" | "xoxb-" | "xoxp-" | "xoxr-" | "xoxs-" => (dash, 10, None),
        "sk_live_" | "sk_test_" | "rk_live_" | "rk_test_" => (alnum, 16, None),
        "whsec_" => (alnum, 24, None),
        _ => (alnum, 36, None),
    };
    let end = run_end(text, start, accepts);
    let length = end - start;
    if length < min || max.is_some_and(|limit| length > limit) {
        return None;
    }
    match prefix {
        "sk-" => text[start..end]
            .iter()
            .take(256)
            .any(u8::is_ascii_digit)
            .then_some(end),
        "AIza" => Some(start + min),
        "eyJ" => {
            if !text[end..].starts_with(b".eyJ") {
                return None;
            }
            let payload = end + 4;
            let signature = run_end(text, payload, key_char);
            if signature - payload < min || text.get(signature) != Some(&b'.') {
                return None;
            }
            let end = run_end(text, signature + 1, key_char);
            (end - signature > min).then_some(end)
        }
        _ if max.is_some() && text.get(end).is_some_and(|&byte| word(byte)) => None,
        _ => Some(end),
    }
}

fn password_range(text: &str, scheme_end: usize, authority: usize) -> Option<Range<usize>> {
    // Bound the scheme scan by the longest valid scheme and its preceding byte.
    let start = text.floor_char_boundary(scheme_end.saturating_sub(17));
    if !WHOLE_URL_SCHEME.is_match(&text[start..scheme_end]) {
        return None;
    }
    let end_part = |from: usize, user: bool| {
        text[from..]
            .char_indices()
            .find(|&(_, c)| {
                matches!(c, '/' | '@' | '?' | '#' | '\u{feff}')
                    || (c.is_whitespace() && c != '\u{85}')
                    || (user && c == ':')
            })
            .map_or(text.len(), |(offset, _)| from + offset)
    };
    let user_end = end_part(authority, true);
    if text.as_bytes().get(user_end) != Some(&b':')
        || text[authority..user_end].encode_utf16().count() > 256
    {
        return None;
    }
    let start = user_end + 1;
    let end = end_part(start, false);
    (end > start && text.as_bytes().get(end) == Some(&b'@')).then_some(start..end)
}

fn mask(raw: &str, format: Format) -> String {
    let (start, end) = match format {
        Format::Token => (8, raw.len()),
        Format::Password => (0, raw.len()),
        Format::PrivateKey => {
            let start = raw.find('\n').map_or(0, |index| index + 1);
            let end = raw[start..]
                .rfind("\n-----END")
                .map_or(raw.len(), |index| start + index);
            (start, end)
        }
    };
    let mut masked = String::with_capacity(raw.len());
    masked.push_str(&raw[..start]);
    masked.extend(
        raw[start..end]
            .chars()
            .map(|ch| if matches!(ch, '\r' | '\n') { ch } else { '*' }),
    );
    masked.push_str(&raw[end..]);
    masked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_keep_embedded_references_literal_and_preserve_credential_controls() {
        let message = Message::from_wire(super::super::MessageRole::User, &serde_json::json!({
            "role": "user",
            "content": [{
                "type": "text",
                "text": "> @note.md and **literal**\n\n> sk-fixtureTOKEN1abcdefghijklm @private.md\n\nOpen @report.md"
            }]
        }))
        .unwrap();
        let credentials = credential_matches(&message.text);
        assert_eq!(credentials.len(), 1);
        let items = inline_items(&message, &credentials, true, true);
        assert_eq!(items.len(), 2);
        assert!(
            matches!(&items[0].1, InlineItem::Quote(excerpt) if excerpt == "@note.md and **literal**")
        );
        assert!(matches!(items[1].1, InlineItem::File("report.md")));
        let disabled = inline_items(&message, &credentials, true, false);
        assert!(
            disabled
                .iter()
                .all(|(_, item)| !matches!(item, InlineItem::Quote(_)))
        );
    }

    #[test]
    fn masks_the_same_ranges_as_the_locked_web_matcher() {
        let fake = "sk-fixtureTOKEN1abcdefghijklm";
        let examples = [
            (
                format!("开头 {fake} 尾巴"),
                vec!["sk-fixtu*********************"],
            ),
            (
                "Email test@example.invalid and sk-short and user=fixture".into(),
                vec![],
            ),
            (
                "eyJabcdefgh.eyJabcdefgh.abcdefgh".into(),
                vec!["eyJabcde************************"],
            ),
            (
                format!("https://sample:{fake}@example.invalid/end"),
                vec!["*****************************"],
            ),
            ("https://:密码😀@example.invalid/".into(), vec!["***"]),
            (
                "xoxb-fakeToken1Example and LTAI01234567890123".into(),
                vec!["xoxb-fak**************", "LTAI0123**********"],
            ),
            (
                format!("dos{fake} ghp_123456789012345678901234567890123456"),
                vec!["ghp_1234********************************"],
            ),
            (
                "-----BEGIN TEST PRIVATE KEY-----\n虚拟⚿一\r\nXYZ\n-----END TEST PRIVATE KEY-----"
                    .into(),
                vec![
                    "-----BEGIN TEST PRIVATE KEY-----\n****\r\n***\n-----END TEST PRIVATE KEY-----",
                ],
            ),
            (
                "-----BEGIN TEST PRIVATE KEY-----\n虚拟⚿一".into(),
                vec!["-----BEGIN TEST PRIVATE KEY-----\n****"],
            ),
        ];
        for (text, expected) in examples {
            let masked: Vec<_> = credential_matches(&text)
                .iter()
                .map(|item| mask(&text[item.range.clone()], item.format))
                .collect();
            assert_eq!(masked, expected);
        }
    }

    #[test]
    fn reveals_only_the_selected_credential_and_keeps_original_text() {
        let first = "sk-fixtureTOKEN1abcdefghijklm";
        let secret_text = format!("{first}\nhttps://:密码😀@example.invalid/");
        let display = CredentialDisplay::new(&secret_text);
        assert_eq!(display.value(&secret_text, 0, true), first);
        assert_eq!(display.value(&secret_text, 1, false), "***");
        assert!(secret_text.contains("密码😀"));
        assert_ne!(display.value(&secret_text, 0, false), first);
        assert_eq!(display.value(&secret_text, 1, true), "密码😀");
    }
}
