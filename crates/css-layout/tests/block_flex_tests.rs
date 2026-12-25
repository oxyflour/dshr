use dshr_css_layout::{
    AlignMode, AvailableLimit, BoxSizingMode, CssLayoutStyle, DisplayMode, EdgesSpec,
    FlexDirectionMode, FlexWrapMode, JustifyMode, LayoutNodeInput, LayoutSolver, LengthSpec,
    OverflowMode, PositionMode,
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

fn solve_zero(root: &LayoutNodeInput, w: f32, h: f32) -> dshr_css_layout::SolvedLayout {
    LayoutSolver::solve(
        root,
        (AvailableLimit::Definite(w), AvailableLimit::Definite(h)),
        &mut |_| (0.0, 0.0),
    )
}

#[test]
fn block_children_stack_vertically_at_full_width() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(50.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 400.0, 300.0);
    let r2 = out.rect(2).unwrap();
    let r3 = out.rect(3).unwrap();
    assert_approx(r2.width, 400.0);
    assert_approx(r2.y, 0.0);
    assert_approx(r2.height, 30.0);
    assert_approx(r3.width, 400.0);
    assert_approx(r3.y, 30.0);
    assert_approx(r3.height, 50.0);
    assert_approx(out.root_size().1, 80.0);
}

#[test]
fn block_margin_auto_centers_fixed_width_child() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            ..Default::default()
        },
        vec![leaf(
            2,
            CssLayoutStyle {
                width: Some(LengthSpec::px(200.0)),
                height: Some(LengthSpec::px(40.0)),
                margin: Some(EdgesSpec {
                    top: LengthSpec::px(10.0),
                    right: LengthSpec::Auto,
                    bottom: LengthSpec::px(0.0),
                    left: LengthSpec::Auto,
                }),
                ..Default::default()
            },
        )],
    );
    let out = solve_zero(&root, 600.0, 200.0);
    let r2 = out.rect(2).unwrap();
    assert_approx(r2.x, 200.0);
    assert_approx(r2.y, 10.0);
    assert_approx(r2.width, 200.0);
}

#[test]
fn box_sizing_border_box_vs_content_box() {
    let make = |mode| {
        leaf(
            1,
            CssLayoutStyle {
                box_sizing: Some(mode),
                width: Some(LengthSpec::px(200.0)),
                height: Some(LengthSpec::px(100.0)),
                padding: Some(EdgesSpec::all(LengthSpec::px(10.0))),
                border: Some(EdgesSpec::all(5.0)),
                ..Default::default()
            },
        )
    };
    let bb = solve_zero(&make(BoxSizingMode::BorderBox), 800.0, 600.0);
    let cb = solve_zero(&make(BoxSizingMode::ContentBox), 800.0, 600.0);
    assert_approx(bb.rect(1).unwrap().width, 200.0);
    assert_approx(bb.rect(1).unwrap().height, 100.0);
    assert_approx(cb.rect(1).unwrap().width, 230.0);
    assert_approx(cb.rect(1).unwrap().height, 130.0);
}

#[test]
fn flex_grow_fractional_ratios_and_gap() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(510.0)),
            height: Some(LengthSpec::px(40.0)),
            gap_column: Some(LengthSpec::px(10.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    flex_shorthand: Some("1.5".into()),
                    height: Some(LengthSpec::px(40.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    flex_shorthand: Some("1".into()),
                    height: Some(LengthSpec::px(40.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 800.0, 200.0);
    let r2 = out.rect(2).unwrap();
    let r3 = out.rect(3).unwrap();
    assert_approx(r2.width, 300.0);
    assert_approx(r3.x, 310.0);
    assert_approx(r3.width, 200.0);
}

#[test]
fn flex_wrap_and_row_column_gap() {
    let item = |id| {
        leaf(
            id,
            CssLayoutStyle {
                width: Some(LengthSpec::px(100.0)),
                height: Some(LengthSpec::px(24.0)),
                flex_shrink: Some(0.0),
                ..Default::default()
            },
        )
    };
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            flex_wrap: Some(FlexWrapMode::Wrap),
            width: Some(LengthSpec::px(220.0)),
            gap_column: Some(LengthSpec::px(12.0)),
            gap_row: Some(LengthSpec::px(8.0)),
            ..Default::default()
        },
        vec![item(2), item(3), item(4)],
    );
    let out = solve_zero(&root, 220.0, 400.0);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(2).unwrap().y, 0.0);
    assert_approx(out.rect(3).unwrap().x, 112.0);
    assert_approx(out.rect(3).unwrap().y, 0.0);
    assert_approx(out.rect(4).unwrap().x, 0.0);
    assert_approx(out.rect(4).unwrap().y, 32.0);
}

#[test]
fn flex_order_sorts_children_stably() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(30.0)),
            ..Default::default()
        },
        vec![
            leaf(
                10,
                CssLayoutStyle {
                    order: 2,
                    width: Some(LengthSpec::px(50.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                20,
                CssLayoutStyle {
                    order: -1,
                    width: Some(LengthSpec::px(60.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                30,
                CssLayoutStyle {
                    order: 0,
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                40,
                CssLayoutStyle {
                    order: 2,
                    width: Some(LengthSpec::px(30.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 300.0, 100.0);
    assert_eq!(out.ordered_children(1), &[20, 30, 10, 40]);
    assert_approx(out.rect(20).unwrap().x, 0.0);
    assert_approx(out.rect(30).unwrap().x, 60.0);
    assert_approx(out.rect(10).unwrap().x, 100.0);
    assert_approx(out.rect(40).unwrap().x, 150.0);
}

#[test]
fn linear_calc_resolves_across_multiple_container_widths() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::calc(1.0, -24.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::calc(0.5, 10.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    for width in [400.0, 800.0, 1280.0] {
        let out = solve_zero(&root, width, 200.0);
        assert_approx(out.rect(2).unwrap().width, width - 24.0);
        assert_approx(out.rect(3).unwrap().width, width * 0.5 + 10.0);
    }
}

#[test]
fn vertical_scroll_container_protects_children_from_squishing() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Column),
            overflow_y: Some(OverflowMode::Scroll),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(100.0)),
            ..Default::default()
        },
        (2..=7)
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
    let out = solve_zero(&root, 300.0, 100.0);
    for id in 2..=7 {
        assert_approx(out.rect(id).unwrap().height, 40.0);
    }
    assert_approx(out.rect(7).unwrap().y, 200.0);
}

#[test]
fn auto_sized_flex_none_negative_horizontal_margin_does_not_collapse() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            align_items: Some(AlignMode::Center),
            width: Some(LengthSpec::px(260.0)),
            height: Some(LengthSpec::px(32.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    flex_grow: Some(1.0),
                    min_width: Some(LengthSpec::px(0.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    flex_shrink: Some(0.0),
                    is_leaf: true,
                    margin: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::px(-1.0),
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::px(0.0),
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = LayoutSolver::solve(
        &root,
        (
            AvailableLimit::Definite(260.0),
            AvailableLimit::Definite(32.0),
        ),
        &mut |req| {
            if req.node_id == 3 {
                (28.0, 16.0)
            } else {
                (0.0, 0.0)
            }
        },
    );
    let r3 = out.rect(3).unwrap();
    assert_approx(r3.width, 28.0);
    assert_approx(r3.height, 16.0);
}

#[test]
fn aspect_ratio_derives_height_from_width() {
    let root = leaf(
        1,
        CssLayoutStyle {
            width: Some(LengthSpec::px(320.0)),
            aspect_ratio: Some(16.0 / 9.0),
            ..Default::default()
        },
    );
    let out = solve_zero(&root, 800.0, 600.0);
    assert_approx(out.rect(1).unwrap().width, 320.0);
    assert_approx(out.rect(1).unwrap().height, 180.0);
}

#[test]
fn position_absolute_with_inset_and_fill() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            width: Some(LengthSpec::px(400.0)),
            height: Some(LengthSpec::px(200.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    position: Some(PositionMode::Absolute),
                    inset: Some(EdgesSpec::all(LengthSpec::px(0.0))),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    position: Some(PositionMode::Absolute),
                    width: Some(LengthSpec::px(60.0)),
                    height: Some(LengthSpec::px(24.0)),
                    inset: Some(EdgesSpec {
                        top: LengthSpec::px(12.0),
                        right: LengthSpec::px(16.0),
                        bottom: LengthSpec::Auto,
                        left: LengthSpec::Auto,
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 400.0, 200.0);
    let r2 = out.rect(2).unwrap();
    assert_approx(r2.x, 0.0);
    assert_approx(r2.y, 0.0);
    assert_approx(r2.width, 400.0);
    assert_approx(r2.height, 200.0);

    let r3 = out.rect(3).unwrap();
    assert_approx(r3.x, 324.0);
    assert_approx(r3.y, 12.0);
    assert_approx(r3.width, 60.0);
    assert_approx(r3.height, 24.0);
}

#[test]
fn position_absolute_inside_flex_and_grid_does_not_take_flow_space() {
    let flex_root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(40.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    position: Some(PositionMode::Absolute),
                    width: Some(LengthSpec::px(100.0)),
                    height: Some(LengthSpec::px(10.0)),
                    inset: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::Auto,
                        bottom: LengthSpec::Auto,
                        left: LengthSpec::px(5.0),
                    }),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    flex_grow: Some(1.0),
                    height: Some(LengthSpec::px(40.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&flex_root, 300.0, 40.0);
    assert_approx(out.rect(2).unwrap().x, 5.0);
    assert_approx(out.rect(3).unwrap().x, 0.0);
    assert_approx(out.rect(3).unwrap().width, 300.0);

    let grid_root = node(
        10,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(200.0)),
            height: Some(LengthSpec::px(100.0)),
            grid_template_columns: Some("1fr 1fr".into()),
            ..Default::default()
        },
        vec![
            leaf(
                11,
                CssLayoutStyle {
                    position: Some(PositionMode::Absolute),
                    inset: Some(EdgesSpec::all(LengthSpec::px(8.0))),
                    ..Default::default()
                },
            ),
            leaf(
                12,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(50.0)),
                    ..Default::default()
                },
            ),
            leaf(
                13,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(50.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let gout = solve_zero(&grid_root, 200.0, 100.0);
    assert_approx(gout.rect(11).unwrap().width, 184.0);
    assert_approx(gout.rect(11).unwrap().height, 84.0);
    assert_approx(gout.rect(12).unwrap().x, 0.0);
    assert_approx(gout.rect(13).unwrap().x, 100.0);
}

#[test]
fn min_max_clamping_including_calc_bounds() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            width: Some(LengthSpec::px(500.0)),
            height: Some(LengthSpec::px(300.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    min_width: Some(LengthSpec::px(120.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(600.0)),
                    max_width: Some(LengthSpec::calc(1.0, -50.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(100.0)),
                    height: Some(LengthSpec::px(10.0)),
                    min_height: Some(LengthSpec::px(32.0)),
                    ..Default::default()
                },
            ),
            leaf(
                5,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(100.0)),
                    height: Some(LengthSpec::px(400.0)),
                    max_height: Some(LengthSpec::calc(0.5, -10.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 500.0, 300.0);
    assert_approx(out.rect(2).unwrap().width, 120.0);
    assert_approx(out.rect(3).unwrap().width, 450.0);
    assert_approx(out.rect(4).unwrap().height, 32.0);
    assert_approx(out.rect(5).unwrap().height, 140.0);
}

#[test]
fn flex_justify_content_modes() {
    let run = |mode| {
        let root = node(
            1,
            CssLayoutStyle {
                display: Some(DisplayMode::Flex),
                flex_direction: Some(FlexDirectionMode::Row),
                justify_content: Some(mode),
                width: Some(LengthSpec::px(300.0)),
                height: Some(LengthSpec::px(30.0)),
                ..Default::default()
            },
            vec![
                leaf(
                    2,
                    CssLayoutStyle {
                        width: Some(LengthSpec::px(50.0)),
                        height: Some(LengthSpec::px(30.0)),
                        ..Default::default()
                    },
                ),
                leaf(
                    3,
                    CssLayoutStyle {
                        width: Some(LengthSpec::px(50.0)),
                        height: Some(LengthSpec::px(30.0)),
                        ..Default::default()
                    },
                ),
            ],
        );
        let out = solve_zero(&root, 300.0, 30.0);
        (out.rect(2).unwrap().x, out.rect(3).unwrap().x)
    };
    let (x1, x2) = run(JustifyMode::SpaceBetween);
    assert_approx(x1, 0.0);
    assert_approx(x2, 250.0);

    let (x1, x2) = run(JustifyMode::SpaceAround);
    assert_approx(x1, 50.0);
    assert_approx(x2, 200.0);

    let (x1, x2) = run(JustifyMode::SpaceEvenly);
    assert_approx(x1, 200.0 / 3.0);
    assert_approx(x2, 200.0 / 3.0 * 2.0 + 50.0);

    let (x1, x2) = run(JustifyMode::Center);
    assert_approx(x1, 100.0);
    assert_approx(x2, 150.0);

    let (x1, x2) = run(JustifyMode::FlexEnd);
    assert_approx(x1, 200.0);
    assert_approx(x2, 250.0);
}

#[test]
fn flex_align_items_and_align_self_overrides() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            align_items: Some(AlignMode::Center),
            width: Some(LengthSpec::px(300.0)),
            height: Some(LengthSpec::px(100.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(20.0)),
                    align_self: Some(AlignMode::FlexEnd),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    align_self: Some(AlignMode::Stretch),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 300.0, 100.0);
    assert_approx(out.rect(2).unwrap().y, 40.0);
    assert_approx(out.rect(3).unwrap().y, 80.0);
    assert_approx(out.rect(4).unwrap().y, 0.0);
    assert_approx(out.rect(4).unwrap().height, 100.0);
}

#[test]
fn flex_row_reverse_column_reverse_and_wrap_reverse() {
    let rr = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::RowReverse),
            width: Some(LengthSpec::px(200.0)),
            height: Some(LengthSpec::px(30.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(60.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&rr, 200.0, 30.0);
    assert_approx(out.rect(2).unwrap().x, 140.0);
    assert_approx(out.rect(3).unwrap().x, 100.0);

    let cr = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::ColumnReverse),
            width: Some(LengthSpec::px(100.0)),
            height: Some(LengthSpec::px(100.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(25.0)),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(30.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let cout = solve_zero(&cr, 100.0, 100.0);
    assert_approx(cout.rect(2).unwrap().y, 75.0);
    assert_approx(cout.rect(3).unwrap().y, 45.0);

    let wr = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            flex_wrap: Some(FlexWrapMode::WrapReverse),
            width: Some(LengthSpec::px(150.0)),
            height: Some(LengthSpec::px(80.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(100.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(100.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
        ],
    );
    let wout = solve_zero(&wr, 150.0, 80.0);
    assert!(
        wout.rect(2).unwrap().y > wout.rect(3).unwrap().y,
        "wrap-reverse should place first line below second line: {:?} vs {:?}",
        wout.rect(2),
        wout.rect(3)
    );
}

#[test]
fn empty_and_zero_sized_containers_are_safe() {
    let empty = node(1, CssLayoutStyle::default(), vec![]);
    let out = solve_zero(&empty, 0.0, 0.0);
    assert_approx(out.root_size().0, 0.0);
    assert_approx(out.root_size().1, 0.0);
    assert!(out.ordered_children(1).is_empty());
    assert!(out.rect(999).is_none());
}

#[test]
fn flex_row_gap_preserved_with_margin_left_auto() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(260.0)),
            height: Some(LengthSpec::px(32.0)),
            gap_column: Some(LengthSpec::px(6.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(16.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(16.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(0.0),
                    margin: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::px(0.0),
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::Auto,
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 260.0, 32.0);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(3).unwrap().x, 22.0);
    assert_approx(out.rect(4).unwrap().x, 244.0);
}

#[test]
fn flex_row_gap_preserved_with_empty_auto_margin_trailing() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(260.0)),
            height: Some(LengthSpec::px(32.0)),
            gap_column: Some(LengthSpec::px(6.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(16.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(40.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(0.0)),
                    height: Some(LengthSpec::px(0.0)),
                    margin: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::px(0.0),
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::Auto,
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 260.0, 32.0);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(3).unwrap().x, 22.0);
    assert_approx(out.rect(4).unwrap().x, 260.0);
}

#[test]
fn flex_row_gap_with_auto_margin_does_not_double_apply_when_free_space_zero_or_negative() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Row),
            width: Some(LengthSpec::px(60.0)),
            height: Some(LengthSpec::px(32.0)),
            gap_column: Some(LengthSpec::px(6.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(30.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(1.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(30.0)),
                    height: Some(LengthSpec::px(16.0)),
                    flex_shrink: Some(1.0),
                    margin: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::px(0.0),
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::Auto,
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 60.0, 32.0);
    let r2 = out.rect(2).unwrap();
    let r3 = out.rect(3).unwrap();
    assert_approx(r2.x, 0.0);
    assert_approx(r2.width, 27.0);
    assert_approx(r3.x, 33.0);
    assert_approx(r3.width, 27.0);
}

#[test]
fn flex_column_gap_preserved_with_margin_top_auto() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Column),
            width: Some(LengthSpec::px(100.0)),
            height: Some(LengthSpec::px(200.0)),
            gap_row: Some(LengthSpec::px(8.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    margin: Some(EdgesSpec {
                        top: LengthSpec::Auto,
                        right: LengthSpec::px(0.0),
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::px(0.0),
                    }),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 100.0, 200.0);
    assert_approx(out.rect(2).unwrap().y, 0.0);
    assert_approx(out.rect(3).unwrap().y, 28.0);
    assert_approx(out.rect(4).unwrap().y, 180.0);
}

#[test]
fn flex_row_reverse_gap_preserved_with_auto_margin() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::RowReverse),
            width: Some(LengthSpec::px(200.0)),
            height: Some(LengthSpec::px(32.0)),
            gap_column: Some(LengthSpec::px(6.0)),
            ..Default::default()
        },
        vec![
            leaf(
                2,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
            leaf(
                3,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    margin: Some(EdgesSpec {
                        top: LengthSpec::px(0.0),
                        right: LengthSpec::Auto,
                        bottom: LengthSpec::px(0.0),
                        left: LengthSpec::px(0.0),
                    }),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    width: Some(LengthSpec::px(20.0)),
                    height: Some(LengthSpec::px(20.0)),
                    flex_shrink: Some(0.0),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = solve_zero(&root, 200.0, 32.0);
    let mut rects = [
        out.rect(2).unwrap(),
        out.rect(3).unwrap(),
        out.rect(4).unwrap(),
    ];
    rects.sort_by(|a, b| a.x.total_cmp(&b.x));
    for r in &rects {
        assert!(r.x >= -0.5, "child escaped left bound: {r:?}");
        assert!(r.x + r.width <= 200.5, "child escaped right bound: {r:?}");
    }
    for pair in rects.windows(2) {
        let gap = pair[1].x - (pair[0].x + pair[0].width);
        assert!(
            gap >= 5.5,
            "expected adjacent gap >= 6px, got {gap} between {:?} and {:?}",
            pair[0],
            pair[1]
        );
    }
}
