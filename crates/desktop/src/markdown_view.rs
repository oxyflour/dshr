use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    ops::Range,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use dshr_plugin_host::{CodeDiffKind, CodeDiffRow, code_diff_lines};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ClickEvent, Div, Element, ElementId, Entity,
    FontStyle, FontWeight, GlobalElementId, HighlightStyle, InspectorElementId, IntoElement,
    LayoutId, MouseButton, Pixels, Point, SharedString, Size, StrikethroughStyle, StyledImage,
    TextAlign, TextRun, TextStyle, UnderlineStyle, WhiteSpace, Window, WrappedLine, div,
    prelude::*, px,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag};
use rok_ui::prelude::{ActiveTheme, ThemeColors};
use serde::{Deserialize, Serialize};

use crate::file_preview::FilePreview;

use super::{
    Conversation,
    code_highlights::{self, CodeContent, CodeHighlights},
    markdown_images::MarkdownImage,
    message_quotes::SelectionSurface,
    session_plugins::SessionResourceTarget,
};

#[derive(Clone)]
pub(super) struct MarkdownScrollViewport {
    pub(super) handle: gpui::ScrollHandle,
    pub(super) keep_top: f32,
    pub(super) keep_bottom: f32,
    pub(super) viewport_width_q: u32,
}

#[derive(Default)]
struct MarkdownBlockMetrics {
    viewport_width_q: u32,
    font_size_q: u32,
    blocks: Vec<Option<(f32, f32)>>,
}

impl MarkdownBlockMetrics {
    fn sync(&mut self, viewport_width_q: u32, font_size_q: u32, count: usize) {
        if self.viewport_width_q != viewport_width_q
            || self.font_size_q != font_size_q
            || self.blocks.len() != count
        {
            self.viewport_width_q = viewport_width_q;
            self.font_size_q = font_size_q;
            self.blocks = vec![None; count];
        }
    }

    fn clear(&mut self) {
        self.blocks.clear();
    }
}

#[derive(Default)]
pub(super) struct Markdown {
    parsed: OnceCell<(Vec<Node>, std::collections::HashMap<String, [u8; 32]>)>,
    images: std::collections::HashMap<String, Arc<gpui::RenderImage>>,
    code_wrap: RefCell<Vec<Arc<AtomicBool>>>,
    block_metrics: Arc<Mutex<MarkdownBlockMetrics>>,
    image_epoch: OnceCell<u64>,
}

#[derive(Serialize)]
pub(super) struct Fence {
    lang: String,
    code: String,
    meta: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum FenceBodyKind {
    Code { diff: bool, wrapped: bool },
    Math,
}

pub(super) type FenceBody<'a> = dyn Fn(FenceBodyKind) -> AnyElement + 'a;
pub(super) type FenceRenderer<'a> = dyn Fn(usize, &FenceBody<'_>) -> Option<AnyElement> + 'a;

impl Markdown {
    pub(super) fn with_images(
        images: std::collections::HashMap<String, Arc<gpui::RenderImage>>,
    ) -> Self {
        Self {
            images,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn has_image(&self, key: &str) -> bool {
        self.images.contains_key(key)
    }

    pub(super) fn clear(&mut self) {
        self.parsed.take();
        self.block_metrics.lock().unwrap().clear();
    }

    pub(super) fn render(
        &self,
        source: &str,
        index: usize,
        font_size: f32,
        cx: &App,
    ) -> AnyElement {
        self.render_with_files(source, index, font_size, None, false, None, cx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_with_files(
        &self,
        source: &str,
        index: usize,
        font_size: f32,
        files: Option<SessionResourceTarget>,
        streaming: bool,
        select: Option<&Entity<Conversation>>,
        cx: &App,
    ) -> AnyElement {
        self.render_with_fences(source, index, font_size, files, streaming, select, None, cx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_with_fences(
        &self,
        source: &str,
        index: usize,
        font_size: f32,
        files: Option<SessionResourceTarget>,
        streaming: bool,
        select: Option<&Entity<Conversation>>,
        fences: Option<&FenceRenderer<'_>>,
        cx: &App,
    ) -> AnyElement {
        self.render_with_fences_in_viewport(
            source, index, font_size, files, streaming, select, fences, None, cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_with_fences_in_viewport(
        &self,
        source: &str,
        index: usize,
        font_size: f32,
        files: Option<SessionResourceTarget>,
        streaming: bool,
        select: Option<&Entity<Conversation>>,
        fences: Option<&FenceRenderer<'_>>,
        viewport: Option<MarkdownScrollViewport>,
        cx: &App,
    ) -> AnyElement {
        static NEXT_IMAGE_EPOCH: AtomicU64 = AtomicU64::new(1);
        let (nodes, digests) = self.parsed(source);
        let image_epoch = *self
            .image_epoch
            .get_or_init(|| NEXT_IMAGE_EPOCH.fetch_add(1, Ordering::Relaxed));
        let selection = select
            .filter(|_| !streaming)
            .and_then(|owner| SelectionSurface::new(owner, image_epoch, cx));
        let mut renderer = Renderer {
            colors: &cx.theme().colors,
            code_highlights: cx.try_global::<CodeHighlights>(),
            digests: Some(digests),
            dark: cx.theme().mode.is_dark(),
            images: &self.images,
            code_wrap: &self.code_wrap,
            next_code: 0,
            next_fence: 0,
            fences,
            font_size,
            next_id: 0,
            files,
            streaming,
            image_epoch,
            selection: selection.clone(),
            cx,
        };
        let font_size_q = (font_size * 4.0).round().max(0.0) as u32;
        let content = if let Some(vp) = viewport.as_ref()
            && selection.is_none()
            && fences.is_none()
            && !streaming
        {
            renderer.blocks_culled(nodes, vp, &self.block_metrics, font_size_q)
        } else {
            renderer.blocks(nodes)
        };
        let markdown = div()
            .id(("markdown", index))
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .text_size(px(font_size))
            .line_height(px(font_size * (22. / 14.)))
            .child(content);
        if let Some(selection) = selection {
            selection.attach(markdown).into_any_element()
        } else {
            markdown.into_any_element()
        }
    }

    #[cfg(test)]
    fn nodes(&self, source: &str) -> &[Node] {
        &self.parsed(source).0
    }

    fn parsed(&self, source: &str) -> &(Vec<Node>, std::collections::HashMap<String, [u8; 32]>) {
        self.parsed.get_or_init(|| {
            let nodes = parse(source);
            let mut digests = std::collections::HashMap::new();
            collect_digests(&nodes, &mut digests);
            (nodes, digests)
        })
    }
}

fn collect_digests(nodes: &[Node], digests: &mut std::collections::HashMap<String, [u8; 32]>) {
    for node in nodes {
        match node {
            Node::Group(Tag::CodeBlock(_), children) => {
                let mut code = code_text(children);
                let trimmed = code.ends_with('\n');
                if !code.is_empty() && !digests.contains_key(&code) {
                    let digest = CodeHighlights::digest(&code);
                    digests.insert(code.clone(), digest);
                }
                if trimmed {
                    code.pop();
                    if !code.is_empty() && !digests.contains_key(&code) {
                        let digest = CodeHighlights::digest(&code);
                        digests.insert(code, digest);
                    }
                }
            }
            Node::Group(_, children) => collect_digests(children, digests),
            Node::Leaf(Event::InlineMath(tex) | Event::DisplayMath(tex)) => {
                let tex = tex.as_ref();
                if !tex.is_empty() && !digests.contains_key(tex) {
                    let digest = CodeHighlights::digest(tex);
                    digests.insert(tex.to_owned(), digest);
                }
            }
            Node::Leaf(_) => {}
        }
    }
}

enum Node {
    Group(Tag<'static>, Vec<Node>),
    Leaf(Event<'static>),
}

fn fence_info(info: &str) -> (&str, Option<&str>) {
    let (lang, meta) = info.split_once(char::is_whitespace).unwrap_or((info, ""));
    let meta = meta.trim();
    (lang, (!meta.is_empty()).then_some(meta))
}

pub(super) fn fenced_code(source: &str) -> Vec<Fence> {
    fn collect(nodes: &[Node], fences: &mut Vec<Fence>) {
        for node in nodes {
            match node {
                Node::Group(Tag::CodeBlock(CodeBlockKind::Fenced(info)), children) => {
                    let (lang, meta) = fence_info(info);
                    let mut code = code_text(children);
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    fences.push(Fence {
                        lang: lang.to_lowercase(),
                        code,
                        meta: meta.map(str::to_owned),
                    });
                }
                Node::Group(Tag::BlockQuote(_) | Tag::List(_) | Tag::Item, children) => {
                    collect(children, fences);
                }
                _ => {}
            }
        }
    }

    if !source.contains("```") && !source.contains("~~~") {
        return Vec::new();
    }
    let mut fences = Vec::new();
    collect(&parse(source), &mut fences);
    fences
}

fn parse(source: &str) -> Vec<Node> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut root = Vec::new();
    let mut stack: Vec<(Tag<'static>, Vec<Node>)> = Vec::new();
    for event in Parser::new_ext(source, options) {
        let node = match event {
            Event::Start(tag) => {
                if stack.len() == 64 {
                    return vec![Node::Leaf(Event::Text(source.to_owned().into()))];
                }
                stack.push((tag.into_static(), Vec::new()));
                continue;
            }
            Event::End(_) => {
                let (tag, children) = stack.pop().expect("balanced Markdown events");
                Node::Group(tag, children)
            }
            event => Node::Leaf(event.into_static()),
        };
        stack
            .last_mut()
            .map_or(&mut root, |(_, nodes)| nodes)
            .push(node);
    }
    root
}

const MARKDOWN_SHAPE_CACHE_LIMIT: usize = 2048;

struct CachedShapedText {
    text: SharedString,
    font_size_q: u32,
    line_height_q: u32,
    scale_q: u32,
    white_space: WhiteSpace,
    line_clamp: Option<usize>,
    wrap_width_q: Option<u32>,
    runs: Vec<TextRun>,
    lines: Rc<Vec<WrappedLine>>,
    size: Size<Pixels>,
    last_used: u64,
}

struct MarkdownShapeCache {
    entries: HashMap<u64, CachedShapedText>,
    clock: u64,
}

impl MarkdownShapeCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn get(&mut self, key: u64) -> Option<&CachedShapedText> {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = stamp;
        Some(entry)
    }

    fn insert(&mut self, key: u64, mut value: CachedShapedText) {
        self.clock = self.clock.wrapping_add(1);
        value.last_used = self.clock;
        if !self.entries.contains_key(&key) && self.entries.len() >= MARKDOWN_SHAPE_CACHE_LIMIT {
            let evict_count = (MARKDOWN_SHAPE_CACHE_LIMIT / 8).max(1);
            let mut stamps: Vec<(u64, u64)> = self
                .entries
                .iter()
                .map(|(&k, entry)| (entry.last_used, k))
                .collect();
            let nth = evict_count.min(stamps.len()).saturating_sub(1);
            stamps.select_nth_unstable_by_key(nth, |&(used, _)| used);
            for &(_, victim) in &stamps[..evict_count.min(stamps.len())] {
                self.entries.remove(&victim);
            }
        }
        self.entries.insert(key, value);
    }
}

thread_local! {
    static MARKDOWN_SHAPE_CACHE: RefCell<MarkdownShapeCache> = RefCell::new(MarkdownShapeCache::new());
    #[cfg(test)]
    static MARKDOWN_SHAPE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static MARKDOWN_SHAPE_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static MARKDOWN_CULLED_BLOCKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn hash_hsla(h: &mut DefaultHasher, c: gpui::Hsla) {
    c.h.to_bits().hash(h);
    c.s.to_bits().hash(h);
    c.l.to_bits().hash(h);
    c.a.to_bits().hash(h);
}

fn hash_text_run(h: &mut DefaultHasher, run: &TextRun) {
    run.len.hash(h);
    run.font.family.hash(h);
    run.font.weight.0.to_bits().hash(h);
    std::mem::discriminant(&run.font.style).hash(h);
    hash_hsla(h, run.color);
    if let Some(bg) = run.background_color {
        1u8.hash(h);
        hash_hsla(h, bg);
    } else {
        0u8.hash(h);
    }
    if let Some(u) = &run.underline {
        1u8.hash(h);
        f32::from(u.thickness).to_bits().hash(h);
        u.wavy.hash(h);
        if let Some(c) = u.color {
            1u8.hash(h);
            hash_hsla(h, c);
        } else {
            0u8.hash(h);
        }
    } else {
        0u8.hash(h);
    }
    if let Some(s) = &run.strikethrough {
        1u8.hash(h);
        f32::from(s.thickness).to_bits().hash(h);
        if let Some(c) = s.color {
            1u8.hash(h);
            hash_hsla(h, c);
        } else {
            0u8.hash(h);
        }
    } else {
        0u8.hash(h);
    }
}

#[allow(clippy::too_many_arguments)]
fn shape_cache_key(
    text: &str,
    font_size_q: u32,
    line_height_q: u32,
    scale_q: u32,
    white_space: WhiteSpace,
    line_clamp: Option<usize>,
    wrap_width_q: Option<u32>,
    runs: &[TextRun],
) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    font_size_q.hash(&mut hasher);
    line_height_q.hash(&mut hasher);
    scale_q.hash(&mut hasher);
    std::mem::discriminant(&white_space).hash(&mut hasher);
    line_clamp.hash(&mut hasher);
    wrap_width_q.hash(&mut hasher);
    runs.len().hash(&mut hasher);
    for run in runs {
        hash_text_run(&mut hasher, run);
    }
    hasher.finish()
}

fn shape_text_cached(
    window: &mut Window,
    text: &SharedString,
    font_size: Pixels,
    line_height: Pixels,
    white_space: WhiteSpace,
    line_clamp: Option<usize>,
    wrap_width: Option<Pixels>,
    runs: &[TextRun],
) -> (Rc<Vec<WrappedLine>>, Size<Pixels>) {
    let font_size_q = (f32::from(font_size) * 4.0).round().max(0.0) as u32;
    let line_height_q = (f32::from(line_height) * 4.0).round().max(0.0) as u32;
    let scale_q = (window.scale_factor() * 100.0).round().max(0.0) as u32;
    let wrap_width_q = wrap_width.map(|w| (f32::from(w) * 2.0).round().max(0.0) as u32);
    let key = shape_cache_key(
        text.as_ref(),
        font_size_q,
        line_height_q,
        scale_q,
        white_space,
        line_clamp,
        wrap_width_q,
        runs,
    );
    let hit = MARKDOWN_SHAPE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let entry = cache.get(key)?;
        if entry.font_size_q == font_size_q
            && entry.line_height_q == line_height_q
            && entry.scale_q == scale_q
            && entry.white_space == white_space
            && entry.line_clamp == line_clamp
            && entry.wrap_width_q == wrap_width_q
            && entry.text == *text
            && entry.runs == runs
        {
            Some((Rc::clone(&entry.lines), entry.size))
        } else {
            None
        }
    });
    if let Some(found) = hit {
        #[cfg(test)]
        MARKDOWN_SHAPE_HITS.with(|c| c.set(c.get() + 1));
        return found;
    }
    #[cfg(test)]
    MARKDOWN_SHAPE_MISSES.with(|c| c.set(c.get() + 1));
    let lines: Vec<WrappedLine> = window
        .text_system()
        .shape_text(text.clone(), font_size, runs, wrap_width, line_clamp)
        .map(|shaped| shaped.into_iter().collect())
        .unwrap_or_default();
    let mut size: Size<Pixels> = Size::default();
    for line in &lines {
        let line_size = line.size(line_height);
        size.height += line_size.height;
        size.width = size.width.max(line_size.width).ceil();
    }
    let lines = Rc::new(lines);
    MARKDOWN_SHAPE_CACHE.with(|cache| {
        cache.borrow_mut().insert(
            key,
            CachedShapedText {
                text: text.clone(),
                font_size_q,
                line_height_q,
                scale_q,
                white_space,
                line_clamp,
                wrap_width_q,
                runs: runs.to_vec(),
                lines: Rc::clone(&lines),
                size,
                last_used: 0,
            },
        );
    });
    (lines, size)
}

#[derive(Clone, Default)]
pub(super) struct MarkdownTextLayout(Rc<RefCell<Option<MarkdownTextLayoutInner>>>);

struct MarkdownTextLayoutInner {
    lines: Rc<Vec<WrappedLine>>,
    line_height: Pixels,
    wrap_width: Option<Pixels>,
    size: Option<Size<Pixels>>,
    bounds: Option<Bounds<Pixels>>,
}

impl MarkdownTextLayout {
    pub(super) fn index_for_position(&self, position: Point<Pixels>) -> Result<usize, usize> {
        let state = self.0.borrow();
        let Some(state) = state.as_ref() else {
            return Err(0);
        };
        let Some(bounds) = state.bounds else {
            return Err(0);
        };
        if position.y < bounds.top() {
            return Err(0);
        }
        let line_height = state.line_height;
        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0;
        for line in state.lines.iter() {
            let line_bottom = line_origin.y + line.size(line_height).height;
            if position.y > line_bottom {
                line_origin.y = line_bottom;
                line_start_ix += line.len() + 1;
            } else {
                let position_within_line = position - line_origin;
                return match line.index_for_position(position_within_line, line_height) {
                    Ok(ix) => Ok(line_start_ix + ix),
                    Err(ix) => Err(line_start_ix + ix),
                };
            }
        }
        Err(line_start_ix.saturating_sub(1))
    }

    pub(super) fn bounds(&self) -> Bounds<Pixels> {
        self.0
            .borrow()
            .as_ref()
            .and_then(|state| state.bounds)
            .unwrap_or_default()
    }

    pub(super) fn range_rects(
        &self,
        range: Range<usize>,
        text_align: TextAlign,
    ) -> Vec<Bounds<Pixels>> {
        if range.start >= range.end {
            return Vec::new();
        }
        let slot = self.0.borrow();
        let Some(state) = slot.as_ref() else {
            return Vec::new();
        };
        let Some(bounds) = state.bounds else {
            return Vec::new();
        };
        let line_height = state.line_height;
        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0usize;
        let mut rects = Vec::new();
        for line in state.lines.iter() {
            let line_len = line.len();
            let line_end_ix = line_start_ix + line_len;
            if range.end <= line_start_ix {
                break;
            }
            if range.start < line_end_ix {
                let local_start = range.start.saturating_sub(line_start_ix);
                let local_end = (range.end - line_start_ix).min(line_len);
                let mut seg_start = 0usize;
                for (wrap_ix, seg_end) in line
                    .wrap_boundaries()
                    .iter()
                    .filter_map(|wb| {
                        line.unwrapped_layout
                            .runs
                            .get(wb.run_ix)?
                            .glyphs
                            .get(wb.glyph_ix)
                            .map(|g| g.index)
                    })
                    .chain(std::iter::once(line_len))
                    .enumerate()
                {
                    let seg_end = seg_end.min(line_len);
                    let s = local_start.max(seg_start);
                    let e = local_end.min(seg_end);
                    if s < e {
                        let x_base = line.unwrapped_layout.x_for_index(seg_start);
                        let x0 = line.unwrapped_layout.x_for_index(s) - x_base;
                        let x1 = line.unwrapped_layout.x_for_index(e) - x_base;
                        let seg_w = line.unwrapped_layout.x_for_index(seg_end) - x_base;
                        let align_x = match text_align {
                            TextAlign::Center => ((bounds.size.width - seg_w) * 0.5).max(px(0.)),
                            TextAlign::Right => (bounds.size.width - seg_w).max(px(0.)),
                            _ => px(0.),
                        };
                        if x1 > x0 {
                            rects.push(Bounds::new(
                                gpui::point(
                                    line_origin.x + align_x + x0,
                                    line_origin.y + line_height * wrap_ix as f32,
                                ),
                                gpui::size(x1 - x0, line_height),
                            ));
                        }
                    }
                    seg_start = seg_end;
                }
            }
            line_origin.y += line.size(line_height).height;
            line_start_ix = line_end_ix + 1;
        }
        rects
    }

    #[cfg(test)]
    pub(super) fn position_for_index(&self, index: usize) -> Option<Point<Pixels>> {
        let state = self.0.borrow();
        let state = state.as_ref()?;
        let bounds = state.bounds?;
        let line_height = state.line_height;
        let mut line_origin = bounds.origin;
        let mut line_start_ix = 0;
        for line in state.lines.iter() {
            let line_end_ix = line_start_ix + line.len();
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_origin.y += line.size(line_height).height;
                line_start_ix = line_end_ix + 1;
            } else {
                let ix_within_line = index - line_start_ix;
                return Some(line_origin + line.position_for_index(ix_within_line, line_height)?);
            }
        }
        None
    }

    #[cfg(test)]
    pub(super) fn wrap_width(&self) -> Option<Option<Pixels>> {
        let state = self.0.borrow();
        let state = state.as_ref()?;
        state.lines.first().map(|line| line.wrap_width)
    }

    #[cfg(test)]
    pub(super) fn wrap_count(&self) -> Option<usize> {
        let state = self.0.borrow();
        let state = state.as_ref()?;
        state.lines.first().map(|line| line.wrap_boundaries.len())
    }
}

pub(super) struct MarkdownText {
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    layout: MarkdownTextLayout,
    selection: Option<(Range<usize>, gpui::Hsla)>,
    ibeam_cursor: bool,
    link_ranges: Vec<Range<usize>>,
}

pub(super) struct MarkdownTextPrepaint {
    text_hitbox: Option<gpui::Hitbox>,
    link_hitboxes: Vec<gpui::Hitbox>,
}

pub(super) struct MarkdownTextState {
    font_size: Pixels,
    line_height: Pixels,
    white_space: WhiteSpace,
    line_clamp: Option<usize>,
    runs: Rc<Vec<TextRun>>,
}

impl MarkdownText {
    pub(super) fn new(text: String, highlights: Vec<(Range<usize>, HighlightStyle)>) -> Self {
        Self::from_shared(text.into(), highlights)
    }

    pub(super) fn from_shared(
        text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Self {
        Self {
            text,
            highlights,
            layout: MarkdownTextLayout::default(),
            selection: None,
            ibeam_cursor: false,
            link_ranges: Vec::new(),
        }
    }

    pub(super) fn with_selection(mut self, selection: Option<(Range<usize>, gpui::Hsla)>) -> Self {
        self.selection = selection;
        self
    }

    pub(super) fn with_selectable_cursor(mut self, link_ranges: Vec<Range<usize>>) -> Self {
        self.ibeam_cursor = true;
        self.link_ranges = link_ranges;
        self
    }

    pub(super) fn layout(&self) -> &MarkdownTextLayout {
        &self.layout
    }

    fn compute_runs(
        text: &str,
        default_style: &TextStyle,
        highlights: &[(Range<usize>, HighlightStyle)],
    ) -> Vec<TextRun> {
        let mut runs = Vec::with_capacity(highlights.len() * 2 + 1);
        let mut ix = 0;
        for (range, highlight) in highlights {
            if ix < range.start {
                debug_assert!(text.is_char_boundary(range.start));
                runs.push(default_style.to_run(range.start - ix));
            }
            debug_assert!(text.is_char_boundary(range.end));
            runs.push(
                default_style
                    .clone()
                    .highlight(*highlight)
                    .to_run(range.len()),
            );
            ix = range.end;
        }
        if ix < text.len() {
            runs.push(default_style.to_run(text.len() - ix));
        }
        if runs.is_empty() && !text.is_empty() {
            runs.push(default_style.to_run(text.len()));
        }
        runs
    }
}

impl Element for MarkdownText {
    type RequestLayoutState = MarkdownTextState;
    type PrepaintState = MarkdownTextPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = text_style
            .line_height
            .to_pixels(font_size.into(), window.rem_size());
        let runs = Rc::new(Self::compute_runs(&self.text, &text_style, &self.highlights));
        let white_space = text_style.white_space;
        let line_clamp = text_style.line_clamp;
        let text = self.text.clone();
        let measure_runs = Rc::clone(&runs);
        let layout = self.layout.clone();

        let layout_id = window.request_measured_layout(
            Default::default(),
            move |known_dimensions, available_space, window, _cx| {
                let wrap_width = if white_space == WhiteSpace::Normal {
                    known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(x) => Some(x),
                        _ => None,
                    })
                } else {
                    None
                };

                if let Some(inner) = layout.0.borrow().as_ref()
                    && inner.size.is_some()
                    && (wrap_width.is_none() || wrap_width == inner.wrap_width)
                {
                    return inner.size.unwrap();
                }

                let (lines, size) = shape_text_cached(
                    window,
                    &text,
                    font_size,
                    line_height,
                    white_space,
                    line_clamp,
                    wrap_width,
                    &measure_runs,
                );

                layout.0.borrow_mut().replace(MarkdownTextLayoutInner {
                    lines,
                    line_height,
                    wrap_width,
                    size: Some(size),
                    bounds: None,
                });

                size
            },
        );

        (
            layout_id,
            MarkdownTextState {
                font_size,
                line_height,
                white_space,
                line_clamp,
                runs,
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        // GPUI 0.2.2's StyledText leaves lines from speculative Taffy 0px measure probes.
        // Re-shape against the committed bounds width so painted lines always match bounds.
        let target_wrap = (state.white_space == WhiteSpace::Normal && bounds.size.width > px(0.))
            .then_some(bounds.size.width);
        let mut slot = self.layout.0.borrow_mut();
        let needs_reshape = match slot.as_ref() {
            None => true,
            Some(inner) => match target_wrap {
                Some(target) => match inner.wrap_width {
                    Some(width) => (width - target).abs() > px(0.5),
                    None => inner
                        .size
                        .is_none_or(|size| size.width > target + px(0.5)),
                },
                None => inner.wrap_width.is_some(),
            },
        };
        if needs_reshape {
            let (lines, size) = shape_text_cached(
                window,
                &self.text,
                state.font_size,
                state.line_height,
                state.white_space,
                state.line_clamp,
                target_wrap,
                &state.runs,
            );
            slot.replace(MarkdownTextLayoutInner {
                lines,
                line_height: state.line_height,
                wrap_width: target_wrap,
                size: Some(size),
                bounds: Some(bounds),
            });
        } else if let Some(inner) = slot.as_mut() {
            inner.bounds = Some(bounds);
        }
        drop(slot);
        let mut text_hitbox = None;
        let mut link_hitboxes = Vec::new();
        if self.ibeam_cursor && bounds.size.width > px(0.) && bounds.size.height > px(0.) {
            text_hitbox = Some(window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal));
            if !self.link_ranges.is_empty() {
                let text_align = window.text_style().text_align;
                for range in &self.link_ranges {
                    for rect in self.layout.range_rects(range.clone(), text_align) {
                        link_hitboxes
                            .push(window.insert_hitbox(rect, gpui::HitboxBehavior::Normal));
                    }
                }
            }
        }
        MarkdownTextPrepaint {
            text_hitbox,
            link_hitboxes,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(hb) = &prepaint.text_hitbox {
            window.set_cursor_style(gpui::CursorStyle::IBeam, hb);
        }
        for hb in &prepaint.link_hitboxes {
            window.set_cursor_style(gpui::CursorStyle::PointingHand, hb);
        }
        let slot = self.layout.0.borrow();
        let Some(inner) = slot.as_ref() else {
            return;
        };
        let Some(bounds) = inner.bounds else {
            return;
        };
        let mask = window.content_mask().bounds;
        if !bounds.intersects(&mask) {
            return;
        }
        let line_height = inner.line_height;
        let text_style = window.text_style();
        let mut line_origin = bounds.origin;
        for line in inner.lines.iter() {
            let line_h = line.size(line_height).height;
            if line_origin.y + line_h >= mask.top() && line_origin.y <= mask.bottom() {
                let _ = line.paint_background(
                    line_origin,
                    line_height,
                    text_style.text_align,
                    Some(bounds),
                    window,
                    cx,
                );
            }
            line_origin.y += line_h;
        }
        drop(slot);
        if let Some((sel_range, sel_bg)) = &self.selection {
            for rect in self.layout.range_rects(sel_range.clone(), text_style.text_align) {
                if rect.intersects(&mask) {
                    window.paint_quad(gpui::fill(rect, *sel_bg));
                }
            }
        }
        let slot = self.layout.0.borrow();
        let Some(inner) = slot.as_ref() else {
            return;
        };
        let mut line_origin = bounds.origin;
        for line in inner.lines.iter() {
            let line_h = line.size(line_height).height;
            if line_origin.y + line_h >= mask.top() && line_origin.y <= mask.bottom() {
                let _ = line.paint(
                    line_origin,
                    line_height,
                    text_style.text_align,
                    Some(bounds),
                    window,
                    cx,
                );
            }
            line_origin.y += line_h;
        }
    }
}

impl IntoElement for MarkdownText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
pub(super) type InlineTextLayout = MarkdownTextLayout;

#[cfg(test)]
thread_local! {
    static LAST_PREVIEW_TEXT_LAYOUT: RefCell<Vec<(String, InlineTextLayout)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(super) fn take_test_text_layouts() -> Vec<(String, InlineTextLayout)> {
    LAST_PREVIEW_TEXT_LAYOUT.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

#[cfg(test)]
pub(super) fn record_test_text_layout(text: &str, layout: &MarkdownTextLayout) {
    if text.contains("History Workspace") || text.contains("Sample parity") {
        LAST_PREVIEW_TEXT_LAYOUT.with(|cell| {
            cell.borrow_mut().push((text.to_owned(), layout.clone()));
        });
    }
}

struct Renderer<'a> {
    colors: &'a ThemeColors,
    code_highlights: Option<&'a CodeHighlights>,
    digests: Option<&'a std::collections::HashMap<String, [u8; 32]>>,
    dark: bool,
    images: &'a std::collections::HashMap<String, Arc<gpui::RenderImage>>,
    code_wrap: &'a RefCell<Vec<Arc<AtomicBool>>>,
    next_code: usize,
    next_fence: usize,
    fences: Option<&'a FenceRenderer<'a>>,
    font_size: f32,
    next_id: usize,
    files: Option<SessionResourceTarget>,
    streaming: bool,
    image_epoch: u64,
    selection: Option<SelectionSurface>,
    cx: &'a App,
}

struct MeasureMarkdownBlock {
    child: AnyElement,
    metrics: Arc<Mutex<MarkdownBlockMetrics>>,
    viewport_width_q: u32,
    font_size_q: u32,
    block_index: usize,
    handle: gpui::ScrollHandle,
}

impl Element for MeasureMarkdownBlock {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let scroll_bounds = self.handle.bounds();
        if scroll_bounds.size.width > px(1.) && scroll_bounds.size.height > px(1.) {
            let content_y =
                f32::from(bounds.origin.y - scroll_bounds.origin.y - self.handle.offset().y);
            let height = f32::from(bounds.size.height);
            if content_y.is_finite() && height.is_finite() && height > 0.0 {
                let mut metrics = self.metrics.lock().unwrap();
                if metrics.viewport_width_q == self.viewport_width_q
                    && metrics.font_size_q == self.font_size_q
                    && let Some(slot) = metrics.blocks.get_mut(self.block_index)
                {
                    *slot = Some((content_y, height));
                }
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        self.child.paint(window, cx);
    }
}

impl IntoElement for MeasureMarkdownBlock {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn is_block_node(node: &Node) -> bool {
    match node {
        Node::Leaf(Event::Rule | Event::DisplayMath(_)) => true,
        Node::Group(
            Tag::Paragraph
            | Tag::HtmlBlock
            | Tag::Heading { .. }
            | Tag::BlockQuote(_)
            | Tag::List(_)
            | Tag::CodeBlock(_)
            | Tag::Table(_),
            _,
        ) => true,
        _ => false,
    }
}

fn count_code_blocks(node: &Node) -> usize {
    match node {
        Node::Group(Tag::CodeBlock(_), _) => 1,
        Node::Group(_, children) => children.iter().map(count_code_blocks).sum(),
        Node::Leaf(_) => 0,
    }
}

impl Renderer<'_> {
    fn id(&mut self, name: &'static str) -> (&'static str, usize) {
        let id = (name, self.next_id);
        self.next_id += 1;
        id
    }

    fn blocks(&mut self, nodes: &[Node]) -> Div {
        let mut body = div().w_full().min_w_0().flex().flex_col().gap_2();
        let mut start = 0;
        for (index, node) in nodes.iter().enumerate() {
            if let Some(block) = self.block(node) {
                if start < index {
                    body = body.child(self.inline(&nodes[start..index]));
                }
                body = body.child(block);
                start = index + 1;
            }
        }
        if start < nodes.len() {
            body = body.child(self.inline(&nodes[start..]));
        }
        body
    }

    fn blocks_culled(
        &mut self,
        nodes: &[Node],
        viewport: &MarkdownScrollViewport,
        metrics: &Arc<Mutex<MarkdownBlockMetrics>>,
        font_size_q: u32,
    ) -> Div {
        enum Segment {
            Block(usize),
            Inline(Range<usize>),
        }
        let mut segments = Vec::new();
        let mut start = 0;
        for (index, node) in nodes.iter().enumerate() {
            if is_block_node(node) {
                if start < index {
                    segments.push(Segment::Inline(start..index));
                }
                segments.push(Segment::Block(index));
                start = index + 1;
            }
        }
        if start < nodes.len() {
            segments.push(Segment::Inline(start..nodes.len()));
        }
        if segments.len() < 8 {
            return self.blocks(nodes);
        }
        let snapshot = {
            let mut guard = metrics.lock().unwrap();
            guard.sync(viewport.viewport_width_q, font_size_q, segments.len());
            guard.blocks.clone()
        };
        let mut body = div().w_full().min_w_0().flex().flex_col().gap_2();
        for (block_index, segment) in segments.into_iter().enumerate() {
            let cached = snapshot.get(block_index).copied().flatten();
            if let Some((content_y, height)) = cached
                && height > 0.0
                && (content_y + height < viewport.keep_top || content_y > viewport.keep_bottom)
            {
                if let Segment::Block(idx) = segment {
                    self.next_code += count_code_blocks(&nodes[idx]);
                }
                #[cfg(test)]
                MARKDOWN_CULLED_BLOCKS.with(|c| c.set(c.get() + 1));
                body = body.child(div().flex_none().w_full().h(px(height)));
                continue;
            }
            let element = match segment {
                Segment::Block(idx) => match self.block(&nodes[idx]) {
                    Some(el) => el,
                    None => continue,
                },
                Segment::Inline(range) => self.inline(&nodes[range]),
            };
            body = body.child(MeasureMarkdownBlock {
                child: element,
                metrics: Arc::clone(metrics),
                viewport_width_q: viewport.viewport_width_q,
                font_size_q,
                block_index,
                handle: viewport.handle.clone(),
            });
        }
        body
    }

    fn block(&mut self, node: &Node) -> Option<AnyElement> {
        let (tag, children) = match node {
            Node::Group(tag, children) => (tag, children),
            Node::Leaf(Event::Rule) => {
                return Some(div().h(px(1.)).bg(self.colors.border).into_any_element());
            }
            Node::Leaf(Event::DisplayMath(tex)) => {
                return Some(self.display_formula(tex).unwrap_or_else(|| {
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .child(format!("$${tex}$$"))
                        .into_any_element()
                }));
            }
            _ => return None,
        };
        let body = match tag {
            Tag::Paragraph
                if children
                    .iter()
                    .any(|node| matches!(node, Node::Leaf(Event::DisplayMath(_)))) =>
            {
                self.blocks(children)
            }
            Tag::Paragraph | Tag::HtmlBlock => div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .child(self.inline(children)),
            Tag::Heading { level, .. } => {
                let scale = match level {
                    HeadingLevel::H1 => 1.55,
                    HeadingLevel::H2 => 1.35,
                    HeadingLevel::H3 => 1.20,
                    _ => 1.08,
                };
                let size = self.font_size * scale;
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .text_size(px(size))
                    .line_height(px(size * 1.35))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.inline(children))
            }
            Tag::BlockQuote(_) => div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .border_l_2()
                .border_color(self.colors.border)
                .pl_3()
                .text_color(self.colors.muted_foreground)
                .child(self.blocks(children)),
            Tag::List(start) => self.list(*start, children),
            Tag::CodeBlock(CodeBlockKind::Fenced(info)) => {
                if let Some(fence) = self.render_fence(info, children) {
                    return Some(fence);
                }
                if !self.streaming
                    && fence_info(info).0 == "math"
                    && let Some(formula) = self.display_formula(&code_text(children))
                {
                    return Some(formula);
                }
                self.code(&CodeBlockKind::Fenced(info.clone()), children)
            }
            Tag::CodeBlock(kind) => self.code(kind, children),
            Tag::Table(alignments) => return Some(self.table(alignments, children)),
            _ => return None,
        };
        Some(body.into_any_element())
    }

    fn display_formula(&mut self, tex: &str) -> Option<AnyElement> {
        let id = self.id("display-math");
        self.formula(tex, id)
    }

    fn formula(&self, tex: &str, id: (&'static str, usize)) -> Option<AnyElement> {
        let cache = self.code_highlights?;
        let cached = match self.digests.and_then(|map| map.get(tex).copied()) {
            Some(digest) => cache.math_with_digest(tex, digest, true)?,
            None => cache.math(tex, true)?,
        };
        let CodeContent::Math(formula, _) = cached.as_ref() else {
            return None;
        };
        Some(
            div()
                .id(id)
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .py_2()
                .child(div().flex().child(div().mx_auto().child(formula.render(
                    self.font_size * 1.12,
                    true,
                    self.colors.foreground,
                ))))
                .into_any_element(),
        )
    }

    fn render_fence(&mut self, info: &str, nodes: &[Node]) -> Option<AnyElement> {
        let fences = self.fences?;
        let index = self.next_fence;
        self.next_fence += 1;
        let lang = fence_info(info).0;
        let source = code_text(nodes);
        let body = |kind| match kind {
            FenceBodyKind::Code { diff, wrapped } => self.code_body(
                source.strip_suffix('\n').unwrap_or(&source),
                if diff { "diff" } else { lang },
                wrapped,
            ),
            FenceBodyKind::Math => self
                .formula(&source, ("hosted-fence-math", index))
                .unwrap_or_else(|| self.code_body(&source, "", true)),
        };
        fences(index, &body)
    }

    fn list(&mut self, start: Option<u64>, items: &[Node]) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(items.iter().enumerate().filter_map(|(index, node)| {
                let Node::Group(Tag::Item, children) = node else {
                    return None;
                };
                let marker = if task_marker(children) {
                    String::new()
                } else if let Some(start) = start {
                    format!("{}.", start.saturating_add(index as u64))
                } else {
                    "•".into()
                };
                Some(
                    div()
                        .flex()
                        .min_w_0()
                        .gap_2()
                        .when(!marker.is_empty(), |row| {
                            row.child(div().flex_shrink_0().child(marker))
                        })
                        .child(self.blocks(children).flex_1()),
                )
            }))
    }

    fn code(&mut self, kind: &CodeBlockKind<'_>, children: &[Node]) -> Div {
        let source = code_text(children);
        let language = match kind {
            CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or_default(),
            CodeBlockKind::Indented => "",
        };
        let wrap = {
            let mut blocks = self.code_wrap.borrow_mut();
            if self.next_code == blocks.len() {
                blocks.push(Arc::new(AtomicBool::new(true)));
            }
            let state = Arc::clone(&blocks[self.next_code]);
            self.next_code += 1;
            state
        };
        let wrapped = wrap.load(Ordering::Relaxed);
        let body = self.code_body(&source, language, wrapped);
        div().min_w_0().rounded_md().bg(self.colors.muted).child(
            div()
                .id(self.id("code"))
                .w_full()
                .min_w_0()
                .when(!wrapped, |body| body.overflow_x_scroll())
                .py_2()
                .font_family("Consolas")
                .child(body),
        )
    }

    fn code_body(&self, source: &str, language: &str, wrapped: bool) -> AnyElement {
        let content = self.code_highlights.and_then(|cache| {
            match self.digests.and_then(|map| map.get(source).copied()) {
                Some(digest) => cache.request_with_digest(source, digest, language),
                None => cache.request(source, language),
            }
        });
        if let Some(CodeContent::Diff(rows)) = content.as_deref() {
            return self.diff_code(source, rows, wrapped).into_any_element();
        }
        let highlights = match content.as_deref() {
            Some(CodeContent::Syntax(spans)) => code_highlights::styles(spans, self.dark),
            _ => Vec::new(),
        };
        div()
            .px_3()
            .when(!wrapped, |code| code.whitespace_nowrap())
            .child(self.styled(source.to_owned(), highlights))
            .into_any_element()
    }

    fn diff_code(&self, source: &str, rows: &[CodeDiffRow], wrapped: bool) -> Div {
        use gpui::rgb;

        let theme = |light, dark| if self.dark { rgb(dark) } else { rgb(light) };
        let secondary = theme(0x61666b, 0xcfd3d6);
        let tertiary = theme(0x81858c, 0xadb2b8);
        let line_height = px(self.font_size * (22. / 14.));
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .children(code_diff_lines(source).zip(rows).map(|(line, row)| {
                // File-diff aliases from the locked UI theme's design-platform.css.
                let colors = match row.kind {
                    CodeDiffKind::Add => {
                        Some((theme(0xe6f4e7, 0x1f3124), theme(0x01a241, 0x41c977)))
                    }
                    CodeDiffKind::Del => {
                        Some((theme(0xfce6e2, 0x3c1f1b), theme(0xba2723, 0xfa423e)))
                    }
                    _ => None,
                };
                let foreground = match row.kind {
                    CodeDiffKind::Hunk | CodeDiffKind::Context => secondary.into(),
                    CodeDiffKind::Meta => tertiary.into(),
                    _ => self.colors.foreground,
                };
                let marker = colors.map_or(foreground, |(_, marker)| marker.into());
                let has_gutter = matches!(
                    row.kind,
                    CodeDiffKind::Add | CodeDiffKind::Del | CodeDiffKind::Context
                );
                div()
                    .flex()
                    .items_start()
                    .min_h(line_height)
                    .px_3()
                    .text_color(foreground)
                    .border_l(px(3.))
                    .border_color(gpui::rgba(0))
                    .when_some(colors, |line, (background, accent)| {
                        line.bg(background).border_color(accent)
                    })
                    .when(has_gutter, |line| {
                        line.child(
                            div()
                                .w(px(self.font_size * 1.2))
                                .flex_none()
                                .text_color(marker)
                                .child(row.marker.unwrap_or(' ').to_string()),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!wrapped, |body| body.whitespace_nowrap())
                            .child(self.styled(
                                row.body(line).to_owned(),
                                code_highlights::styles(&row.spans, self.dark),
                            )),
                    )
            }))
    }

    fn table(&mut self, alignments: &[Alignment], rows: &[Node]) -> AnyElement {
        let id = self.id("table");
        let body = div()
            .flex()
            .flex_col()
            .border_1()
            .border_color(self.colors.border)
            .min_w(px(96. * alignments.len() as f32))
            .children(rows.iter().enumerate().filter_map(|(index, node)| {
                let Node::Group(tag @ (Tag::TableHead | Tag::TableRow), cells) = node else {
                    return None;
                };
                let heading = matches!(tag, Tag::TableHead);
                Some(
                    div()
                        .flex()
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(self.colors.border)
                        })
                        .when(heading, |row| {
                            row.bg(self.colors.muted).font_weight(FontWeight::SEMIBOLD)
                        })
                        .children(cells.iter().zip(alignments).enumerate().filter_map(
                            |(index, (cell, alignment))| {
                                let Node::Group(Tag::TableCell, children) = cell else {
                                    return None;
                                };
                                let alignment = match alignment {
                                    Alignment::Center => TextAlign::Center,
                                    Alignment::Right => TextAlign::Right,
                                    _ => TextAlign::Left,
                                };
                                Some(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .px_2()
                                        .py_1()
                                        .text_align(alignment)
                                        .when(index > 0, |cell| {
                                            cell.border_l_1().border_color(self.colors.border)
                                        })
                                        .child(self.inline(children)),
                                )
                            },
                        )),
                )
            }));
        div()
            .id(id)
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .child(body)
            .into_any_element()
    }

    fn inline(&mut self, nodes: &[Node]) -> AnyElement {
        let mut content = Inline::default();
        content.extend(
            nodes,
            HighlightStyle::default(),
            self.colors,
            self.files.is_some(),
        );
        let mut embedded = Vec::new();
        for (range, tex) in &content.formulas {
            let Some(cached) = self.code_highlights.and_then(|cache| {
                match self.digests.and_then(|map| map.get(tex.as_str()).copied()) {
                    Some(digest) => cache.math_with_digest(tex, digest, false),
                    None => cache.math(tex, false),
                }
            }) else {
                continue;
            };
            let CodeContent::Math(formula, _) = cached.as_ref() else {
                continue;
            };
            let color = content
                .styles
                .iter()
                .find(|(styled, _)| styled.contains(&range.start))
                .and_then(|(_, style)| style.color)
                .unwrap_or(self.colors.foreground);
            embedded.push((
                range.clone(),
                div()
                    .flex_none()
                    .child(formula.render(self.font_size, false, color)),
                None,
            ));
        }
        if self.files.is_none() {
            for image in &content.images {
                let Some(asset) = self.images.get(&image.destination) else {
                    continue;
                };
                let size = asset.size(0);
                let thumbnail = div()
                    .flex_none()
                    .max_w_full()
                    .w(px(size.width.0 as f32))
                    .h(px(size.height.0 as f32))
                    .child(
                        gpui::img(asset.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain),
                    );
                embedded.push((image.range.clone(), thumbnail, None));
            }
        }
        if let Some(files) = &self.files {
            for image in &content.images {
                let Some(request) =
                    MarkdownImage::new(&image.destination, files.workspace(), self.image_epoch)
                else {
                    continue;
                };
                let alt = content.text[image.range.clone()].to_owned();
                let thumbnail = div()
                    .flex_none()
                    .w(px(320.))
                    .max_w_full()
                    .h(px(200.))
                    .rounded_md()
                    .overflow_hidden()
                    .child(request.render(alt.clone()).size_full());
                embedded.push((image.range.clone(), thumbnail, Some((request, alt))));
            }
        }
        if embedded.is_empty() {
            return self.inline_text(content.text, content.styles, content.links);
        }
        embedded.sort_unstable_by_key(|(range, _, _)| range.start);
        let mut rows = div().flex().flex_col().min_w_0();
        let mut line = math_line(self.font_size);
        let mut start = 0;
        for (range, element, image) in embedded {
            (rows, line) = self.math_prose(&content, start..range.start, rows, line);
            if let Some((_, destination)) = content
                .links
                .iter()
                .find(|(linked, _)| linked.contains(&range.start))
            {
                let destination = destination.clone();
                let files = self.files.clone();
                line = line.child(
                    element
                        .id(self.id("markdown-inline-link"))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| destination.open(files.as_ref(), cx)),
                );
            } else if let Some(((image, alt), files)) = image.zip(self.files.clone()) {
                line = line.child(
                    element
                        .id(self.id("markdown-image"))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            files.preview_markdown_image(image.clone(), alt.clone(), cx);
                        }),
                );
            } else {
                line = line.child(element);
            }
            start = range.end;
        }
        (rows, line) = self.math_prose(&content, start..content.text.len(), rows, line);
        rows.child(line).into_any_element()
    }

    fn math_prose(
        &mut self,
        content: &Inline,
        range: Range<usize>,
        mut rows: Div,
        mut line: Div,
    ) -> (Div, Div) {
        let mut offset = range.start;
        for part in content.text[range].split_inclusive('\n') {
            let chunk = part.strip_suffix('\n').unwrap_or(part);
            let mut start = 0;
            let emit_chunk = |line: Div, start: usize, end: usize, me: &mut Self| {
                let range = offset + start..offset + end;
                let text = content.text[range.clone()].to_owned();
                let styles = content
                    .styles
                    .iter()
                    .filter_map(|(style_range, style)| {
                        inside(style_range, &range).map(|clipped| (clipped, *style))
                    })
                    .collect();
                let links = content
                    .links
                    .iter()
                    .filter_map(|(linked, destination)| {
                        inside(linked, &range).map(|clipped| (clipped, destination.clone()))
                    })
                    .collect();
                line.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(me.inline_text(text, styles, links)),
                )
            };
            for (end, _) in unicode_linebreak::linebreaks(chunk) {
                if start < end {
                    let slice = &chunk[start..end];
                    let is_last = end == chunk.len();
                    let ends_break = slice
                        .chars()
                        .last()
                        .is_some_and(|ch| ch.is_ascii_whitespace() || ch.is_ascii_punctuation());
                    if is_last || ends_break || slice.chars().count() >= 12 {
                        line = emit_chunk(line, start, end, self);
                        start = end;
                    }
                }
            }
            if start < chunk.len() {
                line = emit_chunk(line, start, chunk.len(), self);
            }
            if part.ends_with('\n') {
                rows = rows.child(line);
                line = math_line(self.font_size);
            }
            offset += part.len();
        }
        (rows, line)
    }

    fn inline_text(
        &mut self,
        text: String,
        styles: Vec<(Range<usize>, HighlightStyle)>,
        links: Vec<(Range<usize>, LinkDestination)>,
    ) -> AnyElement {
        #[cfg(test)]
        let probe_text = (text.contains("History Workspace") || text.contains("Sample parity"))
            .then(|| text.clone());
        let md_text = if let Some(selection) = &self.selection {
            selection.styled(text, styles, 1, self.cx)
        } else {
            MarkdownText::new(text, styles)
        };
        let layout = md_text.layout().clone();
        let text = md_text.into_any_element();
        #[cfg(test)]
        if let Some(label) = probe_text {
            LAST_PREVIEW_TEXT_LAYOUT.with(|cell| {
                cell.borrow_mut().push((label, layout.clone()));
            });
        }
        if links.is_empty() {
            return text;
        }
        let file_links = links
            .iter()
            .filter_map(|(range, destination)| match destination {
                LinkDestination::File(file) => Some((range.clone(), file.clone())),
                LinkDestination::External(_) => None,
            })
            .collect::<Vec<_>>();
        let files = self.files.clone();
        let selection = self.selection.clone();
        let click_layout = layout.clone();
        let interactive = div()
            .id(self.id("markdown-links"))
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .cursor_pointer()
            .on_click(move |event, _, cx| {
                if event.standard_click()
                    && let ClickEvent::Mouse(event) = event
                    && !selection
                        .as_ref()
                        .is_some_and(|selection| selection.suppress_link(cx))
                    && let (Ok(down), Ok(up)) = (
                        click_layout.index_for_position(event.down.position),
                        click_layout.index_for_position(event.up.position),
                    )
                    && let Some((_, destination)) = links
                        .iter()
                        .find(|(range, _)| range.contains(&down) && range.contains(&up))
                {
                    destination.open(files.as_ref(), cx);
                }
            })
            .child(text);
        match self.files.clone() {
            Some(files) if !file_links.is_empty() => interactive
                .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                    if let Ok(index) = layout.index_for_position(event.position)
                        && let Some((_, file)) =
                            file_links.iter().find(|(range, _)| range.contains(&index))
                    {
                        files.file_menu(file.clone(), event.position, cx);
                        cx.stop_propagation();
                    }
                })
                .into_any_element(),
            _ => interactive.into_any_element(),
        }
    }

    fn styled(&self, text: String, highlights: Vec<(Range<usize>, HighlightStyle)>) -> MarkdownText {
        if let Some(selection) = &self.selection {
            selection.styled(text, highlights, 1, self.cx)
        } else {
            MarkdownText::new(text, highlights)
        }
    }
}

fn inside(range: &Range<usize>, fragment: &Range<usize>) -> Option<Range<usize>> {
    let start = range.start.max(fragment.start);
    let end = range.end.min(fragment.end);
    (start < end).then(|| start - fragment.start..end - fragment.start)
}

fn math_line(size: f32) -> Div {
    div()
        .min_w_0()
        .min_h(px(size * (22. / 14.)))
        .flex()
        .flex_wrap()
        .items_baseline()
}

fn task_marker(nodes: &[Node]) -> bool {
    match nodes.first() {
        Some(Node::Leaf(Event::TaskListMarker(_))) => true,
        Some(Node::Group(Tag::Paragraph, children)) => task_marker(children),
        _ => false,
    }
}

fn code_text(nodes: &[Node]) -> String {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Leaf(Event::Text(text)) => Some(text.as_ref()),
            _ => None,
        })
        .collect()
}

pub(super) fn external_link(destination: &str) -> Option<url::Url> {
    let url = url::Url::parse(destination).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

#[derive(Default)]
struct Inline {
    text: String,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, LinkDestination)>,
    formulas: Vec<(Range<usize>, String)>,
    images: Vec<InlineImage>,
}

struct InlineImage {
    range: Range<usize>,
    destination: String,
}

#[derive(Clone)]
pub(super) enum LinkDestination {
    External(url::Url),
    File(FilePreview),
}

impl LinkDestination {
    pub(super) fn parse(dest_url: &str, allow_files: bool) -> Option<Self> {
        external_link(dest_url).map(Self::External).or_else(|| {
            allow_files
                .then(|| FilePreview::markdown(dest_url))
                .flatten()
                .map(Self::File)
        })
    }

    pub(super) fn open(&self, files: Option<&SessionResourceTarget>, cx: &mut App) {
        match self {
            Self::External(url) => cx.open_url(url.as_str()),
            Self::File(file) => {
                if let Some(files) = files {
                    files.open(file.clone(), cx);
                }
            }
        }
    }
}

impl Inline {
    fn append(&mut self, text: &str, style: HighlightStyle) {
        let start = self.text.len();
        self.text.push_str(text);
        if !text.is_empty() && style != HighlightStyle::default() {
            self.styles.push((start..self.text.len(), style));
        }
    }

    fn extend(&mut self, nodes: &[Node], style: HighlightStyle, colors: &ThemeColors, files: bool) {
        for node in nodes {
            match node {
                Node::Group(Tag::Image { dest_url, .. }, children) => {
                    let mut alt = Self::default();
                    alt.extend(children, HighlightStyle::default(), colors, false);
                    let start = self.text.len();
                    self.append(
                        if alt.text.is_empty() {
                            "图片"
                        } else {
                            &alt.text
                        },
                        style,
                    );
                    self.images.push(InlineImage {
                        range: start..self.text.len(),
                        destination: dest_url.to_string(),
                    });
                }
                Node::Group(tag, children) => {
                    let mut style = style;
                    match tag {
                        Tag::Emphasis => style.font_style = Some(FontStyle::Italic),
                        Tag::Strong => style.font_weight = Some(FontWeight::SEMIBOLD),
                        Tag::Strikethrough => {
                            style.strikethrough = Some(StrikethroughStyle {
                                thickness: px(1.),
                                color: None,
                            })
                        }
                        _ => (),
                    }
                    let start = self.text.len();
                    let first_link = self.links.len();
                    let destination = match tag {
                        Tag::Link { dest_url, .. } => external_link(dest_url)
                            .map(LinkDestination::External)
                            .or_else(|| {
                                files
                                    .then(|| FilePreview::markdown(dest_url))
                                    .flatten()
                                    .map(LinkDestination::File)
                            }),
                        _ => None,
                    };
                    if destination.is_some() {
                        style.color = Some(colors.primary);
                        style.underline = Some(UnderlineStyle {
                            thickness: px(1.),
                            color: None,
                            wavy: false,
                        });
                    }
                    self.extend(children, style, colors, files);
                    if let Some(destination) = destination.filter(|_| start < self.text.len()) {
                        // A linked image inherits the destination of the enclosing link.
                        self.links.truncate(first_link);
                        self.links.push((start..self.text.len(), destination));
                    }
                }
                Node::Leaf(event) => match event {
                    Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                        self.append(text, style)
                    }
                    Event::Code(code) => self.append(
                        code,
                        HighlightStyle {
                            background_color: Some(colors.muted),
                            ..style
                        },
                    ),
                    Event::InlineMath(tex) => {
                        let start = self.text.len();
                        self.append(&format!("${tex}$"), style);
                        self.formulas
                            .push((start..self.text.len(), tex.to_string()));
                    }
                    Event::SoftBreak => self.append(" ", style),
                    Event::HardBreak => self.append("\n", style),
                    Event::TaskListMarker(true) => self.append("☑ ", style),
                    Event::TaskListMarker(false) => self.append("☐ ", style),
                    _ => (),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rok_ui::prelude::Theme;

    fn inline(nodes: &[Node]) -> Inline {
        let mut content = Inline::default();
        content.extend(
            nodes,
            HighlightStyle::default(),
            &Theme::default().colors,
            false,
        );
        content
    }

    #[test]
    fn renders_nested_blocks_with_list_starts_tasks_and_table_alignment() {
        let nodes = parse(concat!(
            "## 计划\n\n",
            "7. 步骤\n   - [x] 完成\n\n",
            "> 检查\n\n",
            "|项|结果|\n|:---|---:|\n|构建|通过|\n\n---\n",
        ));
        let [
            Node::Group(
                Tag::Heading {
                    level: HeadingLevel::H2,
                    ..
                },
                heading,
            ),
            Node::Group(Tag::List(Some(7)), items),
            Node::Group(Tag::BlockQuote(_), _),
            Node::Group(Tag::Table(alignments), rows),
            Node::Leaf(Event::Rule),
        ] = nodes.as_slice()
        else {
            panic!("expected heading, list, quote, table and rule");
        };
        assert_eq!(inline(heading).text, "计划");
        let [Node::Group(Tag::Item, item)] = items.as_slice() else {
            panic!("expected item")
        };
        let Some(Node::Group(Tag::List(None), children)) = item.last() else {
            panic!("expected nested list")
        };
        let [Node::Group(Tag::Item, task)] = children.as_slice() else {
            panic!("expected nested item")
        };
        assert!(task_marker(task));
        assert_eq!(inline(task).text, "☑ 完成");
        assert_eq!(alignments, &[Alignment::Left, Alignment::Right]);
        assert!(
            matches!(rows.as_slice(), [Node::Group(Tag::TableHead, head), Node::Group(Tag::TableRow, body)] if head.len() == 2 && body.len() == 2)
        );
    }

    #[test]
    fn keeps_utf8_styles_and_exposes_only_clickable_web_destinations() {
        let nodes = parse(concat!(
            "**中文** *斜体* ~~旧~~ `x` ",
            "[文档](https://example.org/docs) ",
            "[本地](file:///C:/temp/a) [相对](notes.md) [命令](javascript:alert%281%29) ",
            "[![图](https://example.org/image)](https://example.org/page) <b>标签</b>",
        ));
        let content = inline(&nodes);
        assert_eq!(
            content.text,
            "中文 斜体 旧 x 文档 本地 相对 命令 图 <b>标签</b>"
        );
        assert_eq!(content.styles[0].0, 0.."中文".len());
        assert_eq!(content.styles[0].1.font_weight, Some(FontWeight::SEMIBOLD));
        assert_eq!(content.styles[1].1.font_style, Some(FontStyle::Italic));
        assert!(content.styles[2].1.strikethrough.is_some());
        assert!(content.styles[3].1.background_color.is_some());
        let links: Vec<_> = content
            .links
            .iter()
            .map(|(range, target)| {
                let LinkDestination::External(url) = target else {
                    panic!("local links require a session")
                };
                (&content.text[range.clone()], url.as_str())
            })
            .collect();
        assert_eq!(
            links,
            [
                ("文档", "https://example.org/docs"),
                ("图", "https://example.org/page")
            ]
        );
        assert!(external_link("https://username:pass@example.org").is_none());
    }

    #[test]
    fn maps_only_local_file_links_to_the_session_preview() {
        let nodes = parse(
            "[代码](src/%E8%AF%B4%E6%98%8E%20%231.rs#L7-L9) [命令](javascript:alert%281%29) [本地](file:///C:/tmp/example) ![图](notes.png)",
        );
        let mut content = Inline::default();
        content.extend(
            &nodes,
            HighlightStyle::default(),
            &Theme::default().colors,
            true,
        );
        assert!(
            matches!(content.links.as_slice(), [(range, LinkDestination::File(file))]
            if &content.text[range.clone()] == "代码" && file.path == "src/说明 #1.rs" && file.line == Some(7))
        );
    }

    #[test]
    fn refreshes_streamed_markdown_and_preserves_code_for_copy() {
        let mut markdown = Markdown::default();
        let mut source = "**进行".to_owned();
        assert_eq!(inline(markdown.nodes(&source)).text, "**进行");
        source.push_str("中**\n\n```rust\n  let 一 = 1;\n");
        markdown.clear();
        let [
            Node::Group(Tag::Paragraph, paragraph),
            Node::Group(Tag::CodeBlock(CodeBlockKind::Fenced(info)), code),
        ] = markdown.nodes(&source)
        else {
            panic!("expected paragraph and streaming code fence");
        };
        assert_eq!(inline(paragraph).text, "进行中");
        assert_eq!(info.as_ref(), "rust");
        assert_eq!(code_text(code), "  let 一 = 1;\n");
        source.push_str("```\n\n结束");
        markdown.clear();
        assert!(
            matches!(markdown.nodes(&source), [_, Node::Group(Tag::CodeBlock(_), code), Node::Group(Tag::Paragraph, tail)] if code_text(code) == "  let 一 = 1;\n" && inline(tail).text == "结束")
        );
    }

    #[test]
    fn recognizes_inline_and_block_math_without_reclassifying_code_or_links() {
        let nodes = parse(
            "中文 $a_1$ [链接](https://example.org) 和 `$b$`。\n\n$$\nc^2\n$$\n\n```math\na+b\n```\n",
        );
        let [
            Node::Group(Tag::Paragraph, paragraph),
            middle,
            Node::Group(Tag::CodeBlock(CodeBlockKind::Fenced(info)), fence),
        ] = nodes.as_slice()
        else {
            panic!("unexpected Markdown math fixture")
        };
        let content = inline(paragraph);
        assert_eq!(content.formulas.len(), 1);
        let (range, source) = &content.formulas[0];
        assert_eq!(
            (&content.text[range.clone()], source.as_str()),
            ("$a_1$", "a_1")
        );
        assert!(content.text.contains("$b$"));
        assert_eq!(&content.text[content.links[0].0.clone()], "链接");
        assert!(
            matches!(middle, Node::Group(Tag::Paragraph, parts) if matches!(parts.as_slice(), [Node::Leaf(Event::DisplayMath(tex))] if tex.trim() == "c^2"))
                || matches!(middle, Node::Leaf(Event::DisplayMath(tex)) if tex.trim() == "c^2")
        );
        assert_eq!((info.as_ref(), code_text(fence)), ("math", "a+b\n".into()));
    }

    #[test]
    fn keeps_markdown_image_alt_text_and_its_surrounding_link() {
        let nodes = parse(
            "见 [![中文示意图](notes/figure%20%231.svg)](https://example.org/image) 和 $a_1$。",
        );
        let [Node::Group(Tag::Paragraph, parts)] = nodes.as_slice() else {
            panic!("expected paragraph")
        };
        let rendered = inline(parts);
        let [image] = rendered.images.as_slice() else {
            panic!("expected embedded image")
        };
        assert_eq!(&rendered.text[image.range.clone()], "中文示意图");
        assert_eq!(image.destination, "notes/figure%20%231.svg");
        assert_eq!(rendered.links[0].0, image.range);
        assert_eq!(rendered.formulas.len(), 1);
    }

    #[test]
    fn markdown_scroll_culling_and_shape_cache_skip_offscreen_blocks() {
        use gpui::{AnyWindowHandle, ScrollHandle, WindowBounds, WindowOptions};

        let mut source = String::new();
        for i in 0..120 {
            source.push_str(&format!(
                "Paragraph {i}: This is a sample Markdown preview paragraph with enough text to wrap inside a narrow sidebar pane.\n\n"
            ));
        }

        struct ScrollMdView {
            md: Markdown,
            source: String,
            handle: ScrollHandle,
        }

        impl gpui::Render for ScrollMdView {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let sb = self.handle.bounds();
                let vw_q = (f32::from(sb.size.width) * 2.0).round().max(0.0) as u32;
                let (keep_top, keep_bottom) = if sb.size.width > px(1.) && sb.size.height > px(1.) {
                    let vh = f32::from(sb.size.height);
                    let top = -f32::from(self.handle.offset().y);
                    (top - 120.0, top + vh + 120.0)
                } else {
                    (f32::NEG_INFINITY, f32::INFINITY)
                };
                let vp = MarkdownScrollViewport {
                    handle: self.handle.clone(),
                    keep_top,
                    keep_bottom,
                    viewport_width_q: vw_q,
                };
                div()
                    .id("md-scroll-test")
                    .w(px(400.))
                    .h(px(300.))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(self.md.render_with_fences_in_viewport(
                        &self.source,
                        0,
                        14.0,
                        None,
                        false,
                        None,
                        None,
                        Some(vp),
                        cx,
                    ))
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                MARKDOWN_SHAPE_CACHE.with(|c| {
                    let mut c = c.borrow_mut();
                    c.entries.clear();
                    c.clock = 0;
                });
                let bounds =
                    Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(400.), px(300.)));
                let handle = ScrollHandle::new();
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| ScrollMdView {
                                md: Markdown::default(),
                                source,
                                handle,
                            })
                        },
                    )
                    .expect("open hidden window");
                let win_handle: AnyWindowHandle = window.into();
                // Warm-up draw populates ScrollHandle bounds and block metrics.
                win_handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                win_handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();

                MARKDOWN_SHAPE_HITS.with(|c| c.set(0));
                MARKDOWN_SHAPE_MISSES.with(|c| c.set(0));
                MARKDOWN_CULLED_BLOCKS.with(|c| c.set(0));

                win_handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                let culled = MARKDOWN_CULLED_BLOCKS.with(|c| c.get());
                let hits = MARKDOWN_SHAPE_HITS.with(|c| c.get());
                let misses = MARKDOWN_SHAPE_MISSES.with(|c| c.get());
                let _ = tx.send((culled, hits, misses));
                app.quit();
            });
        let (culled, hits, misses) = rx.recv().unwrap();
        assert!(
            culled > 50,
            "expected >50 off-screen Markdown blocks culled, got {culled}"
        );
        assert_eq!(
            misses, 0,
            "steady-state Markdown frame must have 0 shape misses, got {misses} (hits={hits})"
        );
        assert!(
            hits > 0,
            "expected positive shaping cache hits on steady-state frame"
        );
    }

    #[test]
    fn collect_digests_matches_raw_and_stripped_fenced_code() {
        let source = "```powershell\n$occt = 'C:/Programs/OCCT'\n$tool = '.\\build\\tool.exe'\n```\n";
        let md = Markdown::default();
        let (_, digests) = md.parsed(source);
        let raw = "$occt = 'C:/Programs/OCCT'\n$tool = '.\\build\\tool.exe'\n";
        let stripped = "$occt = 'C:/Programs/OCCT'\n$tool = '.\\build\\tool.exe'";
        assert_eq!(
            digests.get(raw).copied(),
            Some(CodeHighlights::digest(raw)),
            "raw fenced code (with trailing newline) must hit digest cache"
        );
        assert_eq!(
            digests.get(stripped).copied(),
            Some(CodeHighlights::digest(stripped)),
            "stripped fenced code (without trailing newline) must hit digest cache"
        );
    }

    #[test]
    fn markdown_shape_cache_evicts_lru_without_losing_hot_entries() {
        let mut cache = MarkdownShapeCache::new();
        let make_entry = || CachedShapedText {
            text: "".into(),
            font_size_q: 0,
            line_height_q: 0,
            scale_q: 0,
            white_space: WhiteSpace::Normal,
            line_clamp: None,
            wrap_width_q: None,
            runs: Vec::new(),
            lines: Rc::new(Vec::new()),
            size: Size::default(),
            last_used: 0,
        };
        for key in 0..MARKDOWN_SHAPE_CACHE_LIMIT as u64 {
            cache.insert(key, make_entry());
        }
        // Touch the earliest keys so they become hot.
        for hot in 0..16u64 {
            assert!(cache.get(hot).is_some());
        }
        // Trigger eviction by inserting one new key.
        let trigger_key = MARKDOWN_SHAPE_CACHE_LIMIT as u64 + 1;
        cache.insert(trigger_key, make_entry());
        let expected_evicted = (MARKDOWN_SHAPE_CACHE_LIMIT / 8).max(1);
        assert_eq!(
            cache.entries.len(),
            MARKDOWN_SHAPE_CACHE_LIMIT - expected_evicted + 1
        );
        for hot in 0..16u64 {
            assert!(
                cache.entries.contains_key(&hot),
                "hot key {hot} should survive batch LRU eviction"
            );
        }
        assert!(
            !cache.entries.contains_key(&16u64),
            "oldest untouched key 16 should be evicted"
        );
        assert!(cache.entries.contains_key(&trigger_key));
    }

    #[test]
    fn markdown_readme_scroll_zero_shape_misses_and_fast_frames() {
        use gpui::{AnyWindowHandle, ScrollHandle, WindowBounds, WindowOptions};
        use std::time::Instant;

        let source = concat!(
            "# 从 STEP 提取参数化去料体\n\n",
            "`cad_feature_tree` 从单个 STEP 实体推定矩形毛坯，提取可重建的孔去料体，并用剩余去料 BRep 保留自由曲面、交叠凹槽、圆角等几何。输入、参数和输出统一使用毫米。\n\n",
            "## 逆向补料结果\n\n",
            "打开 [完整毛坯查看器](stock-verified.html) 或双击「查看逆向补料.cmd」。[双向分解记录](STOCK.md)列出了 16 个轮廓、125 个矩形、8 个保留实体和完整回放检查。\n\n",
            "## 构建和运行\n\n",
            "双击 `运行方向分析.cmd` 即可分析 cnc-bottom.stp，默认网格步长为 0.06 mm。双击 `打开参数编辑器.cmd` 可打开本地 3D 编辑器。\n\n",
            "- 在 3D 视图中拖动旋转、滚轮缩放。勾选「显示去料体」后，蓝色对应所选孔，青色对应其他孔。\n",
            "- 右侧输入共享半径、整体位移和单孔参数。3D 去料体与轴向剖面会随输入更新。\n",
            "- 点「重建预览」运行实际布尔重建，并在窗口中比较默认零件与最新成品。\n",
            "- 「保存参数」写出当前配方。「导入数值」读取同一分析的参数值并套用。\n\n",
            "### 命令行与编译\n\n",
            "使用 Windows x64、Visual Studio 2022、CMake 3.20+、OCCT 7.7 SDK 和 RapidJSON。\n\n",
            "```powershell\n",
            "$occt = 'C:/Programs/OpenCASCADE-7.7.0-vc14-64'\n",
            "$cmake = 'C:/Program Files/Microsoft Visual Studio/2022/Community/Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe'\n\n",
            "& $cmake -S . -B build -G 'Visual Studio 17 2022' -A x64 \"-DOCCT_ROOT=$occt/opencascade-7.7.0\"\n",
            "& $cmake --build build --config Release\n",
            "$tool = '.\\build\\Release\\cad_feature_tree.exe'\n",
            "```\n\n",
            "如果重新分析后需要生成 3D 底图，运行 `preview-mesh`。\n\n",
            "```powershell\n",
            "& $tool preview-mesh cnc-bottom-analysis/nominal.step cnc-bottom-analysis/nominal-preview.stl\n",
            "```\n\n",
            "```powershell\n",
            "& $tool analyze cnc-bottom.stp my-analysis\n",
            "& $tool rebuild my-analysis my-analysis/parameters.json my-rebuilt.step\n",
            "```\n\n",
            "## 分解与重建\n\n",
            "1. 用 STEP 实体在文件坐标系中的精确轴对齐包围盒构造毛坯 `B`，通过 BRep 布尔差得到完整去料体 `D = B − P`。\n",
            "2. 用有向面法线筛选向内的圆柱面和圆锥面。按轴线和轴向区间聚合半圆面。\n",
            "3. 将剖面回转成独立去料实体 `Hᵢ`。用布尔差验证它在 `D` 内。剩余去料体为 `R = D − ⋃Hᵢ`。\n",
            "4. 重建时先计算 `Q = B − R`，再按参数生成刀具。布尔切削按刀具与 `Q` 的实际交集计量。\n\n",
            "| 产物 | 内容 |\n",
            "| --- | --- |\n",
            "| `stock.step` | 推定矩形毛坯 |\n",
            "| `delta.step` | 完整去料体 |\n",
            "| `residual.brep` | 扣除可编辑孔后的固定去料体 |\n",
            "| `hole_01.step` 等 | 各孔的原始去料实体 |\n",
            "| `nominal.step` | 按原始参数重建的零件 |\n",
            "| `parameters.json` | 共享参数和各孔剖面 |\n",
            "| `report.json` | 体积、双向布尔差和 STEP 往返边界采样结果 |\n\n",
            "## cnc-bottom 的可编辑孔\n\n",
            "| 孔 | X | Y | 主孔半径 | 两端状态 |\n",
            "| --- | ---: | ---: | ---: | --- |\n",
            "| `hole_01` | −40.3157 | −63.3122 | 0.61765 | 盲孔 |\n",
            "| `hole_02` | −40.2034 | −66.6812 | 0.67380 | 通孔 |\n",
            "| `hole_03` | −38.4066 | −74.3176 | 0.67380 | 通孔 |\n",
            "| `hole_04` | −21.3370 | −67.8604 | 0.61765 | 通孔 |\n",
            "| `hole_05` | −10.1070 | −77.4620 | 0.61765 | 盲孔 |\n",
            "| `hole_06` | −7.6364 | −74.7668 | 0.67380 | 通孔 |\n\n",
            "## 调参\n\n",
            "- `bore_r_0p61765` 和 `bore_r_0p67380` 是两组共享半径。默认按识别出的相同名义半径分组。\n",
            "- `all_dx`、`all_dy`、`all_dz` 沿 STEP 世界坐标移动所有孔，`hole_01_dx` 等参数叠加单孔偏移。\n",
            "- `hole_01_dr` 等参数给单孔叠加半径偏差。盲孔的 `hole_01_depth_delta` 为正时加深。\n",
            "- 每个孔的 `profile` 是一组 `[轴向站位, 半径]`。相同站位的两个半径表示台阶。\n",
            "- 通孔会自动匹配移动后位置的壁厚。盲孔的入口可自动贴合，孔底按输入的轴向位置保留。\n\n",
            "```powershell\n",
            "& $tool rebuild cnc-bottom-analysis cnc-bottom-analysis/example-parameters.json my-edited.step\n",
            "```\n\n",
            "## 逆向搜索实验\n\n",
            "双击 `运行方向分析.cmd` 后，窗口显示结果并在成功时更新[方向分析报告](cnc-bottom-analysis/access-0.06mm.txt)。命令行 `& $tool access cnc-bottom.stp 0.06` 仅输出到终端。\n"
        )
        .to_owned();

        struct ReadmeScrollView {
            md: Markdown,
            source: String,
            handle: ScrollHandle,
        }

        impl gpui::Render for ReadmeScrollView {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let sb = self.handle.bounds();
                let vw_q = (f32::from(sb.size.width) * 2.0).round().max(0.0) as u32;
                let (keep_top, keep_bottom) = if sb.size.width > px(1.) && sb.size.height > px(1.) {
                    let vh = f32::from(sb.size.height);
                    let top = -f32::from(self.handle.offset().y);
                    let overscan = (vh * 0.35).clamp(120.0, 240.0);
                    (top - overscan, top + vh + overscan)
                } else {
                    (f32::NEG_INFINITY, f32::INFINITY)
                };
                let vp = MarkdownScrollViewport {
                    handle: self.handle.clone(),
                    keep_top,
                    keep_bottom,
                    viewport_width_q: vw_q,
                };
                div()
                    .id("md-readme-scroll-test")
                    .w(px(520.))
                    .h(px(700.))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(self.md.render_with_fences_in_viewport(
                        &self.source,
                        0,
                        14.0,
                        None,
                        false,
                        None,
                        None,
                        Some(vp),
                        cx,
                    ))
            }
        }

        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                MARKDOWN_SHAPE_CACHE.with(|c| {
                    let mut c = c.borrow_mut();
                    c.entries.clear();
                    c.clock = 0;
                });
                let bounds =
                    Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(520.), px(700.)));
                let handle = ScrollHandle::new();
                let handle_ref = handle.clone();
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| ReadmeScrollView {
                                md: Markdown::default(),
                                source,
                                handle,
                            })
                        },
                    )
                    .expect("open hidden window");
                let win_handle: AnyWindowHandle = window.into();
                // Warm up bounds and all scroll positions so every block is shaped and measured.
                for pos in [0.0f32, 0.0, 200.0, 400.0, 600.0, 800.0, 1000.0, 0.0] {
                    win_handle
                        .update(app, |_, w, cx| {
                            let max_y = f32::from(handle_ref.max_offset().height).max(0.0);
                            handle_ref.set_offset(gpui::point(px(0.), px(-pos.min(max_y))));
                            w.draw(cx).clear();
                        })
                        .unwrap();
                }

                MARKDOWN_SHAPE_HITS.with(|c| c.set(0));
                MARKDOWN_SHAPE_MISSES.with(|c| c.set(0));
                MARKDOWN_CULLED_BLOCKS.with(|c| c.set(0));

                let positions = [
                    0.0f32, 200.0, 400.0, 600.0, 800.0, 1000.0, 800.0, 600.0, 400.0, 200.0,
                    0.0, 200.0, 400.0, 600.0, 800.0, 1000.0, 800.0, 600.0, 400.0, 200.0,
                ];
                let t0 = Instant::now();
                for pos in positions {
                    win_handle
                        .update(app, |_, w, cx| {
                            let max_y = f32::from(handle_ref.max_offset().height).max(0.0);
                            handle_ref.set_offset(gpui::point(px(0.), px(-pos.min(max_y))));
                            w.draw(cx).clear();
                        })
                        .unwrap();
                }
                let elapsed = t0.elapsed();
                let culled = MARKDOWN_CULLED_BLOCKS.with(|c| c.get());
                let hits = MARKDOWN_SHAPE_HITS.with(|c| c.get());
                let misses = MARKDOWN_SHAPE_MISSES.with(|c| c.get());
                let avg_ms = elapsed.as_secs_f64() * 1000.0 / positions.len() as f64;
                eprintln!(
                    "markdown_readme_scroll: frames={} avg_ms={avg_ms:.2} culled={culled} hits={hits} misses={misses}",
                    positions.len()
                );
                let _ = tx.send((culled, hits, misses, avg_ms));
                app.quit();
            });
        let (culled, hits, misses, avg_ms) = rx.recv().unwrap();
        assert_eq!(
            misses, 0,
            "revisited README scroll frames must have 0 shape misses, got {misses} (hits={hits}, avg_ms={avg_ms:.2})"
        );
        assert!(hits > 0, "expected positive shaping cache hits");
        assert!(
            culled > 0,
            "expected off-screen README blocks culled with tighter overscan, got {culled}"
        );
    }
}
