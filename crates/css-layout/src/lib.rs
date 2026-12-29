//! Standalone, UI-framework-agnostic CSS layout engine built on Taffy 0.9.0.
//!
//! Provides CSS layout IR types, CSS expression parsers (`calc()`, grid tracks,
//! grid placement, `grid-template-areas`, `flex` shorthand), semantic normalization
//! (block/list/table defaults, `display: contents` flattening, scroll shrink guard,
//! `order` sorting, Taffy 0.9.0 negative-margin guard), and a safe `calc()`-aware
//! layout solver with external leaf measurement callbacks.

mod normalize;
mod parse;
mod solver;
mod types;

pub use normalize::{CalcRegistry, normalize_tree};
pub use parse::{
    DEFAULT_FONT_SIZE, FlexShorthand, GridAreaRect, parse_aspect_ratio, parse_flex_shorthand,
    parse_grid_placement, parse_grid_template_areas, parse_grid_tracks,
    parse_grid_tracks_with_font_size, parse_length_spec, parse_length_spec_with_font_size,
};
pub use solver::{AvailableLimit, LayoutSolver, MeasureRequest, SolvedLayout};
pub use types::{
    AlignContentMode, AlignMode, BoxSizingMode, ComputedRect, CssLayoutStyle, DisplayMode,
    EdgesSpec, FlexDirectionMode, FlexWrapMode, GridLineSpec, GridPlacementSpec, JustifyMode,
    LayoutNodeInput, LengthSpec, LinearCalc, OverflowMode, PositionMode, TrackSize,
};
