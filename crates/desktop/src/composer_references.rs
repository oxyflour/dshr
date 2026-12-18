use std::{
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context,
    EntityInputHandler, Pixels, TextRun, Window, canvas, div, point, prelude::*, px, size,
};
use rok_ui::prelude::{ActiveTheme, Icon, IconName, Textarea};
use serde_json::{Value, json};

use crate::file_preview::FilePreview;

use super::{Conversation, session_plugins::SessionResourceTarget};

// The native text layout needs a nonbreaking advance for the React decorator.
// The range is atomic and serializes as the original reference.
const CHIP_SPACE: char = '\u{a0}';
const CHIP_START: char = '\u{2060}';
const FONT_SIZE: Pixels = px(14.);
static NEXT_CHIP: AtomicUsize = AtomicUsize::new(1);
const PADDING_LEFT: Pixels = px(14.);
const PADDING_RIGHT: Pixels = px(8.);
const PADDING_TOP: Pixels = px(4.);
const PADDING_BOTTOM: Pixels = px(0.);

#[derive(Clone)]
pub(super) enum ReferenceKind {
    File(String),
    Folder,
    Session,
}

impl ReferenceKind {
    fn appearance(&self) -> &'static str {
        match self {
            Self::File(_) => "file",
            Self::Folder => "folder",
            Self::Session => "session",
        }
    }

    fn icon(&self) -> IconName {
        match self {
            Self::File(_) => IconName::File,
            Self::Folder => IconName::Folder,
            Self::Session => IconName::Link,
        }
    }
}

#[derive(Clone)]
pub(super) struct DraftReference {
    pub(super) label: String,
    pub(super) mention: String,
    pub(super) kind: ReferenceKind,
}

impl DraftReference {
    fn spaces(label: &str, window: &Window) -> usize {
        let label = label
            .chars()
            .take(96)
            .map(|ch| {
                if ch.is_whitespace() || ch.is_control() {
                    ' '
                } else {
                    ch
                }
            })
            .collect::<String>();
        let style = window.text_style();
        let measure = |text: String| {
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text.into(), FONT_SIZE, &[run], None)
                .width
        };
        let width = (measure(label) + px(28.)).min(px(240.));
        let space = measure(CHIP_SPACE.to_string()).max(px(1.));
        (f32::from(width) / f32::from(space)).ceil() as usize
    }
}

#[derive(Clone)]
enum Decoration {
    Reference(DraftReference),
    Quote { text: String, markdown: String },
}

impl Decoration {
    fn clipboard_text(&self) -> &str {
        match self {
            Self::Reference(reference) => &reference.mention,
            Self::Quote { markdown, .. } => markdown,
        }
    }
}

#[derive(Clone)]
struct Chip {
    id: usize,
    range: Range<usize>,
    decoration: Decoration,
}

#[derive(Clone, Default)]
pub(super) struct ComposerText {
    text: String,
    chips: Vec<Chip>,
}

impl ComposerText {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub(super) fn has_references(&self) -> bool {
        self.chips
            .iter()
            .any(|chip| matches!(chip.decoration, Decoration::Reference(_)))
    }

    pub(super) fn serialized(&self) -> String {
        let mut text = String::new();
        let mut cursor = 0;
        let mut quoted = false;
        for chip in self
            .chips
            .iter()
            .filter(|chip| matches!(chip.decoration, Decoration::Quote { .. }))
        {
            let between = self.serialize_range(cursor..chip.range.start);
            let between = between.trim();
            if !between.is_empty() {
                if quoted {
                    text.push_str("\n\n");
                }
                text.push_str(between);
            }
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(chip.decoration.clipboard_text());
            cursor = chip.range.end;
            quoted = true;
        }
        if quoted {
            let trailing = self.serialize_range(cursor..self.text.len());
            let trailing = trailing.trim();
            if !trailing.is_empty() {
                text.push_str("\n\n");
                text.push_str(trailing);
            }
            return text;
        }
        self.serialize_range(0..self.text.len())
    }

    pub(super) fn hosted_decorations(&self) -> Vec<Value> {
        self.chips
            .iter()
            .map(|chip| match &chip.decoration {
                Decoration::Reference(reference) => json!({
                    "id": chip.id, "label": reference.label,
                    "mention": reference.mention, "appearance": reference.kind.appearance(),
                }),
                Decoration::Quote { text, markdown } => {
                    json!({"id":chip.id, "quote":text, "markdown":markdown})
                }
            })
            .collect()
    }

    fn serialize_range(&self, range: Range<usize>) -> String {
        let mut text = String::new();
        let mut offset = range.start;
        for chip in &self.chips {
            if chip.range.start >= range.start && chip.range.end <= range.end {
                text.push_str(&self.text[offset..chip.range.start]);
                text.push_str(chip.decoration.clipboard_text());
                offset = chip.range.end;
            }
        }
        text.push_str(&self.text[offset..range.end]);
        text
    }

    pub(super) fn reconcile(&mut self, new: &str) {
        if self.text == new {
            return;
        }
        if self.chips.is_empty() {
            self.text = new.to_owned();
            return;
        }
        let prefix = self
            .text
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum::<usize>();
        let suffix = self.text[prefix..]
            .chars()
            .rev()
            .zip(new[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum::<usize>();
        self.replace(
            prefix..self.text.len() - suffix,
            &new[prefix..new.len() - suffix],
        );
    }

    fn replace(&mut self, range: Range<usize>, replacement: &str) {
        self.chips.retain_mut(|chip| {
            if chip.range.end <= range.start {
                true
            } else if chip.range.start >= range.end {
                chip.range.start = chip.range.start - range.len() + replacement.len();
                chip.range.end = chip.range.end - range.len() + replacement.len();
                true
            } else {
                false
            }
        });
        self.text.replace_range(range, replacement);
    }

    fn insert(
        &mut self,
        range: Range<usize>,
        reference: DraftReference,
        separator: bool,
        spaces: usize,
    ) -> String {
        self.insert_decoration(range, Decoration::Reference(reference), separator, spaces)
    }

    fn insert_decoration(
        &mut self,
        range: Range<usize>,
        decoration: Decoration,
        separator: bool,
        spaces: usize,
    ) -> String {
        let mut display = String::from(CHIP_START);
        display.extend(std::iter::repeat_n(CHIP_SPACE, spaces));
        let end = range.start + display.len();
        if !separator {
            display.push(' ');
        }
        self.replace(range.clone(), &display);
        let index = self
            .chips
            .partition_point(|chip| chip.range.start < range.start);
        self.chips.insert(
            index,
            Chip {
                id: NEXT_CHIP.fetch_add(1, Ordering::Relaxed),
                range: range.start..end,
                decoration,
            },
        );
        display
    }

    pub(super) fn append(&mut self, mut other: Self) {
        if other.is_empty() {
            return;
        }
        if !self.is_empty() {
            self.text.push_str("\n\n");
        }
        let offset = self.text.len();
        self.text.push_str(&other.text);
        for chip in &mut other.chips {
            chip.range.start += offset;
            chip.range.end += offset;
        }
        self.chips.append(&mut other.chips);
    }

    pub(super) fn intersects(&self, utf16: Range<usize>) -> bool {
        if self.chips.is_empty() {
            return false;
        }
        self.byte_range(utf16).is_some_and(|range| {
            self.chips
                .iter()
                .any(|chip| chip.range.start < range.end && range.start < chip.range.end)
        })
    }

    fn containing(&self, index: usize) -> Option<&Chip> {
        self.chips
            .iter()
            .find(|chip| chip.range.start < index && index < chip.range.end)
    }

    fn expand(&self, range: Range<usize>) -> Range<usize> {
        self.containing(range.start)
            .map_or(range.start, |chip| chip.range.start)
            ..self
                .containing(range.end)
                .map_or(range.end, |chip| chip.range.end)
    }

    pub(super) fn byte_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        Some(byte_offset(&self.text, range.start)?..byte_offset(&self.text, range.end)?)
    }

    fn utf16_range(&self, range: Range<usize>) -> Range<usize> {
        self.text[..range.start].encode_utf16().count()
            ..self.text[..range.end].encode_utf16().count()
    }
}

fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut offset = 0;
    for (index, ch) in text.char_indices() {
        if offset == units {
            return Some(index);
        }
        offset += ch.len_utf16();
    }
    (offset == units).then_some(text.len())
}

pub(super) enum ReferenceEdit {
    Move { forward: bool },
    Delete { forward: bool },
    Copy { cut: bool },
}

impl Conversation {
    pub(super) fn composer_draft(&self, cx: &App) -> ComposerText {
        let mut draft = self.composer_text.clone();
        draft.reconcile(self.composer.read(cx).text().as_ref());
        draft
    }

    pub(super) fn insert_draft_reference(
        &mut self,
        range: Range<usize>,
        reference: DraftReference,
        separator: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer_text = self.composer_draft(cx);
        if let Some(bytes) = self.composer_text.byte_range(range.clone()) {
            let spaces = DraftReference::spaces(&reference.label, window);
            let display = self
                .composer_text
                .insert(bytes, reference, separator, spaces);
            self.composer.update(cx, |input, cx| {
                input.replace_text_in_range(Some(range), &display, window, cx);
            });
        }
    }

    pub(super) fn insert_draft_quote(
        &mut self,
        text: String,
        markdown: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ui_preferences.message_quotes
            || !self.composer_enabled()
            || self.composer_submission_pending()
        {
            return;
        }
        let Some(selection) = self.composer.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_none().then(|| {
                input
                    .selected_text_range(false, window, cx)
                    .map(|selection| selection.range.end)
            })
        }) else {
            return;
        };
        self.composer_text = self.composer_draft(cx);
        let cursor = selection.unwrap_or_else(|| self.composer_text.text().encode_utf16().count());
        let Some(range) = self.composer_text.byte_range(cursor..cursor) else {
            return;
        };
        let end = self
            .composer_text
            .containing(range.start)
            .map_or(range.start, |chip| chip.range.end);
        let range = self.composer_text.utf16_range(end..end);
        let label = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let spaces = DraftReference::spaces(&label, window);
        let display = self.composer_text.insert_decoration(
            end..end,
            Decoration::Quote { text, markdown },
            false,
            spaces,
        );
        self.composer.update(cx, |input, cx| {
            input.replace_text_in_range(Some(range), &display, window, cx);
            window.focus(input.focus_handle_ref());
        });
    }

    pub(super) fn remove_draft_quote(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.composer_enabled() || self.composer_submission_pending() {
            return;
        }
        let mut draft = self.composer_draft(cx);
        let Some(chip) = draft
            .chips
            .iter()
            .find(|chip| chip.id == id && matches!(chip.decoration, Decoration::Quote { .. }))
        else {
            return;
        };
        let mut span = chip.range.clone();
        if draft.text[span.end..].starts_with(' ') {
            span.end += 1;
        }
        let range = draft.utf16_range(span.clone());
        let removed = self.composer.update(cx, |input, cx| {
            if input.marked_text_range(window, cx).is_some() {
                return false;
            }
            input.replace_text_in_range(Some(range), "", window, cx);
            window.focus(input.focus_handle_ref());
            true
        });
        if removed {
            draft.replace(span, "");
            self.composer_text = draft;
        }
    }

    pub(super) fn normalize_reference_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = &self.composer_text;
        if draft.chips.is_empty() || self.composer.read(cx).text().as_ref() != draft.text() {
            return;
        }
        self.composer.update(cx, |input, cx| {
            if input.marked_text_range(window, cx).is_some() {
                return;
            }
            let Some(selection) = input.selected_text_range(false, window, cx) else {
                return;
            };
            let Some(bytes) = draft.byte_range(selection.range) else {
                return;
            };
            let adjusted = if bytes.is_empty() {
                let Some(chip) = draft.containing(bytes.start) else {
                    return;
                };
                let offset = if bytes.start - chip.range.start < chip.range.end - bytes.start {
                    chip.range.start
                } else {
                    chip.range.end
                };
                offset..offset
            } else {
                draft.expand(bytes.clone())
            };
            if adjusted != bytes {
                set_selection(input, draft, adjusted, window, cx);
            }
        });
    }

    pub(super) fn edit_reference(
        &mut self,
        edit: ReferenceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer_text.chips.is_empty() {
            return;
        }
        self.composer_text = self.composer_draft(cx);
        let draft = &mut self.composer_text;
        if self.composer.update(cx, |input, cx| {
            if input.marked_text_range(window, cx).is_some() {
                return false;
            }
            let Some(selection) = input.selected_text_range(false, window, cx) else {
                return false;
            };
            let Some(bytes) = draft.byte_range(selection.range) else {
                return false;
            };
            match edit {
                ReferenceEdit::Move { forward } => {
                    if !bytes.is_empty() {
                        return false;
                    }
                    let cursor = if selection.reversed {
                        bytes.start
                    } else {
                        bytes.end
                    };
                    let chip = draft.chips.iter().find(|chip| {
                        if forward {
                            chip.range.start <= cursor && cursor < chip.range.end
                        } else {
                            chip.range.start < cursor && cursor <= chip.range.end
                        }
                    });
                    let Some(chip) = chip else {
                        return false;
                    };
                    let next = if forward {
                        chip.range.end
                    } else {
                        chip.range.start
                    };
                    set_selection(input, draft, next..next, window, cx);
                }
                ReferenceEdit::Delete { forward } => {
                    let span = if bytes.is_empty() {
                        let cursor = bytes.start;
                        draft
                            .chips
                            .iter()
                            .find(|chip| {
                                if forward {
                                    chip.range.start <= cursor && cursor < chip.range.end
                                } else {
                                    chip.range.start < cursor && cursor <= chip.range.end
                                }
                            })
                            .map(|chip| chip.range.clone())
                    } else {
                        Some(draft.expand(bytes))
                    };
                    let Some(span) = span else {
                        return false;
                    };
                    let range = draft.utf16_range(span.clone());
                    draft.replace(span, "");
                    input.replace_text_in_range(Some(range), "", window, cx);
                }
                ReferenceEdit::Copy { cut } => {
                    let span = draft.expand(bytes);
                    if span.is_empty()
                        || !draft.chips.iter().any(|chip| {
                            span.start <= chip.range.start && chip.range.end <= span.end
                        })
                    {
                        return false;
                    }
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        draft.serialize_range(span.clone()),
                    ));
                    if cut {
                        let range = draft.utf16_range(span.clone());
                        draft.replace(span, "");
                        input.replace_text_in_range(Some(range), "", window, cx);
                    }
                }
            }
            true
        }) {
            cx.stop_propagation();
        }
    }

    pub(super) fn composer_field(
        &self,
        enabled: bool,
        blank: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let text = self.composer.clone();
        let draft = self.composer_draft(cx);
        let view = cx.entity();
        let colors = &cx.theme().colors;
        let ink = if enabled {
            colors.primary
        } else {
            colors.muted_foreground
        };
        div()
            .id("native-composer-field")
            .relative()
            .w_full()
            .child(
                Textarea::new(&self.composer)
                    .disabled(!enabled)
                    .without_focus_ring()
                    .border_0()
                    .min_h(px(if blank { 52. } else { 36. }))
                    .pt(PADDING_TOP)
                    .pb(PADDING_BOTTOM)
                    .pl(PADDING_LEFT)
                    .pr(PADDING_RIGHT),
            )
            .when(!draft.chips.is_empty(), |field| {
                let elements = draft
                    .chips
                    .iter()
                    .map(|chip| {
                        self.react_draft_reference(chip.id, cx).unwrap_or_else(|| {
                            match &chip.decoration {
                                Decoration::Reference(reference) => div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .px(px(4.))
                                    .text_size(FONT_SIZE)
                                    .text_color(ink)
                                    .child(
                                        Icon::new(reference.kind.icon()).size(px(14.)).color(ink),
                                    )
                                    .child(reference.label.clone())
                                    .into_any_element(),
                                Decoration::Quote { text, .. } => div()
                                    .px(px(4.))
                                    .text_color(ink)
                                    .child(text.split_whitespace().collect::<Vec<_>>().join(" "))
                                    .into_any_element(),
                            }
                        })
                    })
                    .collect::<Vec<_>>();
                field.child(
                    canvas(
                        move |bounds, window, cx| {
                            if text.read(cx).text().as_ref() != draft.text() {
                                return Vec::new();
                            }
                            let origin = bounds.origin + point(PADDING_LEFT, PADDING_TOP);
                            let layout = Bounds::new(
                                origin,
                                bounds.size
                                    - size(
                                        PADDING_LEFT + PADDING_RIGHT,
                                        PADDING_TOP + PADDING_BOTTOM,
                                    ),
                            );
                            let positions = text.update(cx, |input, cx| {
                                draft
                                    .chips
                                    .iter()
                                    .map(|chip| {
                                        let range = draft.utf16_range(chip.range.clone());
                                        let start = input.bounds_for_range(
                                            range.start..range.start,
                                            layout,
                                            window,
                                            cx,
                                        )?;
                                        let end = input.bounds_for_range(
                                            range.end..range.end,
                                            layout,
                                            window,
                                            cx,
                                        )?;
                                        let right = if start.origin.y == end.origin.y {
                                            end.origin.x
                                        } else {
                                            layout.right()
                                        };
                                        (right > start.origin.x).then(|| {
                                            Bounds::from_corners(
                                                start.origin,
                                                point(right, start.bottom()),
                                            )
                                        })
                                    })
                                    .collect::<Vec<_>>()
                            });
                            window.with_content_mask(
                                Some(ContentMask { bounds: layout }),
                                |window| {
                                    positions
                                        .into_iter()
                                        .zip(elements)
                                        .filter_map(|(position, element)| {
                                            let position = position?;
                                            let mut element = div()
                                                .flex()
                                                .items_center()
                                                .overflow_hidden()
                                                .w(position.size.width)
                                                .h(position.size.height)
                                                .text_size(FONT_SIZE)
                                                .child(element)
                                                .into_any_element();
                                            element.prepaint_as_root(
                                                position.origin,
                                                position.size.map(AvailableSpace::Definite),
                                                window,
                                                cx,
                                            );
                                            Some(element)
                                        })
                                        .collect::<Vec<AnyElement>>()
                                },
                            )
                        },
                        |bounds, elements, window, cx| {
                            let layout = Bounds::new(
                                bounds.origin + point(PADDING_LEFT, PADDING_TOP),
                                bounds.size
                                    - size(
                                        PADDING_LEFT + PADDING_RIGHT,
                                        PADDING_TOP + PADDING_BOTTOM,
                                    ),
                            );
                            window.with_content_mask(
                                Some(ContentMask { bounds: layout }),
                                |window| {
                                    for mut element in elements {
                                        element.paint(window, cx);
                                    }
                                },
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .on_click(move |event, window, cx| {
                let state = view.read(cx);
                if !enabled
                    || !state.ui_preferences.references.ui
                    || state.composer_text.chips.is_empty()
                    || event.click_count() != 1
                {
                    return;
                }
                let input = state.composer.clone();
                let reference = input.update(cx, |input, cx| {
                    let selection = input.selected_text_range(false, window, cx)?;
                    if !selection.range.is_empty() {
                        return None;
                    }
                    input.character_index_for_point(event.position(), window, cx)
                });
                let Some(reference) = reference else {
                    return;
                };
                let state = view.read(cx);
                let Some(bytes) = state.composer_text.byte_range(reference..reference) else {
                    return;
                };
                let Some(chip) = state
                    .composer_text
                    .chips
                    .iter()
                    .find(|chip| chip.range.contains(&bytes.start))
                else {
                    return;
                };
                if let Decoration::Reference(DraftReference {
                    kind: ReferenceKind::File(path),
                    ..
                }) = &chip.decoration
                    && let Some(file) = FilePreview::new(path.clone(), None)
                    && let Some(target) = SessionResourceTarget::new(&view, cx)
                {
                    target.open(file, cx);
                }
            })
    }
}

fn set_selection(
    input: &mut rok_ui::prelude::InputState,
    draft: &ComposerText,
    span: Range<usize>,
    window: &mut Window,
    cx: &mut Context<rok_ui::prelude::InputState>,
) {
    let range = draft.utf16_range(span.clone());
    if range.is_empty() {
        input.replace_text_in_range(Some(range), "", window, cx);
    } else {
        let len = range.len();
        input.replace_and_mark_text_in_range(
            Some(range),
            &draft.text[span],
            Some(0..len),
            window,
            cx,
        );
        input.unmark_text(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(label: &str, mention: &str) -> DraftReference {
        DraftReference {
            label: label.to_owned(),
            mention: mention.to_owned(),
            kind: ReferenceKind::Session,
        }
    }

    #[test]
    fn duplicate_labels_keep_distinct_references_when_one_is_deleted() {
        let mut draft = ComposerText::default();
        draft.reconcile("🙂 @one tail");
        let first = draft.byte_range(3..7).unwrap();
        draft.insert(
            first,
            reference("会话 1", "@[会话 1](dsh-session:Im9uZSI)"),
            true,
            12,
        );
        let next = draft.text.len();
        draft.insert(
            next..next,
            reference("会话 1", "@[会话 1](dsh-session:InR3byI)"),
            true,
            12,
        );
        let first = draft.chips[0].range.clone();
        assert_eq!(
            draft.expand(first.start + CHIP_START.len_utf8()..first.end - 2),
            first
        );
        assert_eq!(
            draft.serialize_range(first.clone()),
            "@[会话 1](dsh-session:Im9uZSI)"
        );
        draft.replace(first, "");
        assert_eq!(draft.serialized(), "🙂  tail@[会话 1](dsh-session:InR3byI)");
    }

    #[test]
    fn draft_merge_and_plain_edits_preserve_serialization() {
        let mut draft = ComposerText::default();
        draft.reconcile("See @x");
        draft.insert(
            4..6,
            reference("Earlier log", "@[Earlier log](dsh-session:Ingi)"),
            false,
            13,
        );
        let mut other = ComposerText::default();
        other.reconcile("@docs");
        other.insert(
            0..5,
            DraftReference {
                label: "my note.md".into(),
                mention: "@\"docs folder/my note.md\"".into(),
                kind: ReferenceKind::File("docs folder/my note.md".into()),
            },
            false,
            13,
        );
        draft.append(other);
        let edited = format!("😀 {}", draft.text());
        draft.reconcile(&edited);
        assert_eq!(
            draft.serialized(),
            "😀 See @[Earlier log](dsh-session:Ingi) \n\n@\"docs folder/my note.md\" "
        );
        assert_eq!(
            &draft.text()[draft.chips[1].range.clone()],
            format!("{CHIP_START}{}", CHIP_SPACE.to_string().repeat(13))
        );
    }

    #[test]
    #[ignore = "uses a hidden Windows GPUI window and synthetic composition events"]
    fn marked_input_preserves_reference_and_defers_submission() {
        let checked = std::rc::Rc::new(std::cell::Cell::new(false));
        let completed = checked.clone();
        let fixture = tempfile::tempdir().unwrap();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                let options = gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                };
                let view = app
                    .open_window(options, |_, app| {
                        app.new(|cx| {
                            Conversation::with_location(
                                Ok(fixture.path().join("dshr")),
                                Ok(fixture.path().to_owned()),
                                cx,
                            )
                        })
                    })
                    .unwrap();
                view.update(app, verify_composition).unwrap();
                completed.set(true);
                app.quit();
            });
        assert!(checked.get());
    }

    fn verify_composition(
        this: &mut Conversation,
        window: &mut Window,
        cx: &mut Context<Conversation>,
    ) {
        let mention = "@[会话](dsh-session:Im9uZSI)";
        this.composer
            .update(cx, |input, cx| input.set_text("🙂 @one", cx));
        this.insert_draft_reference(3..7, reference("会话", mention), false, window, cx);
        let before = this.composer_draft(cx);
        let chip = before.chips[0].range.start;
        this.composer.update(cx, |input, cx| {
            set_selection(input, &before, chip..chip, window, cx);
            input.replace_and_mark_text_in_range(None, "@ni", Some(3..3), window, cx);
        });
        this.submit_key(false, window, cx);
        this.submit_key(true, window, cx);
        assert!(!this.turn_started);
        this.react_input_key("tab", window, cx);
        assert_eq!(
            this.composer_draft(cx).serialized(),
            format!("🙂 @ni{mention} ")
        );

        this.composer.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "nihao", Some(5..5), window, cx);
            input.replace_text_in_range(None, "", window, cx);
            assert!(input.marked_text_range(window, cx).is_none());
        });
        assert_eq!(this.composer_draft(cx).serialized(), before.serialized());

        this.composer.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "nihao", Some(5..5), window, cx);
            input.replace_text_in_range(None, "你好", window, cx);
            assert!(input.marked_text_range(window, cx).is_none());
        });
        let composed = this.composer_draft(cx);
        assert_eq!(composed.serialized(), format!("🙂 你好{mention} "));
        let chip = &composed.chips[0].range;
        let interior = chip.start + CHIP_START.len_utf8()..chip.end - CHIP_SPACE.len_utf8();
        assert_eq!(composed.serialize_range(composed.expand(interior)), mention);
    }

    #[test]
    fn quotes_serialize_with_standalone_markdown_boundaries() {
        let mut draft = ComposerText::default();
        draft.reconcile("前文 后文");
        let cursor = "前文 ".len();
        draft.insert_decoration(
            cursor..cursor,
            Decoration::Quote {
                text: "有空行\n\n🐈".into(),
                markdown: "> 有空行\n> \n> 🐈".into(),
            },
            false,
            12,
        );
        assert!(!draft.has_references());
        assert_eq!(draft.serialized(), "前文\n\n> 有空行\n> \n> 🐈\n\n后文");
        let chip = draft.chips[0].range.clone();
        assert_eq!(draft.serialize_range(chip.clone()), "> 有空行\n> \n> 🐈");
        draft.replace(chip, "");
        assert!(draft.hosted_decorations().is_empty());
    }
}
