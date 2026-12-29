use std::collections::HashMap;

use taffy::{
    AlignContent, AlignItems, AlignSelf, BoxSizing, Dimension, Display, FlexDirection, FlexWrap,
    GridAutoFlow, GridPlacement, GridTemplateComponent, GridTemplateRepetition, JustifyContent,
    JustifyItems, JustifySelf, LengthPercentage, LengthPercentageAuto, Line,
    MaxTrackSizingFunction, MinTrackSizingFunction, Overflow, Point, Position, Rect,
    RepetitionCount, Style, TrackSizingFunction,
    prelude::{
        FromFr, FromLength, FromPercent, TaffyAuto, TaffyFitContent, TaffyGridLine, TaffyGridSpan,
        TaffyMaxContent, TaffyMinContent,
    },
};

use crate::parse::{
    DEFAULT_FONT_SIZE, GridAreaRect, parse_flex_shorthand, parse_grid_placement,
    parse_grid_template_areas, parse_grid_tracks_with_font_size,
};
use crate::types::{
    AlignContentMode, AlignMode, BoxSizingMode, CssLayoutStyle, DisplayMode, EdgesSpec,
    FlexDirectionMode, FlexWrapMode, GridLineSpec, GridPlacementSpec, JustifyMode, LayoutNodeInput,
    LengthSpec, LinearCalc, OverflowMode, PositionMode, TrackSize,
};

/// Registry storing linear `calc()` expressions for a single layout solve.
///
/// Taffy's `CompactLength::calc` stores an opaque pointer whose low 3 bits are
/// reserved for the tag. We encode a 1-based index as `((idx + 1) << 3) as *const ()`
/// and decode it back without dereferencing any pointer (`0` unsafe code).
#[derive(Default)]
pub struct CalcRegistry {
    items: Vec<LinearCalc>,
}

impl CalcRegistry {
    pub fn register(&mut self, expr: LinearCalc) -> *const () {
        let idx = self.items.len();
        self.items.push(expr);
        ((idx + 1) << 3) as *const ()
    }

    pub fn resolve(&self, handle: *const (), basis: f32) -> f32 {
        let raw = handle as usize;
        let idx_plus_one = raw >> 3;
        idx_plus_one
            .checked_sub(1)
            .and_then(|idx| self.items.get(idx))
            .map_or(0.0, |expr| expr.eval(basis))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Flattened, normalized node ready for Taffy solving.
pub struct NormalizedNode {
    pub id: u32,
    pub style: Style,
    pub is_leaf: bool,
    pub child_indices: Vec<usize>,
    /// Original child `id`s ordered by CSS `order` (stable).
    pub ordered_child_ids: Vec<u32>,
}

pub struct NormalizedTree {
    pub root: usize,
    pub nodes: Vec<NormalizedNode>,
    pub calcs: CalcRegistry,
    /// Nodes skipped due to `display: contents` so callers can query them if needed.
    pub flattened_contents_ids: Vec<u32>,
}

#[derive(Clone)]
struct ParentContext<'a> {
    display: Display,
    is_vertical_scroll: bool,
    grid_areas: Option<&'a HashMap<String, GridAreaRect>>,
    in_table_row: bool,
    font_size: f32,
}

impl Default for ParentContext<'_> {
    fn default() -> Self {
        Self {
            display: Display::default(),
            is_vertical_scroll: false,
            grid_areas: None,
            in_table_row: false,
            font_size: DEFAULT_FONT_SIZE,
        }
    }
}

pub fn normalize_tree(root: &LayoutNodeInput) -> NormalizedTree {
    let mut nodes = Vec::new();
    let mut calcs = CalcRegistry::default();
    let mut flattened_contents_ids = Vec::new();
    let root_idx = build_node(
        root,
        ParentContext::default(),
        &mut nodes,
        &mut calcs,
        &mut flattened_contents_ids,
    );
    NormalizedTree {
        root: root_idx,
        nodes,
        calcs,
        flattened_contents_ids,
    }
}

fn build_node(
    input: &LayoutNodeInput,
    parent: ParentContext<'_>,
    nodes: &mut Vec<NormalizedNode>,
    calcs: &mut CalcRegistry,
    flattened_contents_ids: &mut Vec<u32>,
) -> usize {
    let node_idx = nodes.len();
    nodes.push(NormalizedNode {
        id: input.id,
        style: Style::default(),
        is_leaf: input.style.is_leaf,
        child_indices: Vec::new(),
        ordered_child_ids: Vec::new(),
    });

    let tag = input.style.tag.as_deref().map(|t| t.to_ascii_lowercase());
    let grid_areas = input
        .style
        .grid_template_areas
        .as_deref()
        .map(parse_grid_template_areas)
        .filter(|m| !m.is_empty());

    let (style, effective_display, is_vertical_scroll, is_table_row, effective_font_size) =
        normalize_style(
            &input.style,
            tag.as_deref(),
            &parent,
            grid_areas.as_ref(),
            calcs,
        );

    let child_ctx = ParentContext {
        display: effective_display,
        is_vertical_scroll,
        grid_areas: grid_areas.as_ref(),
        in_table_row: is_table_row,
        font_size: effective_font_size,
    };

    // Flatten `display: contents` children while preserving document order.
    let mut collected: Vec<(&LayoutNodeInput, i32, usize)> = Vec::new();
    let mut seq = 0usize;
    for child in &input.children {
        collect_effective_children(child, &mut collected, &mut seq, flattened_contents_ids);
    }

    // Apply CSS `order` stably when inside Flex or Grid containers.
    if matches!(effective_display, Display::Flex | Display::Grid)
        && collected.iter().any(|(_, order, _)| *order != 0)
    {
        collected.sort_by_key(|(_, order, original)| (*order, *original));
    }

    let mut child_indices = Vec::with_capacity(collected.len());
    let mut ordered_child_ids = Vec::with_capacity(collected.len());
    for (child, _, _) in collected {
        let child_idx = build_node(
            child,
            child_ctx.clone(),
            nodes,
            calcs,
            flattened_contents_ids,
        );
        child_indices.push(child_idx);
        ordered_child_ids.push(child.id);
    }

    let has_children = !child_indices.is_empty();
    let entry = &mut nodes[node_idx];
    entry.style = style;
    entry.is_leaf = input.style.is_leaf || !has_children;
    entry.child_indices = child_indices;
    entry.ordered_child_ids = ordered_child_ids;
    node_idx
}

fn collect_effective_children<'a>(
    node: &'a LayoutNodeInput,
    out: &mut Vec<(&'a LayoutNodeInput, i32, usize)>,
    seq: &mut usize,
    flattened_contents_ids: &mut Vec<u32>,
) {
    if node.style.display == Some(DisplayMode::Contents) {
        flattened_contents_ids.push(node.id);
        for grandchild in &node.children {
            collect_effective_children(grandchild, out, seq, flattened_contents_ids);
        }
        return;
    }
    let idx = *seq;
    *seq += 1;
    out.push((node, node.style.order, idx));
}

fn normalize_style(
    input: &CssLayoutStyle,
    tag: Option<&str>,
    parent: &ParentContext<'_>,
    own_areas: Option<&HashMap<String, GridAreaRect>>,
    calcs: &mut CalcRegistry,
) -> (Style, Display, bool, bool, f32) {
    let mut style = Style::default();
    let effective_font_size = input
        .font_size
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(parent.font_size);

    // UA defaults for HTML structural tags.
    let mut display = match input.display {
        Some(DisplayMode::Block) => Display::Block,
        Some(DisplayMode::Flex) => Display::Flex,
        Some(DisplayMode::Grid) => Display::Grid,
        Some(DisplayMode::None) => Display::None,
        Some(DisplayMode::Contents) => Display::Block,
        None => match tag {
            Some("colgroup" | "col") => Display::None,
            Some("tr") => Display::Flex,
            Some("table" | "thead" | "tbody" | "tfoot" | "ul" | "ol" | "li") => Display::Block,
            _ if input.grid_template_columns.is_some()
                || input.grid_template_rows.is_some()
                || input.grid_template_areas.is_some() =>
            {
                Display::Grid
            }
            _ if input.flex_direction.is_some()
                || input.flex_wrap.is_some()
                || input.align_items.is_some()
                || input.justify_content.is_some() =>
            {
                Display::Flex
            }
            _ => Display::Block,
        },
    };
    let is_table_row = tag == Some("tr");
    if is_table_row && input.flex_direction.is_none() {
        style.flex_direction = FlexDirection::Row;
    }
    if matches!(tag, Some("table" | "thead" | "tbody" | "tfoot" | "tr")) && input.width.is_none() {
        style.size.width = Dimension::percent(1.0);
    }
    if is_table_row && input.flex_shrink.is_none() {
        style.flex_shrink = 0.0;
    }
    if matches!(tag, Some("th" | "td")) && parent.in_table_row && input.min_width.is_none() {
        style.min_size.width = Dimension::length(0.0);
    }

    // `display: grid` without explicit display property if grid tracks are provided.
    if input.display.is_none()
        && display == Display::Block
        && (input.grid_template_columns.is_some()
            || input.grid_template_rows.is_some()
            || own_areas.is_some())
    {
        display = Display::Grid;
    }
    style.display = display;

    style.box_sizing = match input.box_sizing.unwrap_or(BoxSizingMode::BorderBox) {
        BoxSizingMode::BorderBox => BoxSizing::BorderBox,
        BoxSizingMode::ContentBox => BoxSizing::ContentBox,
    };

    style.position = match input.position.unwrap_or(PositionMode::Relative) {
        PositionMode::Relative => Position::Relative,
        PositionMode::Absolute => Position::Absolute,
    };

    let map_overflow = |m: Option<OverflowMode>| match m.unwrap_or(OverflowMode::Visible) {
        OverflowMode::Visible => Overflow::Visible,
        OverflowMode::Clip => Overflow::Clip,
        OverflowMode::Hidden => Overflow::Hidden,
        OverflowMode::Scroll => Overflow::Scroll,
    };
    style.overflow = Point {
        x: map_overflow(input.overflow_x),
        y: map_overflow(input.overflow_y),
    };
    let is_vertical_scroll = input.overflow_y == Some(OverflowMode::Scroll);

    if let Some(dir) = input.flex_direction {
        style.flex_direction = match dir {
            FlexDirectionMode::Row => FlexDirection::Row,
            FlexDirectionMode::RowReverse => FlexDirection::RowReverse,
            FlexDirectionMode::Column => FlexDirection::Column,
            FlexDirectionMode::ColumnReverse => FlexDirection::ColumnReverse,
        };
    }
    if let Some(wrap) = input.flex_wrap {
        style.flex_wrap = match wrap {
            FlexWrapMode::NoWrap => FlexWrap::NoWrap,
            FlexWrapMode::Wrap => FlexWrap::Wrap,
            FlexWrapMode::WrapReverse => FlexWrap::WrapReverse,
        };
    }

    style.align_items = input.align_items.map(map_align_items);
    style.align_self = input.align_self.map(map_align_self);
    style.justify_items = input.justify_items.map(map_justify_items);
    style.justify_self = input.justify_self.map(map_justify_self);
    style.justify_content = input.justify_content.map(map_justify_content);
    style.align_content = input.align_content.map(map_align_content);

    // Parse `flex` shorthand before applying explicit longhand overrides.
    if let Some(shorthand) = input.flex_shorthand.as_deref()
        && let Some(parsed) = parse_flex_shorthand(shorthand)
    {
        style.flex_grow = parsed.grow;
        style.flex_shrink = parsed.shrink;
        style.flex_basis = to_dimension(&parsed.basis, calcs);
    }
    if let Some(grow) = input.flex_grow {
        style.flex_grow = grow.max(0.0);
    }
    if let Some(shrink) = input.flex_shrink {
        style.flex_shrink = shrink.max(0.0);
    }
    if let Some(basis) = &input.flex_basis {
        style.flex_basis = to_dimension(basis, calcs);
    }

    // Protect normal-flow children of vertical scroll containers from being squished.
    if parent.is_vertical_scroll
        && style.position != Position::Absolute
        && input.flex_shrink.is_none()
        && input.flex_shorthand.is_none()
        && input.flex_grow.is_none_or(|g| g == 0.0)
        && !matches!(input.height, Some(LengthSpec::Percent { .. }))
    {
        style.flex_shrink = 0.0;
    }

    if let Some(width) = &input.width {
        style.size.width = to_dimension(width, calcs);
    }
    if let Some(height) = &input.height {
        style.size.height = to_dimension(height, calcs);
    }
    if let Some(min_w) = &input.min_width {
        style.min_size.width = to_dimension(min_w, calcs);
    }
    if let Some(min_h) = &input.min_height {
        style.min_size.height = to_dimension(min_h, calcs);
    }
    if let Some(max_w) = &input.max_width {
        style.max_size.width = to_dimension(max_w, calcs);
    }
    if let Some(max_h) = &input.max_height {
        style.max_size.height = to_dimension(max_h, calcs);
    }
    if let Some(ratio) = input.aspect_ratio
        && ratio.is_finite()
        && ratio > 0.0
    {
        style.aspect_ratio = Some(ratio);
    }

    if let Some(margin) = &input.margin {
        style.margin = to_margin_rect(
            margin,
            style.flex_shrink == 0.0 && input.width.is_none(),
            calcs,
        );
    }
    if let Some(padding) = &input.padding {
        style.padding = to_lp_rect(padding, calcs);
    }
    if let Some(border) = &input.border {
        style.border = Rect {
            top: LengthPercentage::length(border.top.max(0.0)),
            right: LengthPercentage::length(border.right.max(0.0)),
            bottom: LengthPercentage::length(border.bottom.max(0.0)),
            left: LengthPercentage::length(border.left.max(0.0)),
        };
    }
    if let Some(inset) = &input.inset {
        style.inset = to_lpa_rect(inset, calcs);
    }

    if let Some(row_gap) = &input.gap_row {
        style.gap.height = to_lp(row_gap, calcs);
    }
    if let Some(col_gap) = &input.gap_column {
        style.gap.width = to_lp(col_gap, calcs);
    }

    if display == Display::Grid {
        if let Some(cols) = input.grid_template_columns.as_deref() {
            style.grid_template_columns =
                parse_grid_tracks_with_font_size(cols, effective_font_size)
                    .into_iter()
                    .map(to_grid_template_component)
                    .collect();
        }
        if let Some(rows) = input.grid_template_rows.as_deref() {
            style.grid_template_rows = parse_grid_tracks_with_font_size(rows, effective_font_size)
                .into_iter()
                .map(to_grid_template_component)
                .collect();
        }
        if let Some(auto_cols) = input.grid_auto_columns.as_deref() {
            style.grid_auto_columns =
                parse_grid_tracks_with_font_size(auto_cols, effective_font_size)
                    .into_iter()
                    .filter(|t| {
                        !matches!(
                            t,
                            TrackSize::RepeatCount { .. }
                                | TrackSize::RepeatAutoFill { .. }
                                | TrackSize::RepeatAutoFit { .. }
                        )
                    })
                    .map(to_track_fn)
                    .collect();
        }
        if let Some(auto_rows) = input.grid_auto_rows.as_deref() {
            style.grid_auto_rows = parse_grid_tracks_with_font_size(auto_rows, effective_font_size)
                .into_iter()
                .filter(|t| {
                    !matches!(
                        t,
                        TrackSize::RepeatCount { .. }
                            | TrackSize::RepeatAutoFill { .. }
                            | TrackSize::RepeatAutoFit { .. }
                    )
                })
                .map(to_track_fn)
                .collect();
        }
        if let Some(flow) = input.grid_auto_flow.as_deref() {
            style.grid_auto_flow = parse_grid_auto_flow(flow);
        }
    }

    // Apply `grid-area` from parent `grid-template-areas` before explicit `grid-column`/`grid-row`.
    if parent.display == Display::Grid {
        if let Some(area_name) = input.grid_area.as_deref().map(str::trim)
            && !area_name.is_empty()
        {
            if let Some(area) = parent.grid_areas.and_then(|map| map.get(area_name)) {
                style.grid_row = Line {
                    start: GridPlacement::from_line_index(area.row_start as i16),
                    end: GridPlacement::from_line_index(area.row_end as i16),
                };
                style.grid_column = Line {
                    start: GridPlacement::from_line_index(area.column_start as i16),
                    end: GridPlacement::from_line_index(area.column_end as i16),
                };
            }
        }
        if let Some(col) = input.grid_column.as_deref()
            && let Some(placement) = parse_grid_placement(col)
        {
            style.grid_column = to_grid_line_placement(placement);
        }
        if let Some(row) = input.grid_row.as_deref()
            && let Some(placement) = parse_grid_placement(row)
        {
            style.grid_row = to_grid_line_placement(placement);
        }
    }

    (
        style,
        display,
        is_vertical_scroll,
        is_table_row,
        effective_font_size,
    )
}

fn map_align_items(mode: AlignMode) -> AlignItems {
    match mode {
        AlignMode::Start => AlignItems::Start,
        AlignMode::FlexStart => AlignItems::FlexStart,
        AlignMode::End => AlignItems::End,
        AlignMode::FlexEnd => AlignItems::FlexEnd,
        AlignMode::Center => AlignItems::Center,
        AlignMode::Baseline => AlignItems::Baseline,
        AlignMode::Stretch => AlignItems::Stretch,
    }
}

fn map_align_self(mode: AlignMode) -> AlignSelf {
    match mode {
        AlignMode::Start => AlignSelf::Start,
        AlignMode::FlexStart => AlignSelf::FlexStart,
        AlignMode::End => AlignSelf::End,
        AlignMode::FlexEnd => AlignSelf::FlexEnd,
        AlignMode::Center => AlignSelf::Center,
        AlignMode::Baseline => AlignSelf::Baseline,
        AlignMode::Stretch => AlignSelf::Stretch,
    }
}

fn map_justify_items(mode: AlignMode) -> JustifyItems {
    match mode {
        AlignMode::Start => JustifyItems::Start,
        AlignMode::FlexStart => JustifyItems::FlexStart,
        AlignMode::End => JustifyItems::End,
        AlignMode::FlexEnd => JustifyItems::FlexEnd,
        AlignMode::Center => JustifyItems::Center,
        AlignMode::Baseline => JustifyItems::Baseline,
        AlignMode::Stretch => JustifyItems::Stretch,
    }
}

fn map_justify_self(mode: AlignMode) -> JustifySelf {
    match mode {
        AlignMode::Start => JustifySelf::Start,
        AlignMode::FlexStart => JustifySelf::FlexStart,
        AlignMode::End => JustifySelf::End,
        AlignMode::FlexEnd => JustifySelf::FlexEnd,
        AlignMode::Center => JustifySelf::Center,
        AlignMode::Baseline => JustifySelf::Baseline,
        AlignMode::Stretch => JustifySelf::Stretch,
    }
}

fn map_justify_content(mode: JustifyMode) -> JustifyContent {
    match mode {
        JustifyMode::Start => JustifyContent::Start,
        JustifyMode::FlexStart => JustifyContent::FlexStart,
        JustifyMode::End => JustifyContent::End,
        JustifyMode::FlexEnd => JustifyContent::FlexEnd,
        JustifyMode::Center => JustifyContent::Center,
        JustifyMode::Stretch => JustifyContent::Stretch,
        JustifyMode::SpaceBetween => JustifyContent::SpaceBetween,
        JustifyMode::SpaceAround => JustifyContent::SpaceAround,
        JustifyMode::SpaceEvenly => JustifyContent::SpaceEvenly,
    }
}

fn map_align_content(mode: AlignContentMode) -> AlignContent {
    match mode {
        AlignContentMode::Start => AlignContent::Start,
        AlignContentMode::FlexStart => AlignContent::FlexStart,
        AlignContentMode::End => AlignContent::End,
        AlignContentMode::FlexEnd => AlignContent::FlexEnd,
        AlignContentMode::Center => AlignContent::Center,
        AlignContentMode::Stretch => AlignContent::Stretch,
        AlignContentMode::SpaceBetween => AlignContent::SpaceBetween,
        AlignContentMode::SpaceAround => AlignContent::SpaceAround,
        AlignContentMode::SpaceEvenly => AlignContent::SpaceEvenly,
    }
}

fn to_dimension(spec: &LengthSpec, calcs: &mut CalcRegistry) -> Dimension {
    match *spec {
        LengthSpec::Auto => Dimension::auto(),
        LengthSpec::Px { value } => Dimension::length(value),
        LengthSpec::Percent { value } => Dimension::percent(value),
        LengthSpec::Calc { percent, px } => {
            Dimension::calc(calcs.register(LinearCalc::new(percent, px)))
        }
    }
}

fn to_lp(spec: &LengthSpec, calcs: &mut CalcRegistry) -> LengthPercentage {
    match *spec {
        LengthSpec::Auto => LengthPercentage::length(0.0),
        LengthSpec::Px { value } => LengthPercentage::length(value.max(0.0)),
        LengthSpec::Percent { value } => LengthPercentage::percent(value.max(0.0)),
        LengthSpec::Calc { percent, px } => {
            LengthPercentage::calc(calcs.register(LinearCalc::new(percent, px)))
        }
    }
}

fn to_lpa(spec: &LengthSpec, calcs: &mut CalcRegistry) -> LengthPercentageAuto {
    match *spec {
        LengthSpec::Auto => LengthPercentageAuto::auto(),
        LengthSpec::Px { value } => LengthPercentageAuto::length(value),
        LengthSpec::Percent { value } => LengthPercentageAuto::percent(value),
        LengthSpec::Calc { percent, px } => {
            LengthPercentageAuto::calc(calcs.register(LinearCalc::new(percent, px)))
        }
    }
}

fn to_lp_rect(edges: &EdgesSpec<LengthSpec>, calcs: &mut CalcRegistry) -> Rect<LengthPercentage> {
    Rect {
        top: to_lp(&edges.top, calcs),
        right: to_lp(&edges.right, calcs),
        bottom: to_lp(&edges.bottom, calcs),
        left: to_lp(&edges.left, calcs),
    }
}

fn to_lpa_rect(
    edges: &EdgesSpec<LengthSpec>,
    calcs: &mut CalcRegistry,
) -> Rect<LengthPercentageAuto> {
    Rect {
        top: to_lpa(&edges.top, calcs),
        right: to_lpa(&edges.right, calcs),
        bottom: to_lpa(&edges.bottom, calcs),
        left: to_lpa(&edges.left, calcs),
    }
}

fn to_margin_rect(
    edges: &EdgesSpec<LengthSpec>,
    clamp_negative_horizontal: bool,
    calcs: &mut CalcRegistry,
) -> Rect<LengthPercentageAuto> {
    // Taffy 0.9.0 collapses auto-sized `flex_shrink: 0` items with negative horizontal margin.
    let map_h = |spec: &LengthSpec, calcs: &mut CalcRegistry| match *spec {
        LengthSpec::Px { value } if clamp_negative_horizontal && value < 0.0 => {
            LengthPercentageAuto::length(0.0)
        }
        ref other => to_lpa(other, calcs),
    };
    Rect {
        top: to_lpa(&edges.top, calcs),
        right: map_h(&edges.right, calcs),
        bottom: to_lpa(&edges.bottom, calcs),
        left: map_h(&edges.left, calcs),
    }
}

fn parse_grid_auto_flow(raw: &str) -> GridAutoFlow {
    let lower = raw.to_ascii_lowercase();
    let has_col = lower.contains("column");
    let has_dense = lower.contains("dense");
    match (has_col, has_dense) {
        (true, true) => GridAutoFlow::ColumnDense,
        (true, false) => GridAutoFlow::Column,
        (false, true) => GridAutoFlow::RowDense,
        (false, false) => GridAutoFlow::Row,
    }
}

fn to_grid_line_placement(spec: GridPlacementSpec) -> Line<GridPlacement<String>> {
    let map = |line: GridLineSpec| match line {
        GridLineSpec::Auto => GridPlacement::Auto,
        GridLineSpec::Line { value } => GridPlacement::from_line_index(value),
        GridLineSpec::Span { value } => GridPlacement::from_span(value),
    };
    Line {
        start: map(spec.start),
        end: map(spec.end),
    }
}

fn to_min_track(track: &TrackSize) -> MinTrackSizingFunction {
    match track {
        TrackSize::Px { value } => MinTrackSizingFunction::length(*value),
        TrackSize::Percent { value } => MinTrackSizingFunction::percent(*value),
        TrackSize::Auto => MinTrackSizingFunction::auto(),
        TrackSize::MinContent => MinTrackSizingFunction::min_content(),
        TrackSize::MaxContent => MinTrackSizingFunction::max_content(),
        _ => MinTrackSizingFunction::auto(),
    }
}

fn to_max_track(track: &TrackSize) -> MaxTrackSizingFunction {
    match track {
        TrackSize::Px { value } => MaxTrackSizingFunction::length(*value),
        TrackSize::Percent { value } => MaxTrackSizingFunction::percent(*value),
        TrackSize::Fr { value } if *value <= 0.0 => MaxTrackSizingFunction::length(0.0),
        TrackSize::Fr { value } => MaxTrackSizingFunction::fr(*value),
        TrackSize::Auto => MaxTrackSizingFunction::auto(),
        TrackSize::MinContent => MaxTrackSizingFunction::min_content(),
        TrackSize::MaxContent => MaxTrackSizingFunction::max_content(),
        TrackSize::FitContentPx { value } => {
            MaxTrackSizingFunction::fit_content(LengthPercentage::length(*value))
        }
        TrackSize::FitContentPercent { value } => {
            MaxTrackSizingFunction::fit_content(LengthPercentage::percent(*value))
        }
        _ => MaxTrackSizingFunction::auto(),
    }
}

fn to_track_fn(track: TrackSize) -> TrackSizingFunction {
    match track {
        TrackSize::Px { value } => TrackSizingFunction::from_length(value),
        TrackSize::Percent { value } => TrackSizingFunction::from_percent(value),
        TrackSize::Fr { value } if value <= 0.0 => TrackSizingFunction::from_length(0.0_f32),
        TrackSize::Fr { value } => TrackSizingFunction::from_fr(value),
        TrackSize::Auto => TrackSizingFunction::AUTO,
        TrackSize::MinContent => TrackSizingFunction::MIN_CONTENT,
        TrackSize::MaxContent => TrackSizingFunction::MAX_CONTENT,
        TrackSize::FitContentPx { value } => {
            TrackSizingFunction::fit_content(LengthPercentage::length(value))
        }
        TrackSize::FitContentPercent { value } => {
            TrackSizingFunction::fit_content(LengthPercentage::percent(value))
        }
        TrackSize::MinMax { min, max } => TrackSizingFunction {
            min: to_min_track(&min),
            max: to_max_track(&max),
        },
        _ => TrackSizingFunction::AUTO,
    }
}

fn to_grid_template_component(track: TrackSize) -> GridTemplateComponent<String> {
    match track {
        TrackSize::RepeatCount { count, tracks } => {
            GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: RepetitionCount::Count(count),
                tracks: tracks.into_iter().map(to_track_fn).collect(),
                line_names: Vec::new(),
            })
        }
        TrackSize::RepeatAutoFill { tracks } => {
            GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: RepetitionCount::AutoFill,
                tracks: tracks.into_iter().map(to_track_fn).collect(),
                line_names: Vec::new(),
            })
        }
        TrackSize::RepeatAutoFit { tracks } => {
            GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: RepetitionCount::AutoFit,
                tracks: tracks.into_iter().map(to_track_fn).collect(),
                line_names: Vec::new(),
            })
        }
        other => GridTemplateComponent::Single(to_track_fn(other)),
    }
}
