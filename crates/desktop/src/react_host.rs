use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use async_channel::Sender;
use gpui::{
    AlignSelf, Animation, AnimationExt, AnyElement, App, Bounds, Context, Corner, CursorStyle,
    DispatchPhase, Div, Entity, EntityInputHandler, FocusHandle, FontWeight, ImageSource,
    KeyBinding, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, Pixels, Point, ScrollHandle, Size, TextRun, Transformation, Window, anchored,
    canvas, deferred, div, img, point, prelude::*, px, radians, relative, rgba, size, svg,
};
use rok_ui::prelude::{ActiveTheme, Input, InputState, Textarea, Tooltip};
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(test)]
use std::{
    fs,
    io::{self, Write},
    process::Stdio,
};

use super::{
    Conversation,
    markdown_view::{FenceBody, FenceBodyKind, Markdown},
    message_quotes::SelectionSurface,
    session_plugins::SessionResourceTarget,
};

#[cfg(test)]
#[path = "react_host_parity.rs"]
mod parity;

#[path = "react_svg.rs"]
mod react_svg;
use react_svg::{HostedSvg, SvgSway};

#[path = "react_client.rs"]
mod react_client;
pub(super) use react_client::{ReactClient, open_syntax, prewarm_ui_runtime};

#[path = "react_css_layout.rs"]
mod react_css_layout;

#[derive(Default)]
struct HostedKeyboardFocus(bool);
impl gpui::Global for HostedKeyboardFocus {}

pub(super) fn install_hosted_keyboard_focus(cx: &mut App) {
    if cx.try_global::<HostedKeyboardFocus>().is_none() {
        cx.set_global(HostedKeyboardFocus::default());
        // GPUI can consume Tab as a focus action before capture_key_down sees it.
        cx.intercept_keystrokes(|_, window, cx| set_hosted_keyboard_focus(true, window, cx))
            .detach();
    }
}

pub(super) fn set_hosted_keyboard_focus(keyboard: bool, window: &mut Window, cx: &mut App) {
    if cx.global::<HostedKeyboardFocus>().0 != keyboard {
        cx.global_mut::<HostedKeyboardFocus>().0 = keyboard;
        window.refresh();
    }
}

pub(super) fn request_reply(serial: u64, request: u64, result: Value) -> Value {
    json!({"kind":"reply", "serial":serial, "request":request, "result":result})
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RequestReceipt {
    serial: u64,
    request: u64,
}

impl RequestReceipt {
    pub(super) fn new(serial: u64, request: u64) -> Self {
        Self { serial, request }
    }

    pub(super) fn matches(self, serial: u64) -> bool {
        self.serial == serial
    }

    pub(super) fn message(self, result: Value) -> Value {
        request_reply(self.serial, self.request, result)
    }
}

fn parse_cursor_style(cursor: &str) -> Option<CursorStyle> {
    match cursor {
        "default" => Some(CursorStyle::Arrow),
        "pointer" => Some(CursorStyle::PointingHand),
        "text" => Some(CursorStyle::IBeam),
        "crosshair" => Some(CursorStyle::Crosshair),
        "grab" | "move" => Some(CursorStyle::OpenHand),
        "grabbing" => Some(CursorStyle::ClosedHand),
        "not-allowed" => Some(CursorStyle::OperationNotAllowed),
        "col-resize" => Some(CursorStyle::ResizeColumn),
        "row-resize" => Some(CursorStyle::ResizeRow),
        "ew-resize" => Some(CursorStyle::ResizeLeftRight),
        "ns-resize" => Some(CursorStyle::ResizeUpDown),
        "nesw-resize" => Some(CursorStyle::ResizeUpLeftDownRight),
        "nwse-resize" => Some(CursorStyle::ResizeUpRightDownLeft),
        "none" => Some(CursorStyle::None),
        _ => None,
    }
}

fn has_interactive_pointer_role(node: &Node) -> bool {
    matches!(node.role, Some(Role::Button))
        || matches!(
            node.dom_role.as_deref(),
            Some(
                "button"
                    | "link"
                    | "tab"
                    | "menuitem"
                    | "menuitemcheckbox"
                    | "menuitemradio"
                    | "option"
                    | "switch"
                    | "checkbox"
                    | "radio"
                    | "treeitem"
            )
        )
}

fn deserialize_arc_children<'de, D>(deserializer: D) -> Result<Vec<Arc<Node>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<Node>::deserialize(deserializer)?;
    Ok(raw.into_iter().map(Arc::new).collect())
}

#[derive(Clone, Copy, Debug)]
struct NodeCullMeta {
    subtree_nodes: u16,
    /// True when `self` or any descendant cannot be replaced by a static box
    /// (native slot, text input, portal, anchored menu, geometry probe, popup anchor,
    /// zoom container, or opacity animation).
    pinned: bool,
    /// True when `self` or any descendant uses `hover_display`.
    has_hover_display: bool,
}

#[derive(Deserialize)]
pub(super) struct Node {
    pub(super) id: u32,
    #[serde(default)]
    pub(super) style: Style,
    #[serde(skip)]
    cull_meta: std::sync::OnceLock<NodeCullMeta>,
    pub(super) text: Option<String>,
    pub(super) markdown: Option<String>,
    #[serde(default, rename = "markdownStreaming")]
    markdown_streaming: bool,
    #[serde(default, rename = "markdownCompact")]
    markdown_compact: bool,
    #[serde(rename = "fenceBody")]
    pub(super) fence_body: Option<FenceBodyKind>,
    #[serde(default, rename = "previewBody")]
    pub(super) preview_body: bool,
    #[serde(default, rename = "previewWrap")]
    preview_wrap: bool,
    #[serde(rename = "previewLine")]
    pub(super) preview_line: Option<u64>,
    #[serde(default, rename = "zoomFrame")]
    zoom_frame: bool,
    #[serde(default, rename = "zoomScroll")]
    pub(super) zoom_scroll: bool,
    #[allow(dead_code)]
    #[serde(default, rename = "virtualList")]
    pub(super) virtual_list: bool,
    #[serde(default)]
    pub(super) measure: bool,
    #[serde(default, rename = "pointerTarget")]
    pointer_target: bool,
    pub(super) image: Option<NodeImage>,
    #[serde(rename = "rowDrag")]
    pub(super) row_drag: Option<RowDragNode>,
    pub(super) seat: Option<String>,
    #[cfg(any(test, feature = "render-probe"))]
    #[serde(default, rename = "rowKey")]
    pub(super) row_key: Option<String>,
    #[serde(rename = "nativeSlot")]
    pub(super) native_slot: Option<String>,
    pub(super) placeholder: Option<String>,
    #[serde(default, rename = "inlineFlow")]
    inline_flow: bool,
    #[serde(default, rename = "inlineRun")]
    inline_run: bool,
    pub(super) title: Option<String>,
    #[serde(rename = "domRole")]
    pub(super) dom_role: Option<String>,
    #[cfg(any(test, feature = "render-probe"))]
    pub(super) label: Option<String>,
    svg: Option<HostedSvg>,
    role: Option<Role>,
    #[serde(default)]
    pub(super) disabled: bool,
    #[serde(default)]
    pub(super) selected: bool,
    #[serde(default, deserialize_with = "deserialize_arc_children")]
    pub(super) children: Vec<Arc<Node>>,
    #[serde(default, rename = "childIds")]
    pub(super) child_ids: Vec<u32>,
    pub(super) events: Vec<String>,
    #[serde(default, rename = "pointerEvents")]
    pointer_events: Vec<String>,
    pub(super) input: Option<NodeInput>,
    #[serde(default)]
    pub(super) portal: bool,
    #[serde(default, rename = "anchoredMenu")]
    pub(super) anchored_menu: bool,
}

#[derive(Default)]
pub(super) struct PatchTree {
    built: HashMap<u32, Arc<Node>>,
}

impl PatchTree {
    pub(super) fn clear(&mut self) {
        self.built.clear();
    }

    pub(super) fn apply(
        &mut self,
        root: Option<u32>,
        reset: bool,
        upsert: Vec<Node>,
        remove: Vec<u32>,
    ) -> Option<Arc<Node>> {
        if reset {
            self.built.clear();
        }
        for id in remove {
            self.built.remove(&id);
        }
        // JS emits upserts in post-order (children before parent).
        for mut node in upsert {
            let child_ids = std::mem::take(&mut node.child_ids);
            if !child_ids.is_empty() {
                node.children = child_ids
                    .into_iter()
                    .filter_map(|cid| self.built.get(&cid).map(Arc::clone))
                    .collect();
            }
            let id = node.id;
            let _ = node.cull_meta();
            self.built.insert(id, Arc::new(node));
        }
        root.and_then(|id| self.built.get(&id).map(Arc::clone))
    }
}

#[derive(Deserialize)]
pub(super) struct NodeImage {
    pub(super) source: String,
    fit: String,
    #[serde(default)]
    pub(super) drag: bool,
}

#[derive(Deserialize)]
pub(super) struct RowDragNode {
    pub(super) kind: RowDragKind,
    pub(super) source: bool,
    pub(super) target: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum RowDragKind {
    Workspace,
    Session,
    Group,
}

pub(super) fn decode_data_image(source: &str) -> Option<ImageSource> {
    use base64::Engine as _;
    use std::collections::{HashMap, VecDeque};
    use std::sync::{LazyLock, Mutex};

    const LIMIT: usize = 128;
    struct Cache {
        map: HashMap<u64, Arc<gpui::RenderImage>>,
        order: VecDeque<u64>,
    }
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
        Mutex::new(Cache {
            map: HashMap::new(),
            order: VecDeque::new(),
        })
    });

    let encoded = source.strip_prefix("data:image/png;base64,")?;
    let key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut h);
        h.finish()
    };
    if let Ok(mut cache) = CACHE.lock()
        && let Some(hit) = cache.map.get(&key).cloned()
    {
        if cache.order.back().copied() != Some(key) {
            cache.order.retain(|k| *k != key);
            cache.order.push_back(key);
        }
        return Some(hit.into());
    }
    let clean: String = encoded.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(clean).ok()?;
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).ok()?;
    let mut rgba = decoded.into_rgba8();
    for pixel in rgba.pixels_mut() {
        // GPUI RenderImage expects BGRA byte order.
        pixel.0.swap(0, 2);
    }
    let rendered = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(rgba)]));
    if let Ok(mut cache) = CACHE.lock() {
        if cache.map.len() >= LIMIT
            && let Some(evicted) = cache.order.pop_front()
        {
            cache.map.remove(&evicted);
        }
        cache.order.push_back(key);
        cache.map.insert(key, Arc::clone(&rendered));
    }
    Some(rendered.into())
}

pub(super) struct HostedRowDrag {
    pub(super) serial: u64,
    pub(super) id: u32,
}

struct RowDragPreview(String);

impl gpui::Render for RowDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        // DSH-ADAPT[drag-preview] 既有拖动预览限制为单行 232 像素，不改变原行布局。
        div()
            .max_w(px(232.))
            .overflow_hidden()
            .whitespace_nowrap()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(colors.background)
            .text_color(colors.foreground)
            .px_2()
            .py_1()
            .text_sm()
            .child(self.0.clone())
    }
}

fn deserialize_flex_grow<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct FlexGrowVisitor;
    impl serde::de::Visitor<'_> for FlexGrowVisitor {
        type Value = Option<f32>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a boolean, number, or null for flexGrow")
        }

        fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
            Ok(value.then_some(1.0))
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
            Ok((value.is_finite() && value > 0.0).then_some(value as f32))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
            Ok((value > 0).then_some(value as f32))
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
            Ok((value > 0).then_some(value as f32))
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }
    deserializer.deserialize_any(FlexGrowVisitor)
}

#[derive(Deserialize)]
pub(super) struct NodeInput {
    pub(super) value: String,
    pub(super) placeholder: String,
    #[serde(default, rename = "autoFocus")]
    pub(super) auto_focus: bool,
    #[serde(default)]
    pub(super) multiline: bool,
    #[serde(default)]
    pub(super) masked: bool,
    #[serde(default, rename = "editRevision")]
    edit_revision: u64,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    Focus,
    Details,
    Button,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Style {
    opacity_pulse: Option<OpacityPulse>,
    opacity: Option<f32>,
    hover_group: Option<String>,
    group_opacity: Option<GroupOpacity>,
    #[serde(default)]
    hover_display_source: bool,
    hover_display: Option<HoverDisplay>,
    focus_opacity: Option<f32>,
    svg_sway: Option<SvgSway>,
    pub(super) anchor_name: Option<String>,
    pub(super) position_anchor: Option<String>,
    #[serde(default)]
    pub(super) position_right: bool,
    #[serde(default)]
    pub(super) position_above: bool,
    flex_direction: Option<String>,
    grid_columns: Option<u16>,
    align_items: Option<String>,
    align_self: Option<String>,
    justify_content: Option<String>,
    flex_wrap: Option<String>,
    #[serde(default)]
    full_width: bool,
    #[serde(default)]
    pub(super) scroll: bool,
    #[serde(default)]
    pub(super) horizontal_scroll: bool,
    #[serde(default)]
    native_horizontal_scroll: bool,
    #[serde(default)]
    clip: bool,
    position: Option<String>,
    cursor: Option<String>,
    #[serde(default)]
    fill: bool,
    top: Option<f32>,
    right: Option<f32>,
    bottom: Option<f32>,
    left: Option<f32>,
    left_fraction: Option<f32>,
    #[serde(default)]
    center_y: bool,
    #[serde(default)]
    translate_half_height: bool,
    z_index: Option<i32>,
    #[serde(default)]
    monospace: bool,
    padding: Option<Vec<f32>>,
    padding_top: Option<f32>,
    padding_right: Option<f32>,
    padding_bottom: Option<f32>,
    padding_left: Option<f32>,
    margin: Option<Vec<f32>>,
    margin_top: Option<f32>,
    margin_right: Option<f32>,
    margin_bottom: Option<f32>,
    margin_left: Option<f32>,
    gap: Option<f32>,
    row_gap: Option<f32>,
    column_gap: Option<f32>,
    radius: Option<f32>,
    corners: Option<[Option<f32>; 4]>,
    pub(super) height: Option<f32>,
    height_fraction: Option<f32>,
    min_height: Option<f32>,
    min_height_fraction: Option<f32>,
    max_height: Option<f32>,
    max_height_fraction: Option<f32>,
    max_width_fraction: Option<f32>,
    width: Option<f32>,
    viewport_inset_x: Option<f32>,
    viewport_inset_y: Option<f32>,
    min_width: Option<f32>,
    min_width_fraction: Option<f32>,
    width_fraction: Option<f32>,
    max_width: Option<f32>,
    #[serde(default)]
    margin_left_auto: bool,
    #[serde(default)]
    margin_right_auto: bool,
    #[serde(default, deserialize_with = "deserialize_flex_grow")]
    flex_grow: Option<f32>,
    flex_shrink: Option<f32>,
    #[serde(default)]
    flex_none: bool,
    #[serde(default)]
    text_right: bool,
    #[serde(default)]
    text_center: bool,
    #[serde(default)]
    no_wrap: bool,
    #[serde(default)]
    flatten_text: bool,
    #[serde(default)]
    rotate_icon: bool,
    #[serde(default)]
    italic: bool,
    #[serde(default)]
    underline: bool,
    #[serde(default)]
    line_through: bool,
    line_clamp: Option<usize>,
    font_size: Option<f32>,
    line_height: Option<f32>,
    line_height_scale: Option<f32>,
    font_weight: Option<f32>,
    pub(super) color: Option<u32>,
    pub(super) background_color: Option<u32>,
    border_color: Option<u32>,
    top_border_width: Option<f32>,
    top_border_color: Option<u32>,
    bottom_border_width: Option<f32>,
    bottom_border_color: Option<u32>,
    left_border_width: Option<f32>,
    left_border_color: Option<u32>,
    right_border_width: Option<f32>,
    right_border_color: Option<u32>,
    pub(super) hover_color: Option<u32>,
    hover_text_color: Option<u32>,
    highlight_color: Option<u32>,
    border_width: Option<f32>,
    focus_color: Option<u32>,
    box_shadow: Option<Vec<HostedShadow>>,
    #[serde(default)]
    order: Option<i32>,
    #[serde(default)]
    #[allow(dead_code)]
    aspect_ratio: Option<f32>,
    #[serde(default)]
    css_layout: Option<dshr_css_layout::CssLayoutStyle>,
}

#[cfg(test)]
impl Style {
    pub(super) fn debug_layout_summary(&self) -> String {
        format!(
            "dir={:?} fullW={} grow={:?} flexNone={} w={:?} wFrac={:?} minW={:?} maxW={:?} h={:?} hFrac={:?} minH={:?} pos={:?} alignItems={:?} alignSelf={:?} justify={:?} gap={:?} hasCss={}",
            self.flex_direction,
            self.full_width,
            self.flex_grow,
            self.flex_none,
            self.width,
            self.width_fraction,
            self.min_width,
            self.max_width,
            self.height,
            self.height_fraction,
            self.min_height,
            self.position,
            self.align_items,
            self.align_self,
            self.justify_content,
            self.gap,
            self.css_layout.is_some(),
        )
    }
}

fn font_weight_scale(weight: f32) -> FontWeight {
    if weight < 150. {
        FontWeight::THIN
    } else if weight < 250. {
        FontWeight::EXTRA_LIGHT
    } else if weight < 350. {
        FontWeight::LIGHT
    } else if weight < 450. {
        FontWeight::NORMAL
    } else if weight < 550. {
        FontWeight::MEDIUM
    } else if weight < 650. {
        FontWeight::SEMIBOLD
    } else if weight < 750. {
        FontWeight::BOLD
    } else if weight < 850. {
        FontWeight::EXTRA_BOLD
    } else {
        FontWeight::BLACK
    }
}

#[derive(Clone, Copy, Deserialize)]
struct HostedShadow {
    x: f32,
    y: f32,
    blur: f32,
    spread: f32,
    color: u32,
}

#[derive(Deserialize)]
struct GroupOpacity {
    group: String,
    value: f32,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoverDisplay {
    source: u32,
    show_when_hovered: bool,
}

#[derive(Default)]
pub(super) struct HostedHoverSources(HashSet<(gpui::EntityId, &'static str, u32)>);
impl gpui::Global for HostedHoverSources {}

fn is_active_hover_source(
    id: u32,
    owner: &Entity<Conversation>,
    namespace: &'static str,
    cx: &App,
) -> bool {
    cx.try_global::<HostedHoverSources>()
        .is_some_and(|s| s.0.contains(&(owner.entity_id(), namespace, id)))
}

fn has_any_hover_source(owner: &Entity<Conversation>, namespace: &'static str, cx: &App) -> bool {
    let entity = owner.entity_id();
    cx.try_global::<HostedHoverSources>().is_some_and(|s| {
        s.0.iter()
            .any(|(e, ns, _)| *e == entity && *ns == namespace)
    })
}

pub(super) fn prune_hover_sources(
    cx: &mut Context<Conversation>,
    namespace: &'static str,
    tree: Option<&Node>,
) {
    let entity = cx.entity_id();
    if !cx.try_global::<HostedHoverSources>().is_some_and(|s| {
        s.0.iter()
            .any(|(e, ns, _)| *e == entity && *ns == namespace)
    }) {
        return;
    }
    let Some(root) = tree else {
        cx.global_mut::<HostedHoverSources>()
            .0
            .retain(|(e, ns, _)| !(*e == entity && *ns == namespace));
        return;
    };
    let mut live = HashSet::new();
    root.visit(&mut |node| {
        live.insert(node.id);
    });
    cx.global_mut::<HostedHoverSources>()
        .0
        .retain(|(e, ns, id)| !(*e == entity && *ns == namespace) || live.contains(id));
}

#[derive(Clone, Copy, Deserialize)]
struct OpacityPulse {
    start: f32,
    middle: f32,
    seconds: f32,
}

#[derive(IntoElement)]
struct HostedIcon {
    id: u32,
    source: HostedSvg,
    sway: Option<SvgSway>,
    width: Option<f32>,
    height: Pixels,
    height_opt: Option<f32>,
    rotate: bool,
}

impl RenderOnce for HostedIcon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        if self.source.polychrome && self.source.motion.is_none() {
            let size_hint = match (self.width, self.height_opt) {
                (Some(w), Some(h)) => Some((w, h)),
                _ => None,
            };
            if let Some(rendered) = self.source.rasterize_polychrome(
                window.text_style().color,
                size_hint,
                window.scale_factor(),
                self.rotate,
            ) {
                return img(rendered)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element();
            }
        }
        let icon = svg()
            .path(self.source.asset)
            .size_full()
            .text_color(window.text_style().color);
        if let Some(motion) = self.source.motion {
            let sway = self.sway;
            let height = self.height;
            return icon
                .with_animation(
                    ("host-svg-path", self.id),
                    Animation::new(motion.duration).repeat(),
                    move |icon, progress| {
                        let icon = icon.path(motion.frame(progress));
                        match &sway {
                            Some(sway) => {
                                icon.with_transformation(sway.transform(progress, height))
                            }
                            None => icon,
                        }
                    },
                )
                .into_any_element();
        }
        let icon = if self.rotate {
            icon.with_transformation(Transformation::rotate(radians(std::f32::consts::PI)))
        } else {
            icon
        };
        icon.into_any_element()
    }
}

impl Node {
    pub(super) fn sized_container(&self, layer: Div, fallback_width: f32) -> Div {
        match (self.style.min_width, self.style.max_width) {
            (Some(min), Some(max)) => layer.min_w(px(min)).max_w(px(max)),
            _ => layer.w(px(fallback_width)),
        }
    }

    #[cfg(test)]
    pub(super) fn has_prominent_shadow(&self) -> bool {
        self.style.box_shadow.as_ref().is_some_and(|layers| {
            layers.iter().any(|s| s.blur == 0. && s.spread > 0.)
                && layers.iter().filter(|s| s.blur > 0.).count() >= 2
        })
    }

    #[cfg(test)]
    pub(super) fn has_svg(&self) -> bool {
        self.svg.is_some()
    }

    #[cfg(test)]
    pub(super) fn svg_path_changes(&self) -> bool {
        self.svg
            .as_ref()
            .and_then(|svg| svg.motion.as_ref())
            .is_some_and(|motion| motion.raster_changes())
    }

    #[cfg(test)]
    pub(super) fn projects_text(&self, text: &str) -> bool {
        self.style.flatten_text && self.collect_text() == text
    }

    fn is_plain_text(&self) -> bool {
        self.text.is_some()
            && self.children.is_empty()
            && self.events.is_empty()
            && self.pointer_events.is_empty()
            && self.role.is_none()
            && self.dom_role.is_none()
            && self.seat.is_none()
            && self.native_slot.is_none()
            && self.svg.is_none()
            && self.image.is_none()
            && self.input.is_none()
            && self.markdown.is_none()
            && !self.portal
            && !self.anchored_menu
            && !self.inline_flow
            && self.title.is_none()
    }

    fn cull_meta(&self) -> NodeCullMeta {
        *self.cull_meta.get_or_init(|| {
            let mut subtree_nodes: u16 = 1;
            let mut pinned = self.native_slot.is_some()
                || self.input.is_some()
                || self.portal
                || self.anchored_menu
                || self.measure
                || self.style.anchor_name.is_some()
                || self.style.position_anchor.is_some()
                || self.zoom_frame
                || self.zoom_scroll
                || self.style.opacity_pulse.is_some()
                || self.svg.as_ref().is_some_and(|s| s.motion.is_some());
            let mut has_hover_display =
                self.style.hover_display.is_some() || self.style.hover_display_source;
            for child in &self.children {
                let cm = child.cull_meta();
                subtree_nodes = subtree_nodes.saturating_add(cm.subtree_nodes);
                pinned |= cm.pinned;
                has_hover_display |= cm.has_hover_display;
            }
            NodeCullMeta {
                subtree_nodes,
                pinned,
                has_hover_display,
            }
        })
    }

    pub(super) fn collect_text(&self) -> String {
        let mut text = String::new();
        self.visit(&mut |node| {
            if let Some(source) = &node.text {
                text.push_str(source);
            }
        });
        text
    }

    #[cfg(any(test, feature = "render-probe"))]
    pub(super) fn bbox_meta(&self, namespace: &str) -> Option<super::bbox_probe::HostedBboxMeta> {
        if self.style.opacity == Some(0.) {
            return None;
        }
        let is_composer_card = namespace == "react-composer"
            && self.style.background_color.is_some()
            && self
                .find(|child| child.native_slot.as_deref() == Some("draft"))
                .is_some();
        let is_approval_node = namespace == "react-approval" && self.text.is_none();
        if self.seat.is_none()
            && self.native_slot.is_none()
            && !is_composer_card
            && !self.portal
            && !self.anchored_menu
            && self.dom_role.is_none()
            && self.input.is_none()
            && !matches!(self.role, Some(Role::Button))
            && self.row_key.is_none()
            && self.handles("click")
            && self.children.iter().any(|child| {
                child
                    .find(|n| matches!(n.role, Some(Role::Button)) || n.input.is_some())
                    .is_some()
            })
        {
            return None;
        }
        let is_icon = self.svg.is_some();
        let is_tab_label = super::bbox_probe::in_tab()
            && self.text.as_deref().is_some_and(|t| !t.trim().is_empty())
            && !matches!(self.role, Some(Role::Button));
        let interesting = self.seat.is_some()
            || is_composer_card
            || is_approval_node
            || is_icon
            || is_tab_label
            || self.row_key.is_some()
            || self.native_slot.is_some()
            || self.portal
            || self.anchored_menu
            || self.dom_role.is_some()
            || self.input.is_some()
            || matches!(self.role, Some(Role::Button))
            || self.handles("click");
        if !interesting {
            return None;
        }
        let label_raw = self
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.collect_text());
        let label: String = label_raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect();
        let role: &'static str = if is_composer_card {
            "region"
        } else if is_icon && !matches!(self.role, Some(Role::Button)) {
            "icon"
        } else if is_tab_label {
            "tab-label"
        } else if self.input.is_some() {
            "textbox"
        } else if self.row_key.is_some() || self.dom_role.as_deref() == Some("treeitem") {
            "treeitem"
        } else if matches!(self.role, Some(Role::Button)) {
            "button"
        } else {
            match self.dom_role.as_deref() {
                Some("dialog") => "dialog",
                Some("menu") => "menu",
                Some("listbox") => "listbox",
                Some("menuitem") => "menuitem",
                Some("menuitemradio") => "menuitemradio",
                Some("option") => "option",
                Some("treeitem") => "treeitem",
                Some("checkbox") => "checkbox",
                Some("tab") => "tab",
                Some("switch") => "switch",
                Some("combobox") => "combobox",
                _ if self.seat.is_some() || self.native_slot.is_some() => "region",
                _ => "container",
            }
        };
        let own_z_layer = if self.dom_role.as_deref() == Some("dialog") {
            "dialog"
        } else if self.portal
            || self.anchored_menu
            || matches!(
                role,
                "menu" | "listbox" | "menuitem" | "menuitemradio" | "option"
            )
        {
            "popup"
        } else {
            "base"
        };
        let z_layer = super::bbox_probe::effective_layer(own_z_layer);
        let key = if is_composer_card {
            "region:composer.card".into()
        } else if is_approval_node && role != "button" {
            format!("react-approval:{}", self.id)
        } else if role == "icon" {
            format!("icon:{namespace}:{}", self.id)
        } else if role == "tab-label" {
            let short: String = label.chars().take(48).collect();
            format!("tab-label:{short}")
        } else if let Some(slot) = &self.native_slot {
            format!("slot:{slot}")
        } else if let Some(seat) = &self.seat {
            match seat.as_str() {
                "session.panel" => "region:session.panel".into(),
                "sidebar.files" => "region:sidebar.files".into(),
                _ => format!("seat:{seat}"),
            }
        } else if let Some(row_key) = &self.row_key {
            format!("row:{row_key}")
        } else if (self.portal || self.anchored_menu || matches!(role, "menu" | "listbox"))
            && (label.contains("仅可查看") || label.contains("工作区内修改"))
        {
            "popup:permission.menu".into()
        } else if self.anchored_menu || matches!(role, "menu" | "listbox") {
            "popup:menu".into()
        } else if role == "dialog" {
            if namespace == "react-workspace" && label.starts_with("设置") {
                "dialog:settings".into()
            } else {
                let short: String = label.chars().take(32).collect();
                format!("dialog:{}", if short.is_empty() { "modal" } else { &short })
            }
        } else if self.input.is_some() {
            format!("{namespace}:input")
        } else if role == "button" && z_layer == "base" && label.starts_with("访问模式") {
            "control:permission.trigger".into()
        } else if role == "button"
            && z_layer == "base"
            && matches!(
                label.as_str(),
                "发送消息" | "发送 · Enter" | "停止" | "继续生成"
            )
        {
            "control:composer.send".into()
        } else if !label.is_empty() {
            let short: String = label.chars().take(48).collect();
            format!("{role}:{short}")
        } else {
            format!("{namespace}#{}", self.id)
        };
        let interactive = (matches!(self.role, Some(Role::Button))
            || self.input.is_some()
            || self.handles("click")
            || matches!(
                role,
                "menuitem"
                    | "menuitemradio"
                    | "option"
                    | "treeitem"
                    | "checkbox"
                    | "tab"
                    | "switch"
                    | "combobox"
            ))
            && !self.disabled;
        let scrollable_child = role == "treeitem"
            || super::bbox_probe::in_scrollable()
            || (z_layer == "popup"
                && matches!(role, "button" | "menuitem" | "menuitemradio" | "option"));
        Some(super::bbox_probe::HostedBboxMeta {
            key,
            role,
            label,
            interactive,
            z_layer,
            scrollable_child,
        })
    }

    pub(super) fn handles(&self, event: &str) -> bool {
        self.events.iter().any(|registered| registered == event)
    }

    pub(super) fn focusable(&self) -> bool {
        self.role.is_some() && !self.disabled
    }

    pub(super) fn shows_keyboard_ring(&self, cx: &App) -> bool {
        !self.disabled
            && !self.selected
            && cx
                .try_global::<HostedKeyboardFocus>()
                .is_some_and(|focus| focus.0)
    }

    pub(super) fn visit<'a>(&'a self, visitor: &mut impl FnMut(&'a Node)) {
        visitor(self);
        for child in &self.children {
            child.visit(visitor);
        }
    }

    pub(super) fn find(&self, predicate: impl Fn(&Node) -> bool + Copy) -> Option<&Node> {
        if predicate(self) {
            Some(self)
        } else {
            self.children.iter().find_map(|child| child.find(predicate))
        }
    }

    pub(super) fn anchored_menu_key_target(
        &self,
        key: &Key,
        focused: impl Fn(&Node) -> bool + Copy,
    ) -> Option<u32> {
        let mut active = None;
        let mut fallback = None;
        self.visit(&mut |popup| {
            if !popup.anchored_menu || !popup.portal {
                return;
            }
            let inside = popup.find(focused);
            let on_anchor = popup.style.position_anchor.as_ref().is_some_and(|name| {
                self.find(|node| node.style.anchor_name.as_ref() == Some(name))
                    .is_some_and(|anchor| anchor.find(focused).is_some())
            });
            if inside.is_some() || on_anchor {
                active = Some((popup, inside));
            }
            fallback = Some((popup, inside));
        });
        let (popup, inside) = match key.key {
            "Escape" => active.or(fallback)?,
            "Tab" => active.filter(|(popup, _)| popup.dom_role.as_deref() == Some("menu"))?,
            _ => return None,
        };
        Some(inside.unwrap_or(popup).id)
    }

    fn element_box(&self, namespace: &'static str, include_chrome: bool) -> gpui::Stateful<Div> {
        let style = &self.style;
        let mut element = div().id((namespace, self.id));
        if !style.flex_none || style.min_width == Some(0.) {
            element = element.min_w_0();
        }
        if style.flex_none
            && !style.full_width
            && style.width.is_none()
            && style.max_width.is_none()
            && style.flex_wrap.is_none()
            && (self.text.is_some()
                || (!self.children.is_empty()
                    && self.children.iter().all(|child| child.is_plain_text())))
        {
            if style.flex_direction.is_none() && style.grid_columns.is_none() {
                element = element.flex().flex_row();
            }
            element = element.whitespace_nowrap();
        }
        let uses_css_layout = react_css_layout::uses_css_layout(self);
        if !uses_css_layout {
            if let Some(columns) = style.grid_columns {
                element = element.grid().grid_cols(columns);
            } else if let Some(direction) = &style.flex_direction {
                element = if direction == "row" {
                    element.flex().flex_row()
                } else {
                    element.flex().flex_col()
                };
            } else if (style.flex_none && style.full_width)
                || style.flex_grow.is_some()
                || ((style.full_width || style.height_fraction.is_some())
                    && !self.children.is_empty()
                    && !self.inline_flow
                    && !self.inline_run)
            {
                element = element.flex().flex_col();
            }
        }
        match style.align_items.as_deref() {
            Some("center") => element = element.items_center(),
            Some("flex-start") => element = element.items_start(),
            Some("flex-end") => element = element.items_end(),
            Some("baseline") => element = element.items_baseline(),
            _ => {}
        }
        element.style().align_self = match style.align_self.as_deref() {
            Some("flex-start") => Some(AlignSelf::FlexStart),
            Some("flex-end") => Some(AlignSelf::FlexEnd),
            Some("center") => Some(AlignSelf::Center),
            _ => None,
        };
        match style.justify_content.as_deref() {
            Some("flex-end") => element = element.justify_end(),
            Some("center") => element = element.justify_center(),
            Some("space-between") => element = element.justify_between(),
            _ => {}
        }
        if style.flex_wrap.as_deref() == Some("wrap") {
            element = element.flex_wrap();
        }
        if style.full_width {
            element = element.w_full();
        }
        if style.clip {
            element = element.overflow_hidden();
        }
        if let Some(cursor) = style.cursor.as_deref().and_then(parse_cursor_style) {
            element = element.cursor(cursor);
        }
        let anchored_portal = self.portal && style.position_anchor.is_some();
        match style.position.as_deref() {
            Some("relative") => element = element.relative(),
            Some("absolute" | "fixed") if !anchored_portal => element = element.absolute(),
            _ => {}
        }
        if style.fill && !anchored_portal {
            element = element.inset_0();
        }
        if !anchored_portal {
            if let Some(top) = style.top {
                element = element.top(px(top));
            } else if style.center_y {
                element = element.top(relative(0.5));
                if style.translate_half_height
                    && let Some(height) = style.height
                {
                    element = element.mt(px(-height / 2.));
                }
            }
            if let Some(right) = style.right {
                element = element.right(px(right));
            }
            if let Some(bottom) = style.bottom {
                element = element.bottom(px(bottom));
            }
            if let Some(left) = style.left {
                element = element.left(px(left));
            } else if let Some(left) = style.left_fraction {
                element = element.left(relative(left));
            }
        }
        element = apply_box_margins(element, style);
        if !uses_css_layout {
            if let Some(gap) = style.gap {
                element = element.gap(px(gap));
            }
            if let Some(gap) = style.row_gap {
                element = element.gap_y(px(gap));
            }
            if let Some(gap) = style.column_gap {
                element = element.gap_x(px(gap));
            }
        }
        if let Some(grow) = style.flex_grow {
            element = element.flex_1();
            if (grow - 1.0).abs() > f32::EPSILON {
                element.style().flex_grow = Some(grow);
            }
        } else if style.flex_none {
            element = element.flex_none();
        }
        if let Some(shrink) = style.flex_shrink {
            element.style().flex_shrink = Some(shrink);
        }
        if let Some(width) = style.max_width_fraction {
            element = element.max_w(gpui::relative(width)).overflow_hidden();
        }
        if let Some(width) = style.width {
            element = element.w(px(width));
        } else if let Some(width) = style.width_fraction {
            element = element.w(gpui::relative(width));
        }
        if let Some(width) = style.max_width {
            element = element.max_w(px(width));
        }
        if let Some(width) = style.min_width {
            element = element.min_w(px(width));
        } else if let Some(frac) = style.min_width_fraction {
            element = element.min_w(gpui::relative(frac));
        }
        if style.text_right {
            element = element.flex().justify_end().text_right().overflow_hidden();
        } else if style.text_center {
            element = element.text_center();
        }
        if style.no_wrap {
            element = element.whitespace_nowrap();
        }
        if style.native_horizontal_scroll {
            element = element.overflow_x_scroll();
        }
        if let Some(lines) = style.line_clamp {
            element = element.line_clamp(lines);
        }
        if include_chrome {
            element = apply_box_chrome(element, style, !uses_css_layout);
        }
        if let Some(opacity) = style.opacity {
            element = element.opacity(opacity);
        }
        if let Some(group) = &style.hover_group {
            element = element.group(group.clone());
        }
        if let Some(GroupOpacity { group, value }) = &style.group_opacity {
            element = element.group_hover(group.clone(), |mut style| {
                style.opacity = Some(*value);
                style
            });
        }
        if self.disabled {
            // DSH-CSS[disabled] 保留宿主收到的透明度，避免提交按钮发送中也被统一降到 40%。
            element = element.opacity(style.opacity.unwrap_or(0.4));
        } else if style.hover_color.is_some() || style.hover_text_color.is_some() {
            let (background, text) = (style.hover_color, style.hover_text_color);
            element = element.hover(move |mut style| {
                if let Some(color) = background {
                    style = style.bg(rgba(color));
                }
                if let Some(color) = text {
                    style = style.text_color(rgba(color));
                }
                style
            });
        }
        element.children(self.svg.iter().cloned().map(|source| HostedIcon {
            id: self.id,
            source,
            sway: style.svg_sway.clone(),
            width: style.width,
            height: px(style.height.unwrap_or_default()),
            height_opt: style.height,
            rotate: style.rotate_icon,
        }))
    }
}

fn apply_box_margins<E: Styled>(mut element: E, style: &Style) -> E {
    // Taffy 0.9.0 divides negative intrinsic flex_fraction by max(1, flex_shrink * basis)
    // and multiplies by max(1, flex_shrink) * basis (`flexbox.rs:1091 vs 1127`), collapsing
    // auto-sized `flex_none` items that carry a negative horizontal margin.
    let clamp_h_margin = |value: f32| {
        if style.flex_none && style.width.is_none() {
            value.max(0.)
        } else {
            value
        }
    };
    if let Some(margin) = &style.margin {
        match margin.as_slice() {
            [all] => element = element.my(px(*all)).mx(px(clamp_h_margin(*all))),
            [vertical, horizontal] => {
                element = element
                    .my(px(*vertical))
                    .mx(px(clamp_h_margin(*horizontal)))
            }
            [top, horizontal, bottom] => {
                element = element
                    .mt(px(*top))
                    .mx(px(clamp_h_margin(*horizontal)))
                    .mb(px(*bottom))
            }
            [top, right, bottom, left] => {
                element = element
                    .mt(px(*top))
                    .mr(px(clamp_h_margin(*right)))
                    .mb(px(*bottom))
                    .ml(px(clamp_h_margin(*left)))
            }
            _ => {}
        }
    }
    if let Some(top) = style.margin_top {
        element = element.mt(px(top));
    }
    if let Some(right) = style.margin_right {
        element = element.mr(px(clamp_h_margin(right)));
    }
    if let Some(bottom) = style.margin_bottom {
        element = element.mb(px(bottom));
    }
    if let Some(left) = style.margin_left {
        element = element.ml(px(clamp_h_margin(left)));
    }
    if style.margin_left_auto {
        element = element.ml_auto();
    }
    if style.margin_right_auto {
        element = element.mr_auto();
    }
    element
}

/// Apply box chrome (padding, radius, height, typography, background, borders, shadows)
/// so native input controls can receive CSS box styling directly without a double outer box.
fn apply_box_chrome<E: Styled>(mut element: E, style: &Style, include_padding: bool) -> E {
    if style.monospace {
        element = element.font_family("Consolas");
    }
    if include_padding {
        if let Some(padding) = &style.padding {
            match padding.as_slice() {
                [all] => element = element.p(px(*all)),
                [vertical, horizontal] => element = element.py(px(*vertical)).px(px(*horizontal)),
                [top, horizontal, bottom] => {
                    element = element.pt(px(*top)).px(px(*horizontal)).pb(px(*bottom))
                }
                [top, right, bottom, left] => {
                    element = element
                        .pt(px(*top))
                        .pr(px(*right))
                        .pb(px(*bottom))
                        .pl(px(*left))
                }
                _ => {}
            }
        }
        if let Some(top) = style.padding_top {
            element = element.pt(px(top));
        }
        if let Some(right) = style.padding_right {
            element = element.pr(px(right));
        }
        if let Some(bottom) = style.padding_bottom {
            element = element.pb(px(bottom));
        }
        if let Some(left) = style.padding_left {
            element = element.pl(px(left));
        }
    }
    if let Some(radius) = style.radius {
        element = element.rounded(px(radius));
    }
    if let Some([tl, tr, br, bl]) = style.corners {
        if let Some(r) = tl {
            element = element.rounded_tl(px(r));
        }
        if let Some(r) = tr {
            element = element.rounded_tr(px(r));
        }
        if let Some(r) = br {
            element = element.rounded_br(px(r));
        }
        if let Some(r) = bl {
            element = element.rounded_bl(px(r));
        }
    }
    if let Some(height) = style.height {
        element = element.h(px(height));
    } else if let Some(height) = style.height_fraction {
        element = element.h(relative(height));
    }
    if let Some(height) = style.min_height {
        element = element.min_h(px(height));
    } else if let Some(height) = style.min_height_fraction {
        element = element.min_h(relative(height));
    }
    if let Some(height) = style.max_height {
        element = element.max_h(px(height));
    } else if let Some(height) = style.max_height_fraction {
        element = element.max_h(relative(height));
    }
    if let Some(size) = style.font_size {
        element = element.text_size(px(size));
    }
    if let Some(line_height) = style.line_height {
        element = element.line_height(px(line_height));
    } else if let Some(scale) = style.line_height_scale {
        element = element.line_height(relative(scale));
    }
    if let Some(weight) = style.font_weight {
        element = element.font_weight(font_weight_scale(weight));
    }
    if style.italic {
        element = element.italic();
    }
    if style.underline {
        element = element.underline();
    }
    if style.line_through {
        element = element.line_through();
    }
    if let Some(color) = style.color {
        element = element.text_color(rgba(color));
    }
    if let Some(background) = style.background_color {
        element = element.bg(rgba(background));
    }
    let mut remaining_shadows = Vec::new();
    if let Some(shadows) = &style.box_shadow {
        for shadow in shadows {
            remaining_shadows.push(gpui::BoxShadow {
                color: rgba(shadow.color).into(),
                offset: point(px(shadow.x), px(shadow.y)),
                blur_radius: px(shadow.blur),
                spread_radius: px(shadow.spread),
            });
        }
    }
    if style.border_width == Some(0.)
        && style.border_color.is_none()
        && style.top_border_width.is_none()
        && style.bottom_border_width.is_none()
        && style.left_border_width.is_none()
        && style.right_border_width.is_none()
    {
        element = element.border_0();
    } else if let Some(border) = style.border_color {
        let width = Some(px(style.border_width.unwrap_or(1.)).into());
        let edges = &mut element.style().border_widths;
        edges.top = width;
        edges.right = width;
        edges.bottom = width;
        edges.left = width;
        element = element.border_color(rgba(border));
    }
    if let Some((width, color)) = style.top_border_width.zip(style.top_border_color) {
        element.style().border_widths.top = Some(px(width).into());
        element = element.border_color(rgba(color));
    }
    if let Some((width, color)) = style.bottom_border_width.zip(style.bottom_border_color) {
        element.style().border_widths.bottom = Some(px(width).into());
        element = element.border_color(rgba(color));
    }
    if let Some((width, color)) = style.left_border_width.zip(style.left_border_color) {
        element.style().border_widths.left = Some(px(width).into());
        element = element.border_color(rgba(color));
    }
    if let Some((width, color)) = style.right_border_width.zip(style.right_border_color) {
        element.style().border_widths.right = Some(px(width).into());
        element = element.border_color(rgba(color));
    }
    if !remaining_shadows.is_empty() {
        element = element.shadow(remaining_shadows);
    }
    element
}

const MULTILINE_INPUT: &str = "DshrReactMultilineInput";
gpui::actions!(dshr_react_host, [SubmitText, InsertNewline]);

pub(super) fn bind_keys(app: &mut App) {
    let context = Some("DshrReactMultilineInput > RokUiInput");
    app.bind_keys([
        KeyBinding::new("enter", SubmitText, context),
        KeyBinding::new("secondary-enter", SubmitText, context),
        KeyBinding::new("shift-enter", InsertNewline, context),
    ]);
}

pub(super) struct TextField {
    pub(super) state: Entity<InputState>,
    pub(super) id: Option<u32>,
    pending: Option<String>,
    pub(super) masked: bool,
    placeholder: String,
    versioned: VersionedEdit,
}

#[derive(Default)]
struct VersionedEdit {
    revision: u64,
    awaiting: bool,
    accepted: String,
}

impl TextField {
    pub(super) fn new(multiline: bool, cx: &mut Context<Conversation>) -> Self {
        Self::with_mask(multiline, false, cx)
    }

    pub(super) fn with_mask(multiline: bool, masked: bool, cx: &mut Context<Conversation>) -> Self {
        Self {
            state: cx.new(|cx| {
                InputState::new(cx)
                    .with_multiline(multiline)
                    .with_masked_text(masked)
            }),
            masked,
            id: None,
            pending: None,
            placeholder: String::new(),
            versioned: VersionedEdit::default(),
        }
    }

    pub(super) fn edited(&mut self, value: &str) -> Option<u32> {
        let id = self.id?;
        self.pending = Some(value.to_owned());
        Some(id)
    }

    pub(super) fn bind(&mut self, field: Option<(u32, &NodeInput)>, cx: &mut App) -> Option<u32> {
        let Some((id, field)) = field else {
            self.id = None;
            self.pending = None;
            return None;
        };
        let remounted = self.id != Some(id);
        let replace = remounted
            || self.pending.is_none() && self.state.read(cx).text().as_ref() != field.value;
        if self.placeholder != field.placeholder || replace {
            self.id = None;
            self.placeholder.clone_from(&field.placeholder);
            self.state.update(cx, |state, cx| {
                state.set_placeholder(field.placeholder.clone(), cx);
                if replace {
                    state.set_text(field.value.clone(), cx);
                }
            });
        }
        if remounted || self.pending.as_deref() == Some(field.value.as_str()) {
            self.pending = None;
        }
        self.id = Some(id);
        (remounted && field.auto_focus).then_some(id)
    }

    pub(super) fn bind_versioned(
        &mut self,
        id: u32,
        field: &NodeInput,
        window: &mut Window,
        cx: &mut App,
    ) {
        let remounted = self.id != Some(id);
        if !remounted {
            let version = &self.versioned;
            let unchanged = version.revision == field.edit_revision
                && !version.awaiting
                && version.accepted == field.value
                && self.placeholder == field.placeholder;
            if unchanged
                || field.edit_revision < version.revision
                || composing(&self.state, window, cx)
            {
                return;
            }
        }
        self.versioned.revision = field.edit_revision;
        self.versioned.awaiting = false;
        self.versioned.accepted.clone_from(&field.value);
        self.bind(Some((id, field)), cx);
    }

    pub(super) fn edited_versioned(&mut self, value: &str) -> Option<u64> {
        if !self.versioned.awaiting && self.versioned.accepted == value {
            return None;
        }
        self.versioned.awaiting = true;
        self.versioned.revision += 1;
        Some(self.versioned.revision)
    }
}

pub(super) fn composing(input: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    input.update(cx, |input, cx| {
        input.marked_text_range(window, cx).is_some()
    })
}

pub(super) struct Key {
    pub(super) key: &'static str,
    pub(super) modifiers: Modifiers,
    pub(super) repeat: bool,
}

impl Key {
    pub(super) fn fields(&self) -> Value {
        json!({"key":self.key, "shift":self.modifiers.shift, "alt":self.modifiers.alt,
            "control":self.modifiers.control, "platform":self.modifiers.platform, "repeat":self.repeat})
    }

    pub(super) fn from_event(event: &KeyDownEvent) -> Option<Self> {
        Some(Self {
            key: match event.keystroke.key.as_str() {
                "enter" => "Enter",
                "escape" => "Escape",
                "up" => "ArrowUp",
                "down" => "ArrowDown",
                "left" => "ArrowLeft",
                "right" => "ArrowRight",
                "home" => "Home",
                "end" => "End",
                "tab" => "Tab",
                "space" | " " => " ",
                _ => return None,
            },
            modifiers: event.keystroke.modifiers,
            repeat: event.is_held,
        })
    }
}

pub(super) enum Event {
    Click,
    ContextMenu(gpui::Point<Pixels>),
    RowDragStart,
    MouseDown(usize),
    MouseMove,
    Pointer(&'static str),
    PointerPosition(&'static str, gpui::Point<Pixels>, bool),
    ZoomWheel(gpui::Point<Pixels>, gpui::Point<Pixels>),
    Focus,
    Key(Key),
    SubmitText,
}

impl Event {
    pub(super) fn control_message(&self, keys: &[&str]) -> Option<(&'static str, Value)> {
        match self {
            Self::Click => Some(("click", Value::Null)),
            Self::Focus => Some(("focus", Value::Null)),
            Self::Key(key) if keys.contains(&key.key) => Some(("key", key.fields())),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) enum Keyboard {
    #[default]
    None,
    Bubble,
    Capture,
}

pub(super) enum FocusStyle {
    Fill,
    Ring,
}

pub(super) struct Focus<'a> {
    pub(super) handle: &'a FocusHandle,
    pub(super) index: Option<usize>,
    pub(super) style: FocusStyle,
}

pub(super) struct Scroll<'a> {
    pub(super) handle: Option<&'a ScrollHandle>,
    pub(super) max_height: Option<f32>,
    pub(super) shrink: bool,
}

#[derive(Clone, Default)]
pub(super) struct Geometry {
    last: Rc<Cell<Option<[f32; 8]>>>,
}

impl Geometry {
    pub(super) fn track(
        &self,
        scroll: Option<ScrollHandle>,
        worker: Sender<Value>,
        serial: u64,
        id: u32,
    ) -> impl IntoElement + use<> {
        let last = self.last.clone();
        canvas(|_, _, _| (), move |bounds, (), _, _| {
            let (viewport, offset, extra) = scroll.as_ref().map_or(
                (bounds, Point::default(), Size::default()),
                |handle| (handle.bounds(), handle.offset(), handle.max_offset()),
            );
            let extent = viewport.size + extra;
            let metrics = [viewport.origin.x.into(), viewport.origin.y.into(), (-offset.x).into(),
                (-offset.y).into(), extent.width.into(), extent.height.into(),
                viewport.size.width.into(), viewport.size.height.into()];
            if last.get() != Some(metrics) && worker.try_send(json!({
                "kind": "event", "event": "geometry", "serial": serial, "id": id,
                "x": metrics[0], "y": metrics[1], "left": metrics[2], "top": metrics[3],
                "width": metrics[4], "height": metrics[5], "viewport": metrics[6], "viewportHeight": metrics[7],
            })).is_ok() {
                last.set(Some(metrics));
            }
        }).absolute().inset_0()
    }
}

#[derive(Deserialize)]
pub(super) struct HorizontalRequest {
    left: Option<f32>,
    top: Option<f32>,
    delta: Option<f32>,
    #[serde(default)]
    end: bool,
}

impl HorizontalRequest {
    pub(super) fn document_offset(&self, previous: gpui::Point<Pixels>) -> gpui::Point<Pixels> {
        point(
            self.left.map_or(previous.x, |left| px(-left.max(0.))),
            self.top.map_or(previous.y, |top| px(-top.max(0.))),
        )
    }
}

#[derive(Clone, Default)]
pub(super) struct HorizontalScroll {
    handle: ScrollHandle,
    geometry: Rc<Cell<Option<(f32, f32, f32)>>>,
    end: Rc<Cell<bool>>,
}

impl HorizontalScroll {
    pub(super) fn request(&self, request: HorizontalRequest) {
        if request.end {
            self.end.set(true);
        } else {
            let left = request.left.unwrap_or_else(|| {
                f32::from(-self.handle.offset().x) + request.delta.unwrap_or_default()
            });
            self.handle.set_offset(point(
                -px(left.clamp(0., f32::from(self.handle.max_offset().width))),
                px(0.),
            ));
        }
    }

    fn attach(
        &self,
        element: gpui::Stateful<Div>,
        worker: Sender<Value>,
        serial: u64,
        id: u32,
    ) -> gpui::Stateful<Div> {
        let scroll = self.clone();
        let wheel = worker.clone();
        let handle = self.handle.clone();
        element
            .overflow_x_scroll()
            .track_scroll(&self.handle)
            .on_scroll_wheel(move |event, window, cx| {
                if handle.max_offset().width <= px(0.) {
                    return;
                }
                let delta = event.delta.pixel_delta(px(16.));
                if delta.y != px(0.) {
                    let _ = wheel
                        .try_send(json!({"kind":"event", "event":"wheel", "serial":serial,
                        "id":id, "deltaX":f32::from(delta.x), "deltaY":f32::from(delta.y)}));
                } else {
                    let x = (handle.offset().x - delta.x).clamp(-handle.max_offset().width, px(0.));
                    handle.set_offset(point(x, px(0.)));
                    window.refresh();
                }
                cx.stop_propagation();
            })
            .child(
                canvas(
                    move |_, window, _| {
                        let max = scroll.handle.max_offset().width;
                        let left = -scroll.handle.offset().x;
                        let viewport = scroll.handle.bounds().size.width;
                        if scroll.end.replace(false) && left != max {
                            let handle = scroll.handle.clone();
                            window.on_next_frame(move |window, _| {
                                handle.set_offset(point(-max, px(0.)));
                                window.refresh();
                            });
                            return;
                        }
                        let metrics = (
                            f32::from(left),
                            f32::from(viewport + max),
                            f32::from(viewport),
                        );
                        if scroll.geometry.replace(Some(metrics)) != Some(metrics) {
                            let _ = worker.try_send(
                                json!({"kind":"event", "event":"geometry", "serial":serial,
                            "id":id, "left":metrics.0, "width":metrics.1, "viewport":metrics.2}),
                            );
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_0(),
            )
    }
}

#[derive(Default)]
pub(super) struct Presentation<'a> {
    pub(super) native: Option<AnyElement>,
    pub(super) focus: Option<Focus<'a>>,
    pub(super) keyboard: Keyboard,
    pub(super) bubble_mouse_down: bool,
    pub(super) pointer_serial: u64,
    pub(super) viewport: Option<Size<Pixels>>,
    pub(super) row_drag: Option<u64>,
    pub(super) panel_grip: Option<(&'a FloatingPanel, PanelGrip)>,
    pub(super) highlighted: bool,
    pub(super) scroll: Option<Scroll<'a>>,
    pub(super) geometry: Option<(&'a Geometry, Sender<Value>, u64)>,
    pub(super) horizontal: Option<(&'a HorizontalScroll, Sender<Value>, u64)>,
    pub(super) image: Option<ImageSource>,
    pub(super) input: Option<&'a Entity<InputState>>,
    pub(super) markdown: Option<MarkdownPresentation<'a>>,
    pub(super) inline_width: Option<Pixels>,
    pub(super) anchor: Option<PopupAnchor>,
    #[cfg(test)]
    pub(super) hover_probe: Option<Rc<Cell<bool>>>,
    #[cfg(test)]
    pub(super) bounds_probe: Option<&'a ScrollHandle>,
    #[cfg(test)]
    pub(super) input_field_probe: Option<PopupAnchor>,
}

impl<'a> Presentation<'a> {
    pub(super) fn control(handle: Option<&'a FocusHandle>, style: FocusStyle) -> Self {
        Self {
            focus: handle.map(|handle| Focus {
                handle,
                index: None,
                style,
            }),
            keyboard: if handle.is_some() {
                Keyboard::Bubble
            } else {
                Keyboard::None
            },
            ..Self::default()
        }
    }
}

pub(super) type PopupAnchor = Rc<Cell<Option<Bounds<Pixels>>>>;

#[derive(Default)]
pub(super) struct MenuScrolls {
    handles: HashMap<u32, ScrollHandle>,
    targets: HashMap<u32, (u32, PopupAnchor)>,
}

impl MenuScrolls {
    pub(super) fn bind(&mut self, tree: Option<&Node>, anchors: &HashMap<String, PopupAnchor>) {
        let mut previous = std::mem::take(self);
        if let Some(tree) = tree {
            tree.visit(&mut |node| {
                if node.portal && node.anchored_menu {
                    self.bind_menu(node, None, anchors, &mut previous);
                }
            });
        }
    }

    fn bind_menu(
        &mut self,
        node: &Node,
        scroll: Option<u32>,
        anchors: &HashMap<String, PopupAnchor>,
        previous: &mut Self,
    ) {
        let scroll = if node.style.scroll {
            self.handles.insert(
                node.id,
                previous.handles.remove(&node.id).unwrap_or_default(),
            );
            Some(node.id)
        } else {
            scroll
        };
        if let Some(scroll) = scroll.filter(|scroll| node.focusable() && *scroll != node.id) {
            let bounds = node
                .style
                .anchor_name
                .as_ref()
                .and_then(|name| anchors.get(name))
                .cloned()
                .or_else(|| previous.targets.remove(&node.id).map(|(_, bounds)| bounds))
                .unwrap_or_default();
            self.targets.insert(node.id, (scroll, bounds));
        }
        for child in node.children.iter().filter(|child| !child.portal) {
            self.bind_menu(child, scroll, anchors, previous);
        }
    }

    pub(super) fn handle(&self, id: u32) -> Option<&ScrollHandle> {
        self.handles.get(&id)
    }

    pub(super) fn bounds(&self, id: u32) -> Option<PopupAnchor> {
        self.targets.get(&id).map(|(_, bounds)| bounds.clone())
    }

    pub(super) fn target(&self, id: u32) -> Option<(ScrollHandle, PopupAnchor)> {
        let (scroll, bounds) = self.targets.get(&id)?;
        Some((self.handle(*scroll)?.clone(), bounds.clone()))
    }
}

pub(super) fn reveal_scroll_target(
    scroll: &ScrollHandle,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let viewport = scroll.bounds();
    let delta = if bounds.top() < viewport.top() {
        viewport.top() - bounds.top()
    } else if bounds.bottom() > viewport.bottom() {
        viewport.bottom() - bounds.bottom()
    } else {
        return;
    };
    let mut offset = scroll.offset();
    offset.y = (offset.y + delta).clamp(-scroll.max_offset().height, px(0.));
    scroll.set_offset(offset);
    window.refresh();
}

pub(super) fn modal_overlay(content: AnyElement) -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000066))
        .child(content)
}

#[derive(Clone, Default)]
pub(super) struct AfterPaintFocus(Rc<Cell<Option<FocusHandle>>>);

impl AfterPaintFocus {
    pub(super) fn set(&self, focus: FocusHandle) {
        self.0.set(Some(focus));
    }

    pub(super) fn clear(&self) {
        self.0.take();
    }

    pub(super) fn after_paint(&self, is_current: impl Fn(&App) -> bool + 'static) -> Div {
        let pending = self.clone();
        let is_current = Rc::new(is_current);
        div().absolute().size_0().child(canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                if let Some(focus) = pending.0.take() {
                    let is_current = is_current.clone();
                    window.on_next_frame(move |window, cx| {
                        if is_current(cx) {
                            FloatingPanel::focus(window, &focus);
                        }
                    });
                }
            },
        ))
    }
}

#[derive(Clone, Copy)]
pub(super) enum PanelGrip {
    Title,
    Corner,
}

#[derive(Clone, Copy)]
struct PanelDrag {
    grip: PanelGrip,
    pointer: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

#[derive(Clone, Default)]
pub(super) struct FloatingPanel {
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Rc<Cell<Option<PanelDrag>>>,
}

impl FloatingPanel {
    const MIN_WIDTH: f32 = 220.;
    const MIN_HEIGHT: f32 = 140.;

    pub(super) fn bounds(&self, viewport: Size<Pixels>) -> Bounds<Pixels> {
        let bounds = self.bounds.get().unwrap_or_else(|| {
            let width = (viewport.width * 0.66).clamp(px(Self::MIN_WIDTH), px(780.));
            Bounds {
                origin: point(viewport.width - width - px(24.), px(52.)),
                size: size(width, (viewport.height * 0.76).max(px(Self::MIN_HEIGHT))),
            }
        });
        Self::fit(bounds, viewport)
    }

    fn fit(bounds: Bounds<Pixels>, viewport: Size<Pixels>) -> Bounds<Pixels> {
        let size = size(
            bounds.size.width.min(viewport.width),
            bounds.size.height.min(viewport.height),
        );
        Bounds {
            origin: point(
                bounds.origin.x.clamp(px(0.), viewport.width - size.width),
                bounds.origin.y.clamp(px(0.), viewport.height - size.height),
            ),
            size,
        }
    }

    fn begin(&self, grip: PanelGrip, pointer: Point<Pixels>, viewport: Size<Pixels>) {
        self.drag.set(Some(PanelDrag {
            grip,
            pointer,
            bounds: self.bounds(viewport),
        }));
    }

    fn update(&self, drag: PanelDrag, pointer: Point<Pixels>, viewport: Size<Pixels>) -> bool {
        let delta = pointer - drag.pointer;
        let mut bounds = drag.bounds;
        match drag.grip {
            PanelGrip::Title => bounds.origin += delta,
            PanelGrip::Corner => {
                // Leave room for the original preview header, even if the viewport shrinks mid-gesture.
                let min_width = px(Self::MIN_WIDTH).min(bounds.size.width);
                let min_height = px(Self::MIN_HEIGHT).min(bounds.size.height);
                bounds.origin.x = bounds
                    .origin
                    .x
                    .min((viewport.width - min_width).max(px(0.)));
                bounds.origin.y = bounds
                    .origin
                    .y
                    .min((viewport.height - min_height).max(px(0.)));
                let available = size(
                    viewport.width - bounds.origin.x,
                    viewport.height - bounds.origin.y,
                );
                bounds.size.width = (bounds.size.width + delta.x)
                    .clamp(min_width.min(available.width), available.width);
                bounds.size.height = (bounds.size.height + delta.y)
                    .clamp(min_height.min(available.height), available.height);
            }
        }
        let bounds = Self::fit(bounds, viewport);
        let changed = self.bounds(viewport) != bounds;
        if changed {
            self.bounds.set(Some(bounds));
        }
        changed
    }

    pub(super) fn track_drag(&self) -> impl IntoElement + use<> {
        let panel = self.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let moving = panel.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if let Some(drag) = moving.drag.get() {
                        if !event.dragging() {
                            moving.drag.set(None);
                            return;
                        }
                        if moving.update(drag, event.position, window.viewport_size()) {
                            window.refresh();
                        }
                        cx.stop_propagation();
                    }
                });
                let release = panel.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && let Some(drag) = release.drag.take()
                    {
                        if release.update(drag, event.position, window.viewport_size()) {
                            window.refresh();
                        }
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    pub(super) fn focus(window: &mut Window, handle: &FocusHandle) {
        #[cfg(target_os = "windows")]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows::Win32::{
                Foundation::HWND,
                UI::Input::KeyboardAndMouse::{GetFocus, SetFocus},
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

            // A hidden native child can still own the foreground window's keyboard focus.
            if let Ok(raw) = HasWindowHandle::window_handle(window)
                && let RawWindowHandle::Win32(raw) = raw.as_raw()
            {
                let hwnd = HWND(raw.hwnd.get() as _);
                unsafe {
                    if GetForegroundWindow() == hwnd.0 && GetFocus() != hwnd {
                        let _ = SetFocus(Some(hwnd));
                    }
                }
            }
        }
        window.focus(handle);
    }
}

#[cfg(test)]
mod floating_panel_tests {
    use super::*;

    #[test]
    fn panel_stays_within_viewport_during_move_and_resize() {
        let panel = FloatingPanel::default();
        let viewport = size(px(1000.), px(750.));
        let initial = panel.bounds(viewport);
        panel.begin(PanelGrip::Title, initial.origin, viewport);
        let move_drag = panel.drag.take().unwrap();
        assert!(panel.update(move_drag, point(px(-200.), px(1000.)), viewport));
        let moved = panel.bounds(viewport);
        assert_eq!(
            moved.origin,
            point(px(0.), viewport.height - initial.size.height)
        );
        assert_eq!(moved.size, initial.size);

        let corner = moved.bottom_right();
        panel.begin(PanelGrip::Corner, corner, viewport);
        let resize_drag = panel.drag.take().unwrap();
        assert!(panel.update(resize_drag, moved.origin, viewport));
        let resized = panel.bounds(viewport);
        assert_eq!(resized.origin, moved.origin);
        assert_eq!(resized.size, size(px(220.), px(140.)));

        let smaller_viewport = size(px(168.), px(112.));
        panel.update(resize_drag, corner, smaller_viewport);
        let contained = panel.bounds(smaller_viewport);
        assert_eq!(contained.origin, point(px(0.), px(0.)));
        assert_eq!(contained.size, smaller_viewport);
    }
}

#[cfg(test)]
#[test]
fn anchored_menu_keys_follow_the_focused_popup_or_anchor() {
    let tree: Node = serde_json::from_value(json!({"id":1,"events":[],"children":[
        {"id":2,"events":[],"style":{"anchorName":"first"},"children":[]},
        {"id":3,"events":[],"style":{"anchorName":"second"},"children":[]},
        {"id":4,"events":[],"portal":true,"anchoredMenu":true,"domRole":"menu",
            "style":{"positionAnchor":"first"}, "children":[{"id":5,"events":[],"children":[]}]},
        {"id":6,"events":[],"portal":true,"anchoredMenu":true,"domRole":"dialog",
            "style":{"positionAnchor":"second"}, "children":[{"id":7,"events":[],"children":[]}]},
    ]}))
    .unwrap();
    let key = |key| Key {
        key,
        modifiers: Default::default(),
        repeat: false,
    };
    assert_eq!(
        tree.anchored_menu_key_target(&key("Escape"), |node| node.id == 5),
        Some(5)
    );
    assert_eq!(
        tree.anchored_menu_key_target(&key("Escape"), |node| node.id == 3),
        Some(6)
    );
    assert_eq!(
        tree.anchored_menu_key_target(&key("Tab"), |node| node.id == 2),
        Some(4)
    );
    assert_eq!(
        tree.anchored_menu_key_target(&key("Tab"), |node| node.id == 7),
        None
    );
}

#[cfg(test)]
#[test]
fn style_maps_font_weights_decorations_margins_and_side_borders() {
    assert_eq!(font_weight_scale(400.), FontWeight::NORMAL);
    assert_eq!(font_weight_scale(500.), FontWeight::MEDIUM);
    assert_eq!(font_weight_scale(600.), FontWeight::SEMIBOLD);
    assert_eq!(font_weight_scale(700.), FontWeight::BOLD);

    let style: Style = serde_json::from_value(json!({
        "marginLeft": -6.0,
        "fontWeight": 600.0,
        "italic": true,
        "underline": true,
        "lineThrough": true,
        "leftBorderWidth": 1.0,
        "leftBorderColor": 0x112233ff_u32,
        "rightBorderWidth": 2.0,
        "rightBorderColor": 0x445566ff_u32,
    }))
    .unwrap();
    assert_eq!(style.margin_left, Some(-6.0));
    assert_eq!(style.font_weight, Some(600.0));
    assert!(style.italic);
    assert!(style.underline);
    assert!(style.line_through);
    assert_eq!(style.left_border_width, Some(1.0));
    assert_eq!(style.left_border_color, Some(0x112233ff));
    assert_eq!(style.right_border_width, Some(2.0));
    assert_eq!(style.right_border_color, Some(0x445566ff));
}

#[cfg(test)]
#[test]
#[ignore = "requires a hidden GPUI window"]
fn hover_display_renders_without_reentrant_entity_borrow() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    struct HoverProbeView {
        host: Entity<Conversation>,
        tree: Node,
    }
    impl gpui::Render for HoverProbeView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tree = &self.tree;
            self.host.update(cx, |_, host_cx| {
                let owner = host_cx.entity();
                let present = |_: &Node| Presentation::default();
                let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
                Surface {
                    namespace: "react-workspace",
                    show_portals: false,
                    inline_text: false,
                    omit_native_slot: None,
                    markdown: None,
                    present: &present,
                    on_event,
                }
                .render_on(tree, &owner, host_cx)
            })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(24.), px(24.)), size(px(640.), px(480.)));
            let tree: Node = serde_json::from_value(json!({
                "id": 1, "tag": "div", "events": [],
                "style": { "hoverDisplaySource": true, "flexDirection": "row", "width": 240.0, "height": 32.0 },
                "children": [
                    { "id": 2, "tag": "div", "events": [],
                      "style": { "hoverDisplay": { "source": 1, "showWhenHovered": false }, "width": 40.0, "height": 20.0 },
                      "children": [] },
                    { "id": 3, "tag": "div", "events": [],
                      "style": { "hoverDisplay": { "source": 1, "showWhenHovered": true }, "width": 60.0, "height": 20.0 },
                      "children": [] }
                ]
            }))
            .unwrap();
            let host = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let entity_id = host.entity_id();
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| HoverProbeView { host: host.clone(), tree }),
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            app.default_global::<HostedHoverSources>().0.insert((entity_id, "react-workspace", 1));
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            app.default_global::<HostedHoverSources>().0.clear();
            let _ = send.send(());
            app.quit();
        });
    received.recv().unwrap();
}

#[cfg(test)]
#[test]
#[ignore = "requires a hidden GPUI window"]
fn session_row_timestamp_and_section_header_layout() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    struct LayoutProbeView {
        host: Entity<Conversation>,
        tree: Node,
        probes: HashMap<u32, ScrollHandle>,
    }
    impl gpui::Render for LayoutProbeView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tree = &self.tree;
            let probes = &self.probes;
            self.host.update(cx, |_, host_cx| {
                let owner = host_cx.entity();
                let present = |node: &Node| Presentation {
                    bounds_probe: probes.get(&node.id),
                    ..Default::default()
                };
                let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
                div().w(px(264.)).flex().flex_col().child(
                    Surface {
                        namespace: "react-workspace",
                        show_portals: false,
                        inline_text: false,
                        omit_native_slot: None,
                        markdown: None,
                        present: &present,
                        on_event,
                    }
                    .render_on(tree, &owner, host_cx),
                )
            })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.)));
            let header: Value = json!({
                "id": 15, "tag": "div", "events": [],
                "style": {
                    "height": 36.0, "paddingLeft": 12.0, "paddingRight": 1.0, "marginBottom": 0.0,
                    "flexNone": true, "justifyContent": "flex-end", "alignItems": "center",
                    "gap": 4.0, "flexDirection": "row", "clip": true
                },
                "children": [
                    {
                        "id": 2, "tag": "span", "events": [],
                        "style": {
                            "noWrap": true, "minWidth": 0.0,
                            "flexGrow": true, "lineHeight": 20.0, "position": "relative", "left": -1.0,
                            "clip": true, "flexDirection": "row", "alignItems": "center"
                        },
                        "children": [{ "id": 101, "events": [], "text": "工作区", "style": {}, "children": [] }]
                    },
                    {
                        "id": 6, "tag": "div", "events": [],
                        "style": {
                            "width": 28.0, "flexNone": true, "alignItems": "center",
                            "paddingLeft": 0.0, "flexDirection": "row"
                        },
                        "children": [
                            {
                                "id": 5, "tag": "div", "events": [],
                                "style": {
                                    "fullWidth": true, "height": 28.0, "flexNone": true,
                                    "alignItems": "center", "gap": 0.0, "margin": [0.0], "padding": [0.0],
                                    "flexDirection": "row", "clip": true
                                },
                                "children": [
                                    {
                                        "id": 4, "tag": "button", "role": "button", "label": "搜索会话", "events": [],
                                        "style": { "width": 28.0, "height": 28.0, "flexNone": true, "padding": [0.0], "flexDirection": "row" },
                                        "children": []
                                    }
                                ]
                            }
                        ]
                    },
                    {
                        "id": 13, "tag": "div", "events": [],
                        "style": {
                            "maxWidth": 60.0, "flexNone": true, "alignItems": "center",
                            "gap": 4.0, "flexDirection": "row", "clip": true
                        },
                        "children": [
                            {
                                "id": 10, "tag": "div", "events": [], "style": {},
                                "children": [
                                    {
                                        "id": 9, "tag": "div", "events": [], "style": {},
                                        "children": [
                                            {
                                                "id": 8, "tag": "button", "role": "button", "label": "视图选项", "events": [],
                                                "style": { "width": 28.0, "height": 28.0, "flexNone": true, "padding": [0.0], "flexDirection": "row" },
                                                "children": []
                                            }
                                        ]
                                    }
                                ]
                            },
                            {
                                "id": 12, "tag": "button", "role": "button", "label": "添加工作区", "events": [],
                                "style": { "width": 28.0, "height": 28.0, "flexNone": true, "padding": [0.0], "flexDirection": "row" },
                                "children": []
                            }
                        ]
                    }
                ]
            });
            let row: Value = json!({
                "id": 80, "tag": "div", "role": "button", "events": [],
                "style": {
                    "alignItems": "center", "gap": 0.0, "leftBorderWidth": 3.0, "leftBorderColor": 0,
                    "rightBorderWidth": 3.0, "rightBorderColor": 0, "padding": [0.0, 8.0], "paddingLeft": 9.0,
                    "flexDirection": "row", "height": 32.0, "fullWidth": true, "flexNone": true
                },
                "children": [
                    { "id": 66, "tag": "span", "events": [], "style": { "width": 16.0, "height": 20.0, "flexNone": true }, "children": [] },
                    {
                        "id": 68, "tag": "span", "events": [],
                        "style": { "noWrap": true, "clip": true, "minWidth": 0.0, "fontSize": 14.0, "lineHeight": 20.0, "margin": [0.0, 12.0, 0.0, 6.0], "flexGrow": true, "flexDirection": "row", "alignItems": "center" },
                        "children": [{ "id": 67, "events": [], "text": "未命名", "style": {}, "children": [] }]
                    },
                    {
                        "id": 71, "tag": "span", "events": [],
                        "style": { "flexNone": true, "alignItems": "center", "gap": 6.0, "flexDirection": "row" },
                        "children": [
                            {
                                "id": 70, "tag": "span", "events": [],
                                "style": { "flexNone": true, "marginRight": -1.0, "fontSize": 10.0, "lineHeight": 16.0 },
                                "children": [{ "id": 69, "events": [], "text": "17天", "style": {}, "children": [] }]
                            }
                        ]
                    }
                ]
            });
            let tree: Node = serde_json::from_value(json!({
                "id": 1, "tag": "div", "events": [],
                "style": { "flexDirection": "column", "fullWidth": true },
                "children": [header, row]
            }))
            .unwrap();
            let mut probes = HashMap::new();
            for id in [4u32, 8, 12, 70, 71, 80] {
                probes.insert(id, ScrollHandle::new());
            }
            let host = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| LayoutProbeView { host: host.clone(), tree, probes: probes.clone() }),
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            let b4 = probes[&4].bounds();
            let b8 = probes[&8].bounds();
            let b12 = probes[&12].bounds();
            let b70 = probes[&70].bounds();
            let b71 = probes[&71].bounds();
            let b80 = probes[&80].bounds();
            let fx = |v: Pixels| f32::from(v);
            assert!(fx(b71.size.width) >= 14.0, "wnFoaW_rowResting collapsed: {:?}", b71);
            assert!(fx(b70.size.width) >= 14.0, "wnFoaW_time collapsed: {:?}", b70);
            assert!(fx(b70.right()) <= 264.0 - 8.0 + 0.5, "wnFoaW_time overflowed row {:?}: {:?}", b80, b70);
            assert!((fx(b4.left()) - 171.0).abs() <= 1.0, "search btn left: {:?}", b4);
            assert!((fx(b8.left()) - 203.0).abs() <= 1.0, "view options btn left: {:?}", b8);
            assert!((fx(b12.left()) - 235.0).abs() <= 1.0, "add workspace btn left: {:?}", b12);
            let _ = send.send(());
            app.quit();
        });
    received.recv().unwrap();
}

#[test]
fn docked_markdown_preview_fills_width() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions, point, size};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("desktop");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    struct PreviewProbeView {
        host: Entity<Conversation>,
        tree: Node,
        md: Markdown,
        scroll_20: ScrollHandle,
        probes: HashMap<u32, ScrollHandle>,
    }
    impl gpui::Render for PreviewProbeView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tree = &self.tree;
            let md = &self.md;
            let scroll_20 = &self.scroll_20;
            let probes = &self.probes;
            self.host.update(cx, |_, host_cx| {
                let owner = host_cx.entity();
                let present = |node: &Node| Presentation {
                    bounds_probe: (node.id != 20).then(|| probes.get(&node.id)).flatten(),
                    scroll: (node.id == 20).then_some(Scroll {
                        handle: Some(scroll_20),
                        max_height: None,
                        shrink: true,
                    }),
                    markdown: node.markdown.as_ref().map(|_| MarkdownPresentation {
                        quote_transcript: false,
                        renderer: md,
                        resources: None,
                        font_size: 14.,
                    }),
                    ..Default::default()
                };
                let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
                div().w(px(580.)).h(px(672.)).flex().flex_col().child(
                    Surface {
                        namespace: "react-tool-card",
                        show_portals: false,
                        inline_text: true,
                        omit_native_slot: None,
                        markdown: None,
                        present: &present,
                        on_event,
                    }
                    .render_on(tree, &owner, host_cx),
                )
            })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(0.), px(0.)), size(px(800.), px(800.)));
            let tree: Node = serde_json::from_value(json!({
                "id": 22, "tag": "div", "events": [],
                "style": { "fullWidth": true, "flexDirection": "column", "flexGrow": true, "minWidth": 0.0, "heightFraction": 1.0, "minHeight": 0.0 },
                "children": [
                    {
                        "id": 21, "tag": "div", "events": [],
                        "style": { "fullWidth": true, "flexGrow": true, "minWidth": 0.0, "minHeight": 0.0, "flexDirection": "row", "position": "relative" },
                        "children": [
                            {
                                "id": 20, "tag": "div", "events": [], "previewBody": true, "previewWrap": true,
                                "style": { "flexGrow": true, "minWidth": 0.0, "minHeight": 0.0, "scroll": true, "flexDirection": "column", "fullWidth": true, "noWrap": false },
                                "children": [
                                    {
                                        "id": 32, "tag": "div", "events": [],
                                        "style": { "minWidth": 0.0, "fullWidth": true, "noWrap": false, "padding": [10.0, 12.0], "flexNone": true },
                                        "children": [
                                            {
                                                "id": 31, "tag": "div", "events": [],
                                                "markdown": "# History Workspace\n\nSample parity file.\n",
                                                "style": { "fullWidth": true },
                                                "children": []
                                            }
                                        ]
                                    }
                                ]
                            }
                        ]
                    }
                ]
            }))
            .unwrap();
            let mut probes = HashMap::new();
            for id in [22u32, 21, 32, 31] {
                probes.insert(id, ScrollHandle::new());
            }
            let scroll_20 = ScrollHandle::new();
            let host = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| PreviewProbeView {
                            host: host.clone(),
                            tree,
                            md: Markdown::default(),
                            scroll_20: scroll_20.clone(),
                            probes: probes.clone(),
                        })
                    },
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            let b22 = probes[&22].bounds();
            let b21 = probes[&21].bounds();
            let b20 = scroll_20.bounds();
            let b32 = probes[&32].bounds();
            let b31 = probes[&31].bounds();
            println!("b22={b22:?}\nb21={b21:?}\nb20={b20:?}\nb32={b32:?}\nb31={b31:?}");
            assert!(
                b31.size.width > px(400.) && b31.size.height < px(150.),
                "markdown preview collapsed: b22={b22:?} b21={b21:?} b20={b20:?} b32={b32:?} b31={b31:?}"
            );
            let _ = send.send(());
            app.quit();
        });
    received.recv().unwrap();
}

pub(super) struct MarkdownPresentation<'a> {
    pub(super) quote_transcript: bool,
    pub(super) renderer: &'a Markdown,
    pub(super) resources: Option<SessionResourceTarget>,
    pub(super) font_size: f32,
}

type EventHandler = dyn Fn(&mut Conversation, u32, Event, &mut Window, &mut Context<Conversation>);

enum FlowItem {
    Text(String),
    Element {
        element: AnyElement,
        measure: Option<(String, f32)>,
    },
}

#[derive(Default)]
pub(super) struct VirtualLists {
    states: HashMap<u32, gpui::ListState>,
}

#[allow(dead_code)]
impl VirtualLists {
    pub(super) fn sync(&mut self, id: u32, item_count: usize) -> gpui::ListState {
        if let Some(state) = self.states.get(&id) {
            if state.item_count() != item_count {
                state.reset(item_count);
            }
            return state.clone();
        }
        let state = gpui::ListState::new(item_count, gpui::ListAlignment::Top, px(160.));
        self.states.insert(id, state.clone());
        state
    }

    pub(super) fn retain_only(&mut self, active: &HashSet<u32>) {
        self.states.retain(|id, _| active.contains(id));
    }

    pub(super) fn render(
        state: gpui::ListState,
        render_item: impl Fn(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> AnyElement {
        gpui::list(state, render_item)
            .size_full()
            .into_any_element()
    }
}

#[derive(IntoElement)]
struct InlineFlow {
    items: Vec<FlowItem>,
    max_width: Option<Pixels>,
    selection: Option<(u32, SelectionSurface)>,
}

impl RenderOnce for InlineFlow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Pure-text fast path: let GPUI's native text shaper wrap in one pass
        // instead of creating a flex item + layout_line call per CJK character.
        if !self
            .items
            .iter()
            .any(|item| matches!(item, FlowItem::Element { .. }))
        {
            let mut combined = String::new();
            for item in self.items {
                if let FlowItem::Text(text) = item {
                    combined.push_str(&text);
                }
            }
            let inner = match self.selection.as_ref() {
                Some((_, selection)) => selection
                    .styled(combined, Vec::new(), 0, cx)
                    .into_any_element(),
                None => combined.into_any_element(),
            };
            let flow = div().min_w_0().child(inner);
            return if let Some((id, selection)) = self.selection {
                selection
                    .attach(flow.id(("transcript-select", id as usize)))
                    .into_any_element()
            } else {
                flow.into_any_element()
            };
        }
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = style
            .line_height
            .to_pixels(style.font_size, window.rem_size());
        let measure_text = |text: &str| {
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .layout_line(text, font_size, &[run], None)
                .width
                .ceil()
        };
        let line = |children: Vec<AnyElement>| {
            div()
                .flex()
                .flex_wrap()
                .items_baseline()
                .min_w_0()
                .min_h(line_height)
                .children(children)
        };
        let mut rows = Vec::new();
        let mut pieces = Vec::new();
        let mut preceding_breaks = 0;
        for item in self.items {
            let text = match item {
                FlowItem::Text(text) => text,
                FlowItem::Element { element, measure } => {
                    let item = div().flex_none().child(element);
                    let item = if let Some((text, inset)) = measure {
                        let width = measure_text(&text) + px(inset);
                        item.w(self.max_width.map_or(width, |max| width.min(max)))
                    } else {
                        item.max_w(relative(1.))
                    };
                    pieces.push(item.into_any_element());
                    continue;
                }
            };
            for part in text.split_inclusive('\n') {
                let content = part.strip_suffix('\n').unwrap_or(part);
                let content = content.strip_suffix('\r').unwrap_or(content);
                let mut start = 0;
                let breaks: Vec<usize> = unicode_linebreak::linebreaks(content)
                    .map(|(end, _)| end)
                    .collect();
                for end in breaks {
                    if end <= start {
                        continue;
                    }
                    let slice = &content[start..end];
                    let is_last = end == content.len();
                    let chunk_chars = slice.chars().count();
                    let ends_break = slice
                        .chars()
                        .last()
                        .is_some_and(|ch| ch.is_ascii_whitespace() || ch.is_ascii_punctuation());
                    if !is_last && !ends_break && chunk_chars < 12 {
                        continue;
                    }
                    let element = self.selection.as_ref().map_or_else(
                        || slice.to_owned().into_any_element(),
                        |(_, selection)| {
                            selection
                                .styled(
                                    slice.to_owned(),
                                    Vec::new(),
                                    std::mem::take(&mut preceding_breaks),
                                    cx,
                                )
                                .into_any_element()
                        },
                    );
                    pieces.push(
                        div()
                            .flex_none()
                            .w(measure_text(slice))
                            .max_w(relative(1.))
                            .child(element)
                            .into_any_element(),
                    );
                    start = end;
                }
                if start < content.len() {
                    let slice = &content[start..];
                    let element = self.selection.as_ref().map_or_else(
                        || slice.to_owned().into_any_element(),
                        |(_, selection)| {
                            selection
                                .styled(
                                    slice.to_owned(),
                                    Vec::new(),
                                    std::mem::take(&mut preceding_breaks),
                                    cx,
                                )
                                .into_any_element()
                        },
                    );
                    pieces.push(
                        div()
                            .flex_none()
                            .w(measure_text(slice))
                            .max_w(relative(1.))
                            .child(element)
                            .into_any_element(),
                    );
                }
                if part.ends_with('\n') {
                    preceding_breaks += 1;
                    rows.push(line(std::mem::take(&mut pieces)));
                }
            }
        }
        rows.push(line(pieces));
        let flow = div().flex().flex_col().min_w_0().children(rows);
        if let Some((id, selection)) = self.selection {
            selection
                .attach(flow.id(("transcript-select", id as usize)))
                .into_any_element()
        } else {
            flow.into_any_element()
        }
    }
}

#[derive(Clone)]
pub(super) struct PointerOwner {
    namespace: &'static str,
    serial: u64,
    id: u32,
    dispatch: Rc<EventHandler>,
}

impl PartialEq for PointerOwner {
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.serial == other.serial && self.id == other.id
    }
}

impl Eq for PointerOwner {}

pub(super) fn pointer_capture_canvas(cx: &Context<Conversation>) -> impl IntoElement + use<> {
    let owner = cx.weak_entity();
    let active = move |cx: &App| {
        owner
            .upgrade()
            .filter(|view| view.read(cx).hosted_pointer.is_some())
    };
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let moving = active.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let Some(view) = moving(cx) else { return };
                view.update(cx, |this, cx| {
                    let Some(pointer) = this.hosted_pointer.clone() else {
                        return;
                    };
                    if event.pressed_button == Some(MouseButton::Left) {
                        (pointer.dispatch)(
                            this,
                            pointer.id,
                            Event::PointerPosition("pointerMove", event.position, true),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    } else {
                        this.hosted_pointer = None;
                        (pointer.dispatch)(
                            this,
                            pointer.id,
                            Event::PointerPosition("pointerUp", event.position, false),
                            window,
                            cx,
                        );
                    }
                });
            });
            let release = active.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                    return;
                }
                let Some(view) = release(cx) else { return };
                view.update(cx, |this, cx| {
                    let Some(pointer) = this.hosted_pointer.take() else {
                        return;
                    };
                    (pointer.dispatch)(
                        this,
                        pointer.id,
                        Event::PointerPosition("pointerUp", event.position, false),
                        window,
                        cx,
                    );
                });
            });
        },
    )
    .absolute()
    .size_0()
}

fn is_hidden_by_hover_display(
    node: &Node,
    owner: &Entity<Conversation>,
    namespace: &'static str,
    cx: &App,
) -> bool {
    let Some(rule) = node.style.hover_display else {
        return false;
    };
    let hovered = cx
        .try_global::<HostedHoverSources>()
        .is_some_and(|s| s.0.contains(&(owner.entity_id(), namespace, rule.source)));
    hovered != rule.show_when_hovered
}

/// Work around an upstream `taffy 0.9.0` flexbox bug (`flexbox.rs:1666-1684`) on
/// GPUI's `Div` flex fast path: a single-line flex row with `gap > 0` and any
/// in-flow visible child carrying `margin-left/right: auto` drops all main-axis
/// gaps to `0`. Suppress `gap_x` on the container and insert non-shrinking fixed
/// spacers between consecutive in-flow visible children instead.
fn row_auto_margin_spacer_gap(
    node: &Node,
    children: &[&Arc<Node>],
    owner: &Entity<Conversation>,
    namespace: &'static str,
    cx: &App,
) -> Option<f32> {
    if react_css_layout::uses_css_layout(node)
        || node.style.grid_columns.is_some()
        || node.style.flex_direction.as_deref() != Some("row")
        || node.style.flex_wrap.as_deref() == Some("wrap")
    {
        return None;
    }
    let gap_x = node.style.column_gap.or(node.style.gap)?;
    if !gap_x.is_finite() || gap_x <= 0.0 {
        return None;
    }
    let has_auto_margin = children.iter().any(|child| {
        !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
            && !is_hidden_by_hover_display(child, owner, namespace, cx)
            && (child.style.margin_left_auto || child.style.margin_right_auto)
    });
    has_auto_margin.then_some(gap_x)
}

#[cfg(any(test, feature = "render-probe"))]
fn declared_single_line_flex_row_gap(node: &Node) -> Option<f32> {
    use dshr_css_layout::{DisplayMode, FlexDirectionMode, FlexWrapMode, LengthSpec};

    if react_css_layout::uses_css_layout(node) {
        let css = node.style.css_layout.as_ref()?;
        if css.display != Some(DisplayMode::Flex) {
            return None;
        }
        if !matches!(
            css.flex_direction,
            None | Some(FlexDirectionMode::Row | FlexDirectionMode::RowReverse)
        ) {
            return None;
        }
        if !matches!(css.flex_wrap, None | Some(FlexWrapMode::NoWrap)) {
            return None;
        }
        return match css.gap_column.as_ref()? {
            LengthSpec::Px { value } if value.is_finite() && *value >= 2.0 => Some(*value),
            _ => None,
        };
    }
    if node.style.grid_columns.is_some()
        || node.style.flex_direction.as_deref() != Some("row")
        || node.style.flex_wrap.as_deref() == Some("wrap")
    {
        return None;
    }
    node.style
        .column_gap
        .or(node.style.gap)
        .filter(|g| g.is_finite() && *g >= 2.0)
}

#[cfg(any(test, feature = "render-probe"))]
fn has_negative_h_margin_or_h_inset(style: &Style) -> bool {
    use dshr_css_layout::LengthSpec;

    if style.margin_left.is_some_and(|v| v < 0.0)
        || style.margin_right.is_some_and(|v| v < 0.0)
        || style.left.is_some()
        || style.left_fraction.is_some()
        || style.right.is_some()
    {
        return true;
    }
    if let Some(margin) = style.margin.as_deref() {
        let neg = match margin {
            [all] => *all < 0.0,
            [_, h] => *h < 0.0,
            [_, h, _] => *h < 0.0,
            [_, r, _, l] => *r < 0.0 || *l < 0.0,
            _ => false,
        };
        if neg {
            return true;
        }
    }
    if let Some(css) = &style.css_layout {
        if let Some(margin) = &css.margin
            && (matches!(margin.left, LengthSpec::Px { value } if value < 0.0)
                || matches!(margin.right, LengthSpec::Px { value } if value < 0.0))
        {
            return true;
        }
        if let Some(inset) = &css.inset
            && (!matches!(inset.left, LengthSpec::Auto) || !matches!(inset.right, LengthSpec::Auto))
        {
            return true;
        }
    }
    false
}

const SCROLL_CULL_CACHE_LIMIT: usize = 64;

type ScrollCullKey = (gpui::EntityId, &'static str, u32);

#[derive(Clone, Copy, Debug)]
struct MeasuredFlowBox {
    node_ptr: usize,
    content_y: f32,
    width: f32,
    height: f32,
}

struct ScrollContainerCache {
    scroll_root_ptr: usize,
    viewport_width_q: u32,
    items: HashMap<u32, MeasuredFlowBox>,
    last_used: u64,
}

struct ScrollCullCacheMap {
    entries: HashMap<ScrollCullKey, ScrollContainerCache>,
    clock: u64,
}

impl ScrollCullCacheMap {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn sync(&mut self, key: ScrollCullKey, scroll_root_ptr: usize, viewport_width_q: u32) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.scroll_root_ptr != scroll_root_ptr
                || entry.viewport_width_q != viewport_width_q
            {
                entry.scroll_root_ptr = scroll_root_ptr;
                entry.viewport_width_q = viewport_width_q;
                entry.items.clear();
            }
            entry.last_used = stamp;
            return;
        }
        if self.entries.len() >= SCROLL_CULL_CACHE_LIMIT {
            let evict_count = (SCROLL_CULL_CACHE_LIMIT / 8).max(1);
            let mut stamps: Vec<(u64, ScrollCullKey)> = self
                .entries
                .iter()
                .map(|(&k, entry)| (entry.last_used, k))
                .collect();
            let nth = evict_count.min(stamps.len()).saturating_sub(1);
            stamps.select_nth_unstable_by_key(nth, |&(used, _)| used);
            for &(_, victim) in &stamps[..evict_count.min(stamps.len())] {
                self.entries.remove(&victim);
            }
        }
        self.entries.insert(
            key,
            ScrollContainerCache {
                scroll_root_ptr,
                viewport_width_q,
                items: HashMap::new(),
                last_used: stamp,
            },
        );
    }
}

#[derive(Clone)]
struct ActiveScrollCull {
    key: ScrollCullKey,
    scroll_root_ptr: usize,
    viewport_width_q: u32,
    handle: ScrollHandle,
    keep_top: f32,
    keep_bottom: f32,
}

struct ScrollCullGuard;

impl Drop for ScrollCullGuard {
    fn drop(&mut self) {
        ACTIVE_SCROLL_CULL.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

fn push_scroll_cull(ctx: Option<ActiveScrollCull>) -> ScrollCullGuard {
    ACTIVE_SCROLL_CULL.with(|stack| {
        stack.borrow_mut().push(ctx);
    });
    ScrollCullGuard
}

fn current_scroll_cull() -> Option<ActiveScrollCull> {
    ACTIVE_SCROLL_CULL.with(|stack| stack.borrow().last().cloned().flatten())
}

thread_local! {
    static SCROLL_CULL_CACHE: RefCell<ScrollCullCacheMap> = RefCell::new(ScrollCullCacheMap::new());
    static ACTIVE_SCROLL_CULL: RefCell<Vec<Option<ActiveScrollCull>>> = const { RefCell::new(Vec::new()) };
    #[cfg(test)]
    static SCROLL_CULLED_ITEMS: Cell<usize> = const { Cell::new(0) };
    #[cfg(test)]
    static SCROLL_PAINT_SKIPPED_ITEMS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
fn clear_scroll_cull_cache() {
    SCROLL_CULL_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.entries.clear();
        cache.clock = 0;
    });
    ACTIVE_SCROLL_CULL.with(|stack| stack.borrow_mut().clear());
    SCROLL_CULLED_ITEMS.with(|c| c.set(0));
    SCROLL_PAINT_SKIPPED_ITEMS.with(|c| c.set(0));
}

struct MeasureFlowItem {
    child: AnyElement,
    key: ScrollCullKey,
    scroll_root_ptr: usize,
    viewport_width_q: u32,
    child_id: u32,
    node_ptr: usize,
    handle: ScrollHandle,
}

impl gpui::Element for MeasureFlowItem {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let scroll_bounds = self.handle.bounds();
        if scroll_bounds.size.width > px(1.) && scroll_bounds.size.height > px(1.) {
            let content_y =
                f32::from(bounds.origin.y - scroll_bounds.origin.y - self.handle.offset().y);
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            if width.is_finite() && height.is_finite() && height > 0.0 {
                SCROLL_CULL_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    if let Some(entry) = cache.entries.get_mut(&self.key)
                        && entry.scroll_root_ptr == self.scroll_root_ptr
                        && entry.viewport_width_q == self.viewport_width_q
                    {
                        entry.items.insert(
                            self.child_id,
                            MeasuredFlowBox {
                                node_ptr: self.node_ptr,
                                content_y,
                                width,
                                height,
                            },
                        );
                    }
                });
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !bounds.intersects(&window.content_mask().bounds) {
            #[cfg(test)]
            SCROLL_PAINT_SKIPPED_ITEMS.with(|c| c.set(c.get() + 1));
            return;
        }
        self.child.paint(window, cx);
    }
}

impl IntoElement for MeasureFlowItem {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

pub(super) struct Surface<'a> {
    pub(super) namespace: &'static str,
    pub(super) show_portals: bool,
    pub(super) inline_text: bool,
    pub(super) omit_native_slot: Option<&'static str>,
    pub(super) markdown: Option<&'a Markdown>,
    pub(super) present: &'a dyn Fn(&Node) -> Presentation<'a>,
    pub(super) on_event: Rc<EventHandler>,
}

impl Surface<'_> {
    pub(super) fn render(&self, node: &Node, cx: &Context<Conversation>) -> AnyElement {
        self.render_on(node, &cx.entity(), cx)
    }

    pub(super) fn render_on(
        &self,
        node: &Node,
        owner: &Entity<Conversation>,
        cx: &App,
    ) -> AnyElement {
        #[cfg(any(test, feature = "render-probe"))]
        let flex_row_item = super::bbox_probe::take_pending_flex_row_item();
        if is_hidden_by_hover_display(node, owner, self.namespace, cx) {
            return gpui::Empty.into_any_element();
        }
        #[cfg(any(test, feature = "render-probe"))]
        {
            let _layer = if super::bbox_probe::is_active() {
                let own = if node.dom_role.as_deref() == Some("dialog") {
                    "dialog"
                } else if node.portal
                    || node.anchored_menu
                    || matches!(node.dom_role.as_deref(), Some("menu" | "listbox"))
                {
                    "popup"
                } else {
                    "base"
                };
                super::bbox_probe::enter_layer(own)
            } else {
                None
            };
            let element = self.render_on_inner(node, owner, cx, false);
            super::bbox_probe::wrap_hosted(self.namespace, node, element, flex_row_item)
        }
        #[cfg(not(any(test, feature = "render-probe")))]
        {
            self.render_on_inner(node, owner, cx, false)
        }
    }

    fn render_on_inner(
        &self,
        node: &Node,
        owner: &Entity<Conversation>,
        cx: &App,
        fill_css_cell: bool,
    ) -> AnyElement {
        if node.inline_flow {
            return self.render_flow(node, owner, cx, (self.present)(node).inline_width);
        }
        if self.inline_text
            && let Some(text) = &node.text
        {
            return text.clone().into_any_element();
        }
        let presentation = (self.present)(node);
        #[cfg(any(test, feature = "render-probe"))]
        let is_scrollable = presentation.scroll.is_some() || node.style.scroll;
        let id = node.id;
        let native_input = presentation.input.is_some() && node.input.is_some();
        let mut element = node.element_box(self.namespace, !native_input);
        if fill_css_cell {
            element = element.w_full().h_full();
        }
        if let Some(viewport) = presentation.viewport {
            let limit = |available: Pixels, inset: f32, cap: Option<f32>| {
                (available - px(inset))
                    .max(px(0.))
                    .min(px(cap.unwrap_or(f32::MAX)))
            };
            if let Some(inset) = node.style.viewport_inset_x {
                element = element.max_w(limit(viewport.width, inset, node.style.max_width));
            }
            if let Some(inset) = node.style.viewport_inset_y {
                element = element.max_h(limit(viewport.height, inset, node.style.max_height));
            }
        }
        #[cfg(test)]
        if let Some(probe) = presentation.bounds_probe {
            element = element.track_scroll(probe);
        }
        if let Some(native) = presentation.native {
            return element.child(native).into_any_element();
        }
        if let Some(anchor) = presentation.anchor {
            element = element.relative().child(track_popup_anchor(anchor));
        }
        if let Some((geometry, worker, serial)) = &presentation.geometry {
            let scroll = presentation
                .scroll
                .as_ref()
                .and_then(|scroll| scroll.handle)
                .cloned();
            element = element.child(geometry.track(scroll, worker.clone(), *serial, id));
        }
        if let Some(title) = &node.title {
            element = element.tooltip(Tooltip::text(title.clone()));
        }
        if let Some(serial) = presentation.row_drag {
            let send = self.on_event.clone();
            let owner = owner.downgrade();
            let label: String = node.collect_text().trim().chars().take(72).collect();
            element = element.on_drag(HostedRowDrag { serial, id }, move |_, _, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    send(this, id, Event::RowDragStart, window, cx)
                });
                cx.new(|_| RowDragPreview(label.clone()))
            });
        }
        if let Some((panel, grip)) = presentation.panel_grip {
            let panel = panel.clone();
            let cursor = match grip {
                PanelGrip::Title => CursorStyle::OpenHand,
                PanelGrip::Corner => CursorStyle::ResizeUpLeftDownRight,
            };
            element = element.cursor(cursor).on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    panel.begin(grip, event.position, window.viewport_size());
                    cx.stop_propagation();
                },
            );
        }
        if let Some(scroll) = &presentation.scroll {
            let horizontal_preview = node.preview_body
                && !node.preview_wrap
                && node.find(|child| child.markdown.is_some()).is_none();
            if node.zoom_scroll || horizontal_preview {
                element = element.overflow_y_scroll().overflow_x_scroll();
            } else {
                element = element.overflow_hidden().overflow_y_scroll();
            }
            // DSH-ADAPT[preview-body] 既有文件预览仅在关闭自动换行且非 Markdown 时使用单行横向滚动。
            if horizontal_preview {
                element = element.whitespace_nowrap();
            }
            if scroll.shrink {
                element = element.min_h_0();
            }
            if let Some(height) = scroll.max_height {
                element = element.max_h(px(height));
            }
            if let Some(handle) = scroll.handle {
                element = element.track_scroll(handle);
            }
        }
        if let Some((scroll, worker, serial)) = presentation.horizontal {
            element = scroll.attach(element, worker, serial, id);
        }
        if let Some((source, media)) = presentation.image.zip(node.image.as_ref()) {
            let fit = match media.fit.as_str() {
                "cover" => ObjectFit::Cover,
                _ => ObjectFit::Contain,
            };
            element = element
                .relative()
                .overflow_hidden()
                .child(img(source).absolute().inset_0().size_full().object_fit(fit));
        }
        if node.dom_role.as_deref() == Some("dialog") && node.portal {
            element = element.occlude();
        }
        let highlight = node
            .style
            .highlight_color
            .map(|color| rgba(color).into())
            .unwrap_or(cx.theme().colors.accent);
        if presentation.highlighted {
            element = element.bg(highlight);
        }
        if let Some(focus) = presentation.focus.filter(|_| !node.disabled) {
            let handle = focus.handle.clone().tab_stop(true);
            let handle = if let Some(index) = focus.index {
                handle.tab_index(index as isize)
            } else {
                handle
            };
            let send = self.on_event.clone();
            element = element.track_focus(&handle);
            if matches!(focus.style, FocusStyle::Fill) || node.shows_keyboard_ring(cx) {
                element = element.focus(|style| {
                    let mut style = match focus.style {
                        FocusStyle::Fill => style.bg(highlight),
                        FocusStyle::Ring => {
                            let color = node
                                .style
                                .focus_color
                                .map(|color| rgba(color).into())
                                .unwrap_or(cx.theme().colors.ring);
                            style.border_2().border_color(color)
                        }
                    };
                    style.opacity = node.style.focus_opacity;
                    style
                });
            }
            element = element.on_mouse_down(
                MouseButton::Left,
                hosted_listener(owner, move |this, _, window, cx| {
                    send(this, id, Event::Focus, window, cx);
                    window.focus(&handle);
                }),
            );
        }
        let double_click = node
            .pointer_events
            .iter()
            .any(|event| event == "doubleClick");
        let click = node.handles("click");
        if !node.disabled && (click || double_click) {
            let send = self.on_event.clone();
            if node.style.cursor.is_none() && has_interactive_pointer_role(node) {
                element = element.cursor_pointer();
            }
            element = element.on_click(hosted_listener(
                owner,
                move |this, event: &gpui::ClickEvent, window, cx| {
                    // Key-down activation belongs to the Client. GPUI's key-up click
                    // would activate the native focus anchor a second time.
                    if event.is_keyboard() {
                        return;
                    }
                    if double_click && event.click_count() == 2 {
                        send(this, id, Event::Pointer("doubleClick"), window, cx);
                        cx.stop_propagation();
                    } else if click {
                        send(this, id, Event::Click, window, cx);
                    }
                },
            ));
        }
        if !node.disabled && node.handles("mouseDown") {
            let send = self.on_event.clone();
            let bubble = presentation.bubble_mouse_down;
            if node.style.cursor.is_none() && has_interactive_pointer_role(node) {
                element = element.cursor_pointer();
            }
            element = element.on_mouse_down(
                MouseButton::Left,
                hosted_listener(
                    owner,
                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                        send(this, id, Event::MouseDown(event.click_count), window, cx);
                        if !bubble {
                            cx.stop_propagation();
                        }
                    },
                ),
            );
        }
        if !node.disabled
            && node
                .pointer_events
                .iter()
                .any(|event| event == "contextMenu")
        {
            let send = self.on_event.clone();
            element = element.on_mouse_down(
                MouseButton::Right,
                hosted_listener(
                    owner,
                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                        send(this, id, Event::ContextMenu(event.position), window, cx);
                        cx.stop_propagation();
                    },
                ),
            );
        }
        if node.handles("mouseMove") {
            let send = self.on_event.clone();
            element = element.on_mouse_move(hosted_listener(owner, move |this, _, window, cx| {
                send(this, id, Event::MouseMove, window, cx);
            }));
        }
        let enters = node
            .pointer_events
            .iter()
            .any(|event| event == "pointerEnter");
        let leaves = node
            .pointer_events
            .iter()
            .any(|event| event == "pointerLeave");
        let previews = node
            .pointer_events
            .iter()
            .any(|event| event == "pointerMove");
        let measured_pointer = node.zoom_frame || node.measure;
        let local_hover = node.style.hover_display_source;
        let namespace = self.namespace;
        #[cfg(test)]
        let hover_probe = presentation
            .hover_probe
            .filter(|_| !node.disabled && node.style.hover_color.is_some());
        #[cfg(test)]
        let observe_hover = hover_probe.is_some();
        #[cfg(not(test))]
        let observe_hover = false;
        if enters || leaves || previews || observe_hover || local_hover {
            let send = self.on_event.clone();
            element = element.on_hover(hosted_listener(
                owner,
                move |this, inside: &bool, window, cx| {
                    #[cfg(test)]
                    if let Some(probe) = &hover_probe {
                        probe.set(*inside);
                    }
                    if local_hover {
                        let key = (cx.entity_id(), namespace, id);
                        let sources = cx.default_global::<HostedHoverSources>();
                        let changed = if *inside {
                            sources.0.insert(key)
                        } else {
                            sources.0.remove(&key)
                        };
                        if changed {
                            cx.notify();
                        }
                    }
                    if *inside && enters {
                        send(this, id, Event::Pointer("pointerEnter"), window, cx);
                    }
                    if *inside && previews && !measured_pointer {
                        send(this, id, Event::Pointer("pointerMove"), window, cx);
                    }
                    if !*inside && leaves {
                        send(this, id, Event::Pointer("pointerLeave"), window, cx);
                    }
                },
            ));
        }
        let preview_image = node
            .image
            .as_ref()
            .is_some_and(|image| image.source.starts_with("dshr-preview-image:"));
        let drag_image = node.image.as_ref().is_some_and(|image| image.drag);
        let track_move = node.zoom_frame || node.pointer_target || node.measure && previews;
        if track_move || drag_image && !preview_image {
            let send = self.on_event.clone();
            element = element.on_mouse_move(hosted_listener(
                owner,
                move |this, event: &MouseMoveEvent, window, cx| {
                    if track_move || event.dragging() {
                        send(
                            this,
                            id,
                            Event::PointerPosition("pointerMove", event.position, event.dragging()),
                            window,
                            cx,
                        );
                    }
                },
            ));
        }
        if preview_image
            || drag_image
            || node.pointer_target
            || node.measure && (node.handles("pointerDown") || node.handles("pointerUp"))
        {
            let pointer = PointerOwner {
                namespace: self.namespace,
                serial: presentation.pointer_serial,
                id,
                dispatch: self.on_event.clone(),
            };
            let down_pointer = pointer.clone();
            let send = self.on_event.clone();
            let up = send.clone();
            // GPUI runs outside releases in capture, before the real target's mouse-up.
            // Only finish the original press, once, even when React rerendered the tree.
            let release = move |this: &mut Conversation,
                                event: &MouseUpEvent,
                                window: &mut Window,
                                cx: &mut Context<Conversation>| {
                if this.hosted_pointer.as_ref() == Some(&pointer) {
                    this.hosted_pointer = None;
                    up(
                        this,
                        id,
                        Event::PointerPosition("pointerUp", event.position, false),
                        window,
                        cx,
                    );
                }
            };
            element = element
                .on_mouse_down(
                    MouseButton::Left,
                    hosted_listener(owner, move |this, event: &MouseDownEvent, window, cx| {
                        if this.hosted_pointer.is_none() {
                            this.hosted_pointer = Some(down_pointer.clone());
                            send(
                                this,
                                id,
                                Event::PointerPosition("pointerDown", event.position, true),
                                window,
                                cx,
                            );
                        }
                    }),
                )
                .on_mouse_up(MouseButton::Left, hosted_listener(owner, release.clone()))
                .on_mouse_up_out(MouseButton::Left, hosted_listener(owner, release));
        }
        if node.zoom_scroll {
            let send = self.on_event.clone();
            element = element.on_scroll_wheel(hosted_listener(
                owner,
                move |this, event: &gpui::ScrollWheelEvent, window, cx| {
                    if event.modifiers.control {
                        let delta = event.delta.pixel_delta(px(16.));
                        send(
                            this,
                            id,
                            Event::ZoomWheel(event.position, point(delta.x, delta.y)),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                },
            ));
        }
        if let Some(input) = presentation.input.zip(node.input.as_ref()) {
            if node.style.width.is_none()
                && node.style.width_fraction.is_none()
                && node.style.flex_grow.is_none()
            {
                element = element.w_full();
            }
            return self.text_field(
                element,
                id,
                input.0,
                &node.style,
                input.1.multiline,
                node.disabled,
                owner,
                #[cfg(test)]
                presentation.input_field_probe.clone(),
            );
        }
        if !matches!(presentation.keyboard, Keyboard::None) {
            let send = self.on_event.clone();
            let listener = hosted_listener(owner, move |this, event: &KeyDownEvent, window, cx| {
                if let Some(key) = Key::from_event(event) {
                    send(this, id, Event::Key(key), window, cx);
                }
            });
            element = match presentation.keyboard {
                Keyboard::Bubble => element.on_key_down(listener),
                Keyboard::Capture => element.capture_key_down(listener),
                Keyboard::None => element,
            };
        }
        if let Some(text) = &node.markdown {
            if let Some(markdown) = presentation.markdown {
                let size = if node.markdown_compact {
                    (markdown.font_size - 1.).max(12.)
                } else {
                    markdown.font_size
                };
                let fence = |index: usize, body: &FenceBody<'_>| {
                    let child = node.children.get(index)?;
                    if child.seat.as_deref() != Some("conversation.chat.markdown.fence") {
                        return None;
                    }
                    let present = |node: &Node| {
                        let mut presentation = (self.present)(node);
                        if let Some(kind) = node.fence_body {
                            presentation.native = Some(body(kind));
                        }
                        presentation
                    };
                    let surface = Surface {
                        present: &present,
                        on_event: self.on_event.clone(),
                        ..*self
                    };
                    Some(surface.render_on(child, owner, cx))
                };
                #[cfg(any(test, feature = "render-probe"))]
                let probe_active = super::bbox_probe::is_active();
                #[cfg(not(any(test, feature = "render-probe")))]
                let probe_active = false;
                let markdown_viewport = (!probe_active && !cx.has_active_drag())
                    .then(current_scroll_cull)
                    .flatten()
                    .map(|ctx| super::markdown_view::MarkdownScrollViewport {
                        handle: ctx.handle,
                        keep_top: ctx.keep_top,
                        keep_bottom: ctx.keep_bottom,
                        viewport_width_q: ctx.viewport_width_q,
                    });
                return element
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .child(
                        markdown.renderer.render_with_fences_in_viewport(
                            text,
                            id as usize,
                            size,
                            markdown.resources,
                            node.markdown_streaming,
                            markdown.quote_transcript.then_some(owner),
                            (!node.children.is_empty())
                                .then_some(&fence as &super::markdown_view::FenceRenderer<'_>),
                            markdown_viewport,
                            cx,
                        ),
                    )
                    .into_any_element();
            }
            if let Some(renderer) = self.markdown {
                return element
                    .child(renderer.render(text, id as usize, 14., cx))
                    .into_any_element();
            }
        }
        if (node.style.flatten_text
            && node
                .find(|child| {
                    child.focusable()
                        || child.svg.is_some()
                        || child.image.is_some()
                        || child.input.is_some()
                        || child.markdown.is_some()
                        || child.inline_flow
                        || !child.events.is_empty()
                })
                .is_none())
            || (node.style.flex_none
                && node.style.width.is_none()
                && node.style.max_width.is_none()
                && !node.children.is_empty()
                && node.children.iter().all(|child| child.is_plain_text()))
        {
            return element.child(node.collect_text()).into_any_element();
        }
        let children = node.children.iter().filter(|child| {
            (self.show_portals || !child.portal)
                && self
                    .omit_native_slot
                    .is_none_or(|slot| child.native_slot.as_deref() != Some(slot))
        });
        let mut children: Vec<_> = children.collect();
        if children
            .iter()
            .any(|child| child.style.order.unwrap_or(0) != 0)
        {
            children.sort_by_key(|child| child.style.order.unwrap_or(0));
        }
        if children.iter().any(|child| {
            child.style.z_index.is_some()
                && matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
        }) {
            // Only sort positioned overlay children by z-index; normal flex/grid flow
            // children must keep DOM/`order` sequence (CSS z-index affects paint order only).
            let mut flow = Vec::with_capacity(children.len());
            let mut positioned = Vec::new();
            for child in children {
                if matches!(child.style.position.as_deref(), Some("absolute" | "fixed")) {
                    positioned.push(child);
                } else {
                    flow.push(child);
                }
            }
            positioned.sort_by_key(|child| child.style.z_index.unwrap_or_default());
            flow.extend(positioned);
            children = flow;
        }
        if react_css_layout::uses_css_layout(node)
            && let Some(mut container_spec) = node.style.css_layout.clone()
        {
            // Outer `element_box` already applies borders, margins, and positioning.
            container_spec.border = None;
            container_spec.margin = None;
            container_spec.position = None;
            container_spec.inset = None;
            #[cfg(any(test, feature = "render-probe"))]
            let declared_row_gap = if super::bbox_probe::is_active() {
                let in_flow_count = children
                    .iter()
                    .filter(|child| {
                        !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
                            && !is_hidden_by_hover_display(child, owner, self.namespace, cx)
                    })
                    .count();
                if in_flow_count >= 2 {
                    declared_single_line_flex_row_gap(node)
                } else {
                    None
                }
            } else {
                None
            };
            let layout_children = children
                .iter()
                .map(|child| {
                    let style = child.style.css_layout.clone().unwrap_or_else(|| {
                        let mut fallback = dshr_css_layout::CssLayoutStyle::default();
                        if let Some(order) = child.style.order {
                            fallback.order = order;
                        }
                        if let Some(width) = child.style.width {
                            fallback.width = Some(dshr_css_layout::LengthSpec::px(width));
                        } else if let Some(frac) = child.style.width_fraction {
                            fallback.width = Some(dshr_css_layout::LengthSpec::percent(frac));
                        } else if child.style.full_width {
                            fallback.width = Some(dshr_css_layout::LengthSpec::percent(1.0));
                        }
                        if let Some(frac) = child.style.min_width_fraction {
                            fallback.min_width = Some(dshr_css_layout::LengthSpec::percent(frac));
                        }
                        if let Some(height) = child.style.height {
                            fallback.height = Some(dshr_css_layout::LengthSpec::px(height));
                        } else if let Some(frac) = child.style.height_fraction {
                            fallback.height = Some(dshr_css_layout::LengthSpec::percent(frac));
                        }
                        if let Some(grow) = child.style.flex_grow {
                            fallback.flex_grow = Some(grow);
                        }
                        if let Some(shrink) = child.style.flex_shrink {
                            fallback.flex_shrink = Some(shrink);
                        } else if child.style.flex_none {
                            fallback.flex_shrink = Some(0.0);
                        }
                        fallback
                    });
                    #[cfg(any(test, feature = "render-probe"))]
                    let flex_tag = declared_row_gap
                        .filter(|_| {
                            !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
                                && !is_hidden_by_hover_display(child, owner, self.namespace, cx)
                                && !has_negative_h_margin_or_h_inset(&child.style)
                        })
                        .map(|gap| (node.id, gap));
                    let needs_cell_fill =
                        child.style.height.is_none() && child.style.height_fraction.is_none();
                    let (measure_element, element) = if needs_cell_fill {
                        #[cfg(any(test, feature = "render-probe"))]
                        let element = {
                            let inner = self.render_on_inner(child, owner, cx, true);
                            if flex_tag.is_some() {
                                super::bbox_probe::wrap_hosted(
                                    self.namespace,
                                    child,
                                    inner,
                                    flex_tag,
                                )
                            } else {
                                inner
                            }
                        };
                        #[cfg(not(any(test, feature = "render-probe")))]
                        let element = self.render_on_inner(child, owner, cx, true);
                        (Some(self.render_on_inner(child, owner, cx, false)), element)
                    } else {
                        #[cfg(any(test, feature = "render-probe"))]
                        super::bbox_probe::set_pending_flex_row_item(flex_tag);
                        (None, self.render_on(child, owner, cx))
                    };
                    react_css_layout::CssLayoutChild {
                        id: child.id,
                        style,
                        z_index: child.style.z_index.unwrap_or(0),
                        measure_element,
                        element,
                    }
                })
                .collect();
            #[cfg(any(test, feature = "render-probe"))]
            let probe_active = super::bbox_probe::is_active();
            #[cfg(not(any(test, feature = "render-probe")))]
            let probe_active = false;
            let _css_cull_pause = push_scroll_cull(None);
            let css_cache_key = (!probe_active
                && !node.cull_meta().pinned
                && !(node.cull_meta().has_hover_display
                    && has_any_hover_source(owner, self.namespace, cx)))
            .then_some(node as *const Node as usize);
            let layout_element = react_css_layout::CssLayoutElement::new(
                node.id,
                container_spec,
                node.style.clip,
                css_cache_key,
                layout_children,
            );
            drop(_css_cull_pause);
            let element = element.child(layout_element);
            if let Some(pulse) = node.style.opacity_pulse.filter(|pulse| pulse.seconds > 0.) {
                return element
                    .with_animation(
                        ("host-opacity", id),
                        Animation::new(Duration::from_secs_f32(pulse.seconds)).repeat(),
                        move |element, fraction| {
                            let blend = (1. - (fraction * std::f32::consts::TAU).cos()) / 2.;
                            element.opacity(pulse.start + (pulse.middle - pulse.start) * blend)
                        },
                    )
                    .into_any_element();
            }
            return element.into_any_element();
        }
        #[cfg(any(test, feature = "render-probe"))]
        let probe_active = super::bbox_probe::is_active();
        #[cfg(not(any(test, feature = "render-probe")))]
        let probe_active = false;
        let _scroll_cull_guard = if probe_active
            || cx.has_active_drag()
            || self.show_portals
            || node.portal
            || node.anchored_menu
            || node.zoom_scroll
            || node.style.grid_columns.is_some()
            || node.style.flex_wrap.as_deref() == Some("wrap")
        {
            Some(push_scroll_cull(None))
        } else if let Some(handle) = presentation.scroll.as_ref().and_then(|s| s.handle) {
            let scroll_bounds = handle.bounds();
            let scroll_offset = handle.offset();
            let scroll_root_ptr = node as *const Node as usize;
            let viewport_width_q =
                (f32::from(scroll_bounds.size.width) * 2.0).round().max(0.0) as u32;
            let key = (owner.entity_id(), self.namespace, node.id);
            SCROLL_CULL_CACHE.with(|cache| {
                cache
                    .borrow_mut()
                    .sync(key, scroll_root_ptr, viewport_width_q);
            });
            let (keep_top, keep_bottom) =
                if scroll_bounds.size.width > px(1.) && scroll_bounds.size.height > px(1.) {
                    let vh = f32::from(scroll_bounds.size.height);
                    let visible_top = -f32::from(scroll_offset.y);
                    let visible_bottom = visible_top + vh;
                    let overscan = (vh * 0.35).clamp(120.0, 240.0);
                    (visible_top - overscan, visible_bottom + overscan)
                } else {
                    (f32::NEG_INFINITY, f32::INFINITY)
                };
            Some(push_scroll_cull(Some(ActiveScrollCull {
                key,
                scroll_root_ptr,
                viewport_width_q,
                handle: handle.clone(),
                keep_top,
                keep_bottom,
            })))
        } else {
            None
        };
        let is_cullable_col = !probe_active
            && node.svg.is_none()
            && node.text.is_none()
            && node.style.grid_columns.is_none()
            && node.style.flex_wrap.as_deref() != Some("wrap")
            && (node.style.flex_direction.as_deref() == Some("column")
                || (node.style.flex_direction.is_none()
                    && node.style.flex_none
                    && node.style.full_width)
                || (children.len() >= 32
                    && (node.preview_body
                        || ((node.style.full_width || node.style.scroll)
                            && !node.inline_flow
                            && !node.inline_run))))
            && children.len() >= 4;
        let min_subtree_nodes: u16 = if children.len() >= 32 { 1 } else { 3 };
        let cull_ctx = if is_cullable_col {
            current_scroll_cull()
        } else {
            None
        };
        let render_child = |child: &Arc<Node>| -> AnyElement {
            if let Some(ctx) = &cull_ctx
                && !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
                && child.style.flex_grow.is_none()
                && !child.style.scroll
                && !is_active_hover_source(child.id, owner, self.namespace, cx)
            {
                let meta = child.cull_meta();
                if meta.subtree_nodes >= min_subtree_nodes && !meta.pinned {
                    let child_ptr = Arc::as_ptr(child) as usize;
                    let cached = SCROLL_CULL_CACHE.with(|cache| {
                        let cache = cache.borrow();
                        let entry = cache.entries.get(&ctx.key)?;
                        if entry.scroll_root_ptr != ctx.scroll_root_ptr
                            || entry.viewport_width_q != ctx.viewport_width_q
                        {
                            return None;
                        }
                        let m = entry.items.get(&child.id).copied()?;
                        (m.node_ptr == child_ptr && m.height > 0.0).then_some(m)
                    });
                    if let Some(m) = cached
                        && (m.content_y + m.height < ctx.keep_top || m.content_y > ctx.keep_bottom)
                    {
                        #[cfg(test)]
                        SCROLL_CULLED_ITEMS.with(|c| c.set(c.get() + 1));
                        return apply_box_margins(
                            div().flex_none().w(px(m.width)).h(px(m.height)),
                            &child.style,
                        )
                        .into_any_element();
                    }
                    let inner = self.render_on(child, owner, cx);
                    return MeasureFlowItem {
                        child: inner,
                        key: ctx.key,
                        scroll_root_ptr: ctx.scroll_root_ptr,
                        viewport_width_q: ctx.viewport_width_q,
                        child_id: child.id,
                        node_ptr: child_ptr,
                        handle: ctx.handle.clone(),
                    }
                    .into_any_element();
                }
            }
            self.render_on(child, owner, cx)
        };
        let row_spacer_gap = row_auto_margin_spacer_gap(node, &children, owner, self.namespace, cx);
        if row_spacer_gap.is_some() {
            element = element.gap_x(px(0.));
        }
        #[cfg(any(test, feature = "render-probe"))]
        let rendered_children: Vec<AnyElement> = {
            let _scroll_guard = if probe_active && is_scrollable {
                Some(super::bbox_probe::enter_scrollable())
            } else {
                None
            };
            let _tab_guard = if probe_active && node.dom_role.as_deref() == Some("tab") {
                Some(super::bbox_probe::enter_tab())
            } else {
                None
            };
            let declared_row_gap = if probe_active {
                let in_flow_count = children
                    .iter()
                    .filter(|child| {
                        !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"))
                            && !is_hidden_by_hover_display(child, owner, self.namespace, cx)
                    })
                    .count();
                if in_flow_count >= 2 {
                    declared_single_line_flex_row_gap(node)
                } else {
                    None
                }
            } else {
                None
            };
            let mut seen_in_flow = node.svg.is_some() || node.text.is_some();
            let mut out = Vec::with_capacity(children.len());
            for child in children {
                let hidden = is_hidden_by_hover_display(child, owner, self.namespace, cx);
                if row_spacer_gap.is_some() && hidden {
                    continue;
                }
                let is_in_flow =
                    !matches!(child.style.position.as_deref(), Some("absolute" | "fixed"));
                if let Some(gap_x) = row_spacer_gap
                    && is_in_flow
                {
                    if seen_in_flow {
                        out.push(div().w(px(gap_x)).flex_none().into_any_element());
                    }
                    seen_in_flow = true;
                }
                let flex_tag = declared_row_gap
                    .filter(|_| {
                        is_in_flow && !hidden && !has_negative_h_margin_or_h_inset(&child.style)
                    })
                    .map(|gap| (node.id, gap));
                super::bbox_probe::set_pending_flex_row_item(flex_tag);
                out.push(render_child(child));
            }
            drop((_tab_guard, _scroll_guard));
            out
        };
        #[cfg(not(any(test, feature = "render-probe")))]
        let rendered_children: Vec<AnyElement> = if let Some(gap_x) = row_spacer_gap {
            let mut seen_in_flow = node.svg.is_some() || node.text.is_some();
            let mut out = Vec::with_capacity(children.len() * 2);
            for child in children {
                if is_hidden_by_hover_display(child, owner, self.namespace, cx) {
                    continue;
                }
                if !matches!(child.style.position.as_deref(), Some("absolute" | "fixed")) {
                    if seen_in_flow {
                        out.push(div().w(px(gap_x)).flex_none().into_any_element());
                    }
                    seen_in_flow = true;
                }
                out.push(render_child(child));
            }
            out
        } else {
            children.into_iter().map(render_child).collect()
        };
        drop(_scroll_cull_guard);
        let element = element
            .children(node.text.iter().cloned())
            .children(rendered_children);
        if let Some(pulse) = node.style.opacity_pulse.filter(|pulse| pulse.seconds > 0.) {
            return element
                .with_animation(
                    ("host-opacity", id),
                    Animation::new(Duration::from_secs_f32(pulse.seconds)).repeat(),
                    move |element, fraction| {
                        let blend = (1. - (fraction * std::f32::consts::TAU).cos()) / 2.;
                        element.opacity(pulse.start + (pulse.middle - pulse.start) * blend)
                    },
                )
                .into_any_element();
        }
        element.into_any_element()
    }

    pub(super) fn render_flow(
        &self,
        node: &Node,
        owner: &Entity<Conversation>,
        cx: &App,
        max_width: Option<Pixels>,
    ) -> AnyElement {
        let mut items = Vec::new();
        for child in node.children.iter().filter(|child| !child.portal) {
            if child.inline_run || child.text.is_some() {
                let text = child.collect_text();
                if let Some(FlowItem::Text(previous)) = items.last_mut() {
                    previous.push_str(&text);
                } else if !text.is_empty() {
                    items.push(FlowItem::Text(text));
                }
            } else {
                let measure = child.style.flatten_text.then(|| {
                    let padding = match child.style.padding.as_deref() {
                        Some([all] | [_, all] | [_, all, _]) => 2. * all,
                        Some([_, right, _, left]) => right + left,
                        _ => 0.,
                    };
                    let border = if child.style.border_color.is_some() {
                        2.
                    } else {
                        0.
                    };
                    (child.collect_text(), padding + border)
                });
                items.push(FlowItem::Element {
                    element: self.render_on(child, owner, cx),
                    measure,
                });
            }
        }
        let selection = if node.inline_flow && self.namespace == "react-tool-card" {
            let source = u64::from(node.id) | (1 << 63);
            SelectionSurface::new(owner, source, cx).map(|selection| (node.id, selection))
        } else {
            None
        };
        if items.len() == 1
            && matches!(items.first(), Some(FlowItem::Text(_)))
            && let Some(FlowItem::Text(text)) = items.pop()
        {
            return if let Some((id, selection)) = selection {
                let text = selection.styled(text, Vec::new(), 0, cx);
                selection
                    .attach(div().id(("transcript-select", id as usize)).child(text))
                    .into_any_element()
            } else {
                text.into_any_element()
            };
        }
        InlineFlow {
            items,
            max_width,
            selection,
        }
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn text_field(
        &self,
        element: gpui::Stateful<Div>,
        id: u32,
        input: &Entity<InputState>,
        style: &Style,
        multiline: bool,
        disabled: bool,
        owner: &Entity<Conversation>,
        #[cfg(test)] field_probe: Option<PopupAnchor>,
    ) -> AnyElement {
        let element = if style.flex_direction.is_none() {
            element.flex().flex_col()
        } else {
            element
        };
        let borderless = style.border_width == Some(0.) && style.border_color.is_none();
        if !multiline {
            let mut field = Input::new(input).disabled(disabled);
            if borderless {
                field = field.without_focus_ring();
            }
            let field = apply_box_chrome(field, style, true);
            #[cfg(test)]
            let field: AnyElement = if let Some(probe) = field_probe {
                BoundsProbeElement {
                    child: field.into_any_element(),
                    probe,
                }
                .into_any_element()
            } else {
                field.into_any_element()
            };
            return element.child(field).into_any_element();
        }
        let mut field = Textarea::new(input).disabled(disabled);
        if borderless {
            field = field.without_focus_ring();
        }
        let field = apply_box_chrome(field, style, true);
        #[cfg(test)]
        let field: AnyElement = if let Some(probe) = field_probe {
            BoundsProbeElement {
                child: field.into_any_element(),
                probe,
            }
            .into_any_element()
        } else {
            field.into_any_element()
        };
        let send = self.on_event.clone();
        let cancel = self.on_event.clone();
        let submit = input.clone();
        let newline = input.clone();
        element
            .key_context(MULTILINE_INPUT)
            .on_key_down(hosted_listener(
                owner,
                move |this, event: &KeyDownEvent, window, cx| {
                    if let Some(key) = Key::from_event(event)
                        && key.key == "Escape"
                    {
                        cancel(this, id, Event::Key(key), window, cx);
                    }
                },
            ))
            .on_action(hosted_listener(
                owner,
                move |this, _: &SubmitText, window, cx| {
                    if !composing(&submit, window, cx) {
                        send(this, id, Event::SubmitText, window, cx);
                    }
                    cx.stop_propagation();
                },
            ))
            .on_action(hosted_listener(
                owner,
                move |_, _: &InsertNewline, window, cx| {
                    newline.update(cx, |input, cx| {
                        if input.marked_text_range(window, cx).is_none() {
                            input.replace_text_in_range(None, "\n", window, cx);
                        }
                    });
                    cx.stop_propagation();
                },
            ))
            .child(field)
            .into_any_element()
    }
}

pub(super) fn hosted_listener<E>(
    owner: &Entity<Conversation>,
    handler: impl Fn(&mut Conversation, &E, &mut Window, &mut Context<Conversation>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let owner = owner.downgrade();
    move |event, window, cx| {
        let _ = owner.update(cx, |view, cx| handler(view, event, window, cx));
    }
}

#[cfg(test)]
struct BoundsProbeElement {
    child: AnyElement,
    probe: PopupAnchor,
}

#[cfg(test)]
impl IntoElement for BoundsProbeElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
impl gpui::Element for BoundsProbeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.probe.replace(Some(bounds));
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

pub(super) fn track_popup_anchor(anchor: PopupAnchor) -> impl IntoElement {
    canvas(
        move |bounds, _, _| anchor.replace(Some(bounds)) != Some(bounds),
        |_, changed, window, _| {
            if changed {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
    )
    .absolute()
    .inset_0()
}

pub(super) fn anchored_portal(
    owner: &Entity<Conversation>,
    anchor: PopupAnchor,
    content: AnyElement,
    dismiss: impl Fn(&mut Conversation) + 'static,
) -> Option<AnyElement> {
    anchored_portal_at(owner, anchor, content, PortalPlacement::Above, dismiss)
}

pub(super) enum PortalPlacement {
    Above,
    AboveRight,
    Below,
    Right,
}

pub(super) fn anchored_layer(
    bounds: Bounds<Pixels>,
    content: impl IntoElement,
    placement: PortalPlacement,
    gap: Pixels,
) -> impl IntoElement {
    let (corner, position) = match placement {
        PortalPlacement::Above => (Corner::BottomLeft, point(bounds.left(), bounds.top() - gap)),
        PortalPlacement::AboveRight => (
            Corner::BottomRight,
            point(bounds.right(), bounds.top() - gap),
        ),
        PortalPlacement::Below => (Corner::TopLeft, point(bounds.left(), bounds.bottom() + gap)),
        PortalPlacement::Right => (Corner::TopLeft, point(bounds.right() + gap, bounds.top())),
    };
    anchored()
        .anchor(corner)
        .position(position)
        .snap_to_window_with_margin(px(12.))
        .child(content)
}

pub(super) fn anchored_portal_at(
    owner: &Entity<Conversation>,
    anchor: PopupAnchor,
    content: AnyElement,
    placement: PortalPlacement,
    dismiss: impl Fn(&mut Conversation) + 'static,
) -> Option<AnyElement> {
    let bounds = anchor.get()?;
    let gap = match placement {
        PortalPlacement::Above | PortalPlacement::AboveRight => px(8.),
        PortalPlacement::Below => px(4.),
        PortalPlacement::Right => px(6.),
    };
    let popup = div()
        .occlude()
        .on_mouse_down_out(hosted_listener(
            owner,
            move |this, event: &gpui::MouseDownEvent, _, cx| {
                if !anchor
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    dismiss(this);
                    cx.notify();
                }
            },
        ))
        .child(content);
    Some(
        deferred(anchored_layer(bounds, popup, placement, gap))
            .with_priority(4)
            .into_any_element(),
    )
}

#[cfg(test)]
pub(super) fn hidden_window_size(
    window: &Window,
    size: Size<Pixels>,
) -> impl FnOnce() -> io::Result<()> + use<> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
    };

    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw()
    else {
        unreachable!("Windows GPUI window has a Win32 handle");
    };
    let hwnd = handle.hwnd.get();
    let scale = window.scale_factor();
    let width = (f32::from(size.width) * scale).round() as i32;
    let height = (f32::from(size.height) * scale).round() as i32;
    // GPUI defers hidden window placement until show. Resize from outside the app update
    // so the native size callback can enter GPUI without activating or showing the window.
    move || {
        let ok = unsafe {
            SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                0,
                0,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
#[test]
fn bbox_meta_filters_hidden_and_clickable_wrappers_and_emits_row_keys() {
    let hidden_unpin: Node = serde_json::from_value(serde_json::json!({
        "id": 90,
        "role": "button",
        "label": "从侧边栏取消固定",
        "style": { "opacity": 0.0 },
        "children": [],
        "events": ["click"]
    }))
    .unwrap();
    assert!(hidden_unpin.bbox_meta("react-workspace").is_none());

    let search_wrapper: Node = serde_json::from_value(serde_json::json!({
        "id": 104,
        "style": {},
        "children": [{
            "id": 103,
            "role": "button",
            "label": "搜索会话",
            "style": {},
            "children": [],
            "events": ["click"]
        }],
        "events": ["click"]
    }))
    .unwrap();
    assert!(search_wrapper.bbox_meta("react-workspace").is_none());
    let child_meta = search_wrapper.children[0]
        .bbox_meta("react-workspace")
        .unwrap();
    assert_eq!(child_meta.key, "button:搜索会话");

    let session_row: Node = serde_json::from_value(serde_json::json!({
        "id": 136,
        "role": "button",
        "domRole": "treeitem",
        "rowKey": "session:desktop-history-benchmark",
        "style": {},
        "children": [{ "id": 137, "text": "未命名", "style": {}, "children": [], "events": [] }],
        "events": ["click"]
    }))
    .unwrap();
    let row_meta = session_row.bbox_meta("react-workspace").unwrap();
    assert_eq!(row_meta.key, "row:session:desktop-history-benchmark");
    assert_eq!(row_meta.role, "treeitem");
}

#[cfg(test)]
#[test]
fn element_box_separates_native_input_chrome_from_outer_wrapper() {
    let mut node: Node = serde_json::from_value(serde_json::json!({
        "id": 201,
        "tag": "input",
        "style": {
            "fullWidth": true,
            "margin": [4, 8],
            "padding": [0, 10],
            "paddingRight": 40,
            "radius": 12,
            "height": 32,
            "borderWidth": 0.5,
            "borderColor": 41,
            "backgroundColor": 0xffff_ffffu32
        },
        "children": [],
        "events": ["change"]
    }))
    .unwrap();
    let outer_style = node.element_box("react-workspace", false).style().clone();
    assert!(outer_style.size.width.is_some());
    assert!(outer_style.size.height.is_none());
    assert!(outer_style.padding.top.is_none());
    assert!(outer_style.padding.right.is_none());
    assert!(outer_style.corner_radii.top_left.is_none());
    assert!(outer_style.border_widths.top.is_none());
    assert!(outer_style.background.is_none());
    assert!(outer_style.margin.top.is_some());

    let inner_style = apply_box_chrome(div(), &node.style, true).style().clone();
    assert_eq!(
        inner_style.size.height,
        Some(gpui::Length::Definite(px(32.).into()))
    );
    assert_eq!(
        inner_style.padding.right,
        Some(gpui::DefiniteLength::Absolute(
            gpui::AbsoluteLength::Pixels(px(40.))
        ))
    );
    assert_eq!(
        inner_style.corner_radii.top_left,
        Some(gpui::AbsoluteLength::Pixels(px(12.)))
    );
    assert_eq!(
        inner_style.border_widths.top,
        Some(gpui::AbsoluteLength::Pixels(px(0.5)))
    );
    assert!(inner_style.background.is_some());

    // Borderless inline inputs clear rok_ui's default border.
    node.style.border_width = Some(0.);
    node.style.border_color = None;
    let borderless_style = apply_box_chrome(div(), &node.style, true).style().clone();
    assert_eq!(
        borderless_style.border_widths.top,
        Some(gpui::AbsoluteLength::Pixels(px(0.)))
    );
}

#[cfg(test)]
#[test]
fn virtual_list_node_deserializes_and_syncs_state() {
    let node: Node = serde_json::from_value(serde_json::json!({
        "id": 901,
        "virtualList": true,
        "style": {},
        "children": [
            { "id": 902, "text": "a", "style": {}, "children": [], "events": [] },
            { "id": 903, "text": "b", "style": {}, "children": [], "events": [] }
        ],
        "events": []
    }))
    .unwrap();
    assert!(node.virtual_list);
    assert_eq!(node.children.len(), 2);

    let mut lists = VirtualLists::default();
    let state = lists.sync(node.id, node.children.len());
    assert_eq!(state.item_count(), 2);
    let updated = lists.sync(node.id, 5);
    assert_eq!(updated.item_count(), 5);
    lists.retain_only(&HashSet::new());
    assert_eq!(lists.states.len(), 0);
}

#[cfg(test)]
#[test]
fn flex_row_gap_helpers_match_single_line_rows_and_negative_offsets() {
    let row: Node = serde_json::from_value(serde_json::json!({
        "id": 22,
        "role": "button",
        "style": { "flexDirection": "row", "gap": 6.0 },
        "children": [],
        "events": ["click"]
    }))
    .unwrap();
    assert_eq!(declared_single_line_flex_row_gap(&row), Some(6.0));

    let col: Node = serde_json::from_value(serde_json::json!({
        "id": 23,
        "style": { "flexDirection": "column", "gap": 6.0 },
        "children": [],
        "events": []
    }))
    .unwrap();
    assert_eq!(declared_single_line_flex_row_gap(&col), None);

    let wrapped: Node = serde_json::from_value(serde_json::json!({
        "id": 24,
        "style": { "flexDirection": "row", "flexWrap": "wrap", "gap": 6.0 },
        "children": [],
        "events": []
    }))
    .unwrap();
    assert_eq!(declared_single_line_flex_row_gap(&wrapped), None);

    let css_row: Node = serde_json::from_value(serde_json::json!({
        "id": 25,
        "style": {
            "cssLayout": {
                "display": "flex",
                "flexDirection": "row",
                "width": { "kind": "calc", "percent": 1.0, "px": -16.0 },
                "gapColumn": { "kind": "px", "value": 8.0 }
            }
        },
        "children": [
            { "id": 26, "tag": "div", "style": {}, "children": [], "events": [] },
            { "id": 27, "tag": "div", "style": {}, "children": [], "events": [] }
        ],
        "events": []
    }))
    .unwrap();
    assert_eq!(declared_single_line_flex_row_gap(&css_row), Some(8.0));

    let neg_margin: Style = serde_json::from_value(serde_json::json!({
        "marginLeft": -4.0
    }))
    .unwrap();
    assert!(has_negative_h_margin_or_h_inset(&neg_margin));

    let inset_left: Style = serde_json::from_value(serde_json::json!({
        "left": 2.0
    }))
    .unwrap();
    assert!(has_negative_h_margin_or_h_inset(&inset_left));

    let plain: Style = serde_json::from_value(serde_json::json!({
        "marginLeftAuto": true
    }))
    .unwrap();
    assert!(!has_negative_h_margin_or_h_inset(&plain));
}

#[cfg(test)]
#[test]
#[ignore = "requires a hidden GPUI window"]
fn flex_row_gap_preserved_with_auto_margin_and_bbox_tags() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    struct ProbeView {
        host: Entity<Conversation>,
        tree: Node,
    }
    impl Render for ProbeView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = self.host.clone();
            let tree = &self.tree;
            let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
            let present = |_: &Node| Presentation::default();
            div().size_full().child({
                let host_cx: &App = cx;
                Surface {
                    namespace: "react-workspace",
                    show_portals: false,
                    inline_text: false,
                    omit_native_slot: None,
                    markdown: None,
                    present: &present,
                    on_event,
                }
                .render_on(tree, &owner, host_cx)
            })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(24.), px(24.)), size(px(400.), px(200.)));
            let tree: Node = serde_json::from_value(json!({
                "id": 1, "tag": "div", "events": [],
                "style": { "flexDirection": "column", "width": 260.0 },
                "children": [
                    {
                        "id": 22, "role": "button", "label": "插件", "events": ["click"],
                        "style": {
                            "flexDirection": "row", "alignItems": "center",
                            "gap": 6.0, "width": 258.0, "height": 32.0,
                            "paddingLeft": 8.0, "paddingRight": 8.0
                        },
                        "children": [
                            { "id": 17, "tag": "svg", "svg": "<svg viewBox=\"0 0 16 16\"></svg>",
                              "style": { "width": 16.0, "height": 16.0, "flexNone": true },
                              "children": [], "events": [] },
                            { "id": 18, "tag": "span", "text": "插件",
                              "style": { "flexNone": true },
                              "children": [], "events": [] },
                            { "id": 21, "tag": "span",
                              "style": { "marginLeftAuto": true, "width": 12.0, "height": 12.0, "flexNone": true },
                              "children": [], "events": [] }
                        ]
                    },
                    {
                        "id": 30, "role": "button", "label": "绝对定位忽略", "events": ["click"],
                        "style": {
                            "flexDirection": "row", "alignItems": "center",
                            "gap": 6.0, "width": 258.0, "height": 32.0,
                            "position": "relative"
                        },
                        "children": [
                            { "id": 31, "tag": "svg", "svg": "<svg viewBox=\"0 0 16 16\"></svg>",
                              "style": { "width": 16.0, "height": 16.0, "flexNone": true },
                              "children": [], "events": [] },
                            { "id": 32, "tag": "span", "text": "普通",
                              "style": { "flexNone": true },
                              "children": [], "events": [] },
                            { "id": 33, "tag": "span",
                              "style": { "position": "absolute", "right": 0.0, "marginLeftAuto": true, "width": 10.0, "height": 10.0 },
                              "children": [], "events": [] }
                        ]
                    },
                    {
                        "id": 40, "role": "button", "label": "窄宽不双算", "events": ["click"],
                        "style": {
                            "flexDirection": "row", "alignItems": "center",
                            "gap": 6.0, "width": 60.0, "height": 32.0
                        },
                        "children": [
                            { "id": 41, "tag": "div",
                              "style": { "width": 30.0, "height": 16.0 },
                              "children": [], "events": [] },
                            { "id": 42, "tag": "div",
                              "style": { "width": 30.0, "height": 16.0, "marginLeftAuto": true },
                              "children": [], "events": [] }
                        ]
                    }
                ]
            }))
            .unwrap();
            let host = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| ProbeView { host: host.clone(), tree }),
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();
            super::bbox_probe::begin_capture();
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            let snap = super::bbox_probe::finish_capture("flex-gap-test", size(px(400.), px(200.)), 1.0);
            let _ = send.send(snap);
            app.quit();
        });
    let snap = received.recv().unwrap();
    let by_id = |id: u32| {
        snap.boxes
            .iter()
            .find(|b| b.source.node_id == Some(id))
            .unwrap_or_else(|| panic!("missing box for node_id={id}: {:?}", snap.boxes))
    };
    let icon = by_id(17);
    let label = by_id(18);
    let trailing = by_id(21);
    assert_eq!(icon.source.flex_parent_id, Some(22));
    assert_eq!(icon.source.flex_row_gap, Some(6.0));
    assert_eq!(label.source.flex_parent_id, Some(22));
    assert_eq!(label.source.flex_row_gap, Some(6.0));
    let actual_gap = label.rect.x - (icon.rect.x + icon.rect.width);
    assert!(
        (actual_gap - 6.0).abs() <= 0.5,
        "expected ~6px gap between icon and label, got {actual_gap} (icon={:?}, label={:?})",
        icon.rect,
        label.rect
    );
    assert!(
        trailing.rect.x > label.rect.x + label.rect.width + 100.0,
        "expected auto-margin trailing pushed right, got trailing={:?}, label={:?}",
        trailing.rect,
        label.rect
    );

    // Narrow row (free_space <= 0): spacer stays 6px and does not double-apply.
    let n1 = by_id(41);
    let n2 = by_id(42);
    let narrow_gap = n2.rect.x - (n1.rect.x + n1.rect.width);
    assert!(
        (narrow_gap - 6.0).abs() <= 0.5,
        "expected ~6px gap in narrow row, got {narrow_gap} (n1={:?}, n2={:?})",
        n1.rect,
        n2.rect
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a hidden GPUI window"]
fn scroll_culling_preserves_geometry_and_skips_offscreen_subtrees() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions};
    clear_scroll_cull_cache();
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    let mut next_id: u32 = 10;
    let mut alloc = || {
        let id = next_id;
        next_id += 1;
        id
    };
    let make_card = |idx: usize, alloc: &mut dyn FnMut() -> u32| {
        let card_id = alloc();
        let icon_id = alloc();
        let body_id = alloc();
        let title_id = alloc();
        let desc_id = alloc();
        let btn_id = alloc();
        json!({
            "id": card_id, "tag": "li", "events": [],
            "style": {
                "flexDirection": "row", "alignItems": "center", "gap": 14.0,
                "padding": [12.0, 16.0], "margin": [0.0, -8.0], "radius": 12.0,
                "fullWidth": true, "minHeight": 72.0
            },
            "children": [
                { "id": icon_id, "tag": "div", "events": [],
                  "style": { "width": 48.0, "height": 48.0, "flexNone": true, "radius": 10.0 },
                  "children": [] },
                { "id": body_id, "tag": "div", "events": [],
                  "style": { "flexDirection": "column", "flexGrow": 1.0, "minWidth": 0.0, "gap": 4.0 },
                  "children": [
                      { "id": title_id, "tag": "div", "text": format!("插件卡片 #{idx}"),
                        "style": { "fontSize": 14.0 }, "children": [], "events": [] },
                      { "id": desc_id, "tag": "div", "text": "用于验证长列表滚动视口裁剪与高度保持的示例描述文字。",
                        "style": { "fontSize": 12.0 }, "children": [], "events": [] }
                  ] },
                { "id": btn_id, "role": "button", "label": "配置", "text": "配置",
                  "style": { "width": 56.0, "height": 28.0, "flexNone": true },
                  "children": [], "events": ["click"] }
            ]
        })
    };
    let mut sections = Vec::new();
    let mut first_card_id = 0u32;
    for s in 0..3 {
        let mut cards = Vec::new();
        for c in 0..25 {
            let card = make_card(s * 25 + c, &mut alloc);
            if s == 0 && c == 0 {
                first_card_id = card["id"].as_u64().unwrap() as u32;
            }
            cards.push(card);
        }
        sections.push(json!({
            "id": alloc(), "tag": "section", "events": [],
            "style": { "flexDirection": "column", "fullWidth": true, "gap": 8.0 },
            "children": cards
        }));
    }
    let tree: Node = serde_json::from_value(json!({
        "id": 1, "tag": "div", "events": [],
        "style": {
            "flexDirection": "column", "fullWidth": true, "heightFraction": 1.0,
            "minHeight": 0.0, "scroll": true, "gap": 24.0, "padding": [16.0, 24.0]
        },
        "children": sections
    }))
    .unwrap();

    struct ScrollProbeView {
        host: Entity<Conversation>,
        tree: Node,
        scroll: ScrollHandle,
        width: f32,
        first_card_id: u32,
        first_card_probe: ScrollHandle,
    }
    impl Render for ScrollProbeView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = self.host.clone();
            let tree = &self.tree;
            let scroll = &self.scroll;
            let first_card_id = self.first_card_id;
            let first_card_probe = &self.first_card_probe;
            let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
            let present = |node: &Node| Presentation {
                scroll: (node.id == 1).then_some(Scroll {
                    handle: Some(scroll),
                    max_height: None,
                    shrink: true,
                }),
                bounds_probe: (node.id == first_card_id).then_some(first_card_probe),
                ..Default::default()
            };
            div()
                .w(px(self.width))
                .h(px(600.))
                .flex()
                .flex_col()
                .child({
                    let host_cx: &App = cx;
                    Surface {
                        namespace: "react-workspace",
                        show_portals: false,
                        inline_text: false,
                        omit_native_slot: None,
                        markdown: None,
                        present: &present,
                        on_event,
                    }
                    .render_on(tree, &owner, host_cx)
                })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(0.), px(0.)), size(px(900.), px(600.)));
            let host = app
                .new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let scroll = ScrollHandle::new();
            let first_card_probe = ScrollHandle::new();
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| ScrollProbeView {
                            host: host.clone(),
                            tree,
                            scroll: scroll.clone(),
                            width: 900.0,
                            first_card_id,
                            first_card_probe: first_card_probe.clone(),
                        })
                    },
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();

            // Frame 0: establishes scroll viewport bounds. Frame 1: records real card heights.
            handle
                .update(app, |_, w, cx| {
                    w.draw(cx).clear();
                })
                .unwrap();
            handle
                .update(app, |_, w, cx| {
                    w.draw(cx).clear();
                })
                .unwrap();
            let max_h_initial = f32::from(scroll.max_offset().height);
            let card0_initial = first_card_probe.bounds();

            // Scroll to middle and draw 10 frames while measuring average time.
            SCROLL_CULLED_ITEMS.with(|c| c.set(0));
            SCROLL_PAINT_SKIPPED_ITEMS.with(|c| c.set(0));
            scroll.set_offset(point(px(0.), px(-2400.)));
            let t0 = std::time::Instant::now();
            for _ in 0..10 {
                handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
            }
            let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;
            let culled = SCROLL_CULLED_ITEMS.with(|c| c.get());
            let paint_skipped = SCROLL_PAINT_SKIPPED_ITEMS.with(|c| c.get());
            let max_h_scrolled = f32::from(scroll.max_offset().height);

            // Scroll back to top and verify first card returns to its original bounds.
            scroll.set_offset(point(px(0.), px(0.)));
            handle
                .update(app, |_, w, cx| {
                    w.draw(cx).clear();
                })
                .unwrap();
            let card0_returned = first_card_probe.bounds();

            // Resize width -> cache invalidates and recomputes cleanly.
            window
                .update(app, |view, _, _| {
                    view.width = 680.0;
                })
                .unwrap();
            handle
                .update(app, |_, w, cx| {
                    w.draw(cx).clear();
                })
                .unwrap();
            let resized_card_w = f32::from(first_card_probe.bounds().size.width);

            let _ = send.send((
                max_h_initial,
                max_h_scrolled,
                culled,
                paint_skipped,
                avg_ms,
                card0_initial,
                card0_returned,
                resized_card_w,
            ));
            app.quit();
        });
    let (h1, h2, culled, paint_skipped, avg_ms, c0_init, c0_ret, resized_w) =
        received.recv().unwrap();
    eprintln!(
        "scroll_culling benchmark: max_h={h1:.1}->{h2:.1}, culled={culled}, paint_skipped={paint_skipped}, avg_frame_ms={avg_ms:.2}, resized_card_w={resized_w:.1}"
    );
    assert!(h1 > 3000.0, "expected tall scrollable list, got max_h={h1}");
    assert!(
        (h1 - h2).abs() <= 0.5,
        "scroll max_offset height drifted during culling: {h1} vs {h2}"
    );
    assert!(
        culled > 40,
        "expected > 40 culled off-screen items across 10 frames, got {culled}"
    );
    assert!(
        (f32::from(c0_init.origin.y) - f32::from(c0_ret.origin.y)).abs() <= 0.5
            && (f32::from(c0_init.size.height) - f32::from(c0_ret.size.height)).abs() <= 0.5,
        "first card bounds changed after scroll round-trip: {c0_init:?} vs {c0_ret:?}"
    );
    assert!(
        (resized_w - f32::from(c0_init.size.width) + 220.0).abs() <= 2.0,
        "expected card width to shrink by ~220px on resize: {:?} -> {resized_w}",
        c0_init.size.width
    );
}

#[cfg(test)]
#[test]
#[ignore = "requires a hidden GPUI window"]
fn settings_form_one_column_grid_keeps_label_single_line_without_overlap() {
    use gpui::{AnyWindowHandle, WindowBounds, WindowOptions};
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();

    struct ProbeView {
        host: Entity<Conversation>,
        tree: Node,
    }
    impl Render for ProbeView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = self.host.clone();
            let tree = &self.tree;
            let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
            let present = |_: &Node| Presentation::default();
            div().w(px(800.)).h(px(400.)).flex().flex_col().child({
                let host_cx: &App = cx;
                Surface {
                    namespace: "react-workspace",
                    show_portals: false,
                    inline_text: false,
                    omit_native_slot: None,
                    markdown: None,
                    present: &present,
                    on_event,
                }
                .render_on(tree, &owner, host_cx)
            })
        }
    }

    let (send, received) = std::sync::mpsc::channel();
    gpui::Application::new()
        .with_assets(rok_ui::prelude::Assets)
        .run(move |app| {
            rok_ui::init(app);
            crate::conversation::code_highlights::CodeHighlights::install(app);
            let bounds = gpui::Bounds::new(point(px(0.), px(0.)), size(px(800.), px(400.)));
            let tree: Node = serde_json::from_value(json!({
                "id": 1, "tag": "div", "events": [],
                "style": {
                    "flexDirection": "column",
                    "fullWidth": true,
                    "alignItems": "start",
                    "cssLayout": {
                        "display": "grid",
                        "gridTemplateColumns": "minmax(0, 1fr)",
                        "gapRow": { "kind": "px", "value": 16.0 },
                        "width": { "kind": "percent", "value": 1.0 }
                    }
                },
                "children": [
                    {
                        "id": 2, "tag": "div", "events": [],
                        "style": { "flexDirection": "column", "fullWidth": true, "gap": 6.0 },
                        "children": [
                            {
                                "id": 3, "tag": "div", "events": [],
                                "style": { "flexDirection": "row", "alignItems": "center", "gap": 8.0, "fullWidth": true },
                                "children": [
                                    {
                                        "id": 4, "tag": "div", "events": [],
                                        "style": { "flexDirection": "row", "alignItems": "center", "flexGrow": true, "minWidth": 0.0, "gap": 4.0 },
                                        "children": [
                                            {
                                                "id": 5, "tag": "label", "text": "命令超时（毫秒）", "events": [],
                                                "style": { "flexGrow": true, "minWidth": 0.0, "fontSize": 13.0, "lineHeight": 20.0 },
                                                "children": []
                                            }
                                        ]
                                    },
                                    {
                                        "id": 6, "tag": "div", "events": [],
                                        "style": { "flexDirection": "row", "alignItems": "center", "gap": 8.0, "flexNone": true },
                                        "children": [
                                            { "id": 7, "tag": "span", "text": "已覆盖", "style": { "noWrap": true, "fontSize": 12.0 }, "children": [], "events": [] },
                                            { "id": 8, "role": "button", "label": "恢复默认", "text": "恢复默认", "style": { "noWrap": true, "flexNone": true, "height": 28.0 }, "children": [], "events": ["click"] }
                                        ]
                                    }
                                ]
                            },
                            {
                                "id": 9, "tag": "input", "events": ["change"],
                                "input": { "value": "120000", "placeholder": "" },
                                "style": { "fullWidth": true, "height": 34.0 },
                                "children": []
                            }
                        ]
                    }
                ]
            }))
            .unwrap();
            let host = app.new(|cx| Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx));
            let window = app
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        show: false,
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| ProbeView { host: host.clone(), tree }),
                )
                .expect("open hidden window");
            let handle: AnyWindowHandle = window.into();
            super::bbox_probe::begin_capture();
            handle.update(app, |_, window, cx| { window.draw(cx).clear(); }).unwrap();
            let snap = super::bbox_probe::finish_capture("settings-form-1col-grid", size(px(800.), px(400.)), 1.0);
            let _ = send.send(snap);
            app.quit();
        });
    let snap = received.recv().unwrap();
    let by_id = |id: u32| {
        snap.boxes
            .iter()
            .find(|b| b.source.node_id == Some(id))
            .unwrap_or_else(|| panic!("missing box for node_id={id}: {:?}", snap.boxes))
    };
    let label = by_id(4);
    let input = by_id(9);
    assert!(
        label.rect.width > 200.0,
        "expected wide label in 800px 1-column grid, got {:?}",
        label.rect
    );
    assert!(
        label.rect.height <= 32.0,
        "expected single-line label height (~20px), got {:?}",
        label.rect
    );
    assert!(
        input.rect.y >= label.rect.y + label.rect.height - 0.5,
        "expected input below label with no overlap: label={:?}, input={:?}",
        label.rect,
        input.rect
    );
}

#[cfg(test)]
#[test]
fn cursor_style_respects_css_and_interactive_roles() {
    let parse = |value| serde_json::from_value::<Node>(value).unwrap();
    let plain_click = parse(serde_json::json!({
        "id": 1, "style": {}, "children": [], "events": ["click"]
    }));
    assert!(!has_interactive_pointer_role(&plain_click));
    assert_eq!(plain_click.element_box("test", true).style().mouse_cursor, None);

    let button_click = parse(serde_json::json!({
        "id": 2, "role": "button", "style": {}, "children": [], "events": ["click"]
    }));
    assert!(has_interactive_pointer_role(&button_click));

    let dom_tab = parse(serde_json::json!({
        "id": 3, "domRole": "tab", "style": {}, "children": [], "events": ["click"]
    }));
    assert!(has_interactive_pointer_role(&dom_tab));

    let explicit_pointer = parse(serde_json::json!({
        "id": 4, "style": { "cursor": "pointer" }, "children": [], "events": ["click"]
    }));
    assert_eq!(
        explicit_pointer.element_box("test", true).style().mouse_cursor,
        Some(CursorStyle::PointingHand)
    );

    let explicit_text = parse(serde_json::json!({
        "id": 5, "style": { "cursor": "text" }, "children": [], "events": []
    }));
    assert_eq!(
        explicit_text.element_box("test", true).style().mouse_cursor,
        Some(CursorStyle::IBeam)
    );

    let explicit_col_resize = parse(serde_json::json!({
        "id": 6, "style": { "cursor": "col-resize" }, "children": [], "events": []
    }));
    assert_eq!(
        explicit_col_resize.element_box("test", true).style().mouse_cursor,
        Some(CursorStyle::ResizeColumn)
    );

    let explicit_default = parse(serde_json::json!({
        "id": 7, "role": "button", "style": { "cursor": "default" }, "children": [], "events": ["click"]
    }));
    assert_eq!(
        explicit_default.element_box("test", true).style().mouse_cursor,
        Some(CursorStyle::Arrow)
    );
}
