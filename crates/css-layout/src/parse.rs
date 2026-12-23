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

/// Recursive-descent parser for linear CSS `calc()` expressions producing `a * % + b * px`.
struct CalcParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> CalcParser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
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
                // Only treat '-' as unary when followed by a number, dot, '(', or 'c'
                let rest = &self.src[self.pos + 1..];
                if rest
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c == '.' || c == '(' || c == 'c')
                {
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
                if self.src[self.pos..].len() >= 5
                    && self.src[self.pos..self.pos + 5].eq_ignore_ascii_case("calc(")
                {
                    self.pos += 5;
                    let value = self.parse_expr()?;
                    if self.peek() != Some(')') {
                        return None;
                    }
                    self.pos += 1;
                    return Some(value);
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

/// Parse a CSS length token (`auto`, `0`, `12px`, `50%`, `1.5rem`, or linear `calc(...)`).
pub fn parse_length_spec(raw: &str) -> Option<LengthSpec> {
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
        return val.is_finite().then_some(LengthSpec::Percent {
            value: val / 100.0,
        });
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
    if lower.starts_with("calc(") && lower.ends_with(')') {
        let inner = &trimmed[5..trimmed.len() - 1];
        let mut parser = CalcParser::new(inner);
        let (percent, px, is_num) = parser.parse_expr()?;
        parser.skip_ws();
        if parser.pos != inner.len() || !percent.is_finite() || !px.is_finite() {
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

fn parse_single_track(token: &str) -> Option<TrackSize> {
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
    if let Some(rest) = lower.strip_suffix('%') {
        let val = rest.trim().parse::<f32>().ok()?;
        return (val.is_finite() && val >= 0.0).then_some(TrackSize::Percent {
            value: val / 100.0,
        });
    }
    if lower.starts_with("minmax(") && lower.ends_with(')') {
        let inner = &trimmed[7..trimmed.len() - 1];
        let parts = split_top_level(inner, Some(','));
        if parts.len() != 2 {
            return None;
        }
        let min = parse_single_track(parts[0])?;
        let max = parse_single_track(parts[1])?;
        return Some(TrackSize::MinMax {
            min: Box::new(min),
            max: Box::new(max),
        });
    }
    if lower.starts_with("fit-content(") && lower.ends_with(')') {
        let inner = &trimmed[12..trimmed.len() - 1];
        return match parse_length_spec(inner)? {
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
        let tracks = parse_grid_tracks(parts[1]);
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

/// Parse a CSS `grid-template-columns` or `grid-template-rows` value.
pub fn parse_grid_tracks(raw: &str) -> Vec<TrackSize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    split_top_level(trimmed, None)
        .into_iter()
        .filter(|tok| !(tok.starts_with('[') && tok.ends_with(']')))
        .filter_map(parse_single_track)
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
            let cells: Vec<String> = content
                .split_whitespace()
                .map(|s| s.to_owned())
                .collect();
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
