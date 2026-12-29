use std::collections::HashMap;

use crate::types::{GridLineSpec, GridPlacementSpec, LengthSpec, LinearCalc, TrackSize};

/// Parsed CSS `grid-template-areas` rectangle (1-based line numbers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridAreaRect {
    pub row_start: u16,
    pub row_end: u16,
    pub column_start: u16,
    pub column_end: u16,
}

/// Parsed CSS `flex` shorthand.
#[derive(Clone, Debug, PartialEq)]
pub struct FlexShorthand {
    pub grow: f32,
    pub shrink: f32,
    pub basis: LengthSpec,
}

/// Split a CSS expression by top-level whitespace or a single delimiter char,
/// respecting parentheses and quoted strings.
fn split_top_level(input: &str, delimiter: Option<char>) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i += 1;
            while i < bytes.len() {
                if bytes[i] as char == '\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] as char == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        match ch {
            '(' => paren += 1,
            ')' => paren = (paren - 1).max(0),
            '[' => bracket += 1,
            ']' => bracket = (bracket - 1).max(0),
            _ if paren == 0 && bracket == 0 => {
                let is_sep = match delimiter {
                    Some(d) => ch == d,
                    None => ch.is_ascii_whitespace(),
                };
                if is_sep {
                    let slice = input[start..i].trim();
                    if !slice.is_empty() {
                        parts.push(slice);
                    }
                    start = i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// Default font size (px) used when resolving font-relative units (`em`, `ch`, `lh`)
/// if no explicit or inherited `font_size` is supplied.
pub const DEFAULT_FONT_SIZE: f32 = 14.0;

/// Recursive-descent parser for linear CSS `calc()`/`min()`/`max()`/`clamp()` expressions
/// producing `a * % + b * px`.
struct CalcParser<'a> {
    src: &'a str,
    pos: usize,
    font_size: f32,
}

impl<'a> CalcParser<'a> {
    fn new(src: &'a str, font_size: f32) -> Self {
        Self {
            src,
            pos: 0,
            font_size: if font_size.is_finite() && font_size > 0.0 {
                font_size
            } else {
                DEFAULT_FONT_SIZE
            },
        }
    }

    fn skip_ws(&mut self) {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() && bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.src[self.pos..].chars().next()
    }

    fn parse_expr(&mut self) -> Option<(f32, f32, bool)> {
        // Returns (percent_fraction, px_or_scalar, has_unit_kind)
        // We track linear form as (percent, px, is_pure_number).
        let mut left = self.parse_term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    let right = self.parse_term()?;
                    left = combine_add(left, right, 1.0)?;
                }
                Some('-') => {
                    self.pos += 1;
                    let right = self.parse_term()?;
                    left = combine_add(left, right, -1.0)?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_term(&mut self) -> Option<(f32, f32, bool)> {
        let mut left = self.parse_factor()?;
        loop {
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    let right = self.parse_factor()?;
                    left = combine_mul(left, right)?;
                }
                Some('/') => {
                    self.pos += 1;
                    let right = self.parse_factor()?;
                    left = combine_div(left, right)?;
                }
                _ => break,
            }
        }
        Some(left)
    }

    fn parse_factor(&mut self) -> Option<(f32, f32, bool)> {
        self.skip_ws();
        match self.peek()? {
            '+' => {
                self.pos += 1;
                self.parse_factor()
            }
            '-' => {
                // Only treat '-' as unary when followed by a number, dot, '(', 'c', or 'm'
                let rest = &self.src[self.pos + 1..];
                if rest.chars().next().is_some_and(|c| {
                    c.is_ascii_digit()
                        || c == '.'
                        || c == '('
                        || c.eq_ignore_ascii_case(&'c')
                        || c.eq_ignore_ascii_case(&'m')
                }) {
                    self.pos += 1;
                    let (p, px, num) = self.parse_factor()?;
                    Some((-p, -px, num))
                } else {
                    None
                }
            }
            '(' => {
                self.pos += 1;
                let value = self.parse_expr()?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.pos += 1;
                Some(value)
            }
            _ => {
                let tail = &self.src[self.pos..];
                if tail.len() >= 5 && tail[..5].eq_ignore_ascii_case("calc(") {
                    self.pos += 5;
                    let value = self.parse_expr()?;
                    if self.peek() != Some(')') {
                        return None;
                    }
                    self.pos += 1;
                    return Some(value);
                }
                for (prefix, arity_min, arity_max) in [
                    ("min(", 1usize, usize::MAX),
                    ("max(", 1, usize::MAX),
                    ("clamp(", 3, 3),
                ] {
                    if tail.len() >= prefix.len()
                        && tail[..prefix.len()].eq_ignore_ascii_case(prefix)
                    {
                        self.pos += prefix.len();
                        let mut args = Vec::new();
                        loop {
                            let arg = self.parse_expr()?;
                            args.push(arg);
                            match self.peek() {
                                Some(',') => {
                                    self.pos += 1;
                                }
                                Some(')') => {
                                    self.pos += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                        if args.len() < arity_min || args.len() > arity_max {
                            return None;
                        }
                        let all_px = args
                            .iter()
                            .all(|(p, _, is_num)| p.abs() < f32::EPSILON && !is_num);
                        let all_num = args
                            .iter()
                            .all(|(p, _, is_num)| p.abs() < f32::EPSILON && *is_num);
                        if !all_px && !all_num {
                            return None;
                        }
                        let vals: Vec<f32> = args.into_iter().map(|(_, x, _)| x).collect();
                        let reduced = match prefix {
                            "min(" => vals.into_iter().fold(f32::INFINITY, f32::min),
                            "max(" => vals.into_iter().fold(f32::NEG_INFINITY, f32::max),
                            "clamp(" => vals[1].clamp(vals[0], vals[2]),
                            _ => return None,
                        };
                        return reduced.is_finite().then_some((0.0, reduced, all_num));
                    }
                }
                self.parse_number_or_unit()
            }
        }
    }

    fn parse_number_or_unit(&mut self) -> Option<(f32, f32, bool)> {
        self.skip_ws();
        let start = self.pos;
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len()
            && (bytes[self.pos].is_ascii_digit() || bytes[self.pos] == b'.')
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        let num_str = &self.src[start..self.pos];
        let val = num_str.parse::<f32>().ok()?;
        if !val.is_finite() {
            return None;
        }
        let unit_start = self.pos;
        if self.pos < bytes.len() && bytes[self.pos] == b'%' {
            self.pos += 1;
            return Some((val / 100.0, 0.0, false));
        }
        while self.pos < bytes.len() && bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let unit = self.src[unit_start..self.pos].to_ascii_lowercase();
        match unit.as_str() {
            "" => {
                if val == 0.0 {
                    Some((0.0, 0.0, true))
                } else {
                    Some((0.0, val, true))
                }
            }
            "px" => Some((0.0, val, false)),
            "rem" => Some((0.0, val * 16.0, false)),
            "em" => Some((0.0, val * self.font_size, false)),
            "ch" => Some((0.0, val * self.font_size * 0.6, false)),
            "lh" => Some((0.0, val * self.font_size * 1.4, false)),
            _ => None,
        }
    }
}

fn combine_add(
    (lp, lx, lnum): (f32, f32, bool),
    (rp, rx, rnum): (f32, f32, bool),
    sign: f32,
) -> Option<(f32, f32, bool)> {
    // Allow adding pure 0 to a dimensioned value, or matching pure numbers.
    if lnum && rnum {
        return Some((0.0, lx + sign * rx, true));
    }
    if lnum && lx == 0.0 {
        return Some((sign * rp, sign * rx, false));
    }
    if rnum && rx == 0.0 {
        return Some((lp, lx, false));
    }
    if lnum != rnum {
        return None;
    }
    Some((lp + sign * rp, lx + sign * rx, false))
}

fn combine_mul(
    (lp, lx, lnum): (f32, f32, bool),
    (rp, rx, rnum): (f32, f32, bool),
) -> Option<(f32, f32, bool)> {
    if lnum && rnum {
        return Some((0.0, lx * rx, true));
    }
    if lnum {
        return Some((rp * lx, rx * lx, false));
    }
    if rnum {
        return Some((lp * rx, lx * rx, false));
    }
    // Reject nonlinear products like `% * %` or `px * px`.
    None
}

fn combine_div(
    (lp, lx, lnum): (f32, f32, bool),
    (_rp, rx, rnum): (f32, f32, bool),
) -> Option<(f32, f32, bool)> {
    if !rnum || rx == 0.0 || !rx.is_finite() {
        return None;
    }
    Some((lp / rx, lx / rx, lnum))
}

/// Parse a CSS length token (`auto`, `0`, `12px`, `50%`, `1.5rem`, `3.5em`, `2ch`, `1lh`,
/// or linear `calc(...)`/`min(...)`/`max(...)`/`clamp(...)`) using `DEFAULT_FONT_SIZE`.
pub fn parse_length_spec(raw: &str) -> Option<LengthSpec> {
    parse_length_spec_with_font_size(raw, DEFAULT_FONT_SIZE)
}

/// Parse a CSS length token using an explicit element/inherited `font_size` (in px)
/// for font-relative units (`em`, `ch`, `lh`).
pub fn parse_length_spec_with_font_size(raw: &str, font_size: f32) -> Option<LengthSpec> {
    let effective_font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        DEFAULT_FONT_SIZE
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("auto") {
        return Some(LengthSpec::Auto);
    }
    if trimmed == "0" {
        return Some(LengthSpec::Px { value: 0.0 });
    }
    if let Some(rest) = trimmed.strip_suffix('%') {
        let val = rest.trim().parse::<f32>().ok()?;
        return val
            .is_finite()
            .then_some(LengthSpec::Percent { value: val / 100.0 });
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_suffix("px") {
        let val = rest.trim().parse::<f32>().ok()?;
        return val.is_finite().then_some(LengthSpec::Px { value: val });
    }
    if let Some(rest) = lower.strip_suffix("rem") {
        let val = rest.trim().parse::<f32>().ok()?;
        return val
            .is_finite()
            .then_some(LengthSpec::Px { value: val * 16.0 });
    }
    if let Some(rest) = lower.strip_suffix("em") {
        let val = rest.trim().parse::<f32>().ok()?;
        return val.is_finite().then_some(LengthSpec::Px {
            value: val * effective_font_size,
        });
    }
    if let Some(rest) = lower.strip_suffix("ch") {
        let val = rest.trim().parse::<f32>().ok()?;
        return val.is_finite().then_some(LengthSpec::Px {
            value: val * effective_font_size * 0.6,
        });
    }
    if let Some(rest) = lower.strip_suffix("lh") {
        let val = rest.trim().parse::<f32>().ok()?;
        return val.is_finite().then_some(LengthSpec::Px {
            value: val * effective_font_size * 1.4,
        });
    }
    if (lower.starts_with("calc(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
        || lower.starts_with("clamp("))
        && lower.ends_with(')')
    {
        let mut parser = CalcParser::new(trimmed, effective_font_size);
        let (percent, px, is_num) = parser.parse_factor()?;
        parser.skip_ws();
        if parser.pos != trimmed.len() || !percent.is_finite() || !px.is_finite() {
            return None;
        }
        if is_num && px != 0.0 {
            return None;
        }
        if percent.abs() < f32::EPSILON {
            return Some(LengthSpec::Px { value: px });
        }
        if px.abs() < f32::EPSILON {
            return Some(LengthSpec::Percent { value: percent });
        }
        return Some(LengthSpec::Calc { percent, px });
    }
    None
}

fn parse_single_track(token: &str, font_size: f32) -> Option<TrackSize> {
    let effective_font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        DEFAULT_FONT_SIZE
    };
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "auto" {
        return Some(TrackSize::Auto);
    }
    if lower == "min-content" {
        return Some(TrackSize::MinContent);
    }
    if lower == "max-content" {
        return Some(TrackSize::MaxContent);
    }
    if lower == "0" {
        return Some(TrackSize::Px { value: 0.0 });
    }
    if let Some(rest) = lower.strip_suffix("fr") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Fr { value: val });
    }
    if let Some(rest) = lower.strip_suffix("px") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px { value: val });
    }
    if let Some(rest) = lower.strip_suffix("rem") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px { value: val * 16.0 });
    }
    if let Some(rest) = lower.strip_suffix("em") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px {
            value: val * effective_font_size,
        });
    }
    if let Some(rest) = lower.strip_suffix("ch") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px {
            value: val * effective_font_size * 0.6,
        });
    }
    if let Some(rest) = lower.strip_suffix("lh") {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px {
            value: val * effective_font_size * 1.4,
        });
    }
    if let Some(rest) = lower.strip_suffix('%') {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0)
            .then_some(TrackSize::Percent { value: val / 100.0 });
    }
    if lower.starts_with("calc(") && lower.ends_with(')') {
        return match parse_length_spec_with_font_size(trimmed, effective_font_size)? {
            LengthSpec::Px { value } if value.is_finite() && value >= 0.0 => {
                Some(TrackSize::Px { value })
            }
            LengthSpec::Percent { value } if value.is_finite() && value >= 0.0 => {
                Some(TrackSize::Percent { value })
            }
            _ => None,
        };
    }
    if lower.starts_with("min(") && lower.ends_with(')') {
        let inner = &trimmed[4..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.is_empty() {
            return None;
        }
        let specs: Vec<Option<LengthSpec>> = parts
            .iter()
            .map(|p| parse_length_spec_with_font_size(p, effective_font_size))
            .collect();
        if specs
            .iter()
            .all(|s| matches!(s, Some(LengthSpec::Px { .. })))
        {
            let val = specs
                .into_iter()
                .filter_map(|s| match s {
                    Some(LengthSpec::Px { value }) => Some(value),
                    _ => None,
                })
                .fold(f32::INFINITY, f32::min);
            return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px { value: val });
        }
        // Responsive grid idiom: `min(220px, 100%)` / `min(100%, 220px)`
        if specs.len() == 2 {
            match (&specs[0], &specs[1]) {
                (
                    Some(LengthSpec::Px { value: px_val }),
                    Some(LengthSpec::Percent { value: pct }),
                )
                | (
                    Some(LengthSpec::Percent { value: pct }),
                    Some(LengthSpec::Px { value: px_val }),
                ) if (pct - 1.0).abs() < 1e-4 && px_val.is_finite() && *px_val >= 0.0 => {
                    return Some(TrackSize::Px { value: *px_val });
                }
                _ => {}
            }
        }
        return None;
    }
    if lower.starts_with("max(") && lower.ends_with(')') {
        let inner = &trimmed[4..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.is_empty() {
            return None;
        }
        let specs: Vec<Option<LengthSpec>> = parts
            .iter()
            .map(|p| parse_length_spec_with_font_size(p, effective_font_size))
            .collect();
        if specs
            .iter()
            .all(|s| matches!(s, Some(LengthSpec::Px { .. })))
        {
            let val = specs
                .into_iter()
                .filter_map(|s| match s {
                    Some(LengthSpec::Px { value }) => Some(value),
                    _ => None,
                })
                .fold(f32::NEG_INFINITY, f32::max);
            return (val.is_finite() && val >= 0.0).then_some(TrackSize::Px { value: val });
        }
        return None;
    }
    if lower.starts_with("clamp(") && lower.ends_with(')') {
        let inner = &trimmed[6..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.len() != 3 {
            return None;
        }
        let lo = parse_length_spec_with_font_size(parts[0], effective_font_size);
        let mid = parse_length_spec_with_font_size(parts[1], effective_font_size).or_else(|| {
            let p = parts[1].trim();
            if p.len() >= 4 && p[..4].eq_ignore_ascii_case("var(") && p.ends_with(')') {
                let vinner = &p[4..p.len() - 1];
                let vparts = split_top_level(vinner, Some(','));
                if vparts.len() == 2 {
                    return parse_length_spec_with_font_size(vparts[1], effective_font_size);
                }
            }
            None
        });
        let hi = parse_length_spec_with_font_size(parts[2], effective_font_size);
        return match (lo, mid, hi) {
            (
                Some(LengthSpec::Px { value: lo_v }),
                Some(LengthSpec::Px { value: mid_v }),
                Some(LengthSpec::Px { value: hi_v }),
            ) => Some(TrackSize::Px {
                value: mid_v.clamp(lo_v, hi_v).max(0.0),
            }),
            (Some(LengthSpec::Px { value: lo_v }), None, Some(LengthSpec::Px { value: _ }))
                if lo_v.is_finite() && lo_v >= 0.0 =>
            {
                Some(TrackSize::Px { value: lo_v })
            }
            _ => None,
        };
    }
    if lower.starts_with("var(") && lower.ends_with(')') {
        let inner = &trimmed[4..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.len() == 2 {
            return parse_single_track(parts[1], effective_font_size);
        }
        // Keep column slot intact when an unresolved custom property reaches Rust.
        return Some(TrackSize::Auto);
    }
    if lower.starts_with("minmax(") && lower.ends_with(')') {
        let inner = &trimmed[7..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.len() != 2 {
            return None;
        }
        let min = parse_single_track(parts[0], effective_font_size)?;
        let max = parse_single_track(parts[1], effective_font_size)?;
        return Some(TrackSize::MinMax {
            min: Box::new(min),
            max: Box::new(max),
        });
    }
    if lower.starts_with("fit-content(") && lower.ends_with(')') {
        let inner = &trimmed[12..trimmed.len() - 1];
        return match parse_length_spec_with_font_size(inner, effective_font_size)? {
            LengthSpec::Px { value } => Some(TrackSize::FitContentPx { value }),
            LengthSpec::Percent { value } => Some(TrackSize::FitContentPercent { value }),
            _ => None,
        };
    }
    if lower.starts_with("repeat(") && lower.ends_with(')') {
        let inner = &trimmed[7..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.len() != 2 {
            return None;
        }
        let tracks = parse_grid_tracks_with_font_size(parts[1], effective_font_size);
        if tracks.is_empty() {
            return None;
        }
        let count_raw = parts[0].trim().to_ascii_lowercase();
        if count_raw == "auto-fill" {
            return Some(TrackSize::RepeatAutoFill { tracks });
        }
        if count_raw == "auto-fit" {
            return Some(TrackSize::RepeatAutoFit { tracks });
        }
        let count = count_raw.parse::<u16>().ok()?;
        if count == 0 {
            return None;
        }
        return Some(TrackSize::RepeatCount { count, tracks });
    }
    None
}

/// Parse a CSS `grid-template-columns` or `grid-template-rows` value using `DEFAULT_FONT_SIZE`.
pub fn parse_grid_tracks(raw: &str) -> Vec<TrackSize> {
    parse_grid_tracks_with_font_size(raw, DEFAULT_FONT_SIZE)
}

/// Parse a CSS `grid-template-columns` or `grid-template-rows` value using an explicit
/// element/inherited `font_size` (in px) for font-relative track units (`em`, `ch`, `lh`).
pub fn parse_grid_tracks_with_font_size(raw: &str, font_size: f32) -> Vec<TrackSize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    split_top_level(trimmed, None)
        .into_iter()
        .filter(|tok| !(tok.starts_with('[') && tok.ends_with(']')))
        .filter_map(|tok| parse_single_track(tok, font_size))
        .collect()
}

fn parse_grid_line(raw: &str) -> Option<GridLineSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Some(GridLineSpec::Auto);
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("span") {
        let count = rest.trim().parse::<u16>().ok()?;
        return (count > 0).then_some(GridLineSpec::Span { value: count });
    }
    let line = trimmed.parse::<i16>().ok()?;
    (line != 0).then_some(GridLineSpec::Line { value: line })
}

/// Parse a CSS `grid-column` or `grid-row` value (`2`, `1 / 3`, `span 2`, `2 / span 3`, `-1`).
pub fn parse_grid_placement(raw: &str) -> Option<GridPlacementSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Some(GridPlacementSpec::default());
    }
    let parts = split_top_level(trimmed, Some('/'));
    match parts.as_slice() {
        [single] => Some(GridPlacementSpec {
            start: parse_grid_line(single)?,
            end: GridLineSpec::Auto,
        }),
        [start, end] => Some(GridPlacementSpec {
            start: parse_grid_line(start)?,
            end: parse_grid_line(end)?,
        }),
        _ => None,
    }
}

/// Parse a CSS `grid-template-areas` string like `"header header" "nav main"`.
///
/// Validates that every row has the same column count and every named area forms
/// a contiguous rectangle. Returns 1-based `(row_start, row_end, column_start, column_end)`.
pub fn parse_grid_template_areas(raw: &str) -> HashMap<String, GridAreaRect> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '"' || ch == '\'' {
            let quote = ch;
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] as char != quote {
                i += 1;
            }
            let content = &raw[start..i];
            let cells: Vec<String> = content.split_whitespace().map(|s| s.to_owned()).collect();
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
        i += 1;
    }
    let mut result = HashMap::new();
    if rows.is_empty() {
        return result;
    }
    let col_count = rows[0].len();
    if col_count == 0 || rows.iter().any(|r| r.len() != col_count) {
        return result;
    }

    let mut bounds: HashMap<String, (usize, usize, usize, usize)> = HashMap::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.chars().all(|ch| ch == '.') {
                continue;
            }
            let entry = bounds.entry(cell.clone()).or_insert((r, r, c, c));
            entry.0 = entry.0.min(r);
            entry.1 = entry.1.max(r);
            entry.2 = entry.2.min(c);
            entry.3 = entry.3.max(c);
        }
    }

    for (name, (r0, r1, c0, c1)) in bounds {
        let mut rectangular = true;
        for row in &rows[r0..=r1] {
            for cell in &row[c0..=c1] {
                if cell != &name {
                    rectangular = false;
                    break;
                }
            }
            if !rectangular {
                break;
            }
        }
        if rectangular {
            result.insert(
                name,
                GridAreaRect {
                    row_start: (r0 + 1) as u16,
                    row_end: (r1 + 2) as u16,
                    column_start: (c0 + 1) as u16,
                    column_end: (c1 + 2) as u16,
                },
            );
        }
    }
    result
}

/// Parse a CSS `flex` shorthand according to Flexbox Level 1.
pub fn parse_flex_shorthand(raw: &str) -> Option<FlexShorthand> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "none" {
        return Some(FlexShorthand {
            grow: 0.0,
            shrink: 0.0,
            basis: LengthSpec::Auto,
        });
    }
    if lower == "auto" {
        return Some(FlexShorthand {
            grow: 1.0,
            shrink: 1.0,
            basis: LengthSpec::Auto,
        });
    }
    if lower == "initial" {
        return Some(FlexShorthand {
            grow: 0.0,
            shrink: 1.0,
            basis: LengthSpec::Auto,
        });
    }
    let parts = split_top_level(trimmed, None);
    match parts.as_slice() {
        [one] => {
            if let Ok(grow) = one.parse::<f32>()
                && grow.is_finite()
                && grow >= 0.0
            {
                return Some(FlexShorthand {
                    grow,
                    shrink: 1.0,
                    basis: LengthSpec::Px { value: 0.0 },
                });
            }
            let basis = parse_length_spec(one)?;
            Some(FlexShorthand {
                grow: 1.0,
                shrink: 1.0,
                basis,
            })
        }
        [first, second] => {
            let grow = first.parse::<f32>().ok()?;
            if !grow.is_finite() || grow < 0.0 {
                return None;
            }
            if let Ok(shrink) = second.parse::<f32>()
                && shrink.is_finite()
                && shrink >= 0.0
            {
                return Some(FlexShorthand {
                    grow,
                    shrink,
                    basis: LengthSpec::Px { value: 0.0 },
                });
            }
            let basis = parse_length_spec(second)?;
            Some(FlexShorthand {
                grow,
                shrink: 1.0,
                basis,
            })
        }
        [first, second, third] => {
            let grow = first.parse::<f32>().ok()?;
            let shrink = second.parse::<f32>().ok()?;
            if !grow.is_finite() || grow < 0.0 || !shrink.is_finite() || shrink < 0.0 {
                return None;
            }
            let basis = parse_length_spec(third)?;
            Some(FlexShorthand {
                grow,
                shrink,
                basis,
            })
        }
        _ => None,
    }
}

/// Parse a CSS `aspect-ratio` value (`16 / 9`, `16/9`, `1.5`).
pub fn parse_aspect_ratio(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    if let Some((num, den)) = trimmed.split_once('/') {
        let n = num.trim().parse::<f32>().ok()?;
        let d = den.trim().parse::<f32>().ok()?;
        if n.is_finite() && d.is_finite() && n > 0.0 && d > 0.0 {
            return Some(n / d);
        }
        return None;
    }
    let val = trimmed.parse::<f32>().ok()?;
    (val.is_finite() && val > 0.0).then_some(val)
}

#[allow(dead_code)]
fn _keep_linear_calc(_: LinearCalc) {}
