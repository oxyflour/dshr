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
            },
        },
    }
    .into_any_element()
}

pub(super) fn wrap_hosted(namespace: &'static str, node: &Node, element: AnyElement) -> AnyElement {
    if !is_active() {
        return element;
    }
    let Some(meta) = node.bbox_meta(namespace) else {
        return element;
    };
    BboxProbe {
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
            },
        },
    }
    .into_any_element()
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

    fn capture_window_case(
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
}
