use dshr_css_layout::{
    AvailableLimit, CssLayoutStyle, DisplayMode, LayoutNodeInput, LayoutSolver, LengthSpec,
};

fn node(id: u32, style: CssLayoutStyle, children: Vec<LayoutNodeInput>) -> LayoutNodeInput {
    LayoutNodeInput {
        id,
        style,
        children,
    }
}

fn leaf(id: u32, style: CssLayoutStyle) -> LayoutNodeInput {
    node(id, style, vec![])
}

fn assert_approx(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= 0.5,
        "expected {expected}, got {actual}"
    );
}

fn solve(root: &LayoutNodeInput, w: f32, h: f32) -> dshr_css_layout::SolvedLayout {
    LayoutSolver::solve(
        root,
        (AvailableLimit::Definite(w), AvailableLimit::Definite(h)),
        &mut |_| (0.0, 0.0),
    )
}

#[test]
fn grid_equal_repeat_columns_and_gaps() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(620.0)),
            grid_template_columns: Some("repeat(3, 1fr)".into()),
            gap_column: Some(LengthSpec::px(10.0)),
            gap_row: Some(LengthSpec::px(12.0)),
            ..Default::default()
        },
        (2..=5)
            .map(|id| {
                leaf(
                    id,
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(40.0)),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let out = solve(&root, 620.0, 400.0);
    assert_approx(out.rect(2).unwrap().width, 200.0);
    assert_approx(out.rect(3).unwrap().x, 210.0);
    assert_approx(out.rect(4).unwrap().x, 420.0);
    assert_approx(out.rect(5).unwrap().x, 0.0);
    assert_approx(out.rect(5).unwrap().y, 52.0);
}

#[test]
fn grid_mixed_px_and_fr_tracks() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(501.0)),
            grid_template_columns: Some("101px 1fr 2fr".into()),
            ..Default::default()
        },
        (2..=4)
            .map(|id| {
                leaf(
                    id,
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(24.0)),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let out = solve(&root, 501.0, 200.0);
    assert_approx(out.rect(2).unwrap().width, 101.0);
    assert_approx(out.rect(3).unwrap().x, 101.0);
    assert_approx(out.rect(3).unwrap().width, 133.33);
    assert_approx(out.rect(4).unwrap().width, 266.67);
}

#[test]
fn grid_auto_fill_adapts_column_count_to_viewport() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::percent(1.0)),
            grid_template_columns: Some("repeat(auto-fill, minmax(200px, 1fr))".into()),
            gap_column: Some(LengthSpec::px(0.0)),
            ..Default::default()
        },
        (2..=6)
            .map(|id| {
                leaf(
                    id,
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(50.0)),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let w450 = solve(&root, 450.0, 400.0);
    assert_approx(w450.rect(2).unwrap().width, 225.0);
    assert_approx(w450.rect(4).unwrap().y, 50.0);

    let w700 = solve(&root, 700.0, 400.0);
    assert_approx(w700.rect(2).unwrap().width, 700.0 / 3.0);
    assert_approx(w700.rect(4).unwrap().y, 0.0);
    assert_approx(w700.rect(5).unwrap().y, 50.0);

    let w1000 = solve(&root, 1000.0, 400.0);
    assert_approx(w1000.rect(2).unwrap().width, 200.0);
    assert_approx(w1000.rect(6).unwrap().y, 0.0);
}

#[test]
fn grid_auto_fit_collapses_empty_tracks() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(900.0)),
            grid_template_columns: Some("repeat(auto-fit, minmax(200px, 1fr))".into()),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(40.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(40.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve(&root, 900.0, 200.0);
    assert_approx(out.rect(2).unwrap().width, 450.0);
    assert_approx(out.rect(3).unwrap().x, 450.0);
    assert_approx(out.rect(3).unwrap().width, 450.0);
}

#[test]
fn grid_explicit_column_and_row_spans() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(200.0)),
            grid_template_columns: Some("100px 100px 100px".into()),
            grid_template_rows: Some("50px 50px 100px".into()),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    grid_column: Some("1 / 3".into()),
                    grid_row: Some("1".into()),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    grid_column: Some("3".into()),
                    grid_row: Some("1 / span 2".into()),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    grid_column: Some("1 / -1".into()),
                    grid_row: Some("3".into()),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve(&root, 300.0, 200.0);
    let r2 = out.rect(2).unwrap();
    let r3 = out.rect(3).unwrap();
    let r4 = out.rect(4).unwrap();
    assert_approx(r2.width, 200.0);
    assert_approx(r2.height, 50.0);
    assert_approx(r3.x, 200.0);
    assert_approx(r3.width, 100.0);
    assert_approx(r3.height, 100.0);
    assert_approx(r4.y, 100.0);
    assert_approx(r4.width, 300.0);
    assert_approx(r4.height, 100.0);
}

#[test]
fn grid_template_areas_settings_dialog_layout() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(760.0)),
            height: Some(LengthSpec::px(500.0)),
            grid_template_columns: Some("212px 1fr".into()),
            grid_template_rows: Some("48px 1fr".into()),
            grid_template_areas: Some(r#""title header" "nav body""#.into()),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    grid_area: Some("body".into()),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    grid_area: Some("nav".into()),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    grid_area: Some("title".into()),
                    ..Default::default()
                },
            ),
            leaf(
                5,
                CssLayoutStyle {
                    grid_area: Some("header".into()),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve(&root, 760.0, 500.0);
    assert_approx(out.rect(4).unwrap().x, 0.0);
    assert_approx(out.rect(4).unwrap().y, 0.0);
    assert_approx(out.rect(4).unwrap().width, 212.0);
    assert_approx(out.rect(4).unwrap().height, 48.0);

    assert_approx(out.rect(5).unwrap().x, 212.0);
    assert_approx(out.rect(5).unwrap().width, 548.0);
    assert_approx(out.rect(5).unwrap().height, 48.0);

    assert_approx(out.rect(3).unwrap().x, 0.0);
    assert_approx(out.rect(3).unwrap().y, 48.0);
    assert_approx(out.rect(3).unwrap().width, 212.0);
    assert_approx(out.rect(3).unwrap().height, 452.0);

    assert_approx(out.rect(2).unwrap().x, 212.0);
    assert_approx(out.rect(2).unwrap().y, 48.0);
    assert_approx(out.rect(2).unwrap().width, 548.0);
    assert_approx(out.rect(2).unwrap().height, 452.0);
}

#[test]
fn grid_auto_plus_1fr_rows() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(400.0)),
            height: Some(LengthSpec::px(300.0)),
            grid_template_columns: Some("1fr".into()),
            grid_template_rows: Some("auto 1fr".into()),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(36.0)),
                    ..Default::default()
                },
            ),
            leaf(3, CssLayoutStyle::default()),
        ],
    );
    let out = solve(&root, 400.0, 300.0);
    assert_approx(out.rect(2).unwrap().height, 36.0);
    assert_approx(out.rect(3).unwrap().y, 36.0);
    assert_approx(out.rect(3).unwrap().height, 264.0);
}

#[test]
fn grid_order_reorders_auto_placed_items() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(300.0)),
            grid_template_columns: Some("repeat(3, 1fr)".into()),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    order: 10,
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    order: -5,
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    order: 0,
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve(&root, 300.0, 100.0);
    assert_approx(out.rect(3).unwrap().x, 0.0);
    assert_approx(out.rect(4).unwrap().x, 100.0);
    assert_approx(out.rect(2).unwrap().x, 200.0);
}

#[test]
fn grid_auto_flow_column_and_row_dense() {
    let col_grid = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            grid_auto_flow: Some("column".into()),
            grid_template_rows: Some("40px 40px".into()),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(80.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(60.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(60.0)),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(60.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve(&col_grid, 300.0, 80.0);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(2).unwrap().y, 0.0);
    assert_approx(out.rect(3).unwrap().x, 0.0);
    assert_approx(out.rect(3).unwrap().y, 40.0);
    // Implicit `auto` columns stretch evenly across the 300px container (2 columns -> 150px each).
    assert_approx(out.rect(4).unwrap().x, 150.0);
    assert_approx(out.rect(4).unwrap().y, 0.0);

    let dense = node(
        10,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            grid_auto_flow: Some("row dense".into()),
            grid_template_columns: Some("100px 100px 100px".into()),
            width: Some(LengthSpec::px(300.0)),
            ..Default::default()
        },
        vec![
            leaf(
                11,
                CssLayoutStyle {
                    grid_column: Some("span 2".into()),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                12,
                CssLayoutStyle {
                    grid_column: Some("span 2".into()),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                13,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let dout = solve(&dense, 300.0, 200.0);
    // Dense packing pulls item 13 back into row 1 column 3.
    assert_approx(dout.rect(13).unwrap().x, 200.0);
    assert_approx(dout.rect(13).unwrap().y, 0.0);
}

#[test]
fn grid_negative_line_indices_and_padding_border_offset() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(328.0)),
            height: Some(LengthSpec::px(124.0)),
            padding: Some(dshr_css_layout::EdgesSpec::all(LengthSpec::px(10.0))),
            border: Some(dshr_css_layout::EdgesSpec::all(4.0)),
            grid_template_columns: Some("100px 100px 100px".into()),
            grid_template_rows: Some("48px 48px".into()),
            ..Default::default()
        },
        vec![leaf(
            2,
            CssLayoutStyle {
                grid_column: Some("-2 / -1".into()),
                grid_row: Some("2".into()),
                ..Default::default()
            },
        )],
    );
    let out = solve(&root, 328.0, 124.0);
    let r2 = out.rect(2).unwrap();
    // 10px padding + 4px border = 14px origin inset; col 3 starts at +200px; row 2 starts at +48px.
    assert_approx(r2.x, 214.0);
    assert_approx(r2.y, 62.0);
    assert_approx(r2.width, 100.0);
    assert_approx(r2.height, 48.0);
}

#[test]
fn grid_zero_fr_collapses_track_to_zero() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            grid_template_columns: Some("0fr".into()),
            overflow_x: Some(dshr_css_layout::OverflowMode::Hidden),
            ..Default::default()
        },
        vec![leaf(
            2,
            CssLayoutStyle {
                min_width: Some(LengthSpec::px(0.0)),
                height: Some(LengthSpec::px(24.0)),
                ..Default::default()
            },
        )],
    );
    let out = LayoutSolver::solve(
        &root,
        (
            dshr_css_layout::AvailableLimit::Definite(200.0),
            dshr_css_layout::AvailableLimit::Definite(200.0),
        ),
        &mut |_| (40.0, 24.0),
    );
    let r1 = out.rect(1).unwrap();
    let r2 = out.rect(2).unwrap();
    assert_approx(r1.width, 0.0);
    assert_approx(r2.width, 0.0);
}

#[test]
fn grid_file_diff_em_tracks_and_max_content_expansion() {
    // Unified FileDiff row: `3.5em 3.5em 1.2em minmax(0,1fr)` at 13px font size
    let row = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            font_size: Some(13.0),
            width: Some(LengthSpec::px(500.0)),
            grid_template_columns: Some("3.5em 3.5em 1.2em minmax(0,1fr)".into()),
            ..Default::default()
        },
        (2..=5)
            .map(|id| {
                leaf(
                    id,
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(22.0)),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let out = solve(&row, 500.0, 40.0);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(2).unwrap().width, 45.5);
    assert_approx(out.rect(3).unwrap().x, 45.5);
    assert_approx(out.rect(3).unwrap().width, 45.5);
    assert_approx(out.rect(4).unwrap().x, 91.0);
    assert_approx(out.rect(4).unwrap().width, 15.6);
    assert_approx(out.rect(5).unwrap().x, 106.6);
    assert_approx(out.rect(5).unwrap().width, 393.4);

    // `minmax(max-content, 100%)` expands beyond viewport width when child is wider
    let scroll_body = node(
        10,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            grid_template_columns: Some("minmax(max-content, 100%)".into()),
            ..Default::default()
        },
        vec![leaf(11, CssLayoutStyle::default())],
    );
    let expanded = LayoutSolver::solve(
        &scroll_body,
        (
            dshr_css_layout::AvailableLimit::Definite(400.0),
            dshr_css_layout::AvailableLimit::Definite(200.0),
        ),
        &mut |_| (820.0, 22.0),
    );
    assert_approx(expanded.rect(11).unwrap().width, 820.0);

    // `grid-auto-columns: 1fr` with column auto-flow equalizes implicit columns
    let auto_cols = node(
        20,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(300.0)),
            grid_auto_flow: Some("column".into()),
            grid_auto_columns: Some("1fr".into()),
            ..Default::default()
        },
        (21..=23)
            .map(|id| {
                leaf(
                    id,
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(30.0)),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    let ac = solve(&auto_cols, 300.0, 100.0);
    assert_approx(ac.rect(21).unwrap().width, 100.0);
    assert_approx(ac.rect(22).unwrap().x, 100.0);
    assert_approx(ac.rect(23).unwrap().x, 200.0);
}
