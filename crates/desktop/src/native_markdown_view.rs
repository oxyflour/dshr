//! Independent native GPUI entity for docked Markdown file previews.
//!
//! Files are loaded directly via `workspace_read` (bypassing `ReactClient::Tools`),
//! pre-compiled once into flat, bounded-height slices (`DocSlice` / `SourceChunk`),
//! and virtualized with `gpui::list(ListState)` so wheel scrolling only repaints
//! this entity without re-running `Conversation::render()`.
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use dshr_agent_core::Cancellation;
use dshr_plugin_host::{CodeDiffKind, code_diff_lines};
use gpui::{
    AnyElement, App, Bounds, Context, FocusHandle, FontStyle, FontWeight, GlobalElementId,
    HighlightStyle, InspectorElementId, KeyDownEvent, LayoutId, ListAlignment, ListState,
    MouseButton, Pixels, Point, SharedString, StrikethroughStyle, Task, TextAlign, UnderlineStyle,
    Window, div, list, prelude::*, px, rgb,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag};
use rok_ui::prelude::{ActiveTheme, ThemeColors, Tooltip, input as input_actions};

use crate::file_preview::FilePreview;

use super::{
    TurnScope,
    code_highlights::{self, CodeContent, CodeHighlights},
    markdown_images::MarkdownImage,
    markdown_view::{LinkDestination, MarkdownText, MarkdownTextLayout},
    react_file_menu::{FileReply, FileRequest, workspace_read},
    session_plugins::SessionResourceTarget,
};

const CODE_CHUNK_LINES: usize = 20;
const SOURCE_CHUNK_LINES: usize = 25;
const VERSION_POLL_INTERVAL: Duration = Duration::from_millis(2500);
const COPIED_RESET_DELAY: Duration = Duration::from_millis(1600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewMode {
    Markdown,
    Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LoadStatus {
    Loading,
    Ready,
    Error(String),
}

#[derive(Clone, Debug)]
struct CompiledInline {
    text: SharedString,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, LinkDestination)>,
    formulas: Vec<(Range<usize>, SharedString, [u8; 32])>,
    images: Vec<(Range<usize>, String, String)>,
}

impl Default for CompiledInline {
    fn default() -> Self {
        Self {
            text: SharedString::default(),
            styles: Vec::new(),
            links: Vec::new(),
            formulas: Vec::new(),
            images: Vec::new(),
        }
    }
}

#[derive(Clone)]
enum DocSlice {
    Heading {
        level: HeadingLevel,
        inline: CompiledInline,
    },
    Paragraph {
        inline: CompiledInline,
    },
    Rule,
    DisplayMath {
        tex: SharedString,
        digest: [u8; 32],
    },
    BlockQuote {
        depth: u8,
        inline: CompiledInline,
    },
    ListItem {
        depth: u8,
        marker: SharedString,
        inline: CompiledInline,
    },
    CodeHeader {
        language: SharedString,
        block_index: usize,
    },
    CodeChunk {
        block_index: usize,
        language: SharedString,
        text: SharedString,
        digest: [u8; 32],
        is_first: bool,
        is_last: bool,
    },
    TableRow {
        alignments: Arc<[Alignment]>,
        cells: Vec<CompiledInline>,
        is_head: bool,
        is_first: bool,
        is_last: bool,
    },
}

struct SourceChunk {
    line_numbers: SharedString,
    text: SharedString,
}

struct CompiledMarkdown {
    slices: Vec<DocSlice>,
    #[cfg(any(test, feature = "render-probe"))]
    summary: String,
}

impl std::fmt::Debug for LinkDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::External(url) => f.debug_tuple("External").field(&url.as_str()).finish(),
            Self::File(file) => f.debug_tuple("File").field(&file.path).finish(),
        }
    }
}

#[derive(Default)]
struct InlineBuilder {
    text: String,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, LinkDestination)>,
    formulas: Vec<(Range<usize>, SharedString, [u8; 32])>,
    images: Vec<(Range<usize>, String, String)>,
}

impl InlineBuilder {
    fn append(&mut self, text: &str, style: HighlightStyle) {
        let start = self.text.len();
        self.text.push_str(text);
        if !text.is_empty() && style != HighlightStyle::default() {
            self.styles.push((start..self.text.len(), style));
        }
    }

    fn extend(&mut self, nodes: &[AstNode], style: HighlightStyle, colors: &ThemeColors, files: bool) {
        for node in nodes {
            match node {
                AstNode::Group(Tag::Image { dest_url, .. }, children) => {
                    let mut alt = Self::default();
                    alt.extend(children, HighlightStyle::default(), colors, false);
                    let label = if alt.text.is_empty() {
                        "图片".to_owned()
                    } else {
                        alt.text
                    };
                    let start = self.text.len();
                    self.append(&label, style);
                    self.images
                        .push((start..self.text.len(), dest_url.to_string(), label));
                }
                AstNode::Group(tag, children) => {
                    let mut child_style = style;
                    match tag {
                        Tag::Emphasis => child_style.font_style = Some(FontStyle::Italic),
                        Tag::Strong => child_style.font_weight = Some(FontWeight::SEMIBOLD),
                        Tag::Strikethrough => {
                            child_style.strikethrough = Some(StrikethroughStyle {
                                thickness: px(1.),
                                color: None,
                            })
                        }
                        _ => {}
                    }
                    let start = self.text.len();
                    let first_link = self.links.len();
                    let destination = match tag {
                        Tag::Link { dest_url, .. } => LinkDestination::parse(dest_url, files),
                        _ => None,
                    };
                    if destination.is_some() {
                        child_style.color = Some(colors.primary);
                        child_style.underline = Some(UnderlineStyle {
                            thickness: px(1.),
                            color: None,
                            wavy: false,
                        });
                    }
                    self.extend(children, child_style, colors, files);
                    if let Some(destination) = destination.filter(|_| start < self.text.len()) {
                        self.links.truncate(first_link);
                        self.links.push((start..self.text.len(), destination));
                    }
                }
                AstNode::Leaf(event) => match event {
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
                        let digest = CodeHighlights::digest(tex);
                        self.formulas
                            .push((start..self.text.len(), SharedString::from(tex.to_string()), digest));
                    }
                    Event::SoftBreak => self.append(" ", style),
                    Event::HardBreak => self.append("\n", style),
                    Event::TaskListMarker(true) => self.append("☑ ", style),
                    Event::TaskListMarker(false) => self.append("☐ ", style),
                    _ => {}
                },
            }
        }
    }

    fn finish(self) -> CompiledInline {
        CompiledInline {
            text: self.text.into(),
            styles: self.styles,
            links: self.links,
            formulas: self.formulas,
            images: self.images,
        }
    }
}

enum AstNode {
    Group(Tag<'static>, Vec<AstNode>),
    Leaf(Event<'static>),
}

fn parse_ast(source: &str) -> Vec<AstNode> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut root = Vec::new();
    let mut stack: Vec<(Tag<'static>, Vec<AstNode>)> = Vec::new();
    for event in Parser::new_ext(source, options) {
        let node = match event {
            Event::Start(tag) => {
                if stack.len() == 64 {
                    return vec![AstNode::Leaf(Event::Text(source.to_owned().into()))];
                }
                stack.push((tag.into_static(), Vec::new()));
                continue;
            }
            Event::End(_) => {
                let (tag, children) = stack.pop().expect("balanced Markdown events");
                AstNode::Group(tag, children)
            }
            event => AstNode::Leaf(event.into_static()),
        };
        stack
            .last_mut()
            .map_or(&mut root, |(_, nodes)| nodes)
            .push(node);
    }
    root
}

fn collect_code_text(nodes: &[AstNode]) -> String {
    let mut out = String::new();
    for node in nodes {
        if let AstNode::Leaf(Event::Text(text)) = node {
            out.push_str(text.as_ref());
        }
    }
    out
}

fn has_task_marker(nodes: &[AstNode]) -> bool {
    match nodes.first() {
        Some(AstNode::Leaf(Event::TaskListMarker(_))) => true,
        Some(AstNode::Group(Tag::Paragraph, children)) => has_task_marker(children),
        _ => false,
    }
}

fn compile_markdown(source: &str, colors: &ThemeColors, allow_files: bool) -> CompiledMarkdown {
    struct Compiler<'a> {
        colors: &'a ThemeColors,
        allow_files: bool,
        slices: Vec<DocSlice>,
        next_code_block: usize,
        summary: String,
    }

    impl Compiler<'_> {
        fn push_summary(&mut self, text: &str) {
            if self.summary.chars().count() >= 160 {
                return;
            }
            for word in text.split_whitespace() {
                if !self.summary.is_empty() {
                    self.summary.push(' ');
                }
                self.summary.push_str(word);
                if self.summary.chars().count() >= 160 {
                    break;
                }
            }
            if self.summary.chars().count() > 160 {
                self.summary = self.summary.chars().take(160).collect();
            }
        }

        fn compile_inline(&mut self, nodes: &[AstNode]) -> CompiledInline {
            let mut builder = InlineBuilder::default();
            builder.extend(nodes, HighlightStyle::default(), self.colors, self.allow_files);
            let inline = builder.finish();
            self.push_summary(&inline.text);
            inline
        }

        fn emit_inline_group(&mut self, nodes: &[AstNode], quote_depth: u8) {
            if nodes.is_empty() {
                return;
            }
            let inline = self.compile_inline(nodes);
            if inline.text.is_empty() && inline.formulas.is_empty() && inline.images.is_empty() {
                return;
            }
            if quote_depth > 0 {
                self.slices.push(DocSlice::BlockQuote {
                    depth: quote_depth,
                    inline,
                });
            } else {
                self.slices.push(DocSlice::Paragraph { inline });
            }
        }

        fn compile_blocks(&mut self, nodes: &[AstNode], quote_depth: u8, list_depth: u8) {
            let mut inline_start = 0;
            for (idx, node) in nodes.iter().enumerate() {
                let is_block = matches!(
                    node,
                    AstNode::Leaf(Event::Rule | Event::DisplayMath(_))
                        | AstNode::Group(
                            Tag::Paragraph
                                | Tag::HtmlBlock
                                | Tag::Heading { .. }
                                | Tag::BlockQuote(_)
                                | Tag::List(_)
                                | Tag::CodeBlock(_)
                                | Tag::Table(_),
                            _
                        )
                );
                if !is_block {
                    continue;
                }
                if inline_start < idx {
                    self.emit_inline_group(&nodes[inline_start..idx], quote_depth);
                }
                self.compile_block(node, quote_depth, list_depth);
                inline_start = idx + 1;
            }
            if inline_start < nodes.len() {
                self.emit_inline_group(&nodes[inline_start..], quote_depth);
            }
        }

        fn compile_block(&mut self, node: &AstNode, quote_depth: u8, list_depth: u8) {
            match node {
                AstNode::Leaf(Event::Rule) => {
                    self.slices.push(DocSlice::Rule);
                }
                AstNode::Leaf(Event::DisplayMath(tex)) => {
                    let digest = CodeHighlights::digest(tex);
                    self.slices.push(DocSlice::DisplayMath {
                        tex: SharedString::from(tex.to_string()),
                        digest,
                    });
                }
                AstNode::Group(Tag::Heading { level, .. }, children) => {
                    let inline = self.compile_inline(children);
                    self.slices.push(DocSlice::Heading {
                        level: *level,
                        inline,
                    });
                }
                AstNode::Group(Tag::Paragraph | Tag::HtmlBlock, children) => {
                    if children
                        .iter()
                        .any(|c| matches!(c, AstNode::Leaf(Event::DisplayMath(_))))
                    {
                        self.compile_blocks(children, quote_depth, list_depth);
                    } else {
                        self.emit_inline_group(children, quote_depth);
                    }
                }
                AstNode::Group(Tag::BlockQuote(_), children) => {
                    self.compile_blocks(children, quote_depth.saturating_add(1), list_depth);
                }
                AstNode::Group(Tag::List(start), items) => {
                    for (index, item) in items.iter().enumerate() {
                        let AstNode::Group(Tag::Item, children) = item else {
                            continue;
                        };
                        let marker = if has_task_marker(children) {
                            SharedString::default()
                        } else if let Some(start) = start {
                            SharedString::from(format!("{}.", start.saturating_add(index as u64)))
                        } else {
                            SharedString::from("•")
                        };
                        let mut inline_nodes: Vec<&AstNode> = Vec::new();
                        let mut nested_start = children.len();
                        for (ci, child) in children.iter().enumerate() {
                            match child {
                                AstNode::Group(
                                    Tag::List(_) | Tag::CodeBlock(_) | Tag::Table(_) | Tag::BlockQuote(_),
                                    _,
                                )
                                | AstNode::Leaf(Event::Rule | Event::DisplayMath(_)) => {
                                    nested_start = ci;
                                    break;
                                }
                                AstNode::Group(Tag::Paragraph, p_children) if ci == 0 => {
                                    for p in p_children {
                                        inline_nodes.push(p);
                                    }
                                }
                                other => {
                                    if ci > 0 && matches!(other, AstNode::Group(Tag::Paragraph, _))
                                    {
                                        nested_start = ci;
                                        break;
                                    }
                                    inline_nodes.push(other);
                                }
                            }
                        }
                        let mut builder = InlineBuilder::default();
                        for &n in &inline_nodes {
                            builder.extend(
                                std::slice::from_ref(n),
                                HighlightStyle::default(),
                                self.colors,
                                self.allow_files,
                            );
                        }
                        let inline = builder.finish();
                        self.push_summary(&inline.text);
                        self.slices.push(DocSlice::ListItem {
                            depth: list_depth,
                            marker,
                            inline,
                        });
                        if nested_start < children.len() {
                            self.compile_blocks(
                                &children[nested_start..],
                                quote_depth,
                                list_depth.saturating_add(1),
                            );
                        }
                    }
                }
                AstNode::Group(Tag::CodeBlock(kind), children) => {
                    let raw = collect_code_text(children);
                    let trimmed = raw.strip_suffix('\n').unwrap_or(&raw);
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    if language.eq_ignore_ascii_case("math") {
                        let digest = CodeHighlights::digest(trimmed);
                        self.slices.push(DocSlice::DisplayMath {
                            tex: SharedString::from(trimmed.to_owned()),
                            digest,
                        });
                        return;
                    }
                    let block_index = self.next_code_block;
                    self.next_code_block += 1;
                    let lang_shared: SharedString = language.into();
                    self.slices.push(DocSlice::CodeHeader {
                        language: lang_shared.clone(),
                        block_index,
                    });
                    let lines: Vec<&str> = if trimmed.is_empty() {
                        vec![""]
                    } else {
                        trimmed.split('\n').collect()
                    };
                    let total_chunks = lines.len().div_ceil(CODE_CHUNK_LINES);
                    for (ci, chunk) in lines.chunks(CODE_CHUNK_LINES).enumerate() {
                        let text = chunk.join("\n");
                        let digest = CodeHighlights::digest(&text);
                        self.slices.push(DocSlice::CodeChunk {
                            block_index,
                            language: lang_shared.clone(),
                            text: SharedString::from(text),
                            digest,
                            is_first: ci == 0,
                            is_last: ci + 1 == total_chunks,
                        });
                    }
                }
                AstNode::Group(Tag::Table(alignments), rows) => {
                    let alignments: Arc<[Alignment]> = Arc::from(alignments.as_slice());
                    let total = rows.len();
                    for (ri, row) in rows.iter().enumerate() {
                        let (is_head, cells) = match row {
                            AstNode::Group(Tag::TableHead, cells) => (true, cells),
                            AstNode::Group(Tag::TableRow, cells) => (false, cells),
                            _ => continue,
                        };
                        let compiled_cells = cells
                            .iter()
                            .filter_map(|cell| match cell {
                                AstNode::Group(Tag::TableCell, children) => {
                                    Some(self.compile_inline(children))
                                }
                                _ => None,
                            })
                            .collect();
                        self.slices.push(DocSlice::TableRow {
                            alignments: Arc::clone(&alignments),
                            cells: compiled_cells,
                            is_head,
                            is_first: ri == 0,
                            is_last: ri + 1 == total,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    let ast = parse_ast(source);
    let mut compiler = Compiler {
        colors,
        allow_files,
        slices: Vec::new(),
        next_code_block: 0,
        summary: String::new(),
    };
    compiler.compile_blocks(&ast, 0, 0);
    CompiledMarkdown {
        slices: compiler.slices,
        #[cfg(any(test, feature = "render-probe"))]
        summary: compiler.summary,
    }
}

fn build_source_chunks(source: &str) -> Vec<SourceChunk> {
    let lines: Vec<&str> = if source.is_empty() {
        vec![""]
    } else {
        source.split('\n').collect()
    };
    let mut chunks = Vec::with_capacity(lines.len().div_ceil(SOURCE_CHUNK_LINES));
    for (chunk_idx, slice) in lines.chunks(SOURCE_CHUNK_LINES).enumerate() {
        let start = chunk_idx * SOURCE_CHUNK_LINES + 1;
        let mut numbers = String::with_capacity(slice.len() * 5);
        for offset in 0..slice.len() {
            if offset > 0 {
                numbers.push('\n');
            }
            use std::fmt::Write;
            let _ = write!(numbers, "{}", start + offset);
        }
        chunks.push(SourceChunk {
            line_numbers: numbers.into(),
            text: slice.join("\n").into(),
        });
    }
    chunks
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DocPos {
    slice: usize,
    sub: usize,
    offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DocSelection {
    anchor: DocPos,
    head: DocPos,
    dragging: bool,
}

impl DocSelection {
    fn ordered(self) -> (DocPos, DocPos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    fn range_for(self, slice: usize, sub: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        let key = (slice, sub);
        let start_key = (start.slice, start.sub);
        let end_key = (end.slice, end.sub);
        if key < start_key || key > end_key {
            return None;
        }
        let from = if key == start_key {
            start.offset.min(len)
        } else {
            0
        };
        let to = if key == end_key {
            end.offset.min(len)
        } else {
            len
        };
        (from < to).then_some(from..to)
    }
}

struct RenderedSlot {
    slice: usize,
    sub: usize,
    base_offset: usize,
    text: SharedString,
    layout: MarkdownTextLayout,
    links: Vec<(Range<usize>, LinkDestination)>,
}

struct PrepaintClear {
    child: AnyElement,
    slots: Rc<RefCell<BTreeMap<(usize, usize, usize), RenderedSlot>>>,
}

impl gpui::Element for PrepaintClear {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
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
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.slots.borrow_mut().clear();
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

impl gpui::IntoElement for PrepaintClear {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn same_link(a: &LinkDestination, b: &LinkDestination) -> bool {
    match (a, b) {
        (LinkDestination::External(u1), LinkDestination::External(u2)) => u1 == u2,
        (LinkDestination::File(f1), LinkDestination::File(f2)) => {
            f1.path == f2.path && f1.line == f2.line
        }
        _ => false,
    }
}

fn char_word_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_ascii_alphanumeric() || ch == '_' {
        1
    } else if ch.is_alphanumeric() {
        2
    } else {
        3
    }
}

pub(super) struct NativeMarkdownView {
    home: PathBuf,
    scope: TurnScope,
    file: FilePreview,
    absolute: PathBuf,
    version: Option<String>,
    resources: Option<SessionResourceTarget>,
    font_size: f32,
    dark: Option<bool>,
    mode: ViewMode,
    status: LoadStatus,
    raw_text: SharedString,
    compiled: Option<CompiledMarkdown>,
    source_chunks: Vec<SourceChunk>,
    list: ListState,
    focus_handle: FocusHandle,
    selection: Option<DocSelection>,
    mouse_down_link: Option<LinkDestination>,
    rendered_slots: Rc<RefCell<BTreeMap<(usize, usize, usize), RenderedSlot>>>,
    copied_until: Option<Instant>,
    cancel: Cancellation,
    _load_task: Option<Task<()>>,
    _poll_task: Option<Task<()>>,
    _copy_task: Option<Task<()>>,
    #[cfg(test)]
    list_item_renders: Rc<std::cell::Cell<usize>>,
    #[cfg(test)]
    last_copied: Option<String>,
    image_epoch: u64,
    code_wrap: Rc<RefCell<HashMap<usize, bool>>>,
}

impl Drop for NativeMarkdownView {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl NativeMarkdownView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        home: PathBuf,
        scope: TurnScope,
        file: FilePreview,
        absolute: PathBuf,
        version: Option<String>,
        resources: Option<SessionResourceTarget>,
        font_size: f32,
        cancel: Cancellation,
        cx: &mut Context<Self>,
    ) -> Self {
        static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
        let mode = if file.line.is_some() {
            ViewMode::Source
        } else {
            ViewMode::Markdown
        };
        let mut view = Self {
            home,
            scope,
            file,
            absolute,
            version,
            resources,
            font_size,
            dark: None,
            mode,
            status: LoadStatus::Loading,
            raw_text: SharedString::default(),
            compiled: None,
            source_chunks: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(240.)),
            focus_handle: cx.focus_handle(),
            selection: None,
            mouse_down_link: None,
            rendered_slots: Rc::default(),
            copied_until: None,
            cancel,
            _load_task: None,
            _poll_task: None,
            _copy_task: None,
            #[cfg(test)]
            list_item_renders: Rc::new(std::cell::Cell::new(0)),
            #[cfg(test)]
            last_copied: None,
            image_epoch: NEXT_EPOCH.fetch_add(1, Ordering::Relaxed),
            code_wrap: Rc::new(RefCell::new(HashMap::new())),
        };
        view.reload(cx);
        view.start_polling(cx);
        view
    }

    #[cfg(test)]
    pub(super) fn from_source_for_test(
        source: String,
        font_size: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = cx.theme().colors.clone();
        let dark = cx.theme().mode.is_dark();
        let compiled = compile_markdown(&source, &colors, false);
        let source_chunks = build_source_chunks(&source);
        let list = ListState::new(compiled.slices.len(), ListAlignment::Top, px(240.));
        Self {
            home: PathBuf::new(),
            scope: (PathBuf::new(), String::new()),
            file: FilePreview::new("README.md".into(), None).unwrap(),
            absolute: PathBuf::new(),
            version: Some("test".into()),
            resources: None,
            font_size,
            dark: Some(dark),
            mode: ViewMode::Markdown,
            status: LoadStatus::Ready,
            raw_text: source.into(),
            compiled: Some(compiled),
            source_chunks,
            list,
            focus_handle: cx.focus_handle(),
            selection: None,
            mouse_down_link: None,
            rendered_slots: Rc::default(),
            copied_until: None,
            cancel: Cancellation::default(),
            _load_task: None,
            _poll_task: None,
            _copy_task: None,
            #[cfg(test)]
            list_item_renders: Rc::new(std::cell::Cell::new(0)),
            #[cfg(test)]
            last_copied: None,
            image_epoch: 0,
            code_wrap: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    #[cfg(test)]
    pub(super) fn list_state(&self) -> &ListState {
        &self.list
    }

    #[cfg(test)]
    pub(super) fn is_ready(&self) -> bool {
        self.status == LoadStatus::Ready
    }

    #[cfg(any(test, feature = "render-probe"))]
    pub(super) fn probe_summary(&self) -> String {
        match &self.status {
            LoadStatus::Loading => "正在加载文件…".to_owned(),
            LoadStatus::Error(msg) => msg.clone(),
            LoadStatus::Ready => self
                .compiled
                .as_ref()
                .map(|c| c.summary.clone())
                .unwrap_or_default(),
        }
    }

    pub(super) fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.selection = None;
        self.mouse_down_link = None;
        self.rendered_slots.borrow_mut().clear();
        self.reset_list();
        cx.notify();
    }

    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let home = self.home.clone();
        let workspace = self.scope.0.clone();
        let path = self.file.path.clone();
        let absolute = self.absolute.clone();
        let cancel = self.cancel.clone();
        self.status = LoadStatus::Loading;
        let read = cx.background_executor().spawn(async move {
            workspace_read::execute(
                FileRequest::Read,
                &home,
                &workspace,
                &path,
                Some(&absolute),
                &cancel,
            )
        });
        self._load_task = Some(cx.spawn(async move |owner, cx| {
            let result = read.await;
            let _ = owner.update(cx, |this, cx| {
                if this.cancel.is_cancelled() {
                    return;
                }
                match result {
                    Ok(FileReply::Bytes(bytes)) => match String::from_utf8(bytes) {
                        Ok(raw) => {
                            let text = raw
                                .strip_prefix('\u{feff}')
                                .unwrap_or(&raw)
                                .replace("\r\n", "\n");
                            this.apply_text(text, cx);
                        }
                        Err(_) => {
                            this.status = LoadStatus::Error("该文件不是有效的 UTF-8 文本。".into());
                            cx.notify();
                        }
                    },
                    Ok(FileReply::Result(value)) => {
                        let msg = value["error"]["message"]
                            .as_str()
                            .unwrap_or("无法读取该文件。")
                            .to_owned();
                        this.status = LoadStatus::Error(msg);
                        cx.notify();
                    }
                    Err(error) => {
                        this.status = LoadStatus::Error(format!("读取失败：{error}"));
                        cx.notify();
                    }
                    _ => {
                        this.status = LoadStatus::Error("无法读取该文件。".into());
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn apply_text(&mut self, text: String, cx: &mut Context<Self>) {
        let colors = cx.theme().colors.clone();
        let dark = cx.theme().mode.is_dark();
        let compiled = compile_markdown(&text, &colors, self.resources.is_some());
        let source_chunks = build_source_chunks(&text);
        self.raw_text = text.into();
        self.compiled = Some(compiled);
        self.source_chunks = source_chunks;
        self.dark = Some(dark);
        self.status = LoadStatus::Ready;
        self.selection = None;
        self.mouse_down_link = None;
        self.rendered_slots.borrow_mut().clear();
        self.reset_list();
        if self.mode == ViewMode::Source
            && let Some(line) = self.file.line
        {
            let chunk = (line.saturating_sub(1) as usize) / SOURCE_CHUNK_LINES;
            if chunk < self.source_chunks.len() {
                self.list.scroll_to_reveal_item(chunk);
            }
        }
        cx.notify();
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        self._poll_task = Some(cx.spawn(async move |owner, cx| {
            loop {
                cx.background_executor().timer(VERSION_POLL_INTERVAL).await;
                let params = owner
                    .read_with(cx, |this, _| {
                        if this.cancel.is_cancelled() {
                            return None;
                        }
                        Some((
                            this.home.clone(),
                            this.scope.0.clone(),
                            this.file.path.clone(),
                            this.absolute.clone(),
                            this.version.clone(),
                            this.cancel.clone(),
                        ))
                    })
                    .ok()
                    .flatten();
                let Some((home, workspace, path, absolute, prev_version, cancel)) = params else {
                    break;
                };
                let stat = cx
                    .background_executor()
                    .spawn(async move {
                        workspace_read::execute(
                            FileRequest::Stat,
                            &home,
                            &workspace,
                            &path,
                            Some(&absolute),
                            &cancel,
                        )
                    })
                    .await;
                let changed = match stat {
                    Ok(FileReply::Result(value)) if value["ok"] == true => {
                        let next_ver = value["value"]["version"].as_str().map(str::to_owned);
                        if next_ver.is_some() && next_ver != prev_version {
                            Some(next_ver)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(next_ver) = changed {
                    let _ = owner.update(cx, |this, cx| {
                        this.version = next_ver;
                        this.reload(cx);
                    });
                }
            }
        }));
    }

    fn item_count(&self) -> usize {
        match self.mode {
            ViewMode::Markdown => self.compiled.as_ref().map_or(0, |c| c.slices.len()),
            ViewMode::Source => self.source_chunks.len(),
        }
    }

    fn reset_list(&mut self) {
        self.list.reset(self.item_count());
    }

    fn ensure_theme(&mut self, cx: &App) {
        let dark = cx.theme().mode.is_dark();
        if self.dark != Some(dark)
            && self.status == LoadStatus::Ready
            && !self.raw_text.is_empty()
        {
            self.compiled = Some(compile_markdown(
                self.raw_text.as_ref(),
                &cx.theme().colors,
                self.resources.is_some(),
            ));
            self.dark = Some(dark);
        }
    }

    fn render_header(&self, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let path_label = self.file.path.clone();
        let full_path = self.absolute.display().to_string();
        let is_md = self.mode == ViewMode::Markdown;
        let copied = self
            .copied_until
            .is_some_and(|until| Instant::now() < until);
        let tab_btn = |id: &'static str, label: &'static str, active: bool, mode: ViewMode| {
            div()
                .id(id)
                .px_2()
                .py(px(3.))
                .rounded(px(6.))
                .text_xs()
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(colors.accent).text_color(colors.foreground)
                })
                .when(!active, |d| {
                    d.text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.muted).text_color(colors.foreground))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx)))
                .child(label)
        };
        let action_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_2()
                .py(px(3.))
                .rounded(px(6.))
                .text_xs()
                .cursor_pointer()
                .text_color(colors.muted_foreground)
                .hover(|s| s.bg(colors.muted).text_color(colors.foreground))
                .child(label)
        };
        div()
            .flex_none()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .id("native-md-path")
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .tooltip(Tooltip::text(full_path))
                    .child(path_label),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tab_btn("native-md-mode-md", "Markdown", is_md, ViewMode::Markdown))
                    .child(tab_btn("native-md-mode-src", "源码", !is_md, ViewMode::Source))
                    .child(
                        action_btn("native-md-copy", if copied { "已复制" } else { "复制" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    this.raw_text.to_string(),
                                ));
                                this.copied_until = Some(Instant::now() + COPIED_RESET_DELAY);
                                this._copy_task = Some(cx.spawn(async move |owner, cx| {
                                    cx.background_executor().timer(COPIED_RESET_DELAY).await;
                                    let _ = owner.update(cx, |this, cx| {
                                        this.copied_until = None;
                                        cx.notify();
                                    });
                                }));
                                cx.notify();
                            })),
                    )
                    .child(
                        action_btn("native-md-reload", "刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    ),
            )
            .into_any_element()
    }

    fn visit_doc_slots(&self, mut f: impl FnMut(usize, usize, &str, &str)) {
        let mut first = true;
        let mut next_sep = |sep: &'static str| {
            if first {
                first = false;
                ""
            } else {
                sep
            }
        };
        match self.mode {
            ViewMode::Markdown => {
                let Some(compiled) = &self.compiled else {
                    return;
                };
                for (slice_idx, slice) in compiled.slices.iter().enumerate() {
                    match slice {
                        DocSlice::Heading { inline, .. } | DocSlice::Paragraph { inline } => {
                            f(slice_idx, 0, inline.text.as_ref(), next_sep("\n\n"));
                        }
                        DocSlice::Rule => {}
                        DocSlice::DisplayMath { tex, .. } => {
                            let formatted = format!("$${tex}$$");
                            f(slice_idx, 0, &formatted, next_sep("\n\n"));
                        }
                        DocSlice::BlockQuote { inline, .. }
                        | DocSlice::ListItem { inline, .. } => {
                            f(slice_idx, 0, inline.text.as_ref(), next_sep("\n"));
                        }
                        DocSlice::CodeHeader { .. } => {}
                        DocSlice::CodeChunk { text, is_first, .. } => {
                            let sep = if *is_first { "\n\n" } else { "\n" };
                            f(slice_idx, 0, text.as_ref(), next_sep(sep));
                        }
                        DocSlice::TableRow { cells, .. } => {
                            for (ci, cell) in cells.iter().enumerate() {
                                let sep = if ci == 0 { "\n" } else { "\t" };
                                f(slice_idx, ci, cell.text.as_ref(), next_sep(sep));
                            }
                        }
                    }
                }
            }
            ViewMode::Source => {
                for (slice_idx, chunk) in self.source_chunks.iter().enumerate() {
                    f(slice_idx, 0, chunk.text.as_ref(), next_sep("\n"));
                }
            }
        }
    }

    fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let mut out = String::new();
        let mut started = false;
        self.visit_doc_slots(|slice, sub, text, sep| {
            if let Some(range) = sel.range_for(slice, sub, text.len()) {
                let from = text.floor_char_boundary(range.start);
                let to = text.ceil_char_boundary(range.end).min(text.len());
                if from < to {
                    if started {
                        out.push_str(sep);
                    }
                    out.push_str(&text[from..to]);
                    started = true;
                }
            }
        });
        started.then_some(out)
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(text) = self.selected_text() {
            #[cfg(test)]
            {
                self.last_copied = Some(text.clone());
            }
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            true
        } else {
            false
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut first_pos: Option<DocPos> = None;
        let mut last_pos: Option<DocPos> = None;
        self.visit_doc_slots(|slice, sub, text, _| {
            if first_pos.is_none() {
                first_pos = Some(DocPos {
                    slice,
                    sub,
                    offset: 0,
                });
            }
            last_pos = Some(DocPos {
                slice,
                sub,
                offset: text.len(),
            });
        });
        if let (Some(anchor), Some(head)) = (first_pos, last_pos) {
            self.selection = Some(DocSelection {
                anchor,
                head,
                dragging: false,
            });
            cx.notify();
        }
    }

    fn slot_text(&self, slice: usize, sub: usize) -> Option<String> {
        let mut found = None;
        self.visit_doc_slots(|s, k, text, _| {
            if s == slice && k == sub {
                found = Some(text.to_owned());
            }
        });
        found
    }

    fn select_word_at(&mut self, pos: DocPos) {
        let Some(text) = self.slot_text(pos.slice, pos.sub) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let offset = text.floor_char_boundary(pos.offset.min(text.len()));
        let (target_offset, target_char) = if let Some(ch) = text[offset..].chars().next() {
            (offset, ch)
        } else if let Some((idx, ch)) = text[..offset].char_indices().next_back() {
            (idx, ch)
        } else {
            return;
        };
        let class = char_word_class(target_char);
        let mut start = target_offset;
        for (idx, ch) in text[..target_offset].char_indices().rev() {
            if char_word_class(ch) != class {
                break;
            }
            start = idx;
        }
        let mut end = target_offset + target_char.len_utf8();
        for (rel, ch) in text[end..].char_indices() {
            if char_word_class(ch) != class {
                break;
            }
            end = target_offset + target_char.len_utf8() + rel + ch.len_utf8();
        }
        self.selection = Some(DocSelection {
            anchor: DocPos {
                slice: pos.slice,
                sub: pos.sub,
                offset: start,
            },
            head: DocPos {
                slice: pos.slice,
                sub: pos.sub,
                offset: end,
            },
            dragging: false,
        });
    }

    fn select_block_at(&mut self, pos: DocPos) {
        let Some(text) = self.slot_text(pos.slice, pos.sub) else {
            return;
        };
        self.selection = Some(DocSelection {
            anchor: DocPos {
                slice: pos.slice,
                sub: pos.sub,
                offset: 0,
            },
            head: DocPos {
                slice: pos.slice,
                sub: pos.sub,
                offset: text.len(),
            },
            dragging: false,
        });
    }

    fn locate_position(&self, point: Point<Pixels>, require_hit: bool) -> Option<DocPos> {
        let slots = self.rendered_slots.borrow();
        let best = slots
            .values()
            .filter(|slot| {
                let bounds = slot.layout.bounds();
                bounds.size.width > px(0.)
                    && bounds.size.height > px(0.)
                    && (!require_hit || bounds.contains(&point))
            })
            .min_by_key(|slot| {
                let bounds = slot.layout.bounds();
                let vertical = (bounds.top() - point.y)
                    .max(point.y - bounds.bottom())
                    .max(px(0.));
                let horizontal = (bounds.left() - point.x)
                    .max(point.x - bounds.right())
                    .max(px(0.));
                (
                    f32::from(vertical).to_bits(),
                    f32::from(horizontal).to_bits(),
                )
            })?;
        let local = match best.layout.index_for_position(point) {
            Ok(offset) => offset,
            Err(offset) if !require_hit => offset,
            Err(_) => return None,
        }
        .min(best.text.len());
        let local = best.text.floor_char_boundary(local);
        Some(DocPos {
            slice: best.slice,
            sub: best.sub,
            offset: best.base_offset + local,
        })
    }

    fn link_at(&self, point: Point<Pixels>) -> Option<LinkDestination> {
        let slots = self.rendered_slots.borrow();
        for slot in slots.values() {
            if slot.links.is_empty() {
                continue;
            }
            let bounds = slot.layout.bounds();
            if bounds.size.width <= px(0.)
                || bounds.size.height <= px(0.)
                || !bounds.contains(&point)
            {
                continue;
            }
            if let Ok(index) = slot.layout.index_for_position(point)
                && let Some((_, dest)) = slot
                    .links
                    .iter()
                    .find(|(range, _)| range.contains(&index))
            {
                return Some(dest.clone());
            }
        }
        None
    }

    fn finish_mouse_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let down_link = self.mouse_down_link.take();
        let Some(mut sel) = self.selection else {
            return;
        };
        if !sel.dragging {
            return;
        }
        if let Some(pos) = self.locate_position(position, false) {
            sel.head = pos;
        }
        sel.dragging = false;
        if sel.is_empty() {
            self.selection = None;
            if let Some(dest) = down_link
                && self
                    .link_at(position)
                    .is_some_and(|up| same_link(&dest, &up))
            {
                dest.open(self.resources.as_ref(), cx);
            }
        } else {
            self.selection = Some(sel);
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn make_selectable_text(
        &self,
        slice: usize,
        sub: usize,
        base_offset: usize,
        full_len: usize,
        text: SharedString,
        styles: Vec<(Range<usize>, HighlightStyle)>,
        links: Vec<(Range<usize>, LinkDestination)>,
        colors: &ThemeColors,
    ) -> MarkdownText {
        let seg_end = base_offset + text.len();
        let sel_range = self
            .selection
            .and_then(|sel| sel.range_for(slice, sub, full_len))
            .and_then(|range| {
                let start = range.start.max(base_offset);
                let end = range.end.min(seg_end);
                if start < end {
                    let local_start = text.floor_char_boundary(start - base_offset);
                    let local_end = text.ceil_char_boundary(end - base_offset).min(text.len());
                    (local_start < local_end).then_some(local_start..local_end)
                } else {
                    None
                }
            });
        let link_ranges: Vec<Range<usize>> = links.iter().map(|(r, _)| r.clone()).collect();
        let md_text = MarkdownText::from_shared(text.clone(), styles)
            .with_selection(sel_range.map(|r| (r, colors.primary.opacity(0.28))))
            .with_selectable_cursor(link_ranges);
        self.rendered_slots.borrow_mut().insert(
            (slice, sub, base_offset),
            RenderedSlot {
                slice,
                sub,
                base_offset,
                text,
                layout: md_text.layout().clone(),
                links,
            },
        );
        md_text
    }

    fn render_inline(
        &self,
        inline: &CompiledInline,
        slice_index: usize,
        sub_index: usize,
        colors: &ThemeColors,
    ) -> AnyElement {
        if inline.formulas.is_empty() && inline.images.is_empty() {
            let md_text = self.make_selectable_text(
                slice_index,
                sub_index,
                0,
                inline.text.len(),
                inline.text.clone(),
                inline.styles.clone(),
                inline.links.clone(),
                colors,
            );
            #[cfg(test)]
            super::markdown_view::record_test_text_layout(inline.text.as_ref(), md_text.layout());
            return div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(md_text)
                .into_any_element();
        }

        // Mixed inline text with formulas / images.
        let mut embedded: Vec<(Range<usize>, AnyElement)> = Vec::new();
        for (range, tex, digest) in &inline.formulas {
            let element = div()
                .flex_none()
                .child(format!("${tex}$"))
                .into_any_element();
            embedded.push((range.clone(), element));
            let _ = digest;
        }
        if let Some(files) = &self.resources {
            for (range, dest, alt) in &inline.images {
                if let Some(request) = MarkdownImage::new(dest, files.workspace(), self.image_epoch)
                {
                    let files_click = files.clone();
                    let img_click = request.clone();
                    let alt_click = alt.clone();
                    let el = div()
                        .id(("native-md-img", slice_index * 1024 + range.start))
                        .flex_none()
                        .w(px(320.))
                        .max_w_full()
                        .h(px(200.))
                        .rounded_md()
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            files_click.preview_markdown_image(
                                img_click.clone(),
                                alt_click.clone(),
                                cx,
                            );
                        })
                        .child(request.render(alt.clone()).size_full())
                        .into_any_element();
                    embedded.push((range.clone(), el));
                }
            }
        }
        embedded.sort_unstable_by_key(|(range, _)| range.start);
        let mut row = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_baseline();
        let src = inline.text.as_ref();
        let full_len = src.len();
        let mut cursor = 0usize;
        for (range, elem) in embedded {
            if cursor < range.start && range.start <= src.len() {
                let text: SharedString = src[cursor..range.start].to_owned().into();
                let styles = inline
                    .styles
                    .iter()
                    .filter_map(|(r, s)| {
                        let start = r.start.max(cursor);
                        let end = r.end.min(range.start);
                        (start < end).then(|| (start - cursor..end - cursor, *s))
                    })
                    .collect();
                let links = inline
                    .links
                    .iter()
                    .filter_map(|(r, d)| {
                        let start = r.start.max(cursor);
                        let end = r.end.min(range.start);
                        (start < end).then(|| (start - cursor..end - cursor, d.clone()))
                    })
                    .collect();
                row = row.child(self.make_selectable_text(
                    slice_index,
                    sub_index,
                    cursor,
                    full_len,
                    text,
                    styles,
                    links,
                    colors,
                ));
            }
            row = row.child(elem);
            cursor = range.end;
        }
        if cursor < src.len() {
            let text: SharedString = src[cursor..].to_owned().into();
            let styles = inline
                .styles
                .iter()
                .filter_map(|(r, s)| {
                    let start = r.start.max(cursor);
                    let end = r.end.min(src.len());
                    (start < end).then(|| (start - cursor..end - cursor, *s))
                })
                .collect();
            let links = inline
                .links
                .iter()
                .filter_map(|(r, d)| {
                    let start = r.start.max(cursor);
                    let end = r.end.min(src.len());
                    (start < end).then(|| (start - cursor..end - cursor, d.clone()))
                })
                .collect();
            row = row.child(self.make_selectable_text(
                slice_index,
                sub_index,
                cursor,
                full_len,
                text,
                styles,
                links,
                colors,
            ));
        }
        row.into_any_element()
    }

    fn render_slice(&self, index: usize, colors: &ThemeColors, dark: bool, cx: &App) -> AnyElement {
        let Some(slice) = self.compiled.as_ref().and_then(|c| c.slices.get(index)) else {
            return div().into_any_element();
        };
        let font_size = self.font_size;
        let line_height = px(font_size * (22. / 14.));
        let inner: AnyElement = match slice {
            DocSlice::Heading { level, inline } => {
                let scale = match level {
                    HeadingLevel::H1 => 1.55,
                    HeadingLevel::H2 => 1.35,
                    HeadingLevel::H3 => 1.20,
                    _ => 1.08,
                };
                let size = font_size * scale;
                div()
                    .w_full()
                    .min_w_0()
                    .pt_2()
                    .pb_1()
                    .text_size(px(size))
                    .line_height(px(size * 1.35))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.render_inline(inline, index, 0, colors))
                    .into_any_element()
            }
            DocSlice::Paragraph { inline } => div()
                .w_full()
                .min_w_0()
                .pb_2()
                .text_size(px(font_size))
                .line_height(line_height)
                .child(self.render_inline(inline, index, 0, colors))
                .into_any_element(),
            DocSlice::Rule => div()
                .w_full()
                .py_2()
                .child(div().w_full().h(px(1.)).bg(colors.border))
                .into_any_element(),
            DocSlice::DisplayMath { tex, digest } => {
                let math_el = cx
                    .try_global::<CodeHighlights>()
                    .and_then(|cache| cache.math_with_digest(tex.as_ref(), *digest, true))
                    .and_then(|cached| match cached.as_ref() {
                        CodeContent::Math(formula, _) => Some(formula.render(
                            font_size * 1.12,
                            true,
                            colors.foreground,
                        )),
                        _ => None,
                    });
                div()
                    .id(("native-md-math", index))
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .py_2()
                    .child(match math_el {
                        Some(el) => div().flex().child(div().mx_auto().child(el)),
                        None => {
                            let fallback: SharedString = format!("$${tex}$$").into();
                            div().child(self.make_selectable_text(
                                index,
                                0,
                                0,
                                fallback.len(),
                                fallback,
                                Vec::new(),
                                Vec::new(),
                                colors,
                            ))
                        }
                    })
                    .into_any_element()
            }
            DocSlice::BlockQuote { depth, inline } => {
                let mut quote = div()
                    .w_full()
                    .min_w_0()
                    .pb_1()
                    .text_size(px(font_size))
                    .line_height(line_height)
                    .text_color(colors.muted_foreground)
                    .border_l_2()
                    .border_color(colors.border)
                    .pl_3()
                    .child(self.render_inline(inline, index, 0, colors));
                if *depth > 1 {
                    quote = quote.ml(px((*depth - 1) as f32 * 12.));
                }
                quote.into_any_element()
            }
            DocSlice::ListItem {
                depth,
                marker,
                inline,
            } => div()
                .w_full()
                .min_w_0()
                .pb_1()
                .pl(px(*depth as f32 * 16.))
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .text_size(px(font_size))
                .line_height(line_height)
                .when(!marker.is_empty(), |row| {
                    row.child(div().flex_shrink_0().child(marker.clone()))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_inline(inline, index, 0, colors)),
                )
                .into_any_element(),
            DocSlice::CodeHeader {
                language,
                block_index,
            } => {
                let wrapped = self
                    .code_wrap
                    .borrow()
                    .get(block_index)
                    .copied()
                    .unwrap_or(true);
                let wrap_map = self.code_wrap.clone();
                let block = *block_index;
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .rounded_t_md()
                    .bg(colors.muted)
                    .border_b_1()
                    .border_color(colors.border)
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(if language.is_empty() {
                        SharedString::from("code")
                    } else {
                        language.clone()
                    })
                    .child(
                        div()
                            .id(("native-md-wrap", block))
                            .cursor_pointer()
                            .hover(|s| s.text_color(colors.foreground))
                            .on_click(move |_, _, cx| {
                                let mut map = wrap_map.borrow_mut();
                                let next = !map.get(&block).copied().unwrap_or(true);
                                map.insert(block, next);
                                cx.refresh_windows();
                            })
                            .child(if wrapped { "取消换行" } else { "自动换行" }),
                    )
                    .into_any_element()
            }
            DocSlice::CodeChunk {
                block_index,
                language,
                text,
                digest,
                is_first,
                is_last,
            } => {
                let wrapped = self
                    .code_wrap
                    .borrow()
                    .get(block_index)
                    .copied()
                    .unwrap_or(true);
                let cached = cx.try_global::<CodeHighlights>().and_then(|cache| {
                    cache.request_with_digest(text.as_ref(), *digest, language.as_ref())
                });
                let body: AnyElement = match cached.as_deref() {
                    Some(CodeContent::Diff(rows)) => {
                        let theme = |light, dark_hex| if dark { rgb(dark_hex) } else { rgb(light) };
                        let secondary = theme(0x61666b, 0xcfd3d6);
                        let tertiary = theme(0x81858c, 0xadb2b8);
                        let mut line_offset = 0usize;
                        let full_len = text.len();
                        let diff_children =
                            code_diff_lines(text.as_ref()).zip(rows).map(|(line, row)| {
                                let base = line_offset;
                                line_offset = (line_offset + line.len() + 1).min(full_len);
                                let pair = match row.kind {
                                    CodeDiffKind::Add => {
                                        Some((theme(0xe6f4e7, 0x1f3124), theme(0x01a241, 0x41c977)))
                                    }
                                    CodeDiffKind::Del => {
                                        Some((theme(0xfce6e2, 0x3c1f1b), theme(0xba2723, 0xfa423e)))
                                    }
                                    _ => None,
                                };
                                let fg = match row.kind {
                                    CodeDiffKind::Hunk | CodeDiffKind::Context => secondary.into(),
                                    CodeDiffKind::Meta => tertiary.into(),
                                    _ => colors.foreground,
                                };
                                div()
                                    .min_h(line_height)
                                    .px_3()
                                    .text_color(fg)
                                    .when_some(pair, |d, (bg, accent)| {
                                        d.bg(bg).border_l(px(3.)).border_color(accent)
                                    })
                                    .when(!wrapped, |d| d.whitespace_nowrap())
                                    .child(self.make_selectable_text(
                                        index,
                                        0,
                                        base,
                                        full_len,
                                        SharedString::from(line.to_owned()),
                                        Vec::new(),
                                        Vec::new(),
                                        colors,
                                    ))
                            });
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .children(diff_children)
                            .into_any_element()
                    }
                    Some(CodeContent::Syntax(spans)) => self
                        .make_selectable_text(
                            index,
                            0,
                            0,
                            text.len(),
                            text.clone(),
                            code_highlights::styles(spans, dark),
                            Vec::new(),
                            colors,
                        )
                        .into_any_element(),
                    _ => self
                        .make_selectable_text(
                            index,
                            0,
                            0,
                            text.len(),
                            text.clone(),
                            Vec::new(),
                            Vec::new(),
                            colors,
                        )
                        .into_any_element(),
                };
                div()
                    .w_full()
                    .min_w_0()
                    .bg(colors.muted)
                    .font_family("Consolas")
                    .text_size(px(font_size))
                    .line_height(line_height)
                    .px_3()
                    .when(*is_first, |d| d.pt_2())
                    .when(*is_last, |d| d.pb_2().mb_2().rounded_b_md())
                    .when(!wrapped, |d| d.overflow_hidden().whitespace_nowrap())
                    .child(body)
                    .into_any_element()
            }
            DocSlice::TableRow {
                alignments,
                cells,
                is_head,
                is_first,
                is_last,
            } => div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .border_l_1()
                .border_r_1()
                .border_color(colors.border)
                .when(*is_first, |d| d.border_t_1().rounded_t_sm())
                .when(!*is_first, |d| d.border_t_1())
                .when(*is_last, |d| d.border_b_1().mb_2().rounded_b_sm())
                .when(*is_head, |d| d.bg(colors.muted).font_weight(FontWeight::SEMIBOLD))
                .text_size(px(font_size))
                .line_height(line_height)
                .children(cells.iter().enumerate().map(|(ci, cell)| {
                    let align = match alignments.get(ci).copied().unwrap_or(Alignment::None) {
                        Alignment::Center => TextAlign::Center,
                        Alignment::Right => TextAlign::Right,
                        _ => TextAlign::Left,
                    };
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .py_1()
                        .text_align(align)
                        .when(ci > 0, |c| c.border_l_1().border_color(colors.border))
                        .child(self.render_inline(cell, index, ci, colors))
                }))
                .into_any_element(),
        };
        div().w_full().min_w_0().px_4().child(inner).into_any_element()
    }

    fn render_source_chunk(&self, index: usize, colors: &ThemeColors) -> AnyElement {
        let Some(chunk) = self.source_chunks.get(index) else {
            return div().into_any_element();
        };
        let font_size = (self.font_size - 1.).max(12.);
        let line_height = px(font_size * 1.55);
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .font_family("Consolas")
            .text_size(px(font_size))
            .line_height(line_height)
            .px_3()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .text_right()
                    .text_color(colors.muted_foreground)
                    .child(chunk.line_numbers.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.make_selectable_text(
                        index,
                        0,
                        0,
                        chunk.text.len(),
                        chunk.text.clone(),
                        Vec::new(),
                        Vec::new(),
                        colors,
                    )),
            )
            .into_any_element()
    }
}

impl gpui::Render for NativeMarkdownView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_theme(cx);
        let colors = cx.theme().colors.clone();
        let header = self.render_header(cx);
        let body: AnyElement = match &self.status {
            LoadStatus::Loading => div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child("正在加载文件…")
                .into_any_element(),
            LoadStatus::Error(message) => div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child(message.clone())
                .child(
                    div()
                        .id("native-md-retry")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.border)
                        .cursor_pointer()
                        .text_color(colors.foreground)
                        .hover(|s| s.bg(colors.muted))
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
                        .child("重新加载"),
                )
                .into_any_element(),
            LoadStatus::Ready => {
                let entity = cx.entity();
                let list_el = list(self.list.clone(), move |index, _window, cx| {
                    let view = entity.read(cx);
                    #[cfg(test)]
                    view.list_item_renders
                        .set(view.list_item_renders.get() + 1);
                    let colors = cx.theme().colors.clone();
                    let dark = cx.theme().mode.is_dark();
                    match view.mode {
                        ViewMode::Markdown => view.render_slice(index, &colors, dark, cx),
                        ViewMode::Source => view.render_source_chunk(index, &colors),
                    }
                })
                .w_full()
                .flex_1()
                .min_h_0()
                .py_2();
                div()
                    .id("native-md-body")
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                            window.focus(&this.focus_handle);
                            let Some(pos) = this.locate_position(event.position, true) else {
                                this.mouse_down_link = None;
                                if this.selection.take().is_some() {
                                    cx.notify();
                                }
                                return;
                            };
                            match event.click_count {
                                2 => {
                                    this.mouse_down_link = None;
                                    this.select_word_at(pos);
                                    cx.notify();
                                }
                                3 => {
                                    this.mouse_down_link = None;
                                    this.select_block_at(pos);
                                    cx.notify();
                                }
                                _ => {
                                    if event.modifiers.shift
                                        && let Some(prev) = this.selection
                                    {
                                        this.mouse_down_link = None;
                                        this.selection = Some(DocSelection {
                                            anchor: prev.anchor,
                                            head: pos,
                                            dragging: true,
                                        });
                                    } else {
                                        this.mouse_down_link = this.link_at(event.position);
                                        this.selection = Some(DocSelection {
                                            anchor: pos,
                                            head: pos,
                                            dragging: true,
                                        });
                                    }
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        if !this.selection.is_some_and(|sel| sel.dragging) {
                            return;
                        }
                        if let Some(pos) = this.locate_position(event.position, false)
                            && let Some(sel) = this.selection.as_mut()
                            && pos != sel.head
                        {
                            sel.head = pos;
                            if pos != sel.anchor {
                                this.mouse_down_link = None;
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                            this.finish_mouse_selection(event.position, cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                            this.finish_mouse_selection(event.position, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                            if let Some(LinkDestination::File(file)) = this.link_at(event.position)
                                && let Some(files) = this.resources.as_ref()
                            {
                                files.file_menu(file, event.position, cx);
                                cx.stop_propagation();
                            }
                        }),
                    )
                    .child(PrepaintClear {
                        child: list_el.into_any_element(),
                        slots: self.rendered_slots.clone(),
                    })
                    .into_any_element()
            }
        };
        div()
            .id("native-markdown-view")
            .cursor_default()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &input_actions::Copy, _, cx| {
                this.copy_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &input_actions::SelectAll, _, cx| {
                this.select_all(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let mods = event.keystroke.modifiers;
                match event.keystroke.key.as_str() {
                    "c" if mods.secondary() && !mods.alt => {
                        if this.copy_selection(cx) {
                            cx.stop_propagation();
                        }
                    }
                    "a" if mods.secondary() && !mods.alt => {
                        this.select_all(cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        if this.selection.take().is_some() {
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
            }))
            .w_full()
            .h_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(colors.background)
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Entity, WindowBounds, WindowOptions, point, size};
    use rok_ui::prelude::Theme;
    use std::cell::Cell;

    fn sample_large_markdown() -> String {
        let mut out = String::from("# Architecture Guide\n\nIntro paragraph with **bold**, *italic*, and `inline`.\n\n");
        out.push_str("```rust\n");
        for i in 0..100 {
            out.push_str(&format!("fn step_{i}() {{ let v = {i}; println!(\"{{v}}\"); }}\n"));
        }
        out.push_str("```\n\n");
        out.push_str("| ID | Name | Status |\n|:---|:---:|---:|\n");
        for i in 0..40 {
            out.push_str(&format!("| {i} | Item {i} | ok |\n"));
        }
        out.push('\n');
        for i in 0..30 {
            out.push_str(&format!("- List item {i}\n  - Nested child {i}\n"));
        }
        out.push_str("\n> Quoted note line\n\n$$\nE = mc^2\n$$\n\n---\n");
        for s in 0..40 {
            out.push_str(&format!(
                "\n## Section {s}\n\nParagraph {s}: long enough explanatory text for realistic wrapping and virtualized scroll benchmarking across many blocks.\n"
            ));
        }
        out
    }

    #[test]
    fn compiles_long_code_tables_and_lists_into_bounded_slices() {
        let doc = sample_large_markdown();
        let compiled = compile_markdown(&doc, &Theme::default().colors, false);
        let code_chunks: Vec<_> = compiled
            .slices
            .iter()
            .filter_map(|s| match s {
                DocSlice::CodeChunk { text, .. } => Some(text.split('\n').count()),
                _ => None,
            })
            .collect();
        assert_eq!(code_chunks.len(), 5, "100 code lines must split into 5 chunks of 20");
        assert!(code_chunks.iter().all(|&n| n <= CODE_CHUNK_LINES));

        let table_rows = compiled
            .slices
            .iter()
            .filter(|s| matches!(s, DocSlice::TableRow { .. }))
            .count();
        assert_eq!(table_rows, 41, "1 header + 40 body rows must be separate slices");

        let list_items = compiled
            .slices
            .iter()
            .filter(|s| matches!(s, DocSlice::ListItem { .. }))
            .count();
        assert_eq!(list_items, 60, "30 outer + 30 nested list items must be separate slices");

        let source_chunks = build_source_chunks(&doc);
        assert!(source_chunks.len() >= 10);
        assert!(source_chunks.iter().all(|c| c.text.split('\n').count() <= SOURCE_CHUNK_LINES));
    }

    struct ParentView {
        child: Entity<NativeMarkdownView>,
        renders: Rc<Cell<usize>>,
    }

    impl gpui::Render for ParentView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div()
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .child(self.child.clone())
        }
    }

    #[test]
    fn native_markdown_scroll_virtualizes_without_rerendering_parent() {
        let doc = sample_large_markdown();
        assert!(doc.len() > 10_000, "fixture should be substantial");
        let parent_renders = Rc::new(Cell::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                CodeHighlights::install(app);
                let child = app.new(|cx| NativeMarkdownView::from_source_for_test(doc, 14., cx));
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(560.), px(720.)));
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| ParentView {
                                child: child.clone(),
                                renders: parent_renders.clone(),
                            })
                        },
                    )
                    .expect("open hidden window");
                let handle: gpui::AnyWindowHandle = window.into();
                // Warm up initial frame.
                handle
                    .update(app, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
                let item_renders = child.read(app).list_item_renders.clone();
                let total_items = child.read(app).list_state().item_count();
                let mut max_items_per_frame = 0usize;
                let mut total_rendered_items = 0usize;
                let start = Instant::now();
                for step in 0..20 {
                    let target = (step * total_items) / 20;
                    item_renders.set(0);
                    child.update(app, |view, cx| {
                        view.list.scroll_to_reveal_item(target);
                        cx.notify();
                    });
                    handle
                        .update(app, |_, window, cx| {
                            window.draw(cx).clear();
                        })
                        .unwrap();
                    let rendered = item_renders.get();
                    max_items_per_frame = max_items_per_frame.max(rendered);
                    total_rendered_items += rendered;
                }
                let elapsed = start.elapsed();
                let avg_ms = elapsed.as_secs_f64() * 1000.0 / 20.0;
                eprintln!(
                    "native_markdown_scroll benchmark: items={total_items}, 20 frames avg={avg_ms:.2}ms, max_rendered_per_frame={max_items_per_frame}, total_rendered={total_rendered_items}"
                );
                let _ = tx.send((max_items_per_frame, total_items, avg_ms));
                app.quit();
            });
        let (max_items_per_frame, total_items, _avg_ms) = rx.recv().unwrap();
        assert!(total_items > 100);
        assert!(
            max_items_per_frame > 0 && max_items_per_frame < total_items / 3,
            "gpui::list must virtualize visible slices: rendered {max_items_per_frame} of {total_items} items in one frame"
        );
    }

    #[test]
    fn selection_extracts_across_slices_tables_code_and_source() {
        let doc = concat!(
            "# Title Hello\n\n",
            "First paragraph 中文测试.\n\n",
            "| ColA | ColB |\n|---|---|\n| v1 | v2 |\n\n",
            "```rust\nlet x = 1;\nlet y = 2;\n```\n"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                let entity = app.new(|cx| {
                    NativeMarkdownView::from_source_for_test(doc.to_owned(), 14., cx)
                });
                entity.update(app, |view, cx| {
                    // Forward selection spanning Heading (slice 0) into Paragraph (slice 1).
                    view.selection = Some(DocSelection {
                        anchor: DocPos { slice: 0, sub: 0, offset: 6 },
                        head: DocPos { slice: 1, sub: 0, offset: 5 },
                        dragging: false,
                    });
                    assert_eq!(view.selected_text().as_deref(), Some("Hello\n\nFirst"));

                    // Reverse selection across the same span produces identical text.
                    view.selection = Some(DocSelection {
                        anchor: DocPos { slice: 1, sub: 0, offset: 5 },
                        head: DocPos { slice: 0, sub: 0, offset: 6 },
                        dragging: false,
                    });
                    assert_eq!(view.selected_text().as_deref(), Some("Hello\n\nFirst"));

                    // Table header + first body row use '\t' between cells and '\n' between rows.
                    view.selection = Some(DocSelection {
                        anchor: DocPos { slice: 2, sub: 0, offset: 0 },
                        head: DocPos { slice: 3, sub: 1, offset: 2 },
                        dragging: false,
                    });
                    assert_eq!(view.selected_text().as_deref(), Some("ColA\tColB\nv1\tv2"));

                    // Select all includes heading, paragraph, table, and code without CodeHeader.
                    view.select_all(cx);
                    let all = view.selected_text().expect("select_all text");
                    assert!(all.starts_with("Title Hello\n\nFirst paragraph 中文测试."));
                    assert!(all.contains("ColA\tColB\nv1\tv2"));
                    assert!(all.contains("let x = 1;\nlet y = 2;"));
                    assert!(!all.contains("\nrust\n"));

                    // Word selection on ASCII word and Chinese segment.
                    view.select_word_at(DocPos { slice: 1, sub: 0, offset: 8 });
                    assert_eq!(view.selected_text().as_deref(), Some("paragraph"));
                    let zh_offset = "First paragraph ".len();
                    view.select_word_at(DocPos { slice: 1, sub: 0, offset: zh_offset });
                    assert_eq!(view.selected_text().as_deref(), Some("中文测试"));

                    // Source mode selects raw lines without line numbers.
                    view.set_mode(ViewMode::Source, cx);
                    view.select_all(cx);
                    let src_all = view.selected_text().expect("source select_all");
                    assert_eq!(src_all, doc);
                });
                let _ = tx.send(());
                app.quit();
            });
        rx.recv().unwrap();
    }

    #[test]
    fn native_markdown_drag_select_copies_and_does_not_open_link() {
        let doc = "Alpha [Docs](https://example.com) omega\n\nSecond paragraph line.";
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                CodeHighlights::install(app);
                let child = app.new(|cx| {
                    NativeMarkdownView::from_source_for_test(doc.to_owned(), 14., cx)
                });
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(560.), px(400.)));
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| ParentView {
                                child: child.clone(),
                                renders: Rc::new(Cell::new(0)),
                            })
                        },
                    )
                    .expect("open hidden window");
                let resize = window
                    .update(app, |_, window, _| {
                        crate::conversation::react_host::hidden_window_size(window, bounds.size)
                    })
                    .unwrap();
                let handle: gpui::AnyWindowHandle = window.into();
                let (hwnd_raw, scale) = handle
                    .update(app, |_, window, _| {
                        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                        let RawWindowHandle::Win32(wh) =
                            HasWindowHandle::window_handle(window).unwrap().as_raw()
                        else {
                            panic!("expected Win32 window");
                        };
                        (wh.hwnd.get(), window.scale_factor())
                    })
                    .unwrap();
                let post_mouse = move |pos: Point<Pixels>, msg: u32, wparam: usize| {
                    use windows_sys::Win32::{
                        Foundation::HWND, UI::WindowsAndMessaging::PostMessageW,
                    };
                    let x = (f32::from(pos.x) * scale).round() as i32;
                    let y = (f32::from(pos.y) * scale).round() as i32;
                    let lparam = (u32::from(x as u16) | (u32::from(y as u16) << 16)) as isize;
                    let ok = unsafe { PostMessageW(hwnd_raw as HWND, msg, wparam, lparam) };
                    assert_ne!(ok, 0, "PostMessageW failed");
                };
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                };

                app.spawn(async move |cx| {
                    resize().unwrap();
                    let _ = handle.update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    });
                    let (start, end, link_rects_ok) = cx
                        .read_entity(&child, |view, _| {
                            let slots = view.rendered_slots.borrow();
                            let keys: Vec<_> = slots.keys().copied().collect();
                            let first = slots
                                .get(&(0, 0, 0))
                                .unwrap_or_else(|| panic!("missing (0,0,0); keys={keys:?}"));
                            let second = slots.get(&(1, 0, 0)).unwrap_or_else(|| {
                                panic!(
                                    "missing (1,0,0); keys={keys:?} first_bounds={:?}",
                                    first.layout.bounds()
                                )
                            });
                            let link_range = first.links[0].0.clone();
                            let link_rects =
                                first.layout.range_rects(link_range, TextAlign::Left);
                            let p0 = link_rects[0].origin
                                + point(px(2.), link_rects[0].size.height * 0.5);
                            let p1 = second.layout.position_for_index(6).unwrap()
                                + point(px(1.), px(6.));
                            (
                                p0,
                                p1,
                                !link_rects.is_empty() && link_rects[0].size.width > px(10.),
                            )
                        })
                        .unwrap();
                    assert!(link_rects_ok, "link must produce non-empty hitbox rects");

                    post_mouse(start, WM_LBUTTONDOWN, 1);
                    cx.background_executor().timer(Duration::from_millis(30)).await;
                    post_mouse(end, WM_MOUSEMOVE, 1);
                    cx.background_executor().timer(Duration::from_millis(30)).await;
                    post_mouse(end, WM_LBUTTONUP, 0);
                    cx.background_executor().timer(Duration::from_millis(50)).await;
                    let _ = handle.update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    });

                    let (selected, cleared_link) = cx
                        .read_entity(&child, |view, _| {
                            (view.selected_text(), view.mouse_down_link.is_none())
                        })
                        .unwrap();
                    let err: Option<String> = (|| {
                        if !cleared_link {
                            return Some("dragging across a link must cancel link activation".into());
                        }
                        let Some(selected) = selected else {
                            return Some("drag must create selection".into());
                        };
                        if !(selected.contains("Docs") && selected.contains("Second")) {
                            return Some(format!(
                                "expected selection spanning both paragraphs, got: {selected:?}"
                            ));
                        }
                        let handled = handle
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(
                                    gpui::Keystroke::parse("ctrl-c").unwrap(),
                                    cx,
                                )
                            })
                            .unwrap();
                        if !handled {
                            return Some("ctrl-c was not handled by focused NativeMarkdownView".into());
                        }
                        let copied = cx
                            .read_entity(&child, |view, _| view.last_copied.clone())
                            .unwrap();
                        if copied.as_deref() != Some(selected.as_str()) {
                            return Some(format!(
                                "ctrl-c copy mismatch: got {copied:?}, expected {:?}",
                                Some(selected)
                            ));
                        }
                        handle
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(
                                    gpui::Keystroke::parse("ctrl-a").unwrap(),
                                    cx,
                                );
                            })
                            .unwrap();
                        let all = cx.read_entity(&child, |view, _| view.selected_text()).unwrap();
                        if all.as_deref() != Some("Alpha Docs omega\n\nSecond paragraph line.") {
                            return Some(format!("ctrl-a mismatch: got {all:?}"));
                        }
                        handle
                            .update(cx, |_, window, cx| {
                                window.dispatch_action(Box::new(input_actions::Copy), cx);
                            })
                            .unwrap();
                        let copied_all = cx
                            .read_entity(&child, |view, _| view.last_copied.clone())
                            .unwrap();
                        if copied_all.as_deref()
                            != Some("Alpha Docs omega\n\nSecond paragraph line.")
                        {
                            return Some(format!(
                                "input_actions::Copy mismatch: got {copied_all:?}"
                            ));
                        }
                        handle
                            .update(cx, |_, window, cx| {
                                window.dispatch_keystroke(
                                    gpui::Keystroke::parse("escape").unwrap(),
                                    cx,
                                );
                            })
                            .unwrap();
                        let cleared = cx
                            .read_entity(&child, |view, _| view.selection.is_none())
                            .unwrap();
                        if !cleared {
                            return Some("escape must clear selection".into());
                        }
                        None
                    })();
                    let _ = tx.send(err);
                    let _ = cx.update(|app| app.quit());
                })
                .detach();
            });
        if let Some(err) = rx.recv().unwrap() {
            panic!("{err}");
        }
    }
}
