use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, Entity, HighlightStyle, MouseButton, Pixels, Point, WeakEntity, prelude::*,
};
use rok_ui::prelude::ActiveTheme;

use super::{
    Conversation,
    markdown_view::{MarkdownText, MarkdownTextLayout},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct TextPosition {
    block: usize,
    offset: usize,
}

pub(super) struct Selection {
    pub(super) source: u64,
    pub(super) start: TextPosition,
    pub(super) end: TextPosition,
    pub(super) dragging: bool,
}

impl Selection {
    pub(super) fn range(&self, block: usize, len: usize) -> Option<Range<usize>> {
        let start = self.start.min(self.end);
        let end = self.start.max(self.end);
        if !(start.block..=end.block).contains(&block) {
            return None;
        }
        let from = if block == start.block {
            start.offset.min(len)
        } else {
            0
        };
        let to = if block == end.block {
            end.offset.min(len)
        } else {
            len
        };
        (from < to).then_some(from..to)
    }
}

struct TextBlock {
    text: String,
    layout: MarkdownTextLayout,
    preceding_breaks: usize,
}

#[derive(Clone)]
pub(super) struct SelectionSurface {
    owner: WeakEntity<Conversation>,
    source: u64,
    blocks: Rc<RefCell<Vec<TextBlock>>>,
}

impl SelectionSurface {
    pub(super) fn new(owner: &Entity<Conversation>, source: u64, cx: &App) -> Option<Self> {
        owner.read(cx).can_quote_transcript().then(|| Self {
            owner: owner.downgrade(),
            source,
            blocks: Rc::default(),
        })
    }

    pub(super) fn styled(
        &self,
        text: String,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        preceding_breaks: usize,
        cx: &App,
    ) -> MarkdownText {
        let length = text.len();
        let index = self.blocks.borrow().len();
        let selected = self
            .owner
            .read_with(cx, |view, _| {
                view.transcript_quote_range(self.source, index, length)
            })
            .ok()
            .flatten();
        let highlights = match selected {
            Some(range) => {
                selected_styles(highlights, range, cx.theme().colors.primary.opacity(0.22))
            }
            None => highlights,
        };
        let md_text = MarkdownText::new(text.clone(), highlights);
        self.blocks.borrow_mut().push(TextBlock {
            text,
            layout: md_text.layout().clone(),
            preceding_breaks,
        });
        md_text
    }

    pub(super) fn suppress_link(&self, cx: &App) -> bool {
        self.owner
            .read_with(cx, |view, _| view.transcript_quote_dragged(self.source))
            .unwrap_or(false)
    }

    fn locate(&self, point: Point<Pixels>, require_hit: bool) -> Option<TextPosition> {
        let blocks = self.blocks.borrow();
        let (block, text) = blocks
            .iter()
            .enumerate()
            .filter(|(_, text)| !require_hit || text.layout.bounds().contains(&point))
            .min_by_key(|(_, text)| {
                let bounds = text.layout.bounds();
                let vertical = (bounds.top() - point.y)
                    .max(point.y - bounds.bottom())
                    .max(gpui::px(0.));
                let horizontal = (bounds.left() - point.x)
                    .max(point.x - bounds.right())
                    .max(gpui::px(0.));
                (
                    f32::from(vertical).to_bits(),
                    f32::from(horizontal).to_bits(),
                )
            })?;
        let offset = match text.layout.index_for_position(point) {
            Ok(offset) => offset,
            Err(offset) if !require_hit => offset,
            Err(_) => return None,
        }
        .min(text.text.len());
        let offset = text.text.floor_char_boundary(offset);
        Some(TextPosition { block, offset })
    }

    fn excerpt(&self, selection: &Selection) -> String {
        let mut text = String::new();
        let blocks = self.blocks.borrow();
        let start = selection.start.min(selection.end).block;
        let end = selection.start.max(selection.end).block;
        for (block, entry) in blocks.iter().enumerate().take(end + 1).skip(start) {
            if block > start {
                text.extend(std::iter::repeat_n('\n', entry.preceding_breaks));
            }
            if let Some(range) = selection.range(block, entry.text.len())
                && let Some(fragment) = entry.text.get(range)
            {
                text.push_str(fragment);
            }
        }
        text
    }

    pub(super) fn attach(&self, element: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
        let press = self.clone();
        let motion = self.clone();
        let release = self.clone();
        element
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                press.begin(event.position, cx);
            })
            .on_mouse_move(move |event, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                if let Some(index) = motion.locate(event.position, false) {
                    let _ = motion.owner.update(cx, |view, cx| {
                        view.extend_transcript_quote(motion.source, index, cx)
                    });
                }
            })
            .on_mouse_up(MouseButton::Left, move |event, _, cx| {
                release.finish(event.position, cx);
            })
            .on_mouse_up_out(MouseButton::Left, {
                let release = self.clone();
                move |event, _, cx| release.finish(event.position, cx)
            })
    }

    fn begin(&self, at: Point<Pixels>, cx: &mut App) {
        if let Some(index) = self.locate(at, true) {
            let _ = self.owner.update(cx, |view, cx| {
                view.begin_transcript_quote(self.source, index, cx)
            });
        }
    }

    fn finish(&self, at: Point<Pixels>, cx: &mut App) {
        let _ = self.owner.update(cx, |view, cx| {
            if let Some(index) = self.locate(at, false) {
                view.extend_transcript_quote(self.source, index, cx);
            }
            view.finish_transcript_quote(self.source, at, |selection| self.excerpt(selection), cx);
        });
    }
}

fn selected_styles(
    styles: Vec<(Range<usize>, HighlightStyle)>,
    selected: Range<usize>,
    background: gpui::Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut edges = vec![selected.start, selected.end];
    edges.extend(
        styles
            .iter()
            .flat_map(|(range, _)| [range.start, range.end]),
    );
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .filter_map(|edges| {
            let range = edges[0]..edges[1];
            let previous = styles
                .iter()
                .find(|(existing, _)| existing.contains(&range.start));
            if selected.contains(&range.start) {
                let mut style = previous.map_or_else(HighlightStyle::default, |(_, style)| *style);
                style.background_color = Some(background);
                Some((range, style))
            } else {
                previous.map(|(_, style)| (range, *style))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::div;

    #[test]
    fn reverse_selection_keeps_unicode_and_only_logical_line_breaks() {
        let surface = SelectionSurface {
            owner: WeakEntity::new_invalid(),
            source: 1,
            blocks: Rc::default(),
        };
        for (text, preceding_breaks) in [("🎈甲", 0), ("乙", 0), ("丙后", 2)] {
            surface.blocks.borrow_mut().push(TextBlock {
                text: text.into(),
                layout: MarkdownText::new(text.into(), Vec::new()).layout().clone(),
                preceding_breaks,
            });
        }
        let selection = Selection {
            source: 1,
            start: TextPosition {
                block: 2,
                offset: "丙".len(),
            },
            end: TextPosition {
                block: 0,
                offset: "🎈".len(),
            },
            dragging: false,
        };
        assert_eq!(surface.excerpt(&selection), "甲乙\n\n丙");
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "uses native text layout in an isolated Windows GPUI window"]
    fn gpui_selects_multiple_blocks_and_inserts_then_removes_the_quote() {
        use gpui::{Context, Render, Window};

        struct Fixture {
            conversation: Entity<Conversation>,
            surface: Option<SelectionSurface>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let surface = SelectionSurface::new(&self.conversation, 1, cx).unwrap();
                let first = surface.styled("首段 🐈".into(), Vec::new(), 0, cx);
                let second = surface.styled("第二段".into(), Vec::new(), 1, cx);
                let body = div()
                    .id("quote-fixture")
                    .w(gpui::px(320.))
                    .flex()
                    .flex_col()
                    .p_4()
                    .gap_2()
                    .child(first)
                    .child(second);
                self.surface = Some(surface.clone());
                surface.attach(body)
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let completed = Rc::new(std::cell::Cell::new(false));
        let done = completed.clone();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                let (tx, rx) = async_channel::unbounded();
                let view = app
                    .open_window(
                        gpui::WindowOptions {
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, app| {
                            let conversation = app.new(|cx| {
                                let mut view = Conversation::with_location(
                                    Ok(directory.path().join("dshr")),
                                    Ok(directory.path().to_owned()),
                                    cx,
                                );
                                view.set_quote_test_transport(tx);
                                view
                            });
                            app.new(|_| Fixture {
                                conversation,
                                surface: None,
                            })
                        },
                    )
                    .unwrap();
                let window: gpui::AnyWindowHandle = view.into();
                window
                    .update(app, |_, window, app| {
                        window.draw(app).clear();
                    })
                    .unwrap();
                let (surface, start, end) = view
                    .read_with(app, |fixture, _| {
                        let surface = fixture.surface.as_ref().unwrap();
                        let blocks = surface.blocks.borrow();
                        let left = blocks[0].layout.position_for_index(0).unwrap()
                            + gpui::point(gpui::px(0.1), gpui::px(5.));
                        let right = blocks[1]
                            .layout
                            .position_for_index(blocks[1].text.len())
                            .unwrap()
                            + gpui::point(gpui::px(1.), gpui::px(5.));
                        (surface.clone(), left, right)
                    })
                    .unwrap();
                assert_eq!(
                    surface.locate(start, true),
                    Some(TextPosition {
                        block: 0,
                        offset: 0
                    }),
                    "start: {start:?}, bounds: {:?}",
                    surface.blocks.borrow()[0].layout.bounds()
                );
                assert_eq!(
                    surface.locate(end, false),
                    Some(TextPosition {
                        block: 1,
                        offset: "第二段".len()
                    }),
                    "end: {end:?}, bounds: {:?}",
                    surface.blocks.borrow()[1].layout.bounds()
                );
                surface.begin(start, app);
                surface.finish(end, app);
                let message = rx.try_recv().unwrap();
                assert_eq!(message["kind"], "quoteSelection");
                assert_eq!(message["text"], "首段 🐈\n第二段");
                view.update(app, |fixture, window, cx| {
                    fixture.conversation.update(cx, |conversation, cx| {
                        conversation.insert_draft_quote(
                            "首段 🐈\n第二段".into(),
                            "> 首段 🐈\n> 第二段".into(),
                            window,
                            cx,
                        );
                        let draft = conversation.composer_draft(cx);
                        assert_eq!(draft.serialized(), "> 首段 🐈\n> 第二段");
                        let id = draft.hosted_decorations()[0]["id"].as_u64().unwrap() as usize;
                        conversation.remove_draft_quote(id, window, cx);
                        assert!(conversation.composer_draft(cx).is_empty());
                    });
                })
                .unwrap();
                done.set(true);
                app.quit();
            });
        assert!(completed.get());
    }
}
