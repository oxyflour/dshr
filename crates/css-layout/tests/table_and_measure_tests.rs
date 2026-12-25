use dshr_css_layout::{
    AlignMode, AvailableLimit, CssLayoutStyle, DisplayMode, EdgesSpec, FlexDirectionMode,
    LayoutNodeInput, LayoutSolver, LengthSpec,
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

fn tag_node(
    id: u32,
    tag: &str,
    style: CssLayoutStyle,
    children: Vec<LayoutNodeInput>,
) -> LayoutNodeInput {
    node(
        id,
        CssLayoutStyle {
            tag: Some(tag.into()),
            ..style
        },
        children,
    )
}

fn assert_approx(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= 0.5,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn table_defaults_lay_out_rows_and_hide_colgroup() {
    let table = tag_node(
        1,
        "table",
        CssLayoutStyle::default(),
        vec![
            tag_node(
                2,
                "colgroup",
                CssLayoutStyle::default(),
                vec![leaf(3, CssLayoutStyle::default())],
            ),
            tag_node(
                4,
                "thead",
                CssLayoutStyle::default(),
                vec![tag_node(
                    5,
                    "tr",
                    CssLayoutStyle::default(),
                    vec![
                        tag_node(
                            6,
                            "th",
                            CssLayoutStyle {
                                width: Some(LengthSpec::px(101.0)),
                                height: Some(LengthSpec::px(24.0)),
                                flex_shrink: Some(0.0),
                                ..Default::default()
                            },
                            vec![],
                        ),
                        tag_node(
                            7,
                            "th",
                            CssLayoutStyle {
                                flex_grow: Some(1.0),
                                height: Some(LengthSpec::px(24.0)),
                                ..Default::default()
                            },
                            vec![],
                        ),
                    ],
                )],
            ),
            tag_node(
                8,
                "tbody",
                CssLayoutStyle::default(),
                vec![tag_node(
                    9,
                    "tr",
                    CssLayoutStyle::default(),
                    vec![
                        tag_node(
                            10,
                            "td",
                            CssLayoutStyle {
                                width: Some(LengthSpec::px(101.0)),
                                height: Some(LengthSpec::px(28.0)),
                                flex_shrink: Some(0.0),
                                ..Default::default()
                            },
                            vec![],
                        ),
                        tag_node(
                            11,
                            "td",
                            CssLayoutStyle {
                                flex_grow: Some(1.0),
                                height: Some(LengthSpec::px(28.0)),
                                ..Default::default()
                            },
                            vec![],
                        ),
                    ],
                )],
            ),
        ],
    );

    let out = LayoutSolver::solve(
        &table,
        (
            AvailableLimit::Definite(501.0),
            AvailableLimit::Definite(300.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    assert_approx(out.rect(2).unwrap().height, 0.0);
    assert_approx(out.rect(4).unwrap().y, 0.0);
    assert_approx(out.rect(8).unwrap().y, 24.0);
    assert_approx(out.rect(6).unwrap().width, 101.0);
    assert_approx(out.rect(7).unwrap().width, 400.0);
    assert_approx(out.rect(10).unwrap().width, 101.0);
    assert_approx(out.rect(11).unwrap().x, 101.0);
    assert_approx(out.rect(11).unwrap().width, 400.0);
}

#[test]
fn display_none_takes_zero_space() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Flex),
            flex_direction: Some(FlexDirectionMode::Column),
            width: Some(LengthSpec::px(200.0)),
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
                    display: Some(DisplayMode::None),
                    height: Some(LengthSpec::px(100.0)),
                    ..Default::default()
                },
            ),
            leaf(
                4,
                CssLayoutStyle {
                    height: Some(LengthSpec::px(20.0)),
                    ..Default::default()
                },
            ),
        ],
    );
    let out = LayoutSolver::solve(
        &root,
        (
            AvailableLimit::Definite(200.0),
            AvailableLimit::Definite(200.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    assert_approx(out.rect(3).unwrap().height, 0.0);
    assert_approx(out.rect(4).unwrap().y, 30.0);
    assert_approx(out.root_size().1, 50.0);
}

#[test]
fn display_contents_flattens_children_into_parent_grid() {
    let root = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Grid),
            width: Some(LengthSpec::px(300.0)),
            grid_template_columns: Some("100px 100px 100px".into()),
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
            node(
                3,
                CssLayoutStyle {
                    display: Some(DisplayMode::Contents),
                    ..Default::default()
                },
                vec![
                    leaf(
                        4,
                        CssLayoutStyle {
                            height: Some(LengthSpec::px(30.0)),
                            ..Default::default()
                        },
                    ),
                    leaf(
                        5,
                        CssLayoutStyle {
                            height: Some(LengthSpec::px(30.0)),
                            ..Default::default()
                        },
                    ),
                ],
            ),
        ],
    );
    let out = LayoutSolver::solve(
        &root,
        (
            AvailableLimit::Definite(300.0),
            AvailableLimit::Definite(100.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    assert_eq!(out.flattened_contents(), &[3]);
    assert_approx(out.rect(2).unwrap().x, 0.0);
    assert_approx(out.rect(4).unwrap().x, 100.0);
    assert_approx(out.rect(5).unwrap().x, 200.0);
}

#[test]
fn dynamic_wrapping_measure_fn_grows_container_height() {
    // Simulate a text paragraph with total area 4000 px^2 (200px wide -> 20px, 100px wide -> 40px).
    let make_root = || {
        node(
            1,
            CssLayoutStyle {
                display: Some(DisplayMode::Block),
                padding: Some(EdgesSpec::all(LengthSpec::px(10.0))),
                ..Default::default()
            },
            vec![leaf(
                2,
                CssLayoutStyle {
                    is_leaf: true,
                    ..Default::default()
                },
            )],
        )
    };
    let mut measure = |req: dshr_css_layout::MeasureRequest| {
        if req.node_id != 2 {
            return (0.0, 0.0);
        }
        let avail_w = req.known_width.unwrap_or(match req.available_width {
            AvailableLimit::Definite(v) => v,
            AvailableLimit::MinContent => 100.0,
            AvailableLimit::MaxContent => 400.0,
        });
        let w = avail_w.clamp(1.0, 400.0);
        let lines = (400.0 / w).ceil();
        (w, lines * 20.0)
    };
    let wide = LayoutSolver::solve(
        &make_root(),
        (AvailableLimit::Definite(420.0), AvailableLimit::MaxContent),
        &mut measure,
    );
    assert_approx(wide.rect(2).unwrap().width, 400.0);
    assert_approx(wide.rect(2).unwrap().height, 20.0);
    assert_approx(wide.root_size().1, 40.0);

    let narrow = LayoutSolver::solve(
        &make_root(),
        (AvailableLimit::Definite(220.0), AvailableLimit::MaxContent),
        &mut measure,
    );
    assert_approx(narrow.rect(2).unwrap().width, 200.0);
    assert_approx(narrow.rect(2).unwrap().height, 40.0);
    assert_approx(narrow.root_size().1, 60.0);
}

#[test]
fn deep_nested_block_grid_flex_layout_is_deterministic() {
    let tree = node(
        1,
        CssLayoutStyle {
            display: Some(DisplayMode::Block),
            ..Default::default()
        },
        vec![node(
            2,
            CssLayoutStyle {
                display: Some(DisplayMode::Grid),
                grid_template_columns: Some("180px 1fr".into()),
                grid_template_rows: Some("40px 1fr".into()),
                height: Some(LengthSpec::px(300.0)),
                ..Default::default()
            },
            vec![
                leaf(
                    3,
                    CssLayoutStyle {
                        grid_column: Some("1 / -1".into()),
                        ..Default::default()
                    },
                ),
                leaf(4, CssLayoutStyle::default()),
                node(
                    5,
                    CssLayoutStyle {
                        display: Some(DisplayMode::Flex),
                        flex_direction: Some(FlexDirectionMode::Row),
                        align_items: Some(AlignMode::Center),
                        gap_column: Some(LengthSpec::px(8.0)),
                        padding: Some(EdgesSpec::axes(LengthSpec::px(0.0), LengthSpec::px(12.0))),
                        ..Default::default()
                    },
                    vec![
                        leaf(
                            6,
                            CssLayoutStyle {
                                width: Some(LengthSpec::calc(1.0, -40.0)),
                                height: Some(LengthSpec::px(24.0)),
                                ..Default::default()
                            },
                        ),
                        leaf(
                            7,
                            CssLayoutStyle {
                                width: Some(LengthSpec::px(32.0)),
                                height: Some(LengthSpec::px(24.0)),
                                flex_shrink: Some(0.0),
                                ..Default::default()
                            },
                        ),
                    ],
                ),
            ],
        )],
    );
    let a = LayoutSolver::solve(
        &tree,
        (
            AvailableLimit::Definite(780.0),
            AvailableLimit::Definite(400.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    let b = LayoutSolver::solve(
        &tree,
        (
            AvailableLimit::Definite(780.0),
            AvailableLimit::Definite(400.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    for id in 1..=7 {
        assert_eq!(a.rect(id), b.rect(id), "mismatch on node {id}");
    }
    // Check absolute coordinates of flex children inside grid cell (x=180, y=40, pad_left=12).
    assert_approx(a.rect(5).unwrap().abs_x, 180.0);
    assert_approx(a.rect(5).unwrap().abs_y, 40.0);
    assert_approx(a.rect(6).unwrap().abs_x, 192.0);
    assert_approx(a.rect(6).unwrap().width, 536.0);
    assert_approx(a.rect(7).unwrap().abs_x, 736.0);
}

#[test]
fn css_layout_style_json_roundtrip_matches_js_protocol() {
    let raw = serde_json::json!({
        "tag": "div",
        "display": "grid",
        "boxSizing": "border-box",
        "overflowY": "scroll",
        "order": 2,
        "width": { "kind": "calc", "percent": 1.0, "px": -24.0 },
        "height": { "kind": "percent", "value": 1.0 },
        "gapRow": { "kind": "px", "value": 8.0 },
        "gapColumn": { "kind": "px", "value": 12.0 },
        "gridTemplateColumns": "212px 1fr",
        "gridTemplateRows": "48px 1fr",
        "gridTemplateAreas": "\"title header\" \"nav body\"",
        "gridArea": "body",
        "gridColumn": "1 / 3",
        "gridRow": "2",
        "aspectRatio": 1.5
    });
    let parsed: CssLayoutStyle = serde_json::from_value(raw).expect("deserialize CssLayoutStyle");
    assert_eq!(parsed.display, Some(DisplayMode::Grid));
    assert_eq!(parsed.order, 2);
    assert_eq!(parsed.width, Some(LengthSpec::calc(1.0, -24.0)));
    let encoded = serde_json::to_value(&parsed).expect("serialize CssLayoutStyle");
    let reparsed: CssLayoutStyle = serde_json::from_value(encoded).expect("re-deserialize");
    assert_eq!(parsed, reparsed);
}

#[test]
fn list_tags_ul_ol_li_default_to_full_width_block_stack() {
    let root = tag_node(
        1,
        "ul",
        CssLayoutStyle::default(),
        vec![
            tag_node(
                2,
                "li",
                CssLayoutStyle {
                    height: Some(LengthSpec::px(22.0)),
                    ..Default::default()
                },
                vec![],
            ),
            tag_node(
                3,
                "ol",
                CssLayoutStyle::default(),
                vec![tag_node(
                    4,
                    "li",
                    CssLayoutStyle {
                        height: Some(LengthSpec::px(18.0)),
                        ..Default::default()
                    },
                    vec![],
                )],
            ),
        ],
    );
    let out = LayoutSolver::solve(
        &root,
        (
            AvailableLimit::Definite(320.0),
            AvailableLimit::Definite(200.0),
        ),
        &mut |_| (0.0, 0.0),
    );
    assert_approx(out.rect(2).unwrap().width, 320.0);
    assert_approx(out.rect(2).unwrap().y, 0.0);
    assert_approx(out.rect(3).unwrap().y, 22.0);
    assert_approx(out.rect(4).unwrap().width, 320.0);
    assert_approx(out.root_size().1, 40.0);
}
