use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayMode {
    #[default]
    Block,
    Flex,
    Grid,
    None,
    Contents,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoxSizingMode {
    #[default]
    BorderBox,
    ContentBox,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PositionMode {
    #[default]
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverflowMode {
    #[default]
    Visible,
    Clip,
    Hidden,
    Scroll,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlexDirectionMode {
    #[default]
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlexWrapMode {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlignMode {
    Start,
    #[serde(alias = "flex-start")]
    FlexStart,
    End,
    #[serde(alias = "flex-end")]
    FlexEnd,
    Center,
    Baseline,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JustifyMode {
    Start,
    #[serde(alias = "flex-start")]
    FlexStart,
    End,
    #[serde(alias = "flex-end")]
    FlexEnd,
    Center,
    Stretch,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlignContentMode {
    Start,
    #[serde(alias = "flex-start")]
    FlexStart,
    End,
    #[serde(alias = "flex-end")]
    FlexEnd,
    Center,
    Stretch,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Linear CSS `calc()` expression reduced to `percent * basis + px`.
///
/// `percent` is stored as a fraction (`1.0` represents `100%`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LinearCalc {
    pub percent: f32,
    pub px: f32,
}

impl LinearCalc {
    pub const fn new(percent: f32, px: f32) -> Self {
        Self { percent, px }
    }

    pub fn eval(self, basis: f32) -> f32 {
        self.percent * basis + self.px
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LengthSpec {
    #[default]
    Auto,
    Px {
        value: f32,
    },
    Percent {
        /// Fraction in `[0.0, 1.0]` (`1.0` represents `100%`).
        value: f32,
    },
    Calc {
        percent: f32,
        px: f32,
    },
}

impl LengthSpec {
    pub fn px(value: f32) -> Self {
        Self::Px { value }
    }

    pub fn percent(fraction: f32) -> Self {
        Self::Percent { value: fraction }
    }

    pub fn calc(percent: f32, px: f32) -> Self {
        Self::Calc { percent, px }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TrackSize {
    Px {
        value: f32,
    },
    Percent {
        value: f32,
    },
    Fr {
        value: f32,
    },
    Auto,
    MinContent,
    MaxContent,
    FitContentPx {
        value: f32,
    },
    FitContentPercent {
        value: f32,
    },
    MinMax {
        min: Box<TrackSize>,
        max: Box<TrackSize>,
    },
    RepeatCount {
        count: u16,
        tracks: Vec<TrackSize>,
    },
    RepeatAutoFill {
        tracks: Vec<TrackSize>,
    },
    RepeatAutoFit {
        tracks: Vec<TrackSize>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum GridLineSpec {
    #[default]
    Auto,
    Line {
        value: i16,
    },
    Span {
        value: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridPlacementSpec {
    pub start: GridLineSpec,
    pub end: GridLineSpec,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgesSpec<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Clone> EdgesSpec<T> {
    pub fn all(value: T) -> Self {
        Self {
            top: value.clone(),
            right: value.clone(),
            bottom: value.clone(),
            left: value,
        }
    }

    pub fn axes(vertical: T, horizontal: T) -> Self {
        Self {
            top: vertical.clone(),
            right: horizontal.clone(),
            bottom: vertical,
            left: horizontal,
        }
    }
}

/// Complete, UI-framework-agnostic CSS layout style description.
///
/// String fields (`grid_template_columns`, `grid_template_rows`, `grid_template_areas`,
/// `grid_column`, `grid_row`, `grid_area`, `flex_shorthand`) accept standard CSS syntax
/// and are parsed deterministically inside `dshr-css-layout`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CssLayoutStyle {
    /// Optional HTML tag name for UA defaults (`table`, `tr`, `th`, `td`, `colgroup`, `ul`, `ol`, `li`).
    pub tag: Option<String>,
    pub display: Option<DisplayMode>,
    pub box_sizing: Option<BoxSizingMode>,
    pub position: Option<PositionMode>,
    pub overflow_x: Option<OverflowMode>,
    pub overflow_y: Option<OverflowMode>,
    pub flex_direction: Option<FlexDirectionMode>,
    pub flex_wrap: Option<FlexWrapMode>,
    pub align_items: Option<AlignMode>,
    pub align_self: Option<AlignMode>,
    pub justify_content: Option<JustifyMode>,
    pub justify_items: Option<AlignMode>,
    pub justify_self: Option<AlignMode>,
    pub align_content: Option<AlignContentMode>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub flex_basis: Option<LengthSpec>,
    pub flex_shorthand: Option<String>,
    pub order: i32,
    pub width: Option<LengthSpec>,
    pub height: Option<LengthSpec>,
    pub min_width: Option<LengthSpec>,
    pub min_height: Option<LengthSpec>,
    pub max_width: Option<LengthSpec>,
    pub max_height: Option<LengthSpec>,
    pub aspect_ratio: Option<f32>,
    pub margin: Option<EdgesSpec<LengthSpec>>,
    pub padding: Option<EdgesSpec<LengthSpec>>,
    pub border: Option<EdgesSpec<f32>>,
    pub inset: Option<EdgesSpec<LengthSpec>>,
    pub gap_row: Option<LengthSpec>,
    pub gap_column: Option<LengthSpec>,
    pub grid_template_columns: Option<String>,
    pub grid_template_rows: Option<String>,
    pub grid_template_areas: Option<String>,
    pub grid_auto_columns: Option<String>,
    pub grid_auto_rows: Option<String>,
    pub grid_auto_flow: Option<String>,
    pub grid_column: Option<String>,
    pub grid_row: Option<String>,
    pub grid_area: Option<String>,
    pub font_size: Option<f32>,
    /// True when the node supplies a leaf measurement hint (e.g. text/image/native control).
    pub is_leaf: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LayoutNodeInput {
    pub id: u32,
    pub style: CssLayoutStyle,
    pub children: Vec<LayoutNodeInput>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ComputedRect {
    /// Position relative to parent box.
    pub x: f32,
    /// Position relative to parent box.
    pub y: f32,
    /// Position relative to the solved root box.
    pub abs_x: f32,
    /// Position relative to the solved root box.
    pub abs_y: f32,
    pub width: f32,
    pub height: f32,
    pub content_width: f32,
    pub content_height: f32,
}
