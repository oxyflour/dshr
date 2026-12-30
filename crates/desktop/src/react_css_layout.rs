use std::{cell::RefCell, collections::HashMap, rc::Rc};

use dshr_css_layout::{
    AvailableLimit, ComputedRect, CssLayoutStyle, DEFAULT_FONT_SIZE, DisplayMode, LayoutNodeInput,
    LayoutSolver, LengthSpec, TrackSize, parse_grid_tracks_with_font_size,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Style, Window, point, px, size,
};

use super::Node;

fn length_uses_calc(len: &Option<LengthSpec>) -> bool {
    matches!(len, Some(LengthSpec::Calc { .. }))
}

fn style_uses_calc(style: &CssLayoutStyle) -> bool {
    length_uses_calc(&style.width)
        || length_uses_calc(&style.height)
        || length_uses_calc(&style.min_width)
        || length_uses_calc(&style.max_width)
        || length_uses_calc(&style.min_height)
        || length_uses_calc(&style.max_height)
}

/// True when a hosted node declares a `cssLayout` IR that requires the standalone
/// `dshr-css-layout` Taffy 0.9.0 solver rather than GPUI's standard flex `Div`.
pub(super) fn uses_css_layout(node: &Node) -> bool {
    let Some(spec) = node.style.css_layout.as_ref() else {
        return false;
    };
    if spec.display == Some(DisplayMode::None) || spec.display == Some(DisplayMode::Contents) {
        return false;
    }
    if node.children.is_empty() {
        return false;
    }
    if spec.grid_template_rows.is_some()
        || spec.grid_template_areas.is_some()
        || spec.grid_template_columns.is_some()
        || spec.grid_auto_columns.is_some()
        || spec.grid_auto_rows.is_some()
        || spec.box_sizing == Some(dshr_css_layout::BoxSizingMode::ContentBox)
        || style_uses_calc(spec)
    {
        return true;
    }
    if spec.display == Some(DisplayMode::Block) {
        return true;
    }
    node.children.iter().any(|child| {
        child.style.css_layout.as_ref().is_some_and(|child_spec| {
            child_spec.grid_column.is_some()
                || child_spec.grid_row.is_some()
                || child_spec.grid_area.is_some()
                || style_uses_calc(child_spec)
        })
    })
}

pub(super) struct CssLayoutChild {
    pub(super) id: u32,
    pub(super) style: CssLayoutStyle,
    /// CSS stacking order used only for paint ordering (never reorders flow layout).
    pub(super) z_index: i32,
    /// Optional unstretched element used only for intrinsic measurement during
    /// `request_layout` / `solve_live` when `element` fills the solved cell height.
    pub(super) measure_element: Option<AnyElement>,
    pub(super) element: AnyElement,
}

#[derive(Clone, Copy, Debug, Default)]
struct IntrinsicMeasure {
    min_w: f32,
    max_w: f32,
    max_h: f32,
}

struct CssLayoutState {
    container_style: CssLayoutStyle,
    children: Vec<CssLayoutChild>,
    intrinsics: Vec<IntrinsicMeasure>,
    rects: Vec<(usize, ComputedRect)>,
}

/// Custom GPUI `Element` backed by the standalone `dshr-css-layout` solver.
///
/// External chrome (background, borders, radii, shadows, focus/hover, events)
/// stays on the outer `element_box` div; `CssLayoutElement` owns full CSS
/// Block/Flex/Grid/Calc geometry and child placement inside it.
const CSS_LAYOUT_CACHE_LIMIT: usize = 4096;

struct CachedCssContainer {
    scale_q: u32,
    child_ids: Vec<u32>,
    intrinsics: Vec<IntrinsicMeasure>,
    last_live: Option<(u32, u32, Vec<(usize, ComputedRect)>)>,
    last_used: u64,
}

struct CssLayoutCache {
    entries: HashMap<usize, CachedCssContainer>,
    clock: u64,
}

impl CssLayoutCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn get(&mut self, key: usize) -> Option<&CachedCssContainer> {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = stamp;
        Some(entry)
    }

    fn insert(&mut self, key: usize, mut value: CachedCssContainer) {
        self.clock = self.clock.wrapping_add(1);
        value.last_used = self.clock;
        if !self.entries.contains_key(&key) && self.entries.len() >= CSS_LAYOUT_CACHE_LIMIT {
            let evict_count = (CSS_LAYOUT_CACHE_LIMIT / 8).max(1);
            let mut stamps: Vec<(u64, usize)> = self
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
        self.entries.insert(key, value);
    }

    fn get_mut(&mut self, key: usize) -> Option<&mut CachedCssContainer> {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = stamp;
        Some(entry)
    }
}

thread_local! {
    static CSS_LAYOUT_CACHE: RefCell<CssLayoutCache> = RefCell::new(CssLayoutCache::new());
    #[cfg(test)]
    static CSS_LAYOUT_INTRINSIC_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static CSS_LAYOUT_LIVE_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn clear_css_layout_cache() {
    CSS_LAYOUT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.entries.clear();
        cache.clock = 0;
    });
    CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.set(0));
    CSS_LAYOUT_LIVE_HITS.with(|c| c.set(0));
}

pub(super) struct CssLayoutElement {
    root_id: u32,
    clip: bool,
    cache_key: Option<usize>,
    state: Rc<RefCell<CssLayoutState>>,
}

impl CssLayoutElement {
    pub(super) fn new(
        root_id: u32,
        container_style: CssLayoutStyle,
        clip: bool,
        cache_key: Option<usize>,
        children: Vec<CssLayoutChild>,
    ) -> Self {
        Self {
            root_id,
            clip,
            cache_key,
            state: Rc::new(RefCell::new(CssLayoutState {
                container_style,
                children,
                intrinsics: Vec::new(),
                rects: Vec::new(),
            })),
        }
    }

    fn build_input(
        root_id: u32,
        container_style: CssLayoutStyle,
        children: &[CssLayoutChild],
    ) -> LayoutNodeInput {
        let children = children
            .iter()
            .map(|child| {
                let mut child_style = child.style.clone();
                // Mark direct children as solver leaves so Taffy queries intrinsic
                // dimensions from our pre-measured or live GPUI leaf callbacks.
                // GPUI's `layout_as_root` / `prepaint_as_root` already include each
                // child's own `padding` and `border`, so clear them here to prevent double-counting.
                child_style.is_leaf = true;
                child_style.padding = None;
                child_style.border = None;
                LayoutNodeInput {
                    id: child.id,
                    style: child_style,
                    children: Vec::new(),
                }
            })
            .collect();
        LayoutNodeInput {
            id: root_id,
            style: container_style,
            children,
        }
    }

    fn to_available_limit(space: AvailableSpace) -> AvailableLimit {
        match space {
            AvailableSpace::Definite(px) => AvailableLimit::Definite(f32::from(px)),
            AvailableSpace::MinContent => AvailableLimit::MinContent,
            AvailableSpace::MaxContent => AvailableLimit::MaxContent,
        }
    }

    fn to_gpui_available(limit: AvailableLimit) -> AvailableSpace {
        match limit {
            AvailableLimit::Definite(v) => AvailableSpace::Definite(px(v)),
            AvailableLimit::MinContent => AvailableSpace::MinContent,
            AvailableLimit::MaxContent => AvailableSpace::MaxContent,
        }
    }

    /// Pure intrinsic solve safe to run inside `Window::request_measured_layout`'s
    /// closure, where GPUI has temporarily taken `window.layout_engine` and must
    /// not be re-entered with `AnyElement::layout_as_root`.
    fn solve_intrinsic(
        root_id: u32,
        state: &CssLayoutState,
        avail_w: AvailableLimit,
        avail_h: AvailableLimit,
    ) -> (f32, f32) {
        let mut container_style = state.container_style.clone();
        if let AvailableLimit::Definite(w) = avail_w
            && matches!(
                container_style.width,
                Some(LengthSpec::Px { .. } | LengthSpec::Percent { .. })
            )
        {
            container_style.width = Some(LengthSpec::px(w));
        }
        if let AvailableLimit::Definite(h) = avail_h
            && matches!(
                container_style.height,
                Some(LengthSpec::Px { .. } | LengthSpec::Percent { .. })
            )
        {
            container_style.height = Some(LengthSpec::px(h));
        }
        let input = Self::build_input(root_id, container_style, &state.children);
        let id_to_idx: std::collections::HashMap<u32, usize> = state
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        let solved = LayoutSolver::solve(&input, (avail_w, avail_h), &mut |req| {
            let Some(&idx) = id_to_idx.get(&req.node_id) else {
                return (0.0, 0.0);
            };
            let intr = state.intrinsics.get(idx).copied().unwrap_or_default();
            let w = req
                .known_width
                .unwrap_or_else(|| match req.available_width {
                    AvailableLimit::MinContent => intr.min_w,
                    _ => intr.max_w,
                });
            let h = req.known_height.unwrap_or(intr.max_h);
            (w, h)
        });
        solved.root_size()
    }

    /// Live solve run during `Element::prepaint`, where `window.layout_engine` is
    /// available again so child elements can be measured with real GPUI constraints.
    fn solve_live(
        root_id: u32,
        state: &mut CssLayoutState,
        final_w: f32,
        final_h: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut container_style = state.container_style.clone();
        container_style.width = Some(LengthSpec::px(final_w));
        container_style.height = Some(LengthSpec::px(final_h));
        container_style.min_width = None;
        container_style.max_width = None;
        container_style.min_height = None;
        container_style.max_height = None;
        container_style.border = None;
        container_style.margin = None;
        container_style.position = None;
        container_style.inset = None;
        let input = Self::build_input(root_id, container_style, &state.children);
        let id_to_idx: std::collections::HashMap<u32, usize> = state
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        let solved = LayoutSolver::solve(
            &input,
            (
                AvailableLimit::Definite(final_w),
                AvailableLimit::Definite(final_h),
            ),
            &mut |req| {
                let Some(&idx) = id_to_idx.get(&req.node_id) else {
                    return (0.0, 0.0);
                };
                let w_space = req.known_width.map_or_else(
                    || Self::to_gpui_available(req.available_width),
                    |w| AvailableSpace::Definite(px(w)),
                );
                let h_space = req.known_height.map_or_else(
                    || Self::to_gpui_available(req.available_height),
                    |h| AvailableSpace::Definite(px(h)),
                );
                let measured = {
                    let child = &mut state.children[idx];
                    let target = child.measure_element.as_mut().unwrap_or(&mut child.element);
                    target.layout_as_root(size(w_space, h_space), window, cx)
                };
                (
                    req.known_width.unwrap_or_else(|| f32::from(measured.width)),
                    req.known_height
                        .unwrap_or_else(|| f32::from(measured.height)),
                )
            },
        );
        let mut rects = Vec::with_capacity(state.children.len());
        let ordered = solved.ordered_children(root_id);
        for &child_id in ordered {
            if let (Some(&idx), Some(rect)) = (id_to_idx.get(&child_id), solved.rect(child_id)) {
                rects.push((idx, rect));
            }
        }
        state.rects = rects;
    }
}

impl Element for CssLayoutElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let root_id = self.root_id;
        let state = self.state.clone();
        let mut gpui_style = Style::default();
        {
            let mut state_ref = self.state.borrow_mut();
            if matches!(
                state_ref.container_style.width,
                Some(LengthSpec::Px { .. } | LengthSpec::Percent { .. })
            ) {
                gpui_style.size.width = gpui::relative(1.0).into();
            }
            if matches!(
                state_ref.container_style.height,
                Some(LengthSpec::Px { .. } | LengthSpec::Percent { .. })
            ) {
                // Outer `element_box` already applies explicit px/% height and borders;
                // fill its inner content box instead of re-applying border-box height.
                gpui_style.size.height = gpui::relative(1.0).into();
            }
            // Pre-measure children while `window.layout_engine` is available so
            // `request_measured_layout` never re-enters `layout_as_root`.
            let scale_q = (window.scale_factor() * 100.0).round().max(0.0) as u32;
            let child_ids: Vec<u32> = state_ref.children.iter().map(|c| c.id).collect();
            let cached_intrinsics = self.cache_key.and_then(|key| {
                CSS_LAYOUT_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    let entry = cache.get(key)?;
                    (entry.scale_q == scale_q && entry.child_ids == child_ids)
                        .then(|| entry.intrinsics.clone())
                })
            });
            let intrinsics = if let Some(hit) = cached_intrinsics {
                #[cfg(test)]
                CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.set(c.get() + 1));
                hit
            } else {
                // Fast path: for simple explicit-column grids without areas or per-child placement,
                // measure children placed in fixed `TrackSize::Px` columns once at their track width
                // instead of doing redundant MinContent + MaxContent double-measurement.
                let fixed_col_tracks: Option<Vec<TrackSize>> = (state_ref.container_style.display
                    == Some(DisplayMode::Grid)
                    && state_ref.container_style.grid_template_areas.is_none()
                    && !state_ref.children.iter().any(|c| {
                        c.style.grid_column.is_some()
                            || c.style.grid_row.is_some()
                            || c.style.grid_area.is_some()
                    }))
                .then(|| state_ref.container_style.grid_template_columns.as_deref())
                .flatten()
                .map(|cols| {
                    let fs = state_ref
                        .container_style
                        .font_size
                        .filter(|s| s.is_finite() && *s > 0.0)
                        .unwrap_or(DEFAULT_FONT_SIZE);
                    parse_grid_tracks_with_font_size(cols, fs)
                })
                .filter(|tracks| {
                    !tracks.is_empty()
                        && !tracks.iter().any(|t| {
                            matches!(
                                t,
                                TrackSize::RepeatCount { .. }
                                    | TrackSize::RepeatAutoFill { .. }
                                    | TrackSize::RepeatAutoFit { .. }
                            )
                        })
                });
                let measured: Vec<IntrinsicMeasure> = state_ref
                    .children
                    .iter_mut()
                    .enumerate()
                    .map(|(idx, child)| {
                        let target = child.measure_element.as_mut().unwrap_or(&mut child.element);
                        let fixed_px = if let Some(LengthSpec::Px { value: w }) = child.style.width
                        {
                            Some((w, true))
                        } else if let Some(tracks) = fixed_col_tracks.as_ref()
                            && let TrackSize::Px { value: col_w } = tracks[idx % tracks.len()]
                        {
                            Some((col_w, false))
                        } else {
                            None
                        };
                        if let Some((w, measure_max_w)) = fixed_px {
                            let measured = target.layout_as_root(
                                size(AvailableSpace::Definite(px(w)), AvailableSpace::MaxContent),
                                window,
                                cx,
                            );
                            IntrinsicMeasure {
                                min_w: w,
                                max_w: if measure_max_w {
                                    f32::from(measured.width)
                                } else {
                                    w
                                },
                                max_h: f32::from(measured.height),
                            }
                        } else {
                            let max_s = target.layout_as_root(
                                size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                                window,
                                cx,
                            );
                            let min_s = target.layout_as_root(
                                size(AvailableSpace::MinContent, AvailableSpace::MaxContent),
                                window,
                                cx,
                            );
                            IntrinsicMeasure {
                                min_w: f32::from(min_s.width),
                                max_w: f32::from(max_s.width),
                                max_h: f32::from(max_s.height),
                            }
                        }
                    })
                    .collect();
                if let Some(key) = self.cache_key {
                    CSS_LAYOUT_CACHE.with(|cache| {
                        let mut cache = cache.borrow_mut();
                        let last_live = cache
                            .get(key)
                            .filter(|e| e.scale_q == scale_q && e.child_ids == child_ids)
                            .and_then(|e| e.last_live.clone());
                        cache.insert(
                            key,
                            CachedCssContainer {
                                scale_q,
                                child_ids,
                                intrinsics: measured.clone(),
                                last_live,
                                last_used: 0,
                            },
                        );
                    });
                }
                measured
            };
            state_ref.intrinsics = intrinsics;
        }
        let layout_id =
            window.request_measured_layout(gpui_style, move |known, available, _window, _cx| {
                let avail_w = known.width.map_or_else(
                    || Self::to_available_limit(available.width),
                    |w| AvailableLimit::Definite(f32::from(w)),
                );
                let avail_h = known.height.map_or_else(
                    || Self::to_available_limit(available.height),
                    |h| AvailableLimit::Definite(f32::from(h)),
                );
                let state = state.borrow();
                let (rw, rh) = Self::solve_intrinsic(root_id, &state, avail_w, avail_h);
                size(px(rw), px(rh))
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut state = self.state.borrow_mut();
        let final_w = f32::from(bounds.size.width);
        let final_h = f32::from(bounds.size.height);
        let scale_q = (window.scale_factor() * 100.0).round().max(0.0) as u32;
        let final_w_q = (final_w * 2.0).round().max(0.0) as u32;
        let final_h_q = (final_h * 2.0).round().max(0.0) as u32;
        let child_ids: Vec<u32> = state.children.iter().map(|c| c.id).collect();
        let cached_rects = self.cache_key.and_then(|key| {
            CSS_LAYOUT_CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                let entry = cache.get(key)?;
                if entry.scale_q != scale_q || entry.child_ids != child_ids {
                    return None;
                }
                let (w_q, h_q, rects) = entry.last_live.as_ref()?;
                (*w_q == final_w_q && *h_q == final_h_q).then(|| rects.clone())
            })
        });
        if let Some(hit) = cached_rects {
            #[cfg(test)]
            CSS_LAYOUT_LIVE_HITS.with(|c| c.set(c.get() + 1));
            state.rects = hit;
        } else {
            Self::solve_live(self.root_id, &mut state, final_w, final_h, window, cx);
            if let Some(key) = self.cache_key {
                CSS_LAYOUT_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    if let Some(entry) = cache.get_mut(key)
                        && entry.scale_q == scale_q
                        && entry.child_ids == child_ids
                    {
                        entry.last_live = Some((final_w_q, final_h_q, state.rects.clone()));
                    }
                });
            }
        }
        let rects = state.rects.clone();
        let run = |window: &mut Window| {
            for (idx, rect) in rects {
                let origin = bounds.origin + point(px(rect.x), px(rect.y));
                let avail = size(px(rect.width), px(rect.height)).map(AvailableSpace::Definite);
                state.children[idx]
                    .element
                    .prepaint_as_root(origin, avail, window, cx);
            }
        };
        if self.clip {
            window.with_content_mask(Some(ContentMask { bounds }), run);
        } else {
            run(window);
        }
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
        let mut state = self.state.borrow_mut();
        let mut paint_order: Vec<(i32, usize, usize, ComputedRect)> = state
            .rects
            .iter()
            .enumerate()
            .map(|(layout_pos, (idx, rect))| {
                (state.children[*idx].z_index, layout_pos, *idx, *rect)
            })
            .collect();
        paint_order.sort_by_key(|(z, layout_pos, _, _)| (*z, *layout_pos));
        let mask = window.content_mask().bounds;
        let cull_paint = self.cache_key.is_some();
        let items: Vec<(usize, ComputedRect)> = paint_order
            .into_iter()
            .map(|(_, _, idx, rect)| (idx, rect))
            .collect();
        let run = |window: &mut Window| {
            for (idx, rect) in items {
                if cull_paint {
                    let child_bounds = Bounds::new(
                        bounds.origin + point(px(rect.x), px(rect.y)),
                        size(px(rect.width), px(rect.height)),
                    );
                    if !child_bounds.intersects(&mask) {
                        continue;
                    }
                }
                state.children[idx].element.paint(window, cx);
            }
        };
        if self.clip {
            window.with_content_mask(Some(ContentMask { bounds }), run);
        } else {
            run(window);
        }
    }
}

impl IntoElement for CssLayoutElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::rc::Rc;

    use gpui::{
        AnyWindowHandle, Context, Entity, ScrollHandle, Window, WindowBounds, WindowOptions, div,
        prelude::*,
    };
    use serde_json::json;

    use super::*;
    use crate::conversation::Conversation;
    use crate::conversation::react_host::{EventHandler, Presentation, Surface};

    struct LayoutProbeView {
        host: Entity<Conversation>,
        tree: Node,
        probes: HashMap<u32, ScrollHandle>,
        width: f32,
        height: f32,
    }

    impl gpui::Render for LayoutProbeView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tree = &self.tree;
            let probes = &self.probes;
            let width = self.width;
            let height = self.height;
            self.host.update(cx, |_, host_cx| {
                let owner = host_cx.entity();
                let present = |node: &Node| Presentation {
                    bounds_probe: probes.get(&node.id),
                    ..Default::default()
                };
                let on_event: Rc<EventHandler> = Rc::new(|_, _, _, _, _| {});
                div().w(px(width)).h(px(height)).flex().flex_col().child(
                    Surface {
                        namespace: "css-layout-test",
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

    fn run_in_hidden_window(
        tree: Node,
        width: f32,
        height: f32,
        probe_ids: &[u32],
        check: impl FnOnce(&HashMap<u32, Bounds<Pixels>>) + Send + 'static,
    ) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let probes: HashMap<u32, ScrollHandle> = probe_ids
            .iter()
            .map(|&id| (id, ScrollHandle::new()))
            .collect();
        let ids: Vec<u32> = probe_ids.to_vec();
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(width), px(height)));
                let host = app.new(|cx| {
                    Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx)
                });
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| LayoutProbeView {
                                host: host.clone(),
                                tree,
                                probes: probes.clone(),
                                width,
                                height,
                            })
                        },
                    )
                    .expect("open hidden window");
                let handle: AnyWindowHandle = window.into();
                handle
                    .update(app, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
                let measured: HashMap<u32, Bounds<Pixels>> = ids
                    .into_iter()
                    .map(|id| (id, probes[&id].bounds()))
                    .collect();
                let _ = tx.send(measured);
                app.quit();
            });
        let measured = rx.recv().unwrap();
        check(&measured);
    }

    fn assert_close(actual: Pixels, expected: f32, label: &str) {
        let a = f32::from(actual);
        assert!(
            (a - expected).abs() <= 1.0,
            "{label}: expected {expected}, got {a}"
        );
    }

    #[test]
    fn css_layout_element_renders_grid_areas_and_mixed_tracks_in_gpui_window() {
        let tree: Node = serde_json::from_value(json!({
            "id": 1,
            "tag": "div",
            "events": [],
            "style": {
                "fullWidth": true,
                "height": 300.0,
                "cssLayout": {
                    "display": "grid",
                    "width": { "kind": "percent", "value": 1.0 },
                    "height": { "kind": "px", "value": 300.0 },
                    "gridTemplateColumns": "120px 1fr",
                    "gridTemplateRows": "36px 1fr",
                    "gridTemplateAreas": "\"nav header\" \"nav body\""
                }
            },
            "children": [
                {
                    "id": 2,
                    "tag": "div",
                    "events": [],
                    "style": { "cssLayout": { "gridArea": "nav" } },
                    "children": []
                },
                {
                    "id": 3,
                    "tag": "div",
                    "events": [],
                    "style": { "cssLayout": { "gridArea": "header" } },
                    "children": []
                },
                {
                    "id": 4,
                    "tag": "div",
                    "events": [],
                    "style": { "cssLayout": { "gridArea": "body" } },
                    "children": []
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 520.0, 300.0, &[2, 3, 4], |m| {
            assert_close(m[&2].origin.x, 0.0, "nav.x");
            assert_close(m[&2].origin.y, 0.0, "nav.y");
            assert_close(m[&2].size.width, 120.0, "nav.w");
            assert_close(m[&2].size.height, 300.0, "nav.h");

            assert_close(m[&3].origin.x, 120.0, "header.x");
            assert_close(m[&3].origin.y, 0.0, "header.y");
            assert_close(m[&3].size.width, 400.0, "header.w");
            assert_close(m[&3].size.height, 36.0, "header.h");

            assert_close(m[&4].origin.x, 120.0, "body.x");
            assert_close(m[&4].origin.y, 36.0, "body.y");
            assert_close(m[&4].size.width, 400.0, "body.w");
            assert_close(m[&4].size.height, 264.0, "body.h");
        });
    }

    #[test]
    fn css_layout_element_resolves_mixed_calc_and_order_in_gpui_window() {
        let tree: Node = serde_json::from_value(json!({
            "id": 10,
            "tag": "div",
            "events": [],
            "style": {
                "fullWidth": true,
                "height": 120.0,
                "cssLayout": {
                    "display": "flex",
                    "flexDirection": "row",
                    "width": { "kind": "percent", "value": 1.0 },
                    "height": { "kind": "px", "value": 120.0 }
                }
            },
            "children": [
                {
                    "id": 11,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "cssLayout": {
                            "order": 2,
                            "width": { "kind": "calc", "percent": 1.0, "px": -40.0 },
                            "height": { "kind": "px", "value": 40.0 }
                        }
                    },
                    "children": []
                },
                {
                    "id": 12,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "cssLayout": {
                            "order": 1,
                            "width": { "kind": "px", "value": 40.0 },
                            "height": { "kind": "px", "value": 40.0 },
                            "flexShrink": 0.0
                        }
                    },
                    "children": []
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 440.0, 120.0, &[11, 12], |m| {
            // order: 1 (id 12) comes first at x=0, width=40; order: 2 (id 11) follows at x=40, width=calc(100%-40px)=400.
            assert_close(m[&12].origin.x, 0.0, "first.x");
            assert_close(m[&12].size.width, 40.0, "first.w");
            assert_close(m[&11].origin.x, 40.0, "second.x");
            assert_close(m[&11].size.width, 400.0, "second.w");
        });
    }

    #[test]
    fn css_layout_element_avoids_double_border_inset_in_gpui_window() {
        let tree: Node = serde_json::from_value(json!({
            "id": 20,
            "tag": "div",
            "events": [],
            "style": {
                "width": 204.0,
                "height": 104.0,
                "borderWidth": 2.0,
                "borderColor": 0xff0000ffu32,
                "cssLayout": {
                    "display": "grid",
                    "width": { "kind": "px", "value": 204.0 },
                    "height": { "kind": "px", "value": 104.0 },
                    "border": { "top": 2.0, "right": 2.0, "bottom": 2.0, "left": 2.0 },
                    "gridTemplateColumns": "1fr 1fr"
                }
            },
            "children": [
                {
                    "id": 21,
                    "tag": "div",
                    "events": [],
                    "style": { "cssLayout": {} },
                    "children": []
                },
                {
                    "id": 22,
                    "tag": "div",
                    "events": [],
                    "style": { "cssLayout": {} },
                    "children": []
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 204.0, 104.0, &[21, 22], |m| {
            // Outer element_box owns the 2px border on all sides, leaving 200x100 for the two 1fr columns.
            assert_close(m[&21].origin.x, 2.0, "col1.x");
            assert_close(m[&21].origin.y, 2.0, "col1.y");
            assert_close(m[&21].size.width, 100.0, "col1.w");
            assert_close(m[&21].size.height, 100.0, "col1.h");

            assert_close(m[&22].origin.x, 102.0, "col2.x");
            assert_close(m[&22].origin.y, 2.0, "col2.y");
            assert_close(m[&22].size.width, 100.0, "col2.w");
            assert_close(m[&22].size.height, 100.0, "col2.h");
        });
    }

    #[test]
    fn z_index_does_not_reorder_normal_flow_children_in_css_layout() {
        let tree: Node = serde_json::from_value(json!({
            "id": 30,
            "tag": "div",
            "events": [],
            "style": {
                "fullWidth": true,
                "height": 80.0,
                "cssLayout": {
                    "display": "grid",
                    "gridTemplateColumns": "60px 60px",
                    "width": { "kind": "percent", "value": 1.0 },
                    "height": { "kind": "px", "value": 80.0 }
                }
            },
            "children": [
                {
                    "id": 31,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "zIndex": 10,
                        "width": 60.0,
                        "height": 40.0,
                        "cssLayout": {
                            "width": { "kind": "px", "value": 60.0 },
                            "height": { "kind": "px", "value": 40.0 },
                            "flexShrink": 0.0
                        }
                    },
                    "children": []
                },
                {
                    "id": 32,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "zIndex": 1,
                        "width": 60.0,
                        "height": 40.0,
                        "cssLayout": {
                            "width": { "kind": "px", "value": 60.0 },
                            "height": { "kind": "px", "value": 40.0 },
                            "flexShrink": 0.0
                        }
                    },
                    "children": []
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 200.0, 80.0, &[31, 32], |m| {
            // CSS z-index affects paint order only; DOM/flow order keeps id 31 at x=0 and id 32 at x=60.
            assert_close(m[&31].origin.x, 0.0, "first.x");
            assert_close(m[&32].origin.x, 60.0, "second.x");
        });
    }

    #[test]
    fn css_layout_element_shrink_wraps_auto_width_grid_in_gpui_window() {
        let tree: Node = serde_json::from_value(json!({
            "id": 40,
            "tag": "div",
            "events": [],
            "style": {
                "flexDirection": "row",
                "fullWidth": true,
                "height": 40.0
            },
            "children": [
                {
                    "id": 41,
                    "tag": "span",
                    "events": [],
                    "style": {
                        "clip": true,
                        "cssLayout": {
                            "display": "grid",
                            "gridTemplateColumns": "1fr",
                            "overflowX": "hidden"
                        }
                    },
                    "children": [
                        {
                            "id": 42,
                            "tag": "span",
                            "events": [],
                            "style": { "width": 28.0, "height": 28.0, "cssLayout": { "width": { "kind": "px", "value": 28.0 }, "height": { "kind": "px", "value": 28.0 } } },
                            "children": []
                        }
                    ]
                },
                {
                    "id": 43,
                    "tag": "span",
                    "events": [],
                    "style": {
                        "clip": true,
                        "cssLayout": {
                            "display": "grid",
                            "gridTemplateColumns": "0fr",
                            "overflowX": "hidden"
                        }
                    },
                    "children": [
                        {
                            "id": 44,
                            "tag": "span",
                            "events": [],
                            "style": { "width": 40.0, "height": 28.0, "cssLayout": { "width": { "kind": "px", "value": 40.0 }, "height": { "kind": "px", "value": 28.0 } } },
                            "children": []
                        }
                    ]
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 300.0, 40.0, &[41, 43], |m| {
            assert_close(m[&41].size.width, 28.0, "open_grid.w");
            assert_close(m[&43].size.width, 0.0, "collapsed_grid.w");
        });
    }

    #[test]
    fn css_layout_element_does_not_double_count_child_padding() {
        let tree: Node = serde_json::from_value(json!({
            "id": 50,
            "tag": "div",
            "events": [],
            "style": {
                "flexDirection": "row",
                "fullWidth": true,
                "height": 40.0
            },
            "children": [
                {
                    "id": 51,
                    "tag": "span",
                    "events": [],
                    "style": {
                        "clip": true,
                        "cssLayout": {
                            "display": "grid",
                            "gridTemplateColumns": "1fr",
                            "overflowX": "hidden"
                        }
                    },
                    "children": [
                        {
                            "id": 52,
                            "tag": "span",
                            "events": [],
                            "style": {
                                "flexDirection": "row",
                                "paddingLeft": 6.0,
                                "paddingRight": 6.0,
                                "cssLayout": {
                                    "display": "flex",
                                    "flexDirection": "row",
                                    "padding": {
                                        "top": { "kind": "px", "value": 0.0 },
                                        "right": { "kind": "px", "value": 6.0 },
                                        "bottom": { "kind": "px", "value": 0.0 },
                                        "left": { "kind": "px", "value": 6.0 }
                                    }
                                }
                            },
                            "children": [
                                {
                                    "id": 53,
                                    "tag": "span",
                                    "events": [],
                                    "style": { "width": 16.0, "height": 16.0 },
                                    "children": []
                                }
                            ]
                        }
                    ]
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 300.0, 40.0, &[51, 52], |m| {
            // 6 + 16 + 6 = 28px (must NOT double-count child padding to 40px).
            assert_close(m[&51].size.width, 28.0, "grid.w");
            assert_close(m[&52].size.width, 28.0, "child.w");
        });
    }

    #[test]
    #[ignore = "requires a hidden GPUI window"]
    fn css_layout_element_caches_solves_across_frames_and_invalidates_on_resize() {
        clear_css_layout_cache();
        let tree: Node = serde_json::from_value(json!({
            "id": 200,
            "tag": "div",
            "events": [],
            "style": {
                "fullWidth": true,
                "height": 60.0,
                "cssLayout": {
                    "display": "grid",
                    "gridTemplateColumns": "minmax(0, 1fr) 80px 56px",
                    "gapColumn": { "kind": "px", "value": 12.0 }
                }
            },
            "children": [
                {
                    "id": 201, "tag": "div", "events": [],
                    "style": { "height": 28.0 },
                    "children": []
                },
                {
                    "id": 202, "tag": "div", "events": [],
                    "style": { "height": 28.0 },
                    "children": []
                },
                {
                    "id": 203, "tag": "div", "events": [],
                    "style": { "height": 28.0 },
                    "children": []
                }
            ]
        }))
        .unwrap();

        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let probes: HashMap<u32, ScrollHandle> = [201, 202, 203]
            .into_iter()
            .map(|id| (id, ScrollHandle::new()))
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(500.), px(120.)));
                let host = app.new(|cx| {
                    Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx)
                });
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| LayoutProbeView {
                                host: host.clone(),
                                tree,
                                probes: probes.clone(),
                                width: 400.0,
                                height: 100.0,
                            })
                        },
                    )
                    .expect("open hidden window");
                let handle: AnyWindowHandle = window.into();
                // `open_window` performs an initial draw; clear cache so Frame 1 tests a cold miss.
                clear_css_layout_cache();
                // Frame 1: cold miss populates cache.
                handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                let hits_after_1 = (
                    CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.get()),
                    CSS_LAYOUT_LIVE_HITS.with(|c| c.get()),
                );
                let w1 = f32::from(probes[&201].bounds().size.width);

                // Frame 2 & 3: identical size hits both intrinsic and live caches.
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
                let hits_after_3 = (
                    CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.get()),
                    CSS_LAYOUT_LIVE_HITS.with(|c| c.get()),
                );
                let w3 = f32::from(probes[&201].bounds().size.width);

                // Frame 4: resize container width -> live cache must miss and recompute.
                window
                    .update(app, |view, _, _| {
                        view.width = 500.0;
                    })
                    .unwrap();
                handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                let hits_after_4 = (
                    CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.get()),
                    CSS_LAYOUT_LIVE_HITS.with(|c| c.get()),
                );
                let w4 = f32::from(probes[&201].bounds().size.width);

                let _ = tx.send((hits_after_1, hits_after_3, hits_after_4, w1, w3, w4));
                app.quit();
            });
        let (h1, h3, h4, w1, w3, w4) = rx.recv().unwrap();
        assert_eq!(h1, (0, 0), "first frame should be cold miss");
        assert!(
            h3.0 >= 2 && h3.1 >= 2,
            "repeated frames should hit both caches: {h3:?}"
        );
        assert_eq!(
            h4.1, h3.1,
            "resize must invalidate live cache: h3={h3:?}, h4={h4:?}"
        );
        assert!(
            (w1 - w3).abs() <= 0.5,
            "cached width mismatch: {w1} vs {w3}"
        );
        assert!(
            (w4 - w1 - 100.0).abs() <= 1.0,
            "expected +100px width after resize: {w1} -> {w4}"
        );
    }

    #[test]
    fn css_layout_element_renders_file_diff_em_columns_and_max_content_expansion() {
        let tree: Node = serde_json::from_value(json!({
            "id": 1,
            "tag": "div",
            "events": [],
            "style": { "flexDirection": "column", "fullWidth": true },
            "children": [
                {
                    "id": 10,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "fullWidth": true,
                        "cssLayout": {
                            "display": "grid",
                            "fontSize": 13.0,
                            "width": { "kind": "percent", "value": 1.0 },
                            "gridTemplateColumns": "3.5em 3.5em 1.2em minmax(0, 1fr)"
                        }
                    },
                    "children": [
                        { "id": 11, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": 12, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": 13, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": 14, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] }
                    ]
                },
                {
                    "id": 20,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "cssLayout": {
                            "display": "grid",
                            "gridTemplateColumns": "minmax(max-content, 100%)"
                        }
                    },
                    "children": [
                        { "id": 21, "tag": "div", "events": [], "style": { "width": 720.0, "height": 22.0 }, "children": [] }
                    ]
                }
            ]
        }))
        .unwrap();

        run_in_hidden_window(tree, 500.0, 200.0, &[11, 12, 13, 14, 21], |m| {
            assert_close(m[&11].origin.x, 0.0, "oldNo.x");
            assert_close(m[&11].size.width, 45.5, "oldNo.w");
            assert_close(m[&12].origin.x, 45.5, "newNo.x");
            assert_close(m[&12].size.width, 45.5, "newNo.w");
            assert_close(m[&13].origin.x, 91.0, "sign.x");
            assert_close(m[&13].size.width, 15.6, "sign.w");
            assert_close(m[&14].origin.x, 106.6, "text.x");
            assert_close(m[&14].size.width, 393.4, "text.w");
            assert_close(m[&21].size.width, 720.0, "maxContent.w");
        });
    }

    #[test]
    fn css_layout_cache_handles_600_row_file_diff_without_eviction() {
        let rows: Vec<serde_json::Value> = (0..600u32)
            .map(|i| {
                let base = 1000 + i * 10;
                json!({
                    "id": base,
                    "tag": "div",
                    "events": [],
                    "style": {
                        "fullWidth": true,
                        "cssLayout": {
                            "display": "grid",
                            "fontSize": 13.0,
                            "width": { "kind": "percent", "value": 1.0 },
                            "gridTemplateColumns": "3.5em 3.5em 1.2em minmax(0, 1fr)"
                        }
                    },
                    "children": [
                        { "id": base + 1, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": base + 2, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": base + 3, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] },
                        { "id": base + 4, "tag": "span", "events": [], "style": { "height": 22.0 }, "children": [] }
                    ]
                })
            })
            .collect();
        let tree: Node = serde_json::from_value(json!({
            "id": 1,
            "tag": "div",
            "events": [],
            "style": { "flexDirection": "column", "fullWidth": true },
            "children": rows
        }))
        .unwrap();

        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        gpui::Application::new()
            .with_assets(rok_ui::prelude::Assets)
            .run(move |app| {
                rok_ui::init(app);
                crate::conversation::code_highlights::CodeHighlights::install(app);
                clear_css_layout_cache();
                let bounds = Bounds::new(point(px(0.), px(0.)), size(px(500.), px(800.)));
                let host = app.new(|cx| {
                    Conversation::with_location(Ok(home.clone()), Ok(workspace.clone()), cx)
                });
                let window = app
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| {
                            cx.new(|_| LayoutProbeView {
                                host: host.clone(),
                                tree,
                                probes: HashMap::new(),
                                width: 500.0,
                                height: 800.0,
                            })
                        },
                    )
                    .expect("open hidden window");
                let handle: AnyWindowHandle = window.into();
                handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.set(0));
                CSS_LAYOUT_LIVE_HITS.with(|c| c.set(0));
                handle
                    .update(app, |_, w, cx| {
                        w.draw(cx).clear();
                    })
                    .unwrap();
                let warm = (
                    CSS_LAYOUT_INTRINSIC_HITS.with(|c| c.get()),
                    CSS_LAYOUT_LIVE_HITS.with(|c| c.get()),
                );
                let cache_len = CSS_LAYOUT_CACHE.with(|cache| cache.borrow().entries.len());
                let _ = tx.send((warm, cache_len));
                app.quit();
            });
        let (warm, cache_len) = rx.recv().unwrap();
        assert_eq!(
            cache_len, 600,
            "all 600 FileDiff rows must remain cached without eviction"
        );
        assert!(
            warm.0 >= 600 && warm.1 >= 600,
            "600-row FileDiff second frame must hit cache without LRU thrashing: {warm:?}"
        );
    }

    #[test]
    fn flex_row_grid_collapse_button_preserves_full_icon_without_clipping() {
        let grid_span = |id: u32, tracks: &str, children: Vec<serde_json::Value>| {
            json!({
                "id": id,
                "tag": "span",
                "events": [],
                "style": {
                    "displayMode": "grid",
                    "gridTemplateColumnsRaw": tracks,
                    "flexDirection": "column",
                    "clip": true,
                    "cssLayout": {
                        "tag": "span",
                        "display": "grid",
                        "overflowX": "hidden",
                        "overflowY": "hidden",
                        "flexDirection": "column",
                        "gridTemplateColumns": tracks
                    }
                },
                "children": children
            })
        };
        let glyph_inner = json!({
            "id": 12,
            "tag": "span",
            "events": [],
            "style": {
                "displayMode": "flex",
                "flexDirection": "row",
                "alignItems": "center",
                "minWidth": 0.0,
                "paddingLeft": 6.0,
                "paddingRight": 6.0,
                "cssLayout": {
                    "tag": "span",
                    "display": "flex",
                    "flexDirection": "row",
                    "alignItems": "center",
                    "minWidth": { "kind": "px", "value": 0.0 },
                    "padding": {
                        "top": { "kind": "px", "value": 0.0 },
                        "right": { "kind": "px", "value": 6.0 },
                        "bottom": { "kind": "px", "value": 0.0 },
                        "left": { "kind": "px", "value": 6.0 }
                    }
                }
            },
            "children": [{
                "id": 13,
                "tag": "div",
                "events": [],
                "style": { "flexNone": true, "width": 16.0, "height": 16.0 },
                "children": []
            }]
        });
        let flex_inner = |id: u32, child_id: u32, width: f32| {
            json!({
                "id": id,
                "tag": "span",
                "events": [],
                "style": {
                    "displayMode": "flex",
                    "flexDirection": "row",
                    "minWidth": 0.0,
                    "cssLayout": {
                        "tag": "span",
                        "display": "flex",
                        "flexDirection": "row",
                        "minWidth": { "kind": "px", "value": 0.0 }
                    }
                },
                "children": [{
                    "id": child_id,
                    "tag": "div",
                    "events": [],
                    "style": { "flexNone": true, "width": width, "height": 16.0 },
                    "children": []
                }]
            })
        };
        let button_style = json!({
            "flexDirection": "row",
            "flexNone": true,
            "alignItems": "center",
            "justifyContent": "center",
            "height": 28.0,
            "padding": [0.0]
        });
        let button_a = json!({
            "id": 10,
            "tag": "button",
            "events": [],
            "style": button_style,
            "children": [
                grid_span(11, "1fr", vec![glyph_inner]),
                grid_span(14, "0fr", vec![]),
                grid_span(15, "0fr", vec![flex_inner(16, 17, 32.0)])
            ]
        });
        let button_b = json!({
            "id": 20,
            "tag": "button",
            "events": [],
            "style": button_style,
            "children": [
                grid_span(21, "0fr", vec![flex_inner(22, 23, 16.0)]),
                grid_span(24, "1fr", vec![{
                    json!({
                        "id": 25,
                        "tag": "div",
                        "events": [],
                        "style": { "flexNone": true, "width": 48.0, "height": 16.0 },
                        "children": []
                    })
                }])
            ]
        });
        let tree: Node = serde_json::from_value(json!({
            "id": 1,
            "tag": "div",
            "events": [],
            "style": {
                "flexDirection": "row",
                "fullWidth": true,
                "alignItems": "center",
                "justifyContent": "flex-start"
            },
            "children": [button_a, button_b]
        }))
        .unwrap();

        run_in_hidden_window(tree, 400.0, 100.0, &[10, 11, 13, 14, 15, 20, 21, 24], |m| {
            // Case A: 1fr glyph visible + empty and non-empty 0fr collapsed siblings
            assert_close(m[&10].size.width, 28.0, "buttonA.width");
            assert_close(m[&11].size.width, 28.0, "glyphA.width");
            assert_close(m[&14].size.width, 0.0, "emptyCollapsedA.width");
            assert_close(m[&15].size.width, 0.0, "nonEmptyCollapsedA.width");
            assert_close(m[&13].size.width, 16.0, "iconA.width");
            assert_close(
                m[&13].origin.x,
                f32::from(m[&10].origin.x) + 6.0,
                "iconA.origin.x",
            );
            assert!(
                m[&13].right() <= m[&11].right() + px(0.5),
                "iconA ({:?}) must not be clipped by glyphA ({:?})",
                m[&13],
                m[&11]
            );
            // Case B: flipped collapse (0fr glyph + 1fr 48px visible sibling)
            assert_close(m[&21].size.width, 0.0, "glyphB.width");
            assert_close(m[&24].size.width, 48.0, "visibleB.width");
            assert_close(m[&20].size.width, 48.0, "buttonB.width");
        });
    }
}
