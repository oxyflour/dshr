use dshr_css_layout::{
    FlexShorthand, GridAreaRect, GridLineSpec, GridPlacementSpec, LengthSpec, TrackSize,
    parse_aspect_ratio, parse_flex_shorthand, parse_grid_placement, parse_grid_template_areas,
    parse_grid_tracks, parse_grid_tracks_with_font_size, parse_length_spec,
    parse_length_spec_with_font_size,
};

fn assert_approx(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1e-3,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn parses_basic_lengths() {
    assert_eq!(parse_length_spec("auto"), Some(LengthSpec::Auto));
    assert_eq!(parse_length_spec("  AUTO "), Some(LengthSpec::Auto));
    assert_eq!(parse_length_spec("0"), Some(LengthSpec::px(0.0)));
    assert_eq!(parse_length_spec("12px"), Some(LengthSpec::px(12.0)));
    assert_eq!(parse_length_spec("-4.5px"), Some(LengthSpec::px(-4.5)));
    assert_eq!(parse_length_spec("50%"), Some(LengthSpec::percent(0.5)));
    assert_eq!(parse_length_spec("100%"), Some(LengthSpec::percent(1.0)));
    assert_eq!(parse_length_spec("1.5rem"), Some(LengthSpec::px(24.0)));
    assert_eq!(parse_length_spec(""), None);
    assert_eq!(parse_length_spec("   "), None);
    assert_eq!(parse_length_spec("fit-content"), None);
    assert_eq!(parse_length_spec("10em"), Some(LengthSpec::px(140.0)));
}

#[test]
fn parses_linear_calc_expressions() {
    assert_eq!(
        parse_length_spec("calc(100% - 24px)"),
        Some(LengthSpec::calc(1.0, -24.0))
    );
    assert_eq!(
        parse_length_spec("calc(50% + 10px)"),
        Some(LengthSpec::calc(0.5, 10.0))
    );
    assert_eq!(
        parse_length_spec("calc(12px + 8px)"),
        Some(LengthSpec::px(20.0))
    );
    assert_eq!(
        parse_length_spec("calc(100% - 25%)"),
        Some(LengthSpec::percent(0.75))
    );
    assert_eq!(
        parse_length_spec("calc((100% - 40px) / 2)"),
        Some(LengthSpec::calc(0.5, -20.0))
    );
    assert_eq!(
        parse_length_spec("calc(2 * (25% + 5px))"),
        Some(LengthSpec::calc(0.5, 10.0))
    );
    assert_eq!(
        parse_length_spec("calc(100% - calc(20px + 4px))"),
        Some(LengthSpec::calc(1.0, -24.0))
    );
    assert_eq!(
        parse_length_spec("calc(100% - 1rem)"),
        Some(LengthSpec::calc(1.0, -16.0))
    );
    assert_eq!(
        parse_length_spec("calc(10% + 20% - 6px + 2px)"),
        Some(LengthSpec::calc(0.3, -4.0))
    );
    assert_eq!(
        parse_length_spec("calc(0 + 16px)"),
        Some(LengthSpec::px(16.0))
    );
    assert_eq!(
        parse_length_spec("calc(100% + 0)"),
        Some(LengthSpec::percent(1.0))
    );
}

#[test]
fn parses_calc_negative_and_precedence() {
    match parse_length_spec("calc(100% - 10px * 2 - 4px)") {
        Some(LengthSpec::Calc { percent, px }) => {
            assert_approx(percent, 1.0);
            assert_approx(px, -24.0);
        }
        other => panic!("unexpected calc result: {other:?}"),
    }
    match parse_length_spec("calc(-12px + 50%)") {
        Some(LengthSpec::Calc { percent, px }) => {
            assert_approx(percent, 0.5);
            assert_approx(px, -12.0);
        }
        other => panic!("unexpected calc result: {other:?}"),
    }
    match parse_length_spec("calc(-(25% - 8px))") {
        Some(LengthSpec::Calc { percent, px }) => {
            assert_approx(percent, -0.25);
            assert_approx(px, 8.0);
        }
        other => panic!("unexpected calc result: {other:?}"),
    }
}

#[test]
fn rejects_invalid_or_nonlinear_calc() {
    assert_eq!(parse_length_spec("calc(100% * 50%)"), None);
    assert_eq!(parse_length_spec("calc(10px * 20px)"), None);
    assert_eq!(parse_length_spec("calc(100% / 2px)"), None);
    assert_eq!(parse_length_spec("calc(100% / 0)"), None);
    assert_eq!(parse_length_spec("calc(100% + 5)"), None);
    assert_eq!(parse_length_spec("calc(100% - )"), None);
    assert_eq!(parse_length_spec("calc((100% - 10px)"), None);
    assert_eq!(parse_length_spec("calc(10)"), None);
    assert_eq!(parse_length_spec("calc(100vw - 20px)"), None);
}

#[test]
fn parses_grid_track_lists() {
    assert_eq!(parse_grid_tracks("none"), vec![]);
    assert_eq!(parse_grid_tracks(""), vec![]);
    assert_eq!(
        parse_grid_tracks("120px 1fr 2fr auto"),
        vec![
            TrackSize::Px { value: 120.0 },
            TrackSize::Fr { value: 1.0 },
            TrackSize::Fr { value: 2.0 },
            TrackSize::Auto,
        ]
    );
    assert_eq!(
        parse_grid_tracks("0 min-content max-content 25% 2rem"),
        vec![
            TrackSize::Px { value: 0.0 },
            TrackSize::MinContent,
            TrackSize::MaxContent,
            TrackSize::Percent { value: 0.25 },
            TrackSize::Px { value: 32.0 },
        ]
    );
    assert_eq!(
        parse_grid_tracks("minmax(0, 1fr) minmax(120px, 240px)"),
        vec![
            TrackSize::MinMax {
                min: Box::new(TrackSize::Px { value: 0.0 }),
                max: Box::new(TrackSize::Fr { value: 1.0 }),
            },
            TrackSize::MinMax {
                min: Box::new(TrackSize::Px { value: 120.0 }),
                max: Box::new(TrackSize::Px { value: 240.0 }),
            },
        ]
    );
}

#[test]
fn parses_grid_repeat_and_fit_content() {
    assert_eq!(
        parse_grid_tracks("repeat(3, 1fr)"),
        vec![TrackSize::RepeatCount {
            count: 3,
            tracks: vec![TrackSize::Fr { value: 1.0 }],
        }]
    );
    assert_eq!(
        parse_grid_tracks("repeat(auto-fill, minmax(200px, 1fr))"),
        vec![TrackSize::RepeatAutoFill {
            tracks: vec![TrackSize::MinMax {
                min: Box::new(TrackSize::Px { value: 200.0 }),
                max: Box::new(TrackSize::Fr { value: 1.0 }),
            }],
        }]
    );
    assert_eq!(
        parse_grid_tracks("repeat(auto-fit, minmax(150px, 1fr))"),
        vec![TrackSize::RepeatAutoFit {
            tracks: vec![TrackSize::MinMax {
                min: Box::new(TrackSize::Px { value: 150.0 }),
                max: Box::new(TrackSize::Fr { value: 1.0 }),
            }],
        }]
    );
    assert_eq!(
        parse_grid_tracks("fit-content(240px) fit-content(50%)"),
        vec![
            TrackSize::FitContentPx { value: 240.0 },
            TrackSize::FitContentPercent { value: 0.5 },
        ]
    );
    assert_eq!(
        parse_grid_tracks("[sidebar] 200px [main] 1fr [end]"),
        vec![TrackSize::Px { value: 200.0 }, TrackSize::Fr { value: 1.0 },]
    );
    assert_eq!(parse_grid_tracks("repeat(0, 1fr)"), vec![]);
}

#[test]
fn parses_grid_placements() {
    assert_eq!(
        parse_grid_placement("auto"),
        Some(GridPlacementSpec::default())
    );
    assert_eq!(
        parse_grid_placement("2"),
        Some(GridPlacementSpec {
            start: GridLineSpec::Line { value: 2 },
            end: GridLineSpec::Auto,
        })
    );
    assert_eq!(
        parse_grid_placement("1 / 3"),
        Some(GridPlacementSpec {
            start: GridLineSpec::Line { value: 1 },
            end: GridLineSpec::Line { value: 3 },
        })
    );
    assert_eq!(
        parse_grid_placement("span 2"),
        Some(GridPlacementSpec {
            start: GridLineSpec::Span { value: 2 },
            end: GridLineSpec::Auto,
        })
    );
    assert_eq!(
        parse_grid_placement("2 / span 3"),
        Some(GridPlacementSpec {
            start: GridLineSpec::Line { value: 2 },
            end: GridLineSpec::Span { value: 3 },
        })
    );
    assert_eq!(
        parse_grid_placement("1 / -1"),
        Some(GridPlacementSpec {
            start: GridLineSpec::Line { value: 1 },
            end: GridLineSpec::Line { value: -1 },
        })
    );
    assert_eq!(parse_grid_placement("0"), None);
    assert_eq!(parse_grid_placement("span 0"), None);
    assert_eq!(parse_grid_placement("1 / 2 / 3"), None);
}

#[test]
fn parses_grid_template_areas_valid_and_invalid() {
    let areas = parse_grid_template_areas(r#""header header" "nav main" "nav .""#);
    assert_eq!(
        areas.get("header"),
        Some(&GridAreaRect {
            row_start: 1,
            row_end: 2,
            column_start: 1,
            column_end: 3,
        })
    );
    assert_eq!(
        areas.get("nav"),
        Some(&GridAreaRect {
            row_start: 2,
            row_end: 4,
            column_start: 1,
            column_end: 2,
        })
    );
    assert_eq!(
        areas.get("main"),
        Some(&GridAreaRect {
            row_start: 2,
            row_end: 3,
            column_start: 2,
            column_end: 3,
        })
    );
    assert!(!areas.contains_key("."));

    // Mismatched column counts rejected.
    assert!(parse_grid_template_areas(r#""a a" "b""#).is_empty());

    // Non-rectangular (L-shaped) area rejected while valid area kept.
    let partial = parse_grid_template_areas(r#""a a" "a b""#);
    assert!(!partial.contains_key("a"));
    assert!(partial.contains_key("b"));
}

#[test]
fn parses_flex_shorthands() {
    assert_eq!(
        parse_flex_shorthand("none"),
        Some(FlexShorthand {
            grow: 0.0,
            shrink: 0.0,
            basis: LengthSpec::Auto,
        })
    );
    assert_eq!(
        parse_flex_shorthand("auto"),
        Some(FlexShorthand {
            grow: 1.0,
            shrink: 1.0,
            basis: LengthSpec::Auto,
        })
    );
    assert_eq!(
        parse_flex_shorthand("initial"),
        Some(FlexShorthand {
            grow: 0.0,
            shrink: 1.0,
            basis: LengthSpec::Auto,
        })
    );
    assert_eq!(
        parse_flex_shorthand("1"),
        Some(FlexShorthand {
            grow: 1.0,
            shrink: 1.0,
            basis: LengthSpec::px(0.0),
        })
    );
    assert_eq!(
        parse_flex_shorthand("2.5"),
        Some(FlexShorthand {
            grow: 2.5,
            shrink: 1.0,
            basis: LengthSpec::px(0.0),
        })
    );
    assert_eq!(
        parse_flex_shorthand("20%"),
        Some(FlexShorthand {
            grow: 1.0,
            shrink: 1.0,
            basis: LengthSpec::percent(0.2),
        })
    );
    assert_eq!(
        parse_flex_shorthand("1 0"),
        Some(FlexShorthand {
            grow: 1.0,
            shrink: 0.0,
            basis: LengthSpec::px(0.0),
        })
    );
    assert_eq!(
        parse_flex_shorthand("0 0 120px"),
        Some(FlexShorthand {
            grow: 0.0,
            shrink: 0.0,
            basis: LengthSpec::px(120.0),
        })
    );
    assert_eq!(
        parse_flex_shorthand("1 1 calc(50% - 8px)"),
        Some(FlexShorthand {
            grow: 1.0,
            shrink: 1.0,
            basis: LengthSpec::calc(0.5, -8.0),
        })
    );
    assert_eq!(parse_flex_shorthand("-1"), None);
    assert_eq!(parse_flex_shorthand("1 2 3 4"), None);
}

#[test]
fn parses_aspect_ratio() {
    assert_approx(parse_aspect_ratio("16 / 9").unwrap(), 16.0 / 9.0);
    assert_approx(parse_aspect_ratio("4/3").unwrap(), 4.0 / 3.0);
    assert_approx(parse_aspect_ratio("1.5").unwrap(), 1.5);
    assert_eq!(parse_aspect_ratio("auto"), None);
    assert_eq!(parse_aspect_ratio("16 / 0"), None);
    assert_eq!(parse_aspect_ratio("-1"), None);
}

#[test]
fn parses_font_relative_lengths_and_math_functions() {
    assert_eq!(
        parse_length_spec_with_font_size("3.5em", 13.0),
        Some(LengthSpec::px(45.5))
    );
    assert_approx(
        match parse_length_spec_with_font_size("2ch", 14.0).unwrap() {
            LengthSpec::Px { value } => value,
            other => panic!("unexpected {other:?}"),
        },
        16.8,
    );
    assert_approx(
        match parse_length_spec_with_font_size("1lh", 14.0).unwrap() {
            LengthSpec::Px { value } => value,
            other => panic!("unexpected {other:?}"),
        },
        19.6,
    );
    assert_eq!(
        parse_length_spec_with_font_size("min(40px, 24px)", 14.0),
        Some(LengthSpec::px(24.0))
    );
    assert_eq!(
        parse_length_spec_with_font_size("max(12px, calc(10px + 8px))", 14.0),
        Some(LengthSpec::px(18.0))
    );
    assert_eq!(
        parse_length_spec_with_font_size("clamp(10px, 2em, 20px)", 14.0),
        Some(LengthSpec::px(20.0))
    );
    assert_eq!(
        parse_length_spec_with_font_size("calc(100% - 2em)", 13.0),
        Some(LengthSpec::calc(1.0, -26.0))
    );
}

#[test]
fn parses_upstream_grid_tracks_without_dropping_columns() {
    // FileDiff unified line: `3.5em 3.5em 1.2em minmax(0,1fr)` at 13px
    let diff = parse_grid_tracks_with_font_size("3.5em 3.5em 1.2em minmax(0,1fr)", 13.0);
    assert_eq!(diff.len(), 4);
    assert_eq!(diff[0], TrackSize::Px { value: 45.5 });
    assert_eq!(diff[1], TrackSize::Px { value: 45.5 });
    assert_approx(
        match diff[2] {
            TrackSize::Px { value } => value,
            ref other => panic!("unexpected {other:?}"),
        },
        15.6,
    );
    assert_eq!(
        diff[3],
        TrackSize::MinMax {
            min: Box::new(TrackSize::Px { value: 0.0 }),
            max: Box::new(TrackSize::Fr { value: 1.0 }),
        }
    );

    // FileDiff sideLine: `3.5em max-content`
    let side = parse_grid_tracks_with_font_size("3.5em max-content", 13.0);
    assert_eq!(
        side,
        vec![TrackSize::Px { value: 45.5 }, TrackSize::MaxContent]
    );

    // Sidebar scrollArea with calc()
    let sidebar = parse_grid_tracks_with_font_size("4px minmax(0, 1fr) calc(12px - 2px)", 14.0);
    assert_eq!(sidebar.len(), 3);
    assert_eq!(sidebar[0], TrackSize::Px { value: 4.0 });
    assert_eq!(sidebar[2], TrackSize::Px { value: 10.0 });

    // Responsive auto-fit with `min(220px, 100%)`
    let subagent =
        parse_grid_tracks_with_font_size("repeat(auto-fit,minmax(min(220px,100%),1fr))", 14.0);
    assert_eq!(
        subagent,
        vec![TrackSize::RepeatAutoFit {
            tracks: vec![TrackSize::MinMax {
                min: Box::new(TrackSize::Px { value: 220.0 }),
                max: Box::new(TrackSize::Fr { value: 1.0 }),
            }],
        }]
    );

    // Trajectory clamp with var fallback
    let traj = parse_grid_tracks_with_font_size(
        "clamp(180px, var(--x, 240px), 480px) minmax(0, 1fr)",
        14.0,
    );
    assert_eq!(traj.len(), 2);
    assert_eq!(traj[0], TrackSize::Px { value: 240.0 });

    // Unresolved var fallback keeps column count intact
    let unresolved =
        parse_grid_tracks_with_font_size("var(--identity-indent) minmax(0, 1fr)", 14.0);
    assert_eq!(unresolved.len(), 2);
    assert_eq!(unresolved[0], TrackSize::Auto);

    // Clamp with unresolvable middle (e.g. cqw) falls back to lower bound instead of dropping column
    let cqw_clamp = parse_grid_tracks_with_font_size(
        "clamp(180px, calc(36cqw - 56px), 480px) minmax(0, 1fr)",
        14.0,
    );
    assert_eq!(cqw_clamp.len(), 2);
    assert_eq!(cqw_clamp[0], TrackSize::Px { value: 180.0 });

    // Subgrid still returns empty
    assert_eq!(parse_grid_tracks("subgrid"), vec![]);
}
