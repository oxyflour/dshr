#[cfg(feature = "render-probe")]
use std::path::Path;
use std::{
    cell::{Cell, RefCell},
    fs, io,
    path::PathBuf,
};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Size, Window,
};
use serde::Serialize;

use super::react_host::Node;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoxRect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl BoxRect {
    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        let round = |value: f32| (value * 100.).round() / 100.;
        Self {
            x: round(f32::from(bounds.origin.x)),
            y: round(f32::from(bounds.origin.y)),
            width: round(f32::from(bounds.size.width).max(0.)),
            height: round(f32::from(bounds.size.height).max(0.)),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Viewport {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) scale: f32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoxSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) namespace: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) node_id: Option<u32>,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) scrollable_child: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flex_parent_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flex_row_gap: Option<f32>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CapturedBox {
    pub(super) key: String,
    pub(super) role: &'static str,
    pub(super) label: String,
    pub(super) rect: BoxRect,
    pub(super) clipped_rect: BoxRect,
    pub(super) visible: bool,
    pub(super) interactive: bool,
    pub(super) z_layer: &'static str,
    pub(super) source: BoxSource,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BboxSnapshot {
    pub(super) schema_version: u32,
    pub(super) engine: &'static str,
    pub(super) case: String,
    pub(super) viewport: Viewport,
    pub(super) boxes: Vec<CapturedBox>,
}

thread_local! {
    static CAPTURE: RefCell<Option<Vec<CapturedBox>>> = const { RefCell::new(None) };
    static LAYER_DEPTH: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    static SCROLLABLE_DEPTH: Cell<u32> = const { Cell::new(0) };
    static TAB_DEPTH: Cell<u32> = const { Cell::new(0) };
    static PENDING_FLEX_ROW_ITEM: Cell<Option<(u32, f32)>> = const { Cell::new(None) };
}

pub(super) fn set_pending_flex_row_item(item: Option<(u32, f32)>) {
    PENDING_FLEX_ROW_ITEM.with(|cell| cell.set(item));
}

pub(super) fn take_pending_flex_row_item() -> Option<(u32, f32)> {
    PENDING_FLEX_ROW_ITEM.with(|cell| cell.take())
}

pub(super) struct ScrollableGuard;

impl Drop for ScrollableGuard {
    fn drop(&mut self) {
        SCROLLABLE_DEPTH.with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

pub(super) fn enter_scrollable() -> ScrollableGuard {
    SCROLLABLE_DEPTH.with(|cell| cell.set(cell.get() + 1));
    ScrollableGuard
}

pub(super) fn in_scrollable() -> bool {
    SCROLLABLE_DEPTH.with(|cell| cell.get() > 0)
}

pub(super) struct TabGuard;

impl Drop for TabGuard {
    fn drop(&mut self) {
        TAB_DEPTH.with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

pub(super) fn enter_tab() -> TabGuard {
    TAB_DEPTH.with(|cell| cell.set(cell.get() + 1));
    TabGuard
}

pub(super) fn in_tab() -> bool {
    TAB_DEPTH.with(|cell| cell.get() > 0)
}

pub(super) struct LayerGuard {
    layer: &'static str,
}

impl Drop for LayerGuard {
    fn drop(&mut self) {
        LAYER_DEPTH.with(|cell| {
            let (mut popup, mut dialog) = cell.get();
            match self.layer {
                "popup" => popup = popup.saturating_sub(1),
                "dialog" => dialog = dialog.saturating_sub(1),
                _ => {}
            }
            cell.set((popup, dialog));
        });
    }
}

pub(super) fn enter_layer(layer: &'static str) -> Option<LayerGuard> {
    if !matches!(layer, "popup" | "dialog") {
        return None;
    }
    LAYER_DEPTH.with(|cell| {
        let (mut popup, mut dialog) = cell.get();
        match layer {
            "popup" => popup += 1,
            "dialog" => dialog += 1,
            _ => {}
        }
        cell.set((popup, dialog));
    });
    Some(LayerGuard { layer })
}

pub(super) fn effective_layer(own: &'static str) -> &'static str {
    if own == "dialog" {
        return "dialog";
    }
    LAYER_DEPTH.with(|cell| {
        let (popup, dialog) = cell.get();
        if dialog > 0 {
            "dialog"
        } else if own == "popup" || popup > 0 {
            "popup"
        } else {
            "base"
        }
    })
}

pub(super) fn is_active() -> bool {
    CAPTURE.with(|cell| cell.borrow().is_some())
}

pub(super) fn begin_capture() {
    LAYER_DEPTH.with(|cell| cell.set((0, 0)));
    SCROLLABLE_DEPTH.with(|cell| cell.set(0));
    TAB_DEPTH.with(|cell| cell.set(0));
    PENDING_FLEX_ROW_ITEM.with(|cell| cell.set(None));
    CAPTURE.with(|cell| {
        *cell.borrow_mut() = Some(Vec::new());
    });
}

pub(super) fn finish_capture(
    case_id: &str,
    viewport_size: Size<Pixels>,
    scale: f32,
) -> BboxSnapshot {
    let boxes = CAPTURE
        .with(|cell| cell.borrow_mut().take())
        .unwrap_or_default();
    BboxSnapshot {
        schema_version: 1,
        engine: "native",
        case: case_id.to_owned(),
        viewport: Viewport {
            width: f32::from(viewport_size.width),
            height: f32::from(viewport_size.height),
            scale,
        },
        boxes,
    }
}

struct BoxMeta {
    key: String,
    role: &'static str,
    label: String,
    interactive: bool,
    z_layer: &'static str,
    source: BoxSource,
}

struct BboxProbe {
    child: AnyElement,
    meta: BoxMeta,
}

impl Element for BboxProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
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
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let clip = window.content_mask().bounds;
        let clipped = bounds.intersect(&clip);
        let rect = BoxRect::from_bounds(bounds);
        let clipped_rect = BoxRect::from_bounds(clipped);
        let visible = rect.width > 0.5 && rect.height > 0.5;
        CAPTURE.with(|cell| {
            if let Some(list) = cell.borrow_mut().as_mut() {
                list.push(CapturedBox {
                    key: self.meta.key.clone(),
                    role: self.meta.role,
                    label: self.meta.label.clone(),
                    rect,
                    clipped_rect,
                    visible,
                    interactive: self.meta.interactive,
                    z_layer: self.meta.z_layer,
                    source: self.meta.source.clone(),
                });
            }
        });
        self.child.paint(window, cx);
    }
}

impl IntoElement for BboxProbe {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

pub(super) fn wrap(
    element: impl IntoElement,
    key: impl Into<String>,
    role: &'static str,
    label: impl Into<String>,
    interactive: bool,
    z_layer: &'static str,
) -> AnyElement {
    let any = element.into_any_element();
    if !is_active() {
        return any;
    }
    BboxProbe {
        child: any,
        meta: BoxMeta {
            key: key.into(),
            role,
            label: label.into(),
            interactive,
            z_layer,
            source: BoxSource {
                namespace: None,
                node_id: None,
                scrollable_child: false,
                flex_parent_id: None,
                flex_row_gap: None,
            },
        },
    }
    .into_any_element()
}

pub(super) fn wrap_hosted(
    namespace: &'static str,
    node: &Node,
    element: AnyElement,
    flex_row_item: Option<(u32, f32)>,
) -> AnyElement {
    if !is_active() {
        return element;
    }
    let flex_parent_id = flex_row_item.map(|(pid, _)| pid);
    let flex_row_gap = flex_row_item.map(|(_, gap)| gap);
    if let Some(meta) = node.bbox_meta(namespace) {
        return BboxProbe {
            child: element,
            meta: BoxMeta {
                key: meta.key,
                role: meta.role,
                label: meta.label,
                interactive: meta.interactive,
                z_layer: meta.z_layer,
                source: BoxSource {
                    namespace: Some(namespace),
                    node_id: Some(node.id),
                    scrollable_child: meta.scrollable_child,
                    flex_parent_id,
                    flex_row_gap,
                },
            },
        }
        .into_any_element();
    }
    if let Some((pid, gap)) = flex_row_item {
        let label: String = node
            .collect_text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(48)
            .collect();
        return BboxProbe {
            child: element,
            meta: BoxMeta {
                key: format!("flex-item:{namespace}:{pid}:{}", node.id),
                role: "flex-item",
                label,
                interactive: false,
                z_layer: effective_layer("base"),
                source: BoxSource {
                    namespace: Some(namespace),
                    node_id: Some(node.id),
                    scrollable_child: in_scrollable(),
                    flex_parent_id: Some(pid),
                    flex_row_gap: Some(gap),
                },
            },
        }
        .into_any_element();
    }
    element
}

pub(super) struct HostedBboxMeta {
    pub(super) key: String,
    pub(super) role: &'static str,
    pub(super) label: String,
    pub(super) interactive: bool,
    pub(super) z_layer: &'static str,
    pub(super) scrollable_child: bool,
}

#[cfg(feature = "render-probe")]
pub(super) fn write_snapshot_atomic(
    output_dir: &Path,
    snapshot: &BboxSnapshot,
) -> io::Result<PathBuf> {
    fs::create_dir_all(output_dir)?;
    let target = output_dir.join(format!("native-{}-bounds.json", snapshot.case));
    let staged = output_dir.join(format!("native-{}-bounds.json.tmp", snapshot.case));
    fs::write(
        &staged,
        serde_json::to_vec_pretty(snapshot).map_err(io::Error::other)?,
    )?;
    fs::rename(&staged, &target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::super::{Conversation, TurnUpdate, react_host::hidden_window_size};
    use super::*;
    use gpui::{AppContext, Entity, WindowBounds, WindowOptions, point, px, size};
    use std::path::Path;

    #[test]
    fn bbox_probe_serializes_snapshot_and_clips_bounds() -> io::Result<()> {
        assert!(!is_active());
        begin_capture();
        assert!(is_active());
        CAPTURE.with(|cell| {
            let bounds = Bounds::new(point(px(1240.0), px(700.0)), size(px(80.0), px(32.0)));
            let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(820.0)));
            let clipped = bounds.intersect(&viewport);
            cell.borrow_mut().as_mut().unwrap().push(CapturedBox {
                key: "control:composer.send".into(),
                role: "button",
                label: "发送 · Enter".into(),
                rect: BoxRect::from_bounds(bounds),
                clipped_rect: BoxRect::from_bounds(clipped),
                visible: true,
                interactive: true,
                z_layer: "base",
                source: BoxSource {
                    namespace: None,
                    node_id: None,
                    scrollable_child: false,
                    flex_parent_id: None,
                    flex_row_gap: None,
                },
            });
        });
        let snapshot = finish_capture("unit", size(px(1280.), px(820.)), 1.0);
        assert!(!is_active());
        let json = serde_json::to_value(&snapshot).map_err(io::Error::other)?;
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(json["engine"], "native");
        assert_eq!(json["case"], "unit");
        assert_eq!(json["boxes"][0]["key"], "control:composer.send");
        assert_eq!(json["boxes"][0]["clippedRect"]["width"], 40.0);
        Ok(())
    }

    fn capture_window_snapshot(
        handle: gpui::AnyWindowHandle,
        view: &Entity<Conversation>,
        case_id: &str,
        out_dir: &Path,
        cx: &mut App,
    ) -> io::Result<BboxSnapshot> {
        view.update(cx, |_, cx| cx.notify());
        begin_capture();
        let (viewport, scale) = handle
            .update(cx, |_, window, app| {
                window.draw(app).clear();
                (window.viewport_size(), window.scale_factor())
            })
            .map_err(io::Error::other)?;
        let snapshot = finish_capture(case_id, viewport, scale);
        let path = out_dir.join(format!("native-{case_id}.json"));
        fs::write(
            &path,
            serde_json::to_vec_pretty(&snapshot).map_err(io::Error::other)?,
        )?;
        Ok(snapshot)
    }

    fn capture_window_case(
        handle: gpui::AnyWindowHandle,
        view: &Entity<Conversation>,
        case_id: &str,
        out_dir: &Path,
        cx: &mut App,
    ) -> io::Result<BboxSnapshot> {
        let snapshot = capture_window_snapshot(handle, view, case_id, out_dir, cx)?;

        let by_key = |k: &str| snapshot.boxes.iter().find(|b| b.key == k && b.visible);
        let window_box =
            by_key("region:window").ok_or_else(|| io::Error::other("missing region:window"))?;
        let sidebar =
            by_key("region:sidebar").ok_or_else(|| io::Error::other("missing region:sidebar"))?;
        let main = by_key("region:main").ok_or_else(|| io::Error::other("missing region:main"))?;
        let composer =
            by_key("region:composer").ok_or_else(|| io::Error::other("missing region:composer"))?;
        assert!(window_box.rect.width > 0. && window_box.rect.height > 0.);
        assert!(sidebar.rect.width > 0. && sidebar.rect.height > 0.);
        assert!(main.rect.width > 0. && main.rect.height > 0.);
        assert!(composer.rect.width > 0. && composer.rect.height > 0.);
        assert!(
            sidebar.rect.x + sidebar.rect.width <= main.rect.x + 1.0,
            "sidebar {sidebar:?} overlaps main {main:?}"
        );
        Ok(snapshot)
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn composer_width_and_settings_dialog_bbox_match_layout_contract() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
        .with_assets(crate::DesktopAssets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(820.)));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(520.), px(600.))),
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some("DeepSeek Harness".into()),
                            appears_transparent: true,
                            ..Default::default()
                        }),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            let mut conv = Conversation::with_location(
                                Ok(home.clone()),
                                Ok(workspace.clone()),
                                cx,
                            );
                            conv.main_window = Some(window.window_handle());
                            conv
                        })
                    },
                )
                .expect("open hidden main GPUI window");
            let handle: gpui::AnyWindowHandle = window.into();
            let view = window.entity(app).expect("conversation entity");
            app.spawn(async move |cx| {
                let result: io::Result<()> = async {
                    let resize = handle
                        .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                        .map_err(io::Error::other)?;
                    resize()?;

                    fn find_box<'a>(snap: &'a BboxSnapshot, key: &str) -> Option<&'a CapturedBox> {
                        snap.boxes.iter().find(|b| b.visible && b.key == key)
                    }
                    let check = |ok: bool, msg: String| {
                        if ok {
                            Ok(())
                        } else {
                            Err(io::Error::other(msg))
                        }
                    };

                    let mut expanded_snap = None;
                    for _ in 0..250 {
                        let s = cx
                            .update(|app| {
                                capture_window_snapshot(
                                    handle,
                                    &view,
                                    "layout-contract-expanded",
                                    &out_dir,
                                    app,
                                )
                            })
                            .map_err(io::Error::other)??;
                        if find_box(&s, "region:composer.card").is_some()
                            && find_box(&s, "region:sidebar").is_some()
                        {
                            expanded_snap = Some(s);
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(20))
                            .await;
                    }
                    let expanded = expanded_snap.ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "expanded composer.card did not render in hidden GPUI window",
                        )
                    })?;
                    let exp_win = find_box(&expanded, "region:window")
                        .ok_or_else(|| io::Error::other("missing region:window (expanded)"))?;
                    let exp_sidebar = find_box(&expanded, "region:sidebar")
                        .ok_or_else(|| io::Error::other("missing region:sidebar (expanded)"))?;
                    let exp_card = find_box(&expanded, "region:composer.card")
                        .ok_or_else(|| io::Error::other("missing region:composer.card (expanded)"))?;
                    let center_w = exp_win.rect.width - exp_sidebar.rect.width;
                    let expected_expanded = (center_w * 0.64).clamp(680.0, 880.0) + 32.0;
                    check(
                        (exp_card.rect.width - expected_expanded).abs() <= 2.0,
                        format!(
                            "expanded composer.card width {:.2} != expected {:.2} (center_w={:.2})",
                            exp_card.rect.width, expected_expanded, center_w
                        ),
                    )?;
                    let exp_card_cx = exp_card.rect.x + exp_card.rect.width * 0.5;
                    let exp_col_cx = exp_sidebar.rect.width + center_w * 0.5;
                    check(
                        (exp_card_cx - exp_col_cx).abs() <= 2.0,
                        format!(
                            "expanded composer.card center x {:.2} != column center x {:.2}",
                            exp_card_cx, exp_col_cx
                        ),
                    )?;

                    cx.update(|app| {
                        view.update(app, |conv, cx| {
                            conv.set_left_sidebar_collapsed(true, cx);
                        });
                    })
                    .map_err(io::Error::other)?;

                    let mut collapsed_snap = None;
                    for _ in 0..250 {
                        let s = cx
                            .update(|app| {
                                capture_window_snapshot(
                                    handle,
                                    &view,
                                    "layout-contract-collapsed",
                                    &out_dir,
                                    app,
                                )
                            })
                            .map_err(io::Error::other)??;
                        if find_box(&s, "region:sidebar").is_none()
                            && find_box(&s, "region:composer.card")
                                .is_some_and(|card| card.rect.width > expected_expanded + 20.0)
                        {
                            collapsed_snap = Some(s);
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(20))
                            .await;
                    }
                    let collapsed = collapsed_snap.ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "collapsed composer.card did not expand in hidden GPUI window",
                        )
                    })?;
                    let col_win = find_box(&collapsed, "region:window")
                        .ok_or_else(|| io::Error::other("missing region:window (collapsed)"))?;
                    let col_card = find_box(&collapsed, "region:composer.card")
                        .ok_or_else(|| io::Error::other("missing region:composer.card (collapsed)"))?;
                    let expected_collapsed = (col_win.rect.width * 0.64).clamp(680.0, 880.0) + 32.0;
                    check(
                        (col_card.rect.width - expected_collapsed).abs() <= 2.0,
                        format!(
                            "collapsed composer.card width {:.2} != expected {:.2} (window_w={:.2})",
                            col_card.rect.width, expected_collapsed, col_win.rect.width
                        ),
                    )?;
                    let col_card_cx = col_card.rect.x + col_card.rect.width * 0.5;
                    let col_win_cx = col_win.rect.width * 0.5;
                    check(
                        (col_card_cx - col_win_cx).abs() <= 2.0,
                        format!(
                            "collapsed composer.card center x {:.2} != window center x {:.2}",
                            col_card_cx, col_win_cx
                        ),
                    )?;

                    cx.update(|app| {
                        view.update(app, |conv, cx| {
                            conv.open_hosted_desktop_settings(cx);
                            cx.notify();
                        });
                    })
                    .map_err(io::Error::other)?;

                    let mut settings_snap = None;
                    for _ in 0..250 {
                        let s = cx
                            .update(|app| {
                                capture_window_snapshot(
                                    handle,
                                    &view,
                                    "layout-contract-settings",
                                    &out_dir,
                                    app,
                                )
                            })
                            .map_err(io::Error::other)??;
                        if find_box(&s, "dialog:settings")
                            .is_some_and(|d| d.rect.width >= 200.0 && d.rect.height >= 200.0)
                        {
                            settings_snap = Some(s);
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(20))
                            .await;
                    }
                    let settings = settings_snap.ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "dialog:settings did not render in hidden GPUI window",
                        )
                    })?;
                    let set_win = find_box(&settings, "region:window")
                        .ok_or_else(|| io::Error::other("missing region:window (settings)"))?;
                    let dlg = find_box(&settings, "dialog:settings")
                        .ok_or_else(|| io::Error::other("missing dialog:settings"))?;
                    let top = dlg.rect.y;
                    let bottom = set_win.rect.height - (dlg.rect.y + dlg.rect.height);
                    check(
                        (top - bottom).abs() <= 3.0,
                        format!(
                            "dialog:settings not vertically centered in window: top={top:.2} bottom={bottom:.2} dlg={:?} win={:?}",
                            dlg.rect, set_win.rect
                        ),
                    )?;
                    let left = dlg.rect.x;
                    let right = set_win.rect.width - (dlg.rect.x + dlg.rect.width);
                    check(
                        (left - right).abs() <= 3.0,
                        format!(
                            "dialog:settings not horizontally centered in window: left={left:.2} right={right:.2} dlg={:?} win={:?}",
                            dlg.rect, set_win.rect
                        ),
                    )?;
                    check(
                        (dlg.clipped_rect.width - dlg.rect.width).abs() <= 1.0
                            && (dlg.clipped_rect.height - dlg.rect.height).abs() <= 1.0,
                        format!(
                            "dialog:settings clipped within window: rect={:?} clipped={:?}",
                            dlg.rect, dlg.clipped_rect
                        ),
                    )?;
                    Ok(())
                }
                .await;
                let _ = send.send(result);
                let _ = cx.update(|app| app.quit());
            })
            .detach();
        });
        received.recv().map_err(io::Error::other)?
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn whole_window_bbox_snapshot() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
        .with_assets(crate::DesktopAssets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(820.)));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(520.), px(600.))),
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some("DeepSeek Harness".into()),
                            appears_transparent: true,
                            ..Default::default()
                        }),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            let mut conv = Conversation::with_location(
                                Ok(home.clone()),
                                Ok(workspace.clone()),
                                cx,
                            );
                            conv.main_window = Some(window.window_handle());
                            conv
                        })
                    },
                )
                .expect("open hidden main GPUI window");
            let handle: gpui::AnyWindowHandle = window.into();
            let view = window.entity(app).expect("conversation entity");
            app.spawn(async move |cx| {
                let result: io::Result<()> = async {
                    let resize = handle
                        .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                        .map_err(io::Error::other)?;
                    resize()?;

                    let snap_01 = cx
                        .update(|app| capture_window_case(handle, &view, "01", &out_dir, app))
                        .map_err(io::Error::other)??;
                    eprintln!(
                        "Captured native-01.json: {} boxes (viewport={}x{})",
                        snap_01.boxes.len(),
                        snap_01.viewport.width,
                        snap_01.viewport.height
                    );

                    // Transition to an active multi-turn transcript session for case 04.
                    cx.update(|app| {
                        view.update(app, |conv, cx| {
                            conv.turn_started = true;
                            conv.apply(
                                TurnUpdate::Activity(serde_json::json!({
                                    "type": "user/message",
                                    "seq": 1,
                                    "data": { "turn": 1, "message": { "content": [{ "type": "text", "text": "Hello DSHR" }] } }
                                })),
                                cx,
                            );
                            conv.apply(
                                TurnUpdate::Activity(serde_json::json!({
                                    "type": "assistant/message",
                                    "seq": 2,
                                    "data": { "turn": 1, "step": 1, "message": { "content": [{ "type": "text", "text": "保存并验证会话历史。3" }] } }
                                })),
                                cx,
                            );
                        });
                    })
                    .map_err(io::Error::other)?;

                    let snap_04 = cx
                        .update(|app| capture_window_case(handle, &view, "04", &out_dir, app))
                        .map_err(io::Error::other)??;
                    assert!(
                        snap_04.boxes.iter().any(|b| b.key == "region:transcript" && b.visible),
                        "case 04 missing region:transcript"
                    );
                    eprintln!(
                        "Captured native-04.json: {} boxes (viewport={}x{})",
                        snap_04.boxes.len(),
                        snap_04.viewport.width,
                        snap_04.viewport.height
                    );
                    Ok(())
                }
                .await;
                let _ = send.send(result);
                let _ = cx.update(|app| app.quit());
            })
            .detach();
        });
        received.recv().map_err(io::Error::other)?
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn approval_card_layout_stays_within_composer_bounds_without_overlap() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
        .with_assets(crate::DesktopAssets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(820.)));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        window_min_size: Some(size(px(520.), px(600.))),
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some("DeepSeek Harness".into()),
                            appears_transparent: true,
                            ..Default::default()
                        }),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            let mut conv = Conversation::with_location(
                                Ok(home.clone()),
                                Ok(workspace.clone()),
                                cx,
                            );
                            conv.main_window = Some(window.window_handle());
                            conv
                        })
                    },
                )
                .expect("open hidden main GPUI window");
            let handle: gpui::AnyWindowHandle = window.into();
            let view = window.entity(app).expect("conversation entity");
            app.spawn(async move |cx| {
                let result: io::Result<()> = async {
                    let resize = handle
                        .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                        .map_err(io::Error::other)?;
                    resize()?;

                    let (reply_tx, _reply_rx) = std::sync::mpsc::channel();
                    cx.update(|app| {
                        view.update(app, |conv, cx| {
                            conv.turn_started = true;
                            conv.cancellation = Some(dshr_agent_core::Cancellation::default());
                            conv.ui_preferences.approval_client = true;
                            conv.approval = Some(super::super::ApprovalPrompt {
                                id: "approval-repro-1".into(),
                                tool: "pwsh".into(),
                                call_id: "call-1".into(),
                                path: workspace.clone(),
                                justification: "Inspect files in workspace".into(),
                                command: Some(
                                    "Get-ChildItem -Force | Select-Object Mode,Length,LastWriteTime,Name | Format-Table -AutoSize; Write-Host \"---\";\nGet-ChildItem -Recurse -File -Force -ErrorAction SilentlyContinue | Where-Object { $_.FullName -notmatch '\\\\(node_modules|\\.git)\\\\' } |\nSort-Object LastWriteTime -Descending | Select-Object -First 40 FullName,Length,LastWriteTime | Format-Table -AutoSize"
                                        .into(),
                                ),
                                mode: "danger-full-access",
                                reply: reply_tx,
                            });
                            conv.apply(
                                TurnUpdate::Activity(serde_json::json!({
                                    "type": "user/message",
                                    "seq": 1,
                                    "data": { "turn": 1, "message": { "content": [{ "type": "text", "text": "看看代码" }] } }
                                })),
                                cx,
                            );
                            cx.notify();
                        });
                    })
                    .map_err(io::Error::other)?;

                    let mut snap = None;
                    for _ in 0..250 {
                        let s = cx
                            .update(|app| {
                                capture_window_case(
                                    handle,
                                    &view,
                                    "approval-overflow",
                                    &out_dir,
                                    app,
                                )
                            })
                            .map_err(io::Error::other)??;
                        let has_reject = s.boxes.iter().any(|b| b.role == "button" && b.label == "拒绝");
                        if has_reject {
                            snap = Some(s);
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(20))
                            .await;
                    }
                    let snap = snap.ok_or_else(|| {
                        io::Error::new(io::ErrorKind::TimedOut, "approval card did not render in hidden GPUI window")
                    })?;

                    let composer = snap
                        .boxes
                        .iter()
                        .find(|b| b.key == "region:composer")
                        .ok_or_else(|| io::Error::other("missing region:composer"))?;
                    eprintln!("viewport: {}x{}", snap.viewport.width, snap.viewport.height);
                    eprintln!("composer: {:?}", composer.rect);
                    for b in snap
                        .boxes
                        .iter()
                        .filter(|b| b.key.starts_with("react-approval:") || b.label == "拒绝" || b.label == "允许一次")
                    {
                        eprintln!(
                            "  key={} role={} label={:?} rect=({:.1},{:.1},{:.1}x{:.1}) clipped=({:.1},{:.1},{:.1}x{:.1})",
                            b.key,
                            b.role,
                            b.label,
                            b.rect.x,
                            b.rect.y,
                            b.rect.width,
                            b.rect.height,
                            b.clipped_rect.x,
                            b.clipped_rect.y,
                            b.clipped_rect.width,
                            b.clipped_rect.height
                        );
                    }

                    // Card root is the innermost react-approval container containing 等待审批 and danger-full-access.
                    let card = snap
                        .boxes
                        .iter()
                        .filter(|b| b.key.starts_with("react-approval:") && b.label.contains("等待审批") && b.label.contains("danger-full-access"))
                        .last()
                        .ok_or_else(|| io::Error::other("missing approval card box"))?;
                    let body = snap
                        .boxes
                        .iter()
                        .find(|b| b.key.starts_with("react-approval:") && b.label == "审批详情")
                        .ok_or_else(|| io::Error::other("missing approval body box"))?;
                    let headline = snap
                        .boxes
                        .iter()
                        .filter(|b| b.key.starts_with("react-approval:") && b.label.starts_with("danger-full-access"))
                        .last()
                        .ok_or_else(|| io::Error::other("missing approval headline box"))?;
                    let command = snap
                        .boxes
                        .iter()
                        .filter(|b| b.key.starts_with("react-approval:") && b.label.starts_with("Get-ChildItem"))
                        .last()
                        .ok_or_else(|| io::Error::other("missing approval command box"))?;
                    let reject = snap
                        .boxes
                        .iter()
                        .find(|b| b.role == "button" && b.label == "拒绝")
                        .ok_or_else(|| io::Error::other("missing 拒绝 button"))?;
                    let allow = snap
                        .boxes
                        .iter()
                        .find(|b| b.role == "button" && b.label == "允许一次")
                        .ok_or_else(|| io::Error::other("missing 允许一次 button"))?;

                    let check = |ok: bool, msg: String| {
                        if ok {
                            Ok(())
                        } else {
                            Err(io::Error::other(msg))
                        }
                    };
                    let composer_card = snap
                        .boxes
                        .iter()
                        .find(|b| b.key == "region:composer.card")
                        .unwrap_or(composer);
                    check(
                        (card.rect.width - composer_card.rect.width).abs() <= 2.0,
                        format!(
                            "card width {:.1} != composer card width {:.1}",
                            card.rect.width, composer_card.rect.width
                        ),
                    )?;
                    check(
                        card.rect.x >= composer.rect.x - 2.0
                            && card.rect.x + card.rect.width
                                <= composer.rect.x + composer.rect.width + 2.0,
                        format!("card {:?} overflows composer {:?}", card.rect, composer.rect),
                    )?;
                    check(
                        headline.rect.width >= 200.0 && headline.rect.height <= 96.0,
                        format!(
                            "headline collapsed/wrapped abnormally: {:?}",
                            headline.rect
                        ),
                    )?;
                    check(
                        command.rect.x + command.rect.width <= card.rect.x + card.rect.width + 1.0,
                        format!("command {:?} overflows card {:?}", command.rect, card.rect),
                    )?;
                    check(
                        headline.rect.y + headline.rect.height <= command.rect.y + 1.0,
                        format!(
                            "headline {:?} overlaps command {:?}",
                            headline.rect, command.rect
                        ),
                    )?;
                    for btn in [reject, allow] {
                        check(
                            btn.rect.x + btn.rect.width <= card.rect.x + card.rect.width + 1.0,
                            format!(
                                "button {} {:?} overflows card {:?}",
                                btn.label, btn.rect, card.rect
                            ),
                        )?;
                        check(
                            btn.clipped_rect.width >= btn.rect.width - 1.0,
                            format!(
                                "button {} clipped: rect={:?} clipped={:?}",
                                btn.label, btn.rect, btn.clipped_rect
                            ),
                        )?;
                        check(
                            body.rect.y + body.rect.height <= btn.rect.y + 1.0,
                            format!(
                                "body {:?} overlaps action button {} {:?}",
                                body.rect, btn.label, btn.rect
                            ),
                        )?;
                    }
                    Ok(())
                }
                .await;
                let _ = send.send(result);
                let _ = cx.update(|app| app.quit());
            })
            .detach();
        });
        received.recv().map_err(io::Error::other)?
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn permission_risk_confirmation_modal_layout_in_window() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(crate::DesktopAssets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(860.)));
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            window_min_size: Some(size(px(520.), px(600.))),
                            titlebar: Some(gpui::TitlebarOptions {
                                title: Some("DeepSeek Harness".into()),
                                appears_transparent: true,
                                ..Default::default()
                            }),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |window, cx| {
                            cx.new(|cx| {
                                let mut conv = Conversation::with_location(
                                    Ok(home.clone()),
                                    Ok(workspace.clone()),
                                    cx,
                                );
                                conv.load_default_permission();
                                conv.main_window = Some(window.window_handle());
                                conv
                            })
                        },
                    )
                    .expect("open hidden main GPUI window");
                let handle: gpui::AnyWindowHandle = window.into();
                let view = window.entity(app).expect("conversation entity");
                app.spawn(async move |cx| {
                    let result: io::Result<()> = async {
                        let resize = handle
                            .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                            .map_err(io::Error::other)?;
                        resize()?;

                        // 1. Wait for live permission trigger ("工作区内修改") from embedded React input client.
                        let mut trigger_id = None;
                        for _ in 0..300 {
                            let found = cx
                                .update(|app| {
                                    view.update(app, |_, cx| cx.notify());
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    view.read(app).find_permission_control_button("工作区内修改")
                                })
                                .map_err(io::Error::other)?;
                            if found.is_some() {
                                trigger_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let trigger_id = trigger_id.ok_or_else(|| {
                            let status = cx
                                .update(|app| view.read(app).permission_debug_status())
                                .unwrap_or_default();
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!("permission trigger did not render in hidden GPUI window: {status}"),
                            )
                        })?;

                        // 2. Click permission trigger to open popup, then find "完全权限".
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(trigger_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut full_access_id = None;
                        for _ in 0..250 {
                            let found = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    view.read(app).find_permission_control_button("完全权限")
                                })
                                .map_err(io::Error::other)?;
                            if found.is_some() {
                                full_access_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let full_access_id = full_access_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "完全权限 option did not render in permission popup",
                            )
                        })?;
                        let popup_has_shadow = cx
                            .update(|app| view.read(app).permission_popup_has_shadow())
                            .map_err(io::Error::other)?;
                        if !popup_has_shadow {
                            return Err(io::Error::other(
                                "permission dropdown portal missing prominent elevation shadow",
                            ));
                        }

                        // 3. Click "完全权限" and wait for RiskConfirmation modal dialog to render.
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(full_access_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut snap = None;
                        for _ in 0..250 {
                            let (visible, s) = cx
                                .update(|app| -> io::Result<_> {
                                    let visible =
                                        view.read(app).input_control_dialog_visible();
                                    let s = capture_window_case(
                                        handle,
                                        &view,
                                        "permission-risk-modal",
                                        &out_dir,
                                        app,
                                    )?;
                                    Ok((visible, s))
                                })
                                .map_err(io::Error::other)??;
                            let has_confirm = s
                                .boxes
                                .iter()
                                .any(|b| b.role == "button" && b.label == "启用完全权限");
                            let has_title = s
                                .boxes
                                .iter()
                                .any(|b| b.label.contains("确认启用完全权限？"));
                            if visible && has_confirm && has_title {
                                snap = Some(s);
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let snap = snap.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "RiskConfirmation modal did not render in hidden GPUI window",
                            )
                        })?;

                        eprintln!(
                            "permission-risk-modal viewport: {}x{}",
                            snap.viewport.width, snap.viewport.height
                        );
                        for b in snap.boxes.iter().filter(|b| {
                            b.source.namespace == Some("react-input-control")
                                || b.z_layer == "dialog"
                        }) {
                            eprintln!(
                                "  key={} role={} layer={} interactive={} label={:?} rect=({:.1},{:.1},{:.1}x{:.1}) clipped=({:.1},{:.1},{:.1}x{:.1})",
                                b.key,
                                b.role,
                                b.z_layer,
                                b.interactive,
                                b.label,
                                b.rect.x,
                                b.rect.y,
                                b.rect.width,
                                b.rect.height,
                                b.clipped_rect.x,
                                b.clipped_rect.y,
                                b.clipped_rect.width,
                                b.clipped_rect.height
                            );
                        }

                        let check = |ok: bool, msg: String| {
                            if ok {
                                Ok(())
                            } else {
                                Err(io::Error::other(msg))
                            }
                        };

                        let dialog_has_shadow = cx
                            .update(|app| view.read(app).dialog_has_shadow())
                            .map_err(io::Error::other)?;
                        check(
                            dialog_has_shadow,
                            "RiskConfirmation dialog missing prominent elevation shadow".into(),
                        )?;

                        let dialog = snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "dialog"
                            })
                            .ok_or_else(|| io::Error::other("missing dialog container box"))?;
                        let close = snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label == "关闭"
                            })
                            .ok_or_else(|| io::Error::other("missing 关闭 button"))?;
                        let checkbox = snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.label.contains("我已了解风险，并愿意继续")
                            })
                            .ok_or_else(|| io::Error::other("missing modal checkbox box"))?;
                        let cancel = snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label == "取消"
                            })
                            .ok_or_else(|| io::Error::other("missing 取消 button"))?;
                        let confirm = snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label == "启用完全权限"
                            })
                            .ok_or_else(|| io::Error::other("missing 启用完全权限 button"))?;

                        // Dialog bounds & centering
                        check(
                            dialog.rect.width >= 300.0 && dialog.rect.width <= 492.0,
                            format!("dialog width out of range: {:?}", dialog.rect),
                        )?;
                        check(
                            dialog.rect.height >= 140.0 && dialog.rect.height <= 420.0,
                            format!("dialog height out of range: {:?}", dialog.rect),
                        )?;
                        check(
                            dialog.rect.x >= 0.0
                                && dialog.rect.x + dialog.rect.width <= snap.viewport.width
                                && dialog.rect.y >= 0.0
                                && dialog.rect.y + dialog.rect.height <= snap.viewport.height,
                            format!("dialog {:?} escapes viewport {:?}", dialog.rect, snap.viewport),
                        )?;
                        let dialog_cx = dialog.rect.x + dialog.rect.width / 2.0;
                        let vp_cx = snap.viewport.width / 2.0;
                        check(
                            (dialog_cx - vp_cx).abs() <= 4.0,
                            format!("dialog not horizontally centered: cx={dialog_cx:.1} vp_cx={vp_cx:.1}"),
                        )?;

                        // All interactive dialog controls inside dialog, positive size, unclipped
                        for (name, b) in [
                            ("close", close),
                            ("checkbox", checkbox),
                            ("cancel", cancel),
                            ("confirm", confirm),
                        ] {
                            check(
                                b.rect.width > 0.0 && b.rect.height > 0.0,
                                format!("{name} has zero size: {:?}", b.rect),
                            )?;
                            check(
                                b.clipped_rect.width >= b.rect.width - 1.0
                                    && b.clipped_rect.height >= b.rect.height - 1.0,
                                format!(
                                    "{name} clipped: rect={:?} clipped={:?}",
                                    b.rect, b.clipped_rect
                                ),
                            )?;
                            check(
                                b.rect.x >= dialog.rect.x - 1.0
                                    && b.rect.x + b.rect.width
                                        <= dialog.rect.x + dialog.rect.width + 1.0
                                    && b.rect.y >= dialog.rect.y - 1.0
                                    && b.rect.y + b.rect.height
                                        <= dialog.rect.y + dialog.rect.height + 1.0,
                                format!("{name} {:?} escapes dialog {:?}", b.rect, dialog.rect),
                            )?;
                        }

                        // Confirm is disabled until risk is acknowledged; checkbox stays single-line
                        check(
                            !confirm.interactive,
                            "expected confirm button to be disabled before acknowledging risk"
                                .into(),
                        )?;
                        check(
                            checkbox.rect.width >= 250.0 && checkbox.rect.height <= 44.0,
                            format!("checkbox wrapped abnormally: {:?}", checkbox.rect),
                        )?;

                        // Non-overlapping vertical stack with space for description and horizontal footer buttons
                        check(
                            close.rect.y + close.rect.height + 40.0 <= checkbox.rect.y,
                            format!(
                                "insufficient description space between close {:?} and checkbox {:?}",
                                close.rect, checkbox.rect
                            ),
                        )?;
                        check(
                            checkbox.rect.y + checkbox.rect.height <= cancel.rect.y + 1.0,
                            format!("checkbox {:?} overlaps cancel {:?}", checkbox.rect, cancel.rect),
                        )?;
                        check(
                            cancel.rect.x + cancel.rect.width <= confirm.rect.x + 1.0,
                            format!("cancel {:?} overlaps confirm {:?}", cancel.rect, confirm.rect),
                        )?;

                        // 4. Acknowledge risk checkbox in live GPUI window and verify confirm becomes enabled.
                        let checkbox_id = checkbox
                            .source
                            .node_id
                            .ok_or_else(|| io::Error::other("checkbox missing node_id"))?;
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(checkbox_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut confirm_id = None;
                        for _ in 0..200 {
                            let s = cx
                                .update(|app| {
                                    capture_window_case(
                                        handle,
                                        &view,
                                        "permission-risk-modal-armed",
                                        &out_dir,
                                        app,
                                    )
                                })
                                .map_err(io::Error::other)??;
                            if let Some(btn) = s.boxes.iter().find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label == "启用完全权限"
                                    && b.interactive
                            }) {
                                confirm_id = btn.source.node_id;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let confirm_id = confirm_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "confirm button did not become enabled after acknowledging risk",
                            )
                        })?;

                        // 5. Click confirm, verify modal closes and permission trigger becomes enabled "完全权限".
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(confirm_id);
                        })
                        .map_err(io::Error::other)?;
                        let mut committed = false;
                        for _ in 0..200 {
                            let (dialog_open, trigger_now) = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    let conv = view.read(app);
                                    (
                                        conv.input_control_dialog_visible(),
                                        conv.find_permission_control_button("完全权限"),
                                    )
                                })
                                .map_err(io::Error::other)?;
                            if !dialog_open && trigger_now.is_some() {
                                committed = true;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        check(
                            committed,
                            "modal did not close or permission trigger did not switch to enabled 完全权限".into(),
                        )?;
                        Ok(())
                    }
                    .await;
                    let _ = send.send(result);
                    let _ = cx.update(|app| app.quit());
                })
                .detach();
            });
        received.recv().map_err(io::Error::other)?
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn model_selector_displays_cached_provider_model_and_commits_switch() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(crate::DesktopAssets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(860.)));
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            window_min_size: Some(size(px(520.), px(600.))),
                            titlebar: Some(gpui::TitlebarOptions {
                                title: Some("DeepSeek Harness".into()),
                                appears_transparent: true,
                                ..Default::default()
                            }),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |window, cx| {
                            cx.new(|cx| {
                                let mut conv = Conversation::with_location(
                                    Ok(home.clone()),
                                    Ok(workspace.clone()),
                                    cx,
                                );
                                conv.load_default_permission();
                                conv.default_model = dshr_agent_core::SessionModel {
                                    provider: "custom-api".into(),
                                    model: "custom-model".into(),
                                    reasoning_effort: None,
                                };
                                conv.provider_models = Some(vec![
                                    dshr_agent_core::compat_model::DesktopModelGroup {
                                        id: "custom-api".into(),
                                        name: "Custom API".into(),
                                        models: vec![
                                            dshr_agent_core::compat_model::DesktopModelOption {
                                                id: "custom-model".into(),
                                                name: "Custom Model".into(),
                                                reasoning: None,
                                            },
                                        ],
                                    },
                                ]);
                                conv.main_window = Some(window.window_handle());
                                conv
                            })
                        },
                    )
                    .expect("open hidden main GPUI window");
                let handle: gpui::AnyWindowHandle = window.into();
                let view = window.entity(app).expect("conversation entity");
                app.spawn(async move |cx| {
                    let result: io::Result<()> = async {
                        let resize = handle
                            .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                            .map_err(io::Error::other)?;
                        resize()?;

                        let mut trigger_id = None;
                        for _ in 0..300 {
                            let (found, fallback) = cx
                                .update(|app| {
                                    view.update(app, |_, cx| cx.notify());
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    let conv = view.read(app);
                                    (
                                        conv.find_model_control_button("Custom Model"),
                                        conv.find_model_control_button("请选择模型"),
                                    )
                                })
                                .map_err(io::Error::other)?;
                            if fallback.is_some() {
                                return Err(io::Error::other(
                                    "model selector fell back to 请选择模型 despite cached provider model",
                                ));
                            }
                            if found.is_some() {
                                trigger_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let trigger_id = trigger_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "Custom Model trigger did not render in hidden GPUI window",
                            )
                        })?;

                        // Click trigger -> open root menu -> open 模型 -> choose DeepSeek-V4-Pro.
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(trigger_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut models_entry_id = None;
                        for _ in 0..200 {
                            let found = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    view.read(app).find_model_control_button("模型")
                                })
                                .map_err(io::Error::other)?;
                            if found.is_some() && found != Some(trigger_id) {
                                models_entry_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let models_entry_id = models_entry_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "模型 submenu entry did not render",
                            )
                        })?;
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(models_entry_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut pro_id = None;
                        for _ in 0..200 {
                            let found = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    view.read(app).find_model_control_button("DeepSeek-V4-Pro")
                                })
                                .map_err(io::Error::other)?;
                            if found.is_some() {
                                pro_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let pro_id = pro_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "DeepSeek-V4-Pro option did not render in model menu",
                            )
                        })?;
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(pro_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut switched = false;
                        for _ in 0..250 {
                            let s = cx
                                .update(|app| {
                                    capture_window_case(
                                        handle,
                                        &view,
                                        "model-selector-switched",
                                        &out_dir,
                                        app,
                                    )
                                })
                                .map_err(io::Error::other)??;
                            if s.boxes.iter().any(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label.contains("DeepSeek-V4-Pro")
                            }) {
                                switched = true;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        if !switched {
                            return Err(io::Error::other(
                                "model selector did not switch to DeepSeek-V4-Pro",
                            ));
                        }
                        Ok(())
                    }
                    .await;
                    let _ = send.send(result);
                    let _ = cx.update(|app| app.quit());
                })
                .detach();
            });
        received.recv().map_err(io::Error::other)?
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn permission_selector_stays_interactive_during_running_turn_in_window() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/bbox-parity");
        fs::create_dir_all(&out_dir)?;

        let (send, received) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(crate::DesktopAssets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(24.), px(24.)), size(px(1280.), px(860.)));
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            window_min_size: Some(size(px(520.), px(600.))),
                            titlebar: Some(gpui::TitlebarOptions {
                                title: Some("DeepSeek Harness".into()),
                                appears_transparent: true,
                                ..Default::default()
                            }),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |window, cx| {
                            cx.new(|cx| {
                                let mut conv = Conversation::with_location(
                                    Ok(home.clone()),
                                    Ok(workspace.clone()),
                                    cx,
                                );
                                conv.load_default_permission();
                                conv.cancellation = Some(dshr_agent_core::Cancellation::default());
                                conv.active_input = Some(dshr_agent_core::InteractiveInput::default());
                                conv.main_window = Some(window.window_handle());
                                conv
                            })
                        },
                    )
                    .expect("open hidden main GPUI window");
                let handle: gpui::AnyWindowHandle = window.into();
                let view = window.entity(app).expect("conversation entity");
                app.spawn(async move |cx| {
                    let result: io::Result<()> = async {
                        let check = |ok: bool, msg: String| {
                            if ok {
                                Ok(())
                            } else {
                                Err(io::Error::other(msg))
                            }
                        };
                        let resize = handle
                            .update(cx, |_, window, _| hidden_window_size(window, bounds.size))
                            .map_err(io::Error::other)?;
                        resize()?;

                        // 1. Wait for composer controls during an active running turn.
                        let mut initial_snap = None;
                        for _ in 0..300 {
                            let s = cx
                                .update(|app| {
                                    view.update(app, |_, cx| cx.notify());
                                    capture_window_case(
                                        handle,
                                        &view,
                                        "running-turn-permission-idle",
                                        &out_dir,
                                        app,
                                    )
                                })
                                .map_err(io::Error::other)??;
                            let has_perm = s.boxes.iter().any(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label.contains("工作区内修改")
                            });
                            let has_model = s.boxes.iter().any(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label.contains("DeepSeek")
                            });
                            if has_perm && has_model {
                                initial_snap = Some(s);
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let initial_snap = initial_snap.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "composer controls did not render during running turn",
                            )
                        })?;

                        let perm_btn = initial_snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label.contains("工作区内修改")
                            })
                            .ok_or_else(|| io::Error::other("missing permission trigger"))?;
                        let model_btn = initial_snap
                            .boxes
                            .iter()
                            .find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label.contains("DeepSeek")
                            })
                            .ok_or_else(|| io::Error::other("missing model trigger"))?;

                        check(
                            perm_btn.interactive,
                            format!("permission trigger must stay interactive while turn is running: {perm_btn:?}"),
                        )?;
                        check(
                            !model_btn.interactive,
                            format!("model trigger should stay disabled while turn is running: {model_btn:?}"),
                        )?;
                        let trigger_id = perm_btn
                            .source
                            .node_id
                            .ok_or_else(|| io::Error::other("permission trigger missing node_id"))?;

                        // 2. Open menu -> select 完全权限 -> wait for RiskConfirmation modal.
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(trigger_id);
                        })
                        .map_err(io::Error::other)?;
                        let mut full_access_id = None;
                        for _ in 0..250 {
                            let found = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    view.read(app).find_permission_control_button("完全权限")
                                })
                                .map_err(io::Error::other)?;
                            if found.is_some() {
                                full_access_id = found;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let full_access_id = full_access_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "完全权限 option did not render during running turn",
                            )
                        })?;
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(full_access_id);
                        })
                        .map_err(io::Error::other)?;

                        let mut checkbox_id = None;
                        for _ in 0..250 {
                            let s = cx
                                .update(|app| {
                                    capture_window_case(
                                        handle,
                                        &view,
                                        "running-turn-permission-modal",
                                        &out_dir,
                                        app,
                                    )
                                })
                                .map_err(io::Error::other)??;
                            if let Some(cb) = s.boxes.iter().find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.label.contains("我已了解风险")
                            }) {
                                checkbox_id = cb.source.node_id;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let checkbox_id = checkbox_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "RiskConfirmation checkbox did not render during running turn",
                            )
                        })?;

                        // 3. Acknowledge & confirm.
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(checkbox_id);
                        })
                        .map_err(io::Error::other)?;
                        let mut confirm_id = None;
                        for _ in 0..200 {
                            let s = cx
                                .update(|app| {
                                    capture_window_case(
                                        handle,
                                        &view,
                                        "running-turn-permission-armed",
                                        &out_dir,
                                        app,
                                    )
                                })
                                .map_err(io::Error::other)??;
                            if let Some(btn) = s.boxes.iter().find(|b| {
                                b.source.namespace == Some("react-input-control")
                                    && b.role == "button"
                                    && b.label == "启用完全权限"
                                    && b.interactive
                            }) {
                                confirm_id = btn.source.node_id;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        let confirm_id = confirm_id.ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "confirm button did not become enabled during running turn",
                            )
                        })?;
                        cx.update(|app| {
                            view.read(app).trigger_input_control_click(confirm_id);
                        })
                        .map_err(io::Error::other)?;

                        // 4. Verify live commit queued cleanly without blocking or erroring.
                        let mut switched = false;
                        for _ in 0..200 {
                            let (dialog_open, trigger_now, perm_val, status, control_pending) = cx
                                .update(|app| {
                                    handle
                                        .update(app, |_, window, app| {
                                            window.draw(app).clear();
                                        })
                                        .ok();
                                    let conv = view.read(app);
                                    (
                                        conv.input_control_dialog_visible(),
                                        conv.find_permission_control_button("完全权限"),
                                        conv.permission.as_ref().map(|p| {
                                            (p.current_value.clone(), p.sandbox)
                                        }),
                                        conv.status.clone(),
                                        conv.control_pending,
                                    )
                                })
                                .map_err(io::Error::other)?;
                            if !dialog_open
                                && trigger_now.is_some()
                                && perm_val.as_ref().is_some_and(|(v, s)| {
                                    v == "danger-full-access"
                                        && *s == dshr_agent_core::SandboxMode::FullAccess
                                })
                            {
                                check(
                                    status.is_none(),
                                    format!("unexpected status after mid-turn switch: {status:?}"),
                                )?;
                                check(
                                    !control_pending,
                                    "mid-turn permission switch must not block control_pending"
                                        .into(),
                                )?;
                                switched = true;
                                break;
                            }
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(20))
                                .await;
                        }
                        check(
                            switched,
                            "permission selector did not commit danger-full-access during running turn"
                                .into(),
                        )?;
                        Ok(())
                    }
                    .await;
                    let _ = send.send(result);
                    let _ = cx.update(|app| app.quit());
                })
                .detach();
            });
        received.recv().map_err(io::Error::other)?
    }
}
