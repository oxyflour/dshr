use std::collections::HashMap;

use taffy::{
    AvailableSpace, Cache, CacheTree, Display, Layout, LayoutBlockContainer,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    NodeId, RunMode, Size, Style, TraversePartialTree, compute_block_layout, compute_cached_layout,
    compute_flexbox_layout, compute_grid_layout, compute_hidden_layout, compute_leaf_layout,
    compute_root_layout,
};

use crate::normalize::{CalcRegistry, NormalizedNode, normalize_tree};
use crate::types::{ComputedRect, LayoutNodeInput};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AvailableLimit {
    Definite(f32),
    MinContent,
    MaxContent,
}

impl AvailableLimit {
    fn into_taffy(self) -> AvailableSpace {
        match self {
            Self::Definite(v) => AvailableSpace::Definite(v),
            Self::MinContent => AvailableSpace::MinContent,
            Self::MaxContent => AvailableSpace::MaxContent,
        }
    }

    fn from_taffy(space: AvailableSpace) -> Self {
        match space {
            AvailableSpace::Definite(v) => Self::Definite(v),
            AvailableSpace::MinContent => Self::MinContent,
            AvailableSpace::MaxContent => Self::MaxContent,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeasureRequest {
    pub node_id: u32,
    pub known_width: Option<f32>,
    pub known_height: Option<f32>,
    pub available_width: AvailableLimit,
    pub available_height: AvailableLimit,
}

/// Output of a single `LayoutSolver::solve` invocation.
#[derive(Debug, Default)]
pub struct SolvedLayout {
    root_id: u32,
    rects: HashMap<u32, ComputedRect>,
    ordered_children: HashMap<u32, Vec<u32>>,
    flattened_contents: Vec<u32>,
}

impl SolvedLayout {
    pub fn rect(&self, id: u32) -> Option<ComputedRect> {
        self.rects.get(&id).copied()
    }

    pub fn root_size(&self) -> (f32, f32) {
        self.rects
            .get(&self.root_id)
            .map_or((0.0, 0.0), |r| (r.width, r.height))
    }

    pub fn ordered_children(&self, parent_id: u32) -> &[u32] {
        self.ordered_children
            .get(&parent_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn flattened_contents(&self) -> &[u32] {
        &self.flattened_contents
    }
}

struct SolverNode {
    id: u32,
    style: Style,
    is_leaf: bool,
    children: Vec<NodeId>,
    ordered_child_ids: Vec<u32>,
    layout: Layout,
    cache: Cache,
}

struct SolverTree<'m, F> {
    nodes: Vec<SolverNode>,
    calcs: CalcRegistry,
    measure: &'m mut F,
}

impl<F> TraversePartialTree for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    type ChildIter<'a>
        = core::iter::Copied<core::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        self.nodes[usize::from(parent_node_id)].children.iter().copied()
    }

    fn child_count(&self, parent_node_id: NodeId) -> usize {
        self.nodes[usize::from(parent_node_id)].children.len()
    }

    fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
        self.nodes[usize::from(parent_node_id)].children[child_index]
    }
}

impl<F> LayoutPartialTree for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.nodes[usize::from(node_id)].layout = *layout;
    }

    fn resolve_calc_value(&self, val: *const (), basis: f32) -> f32 {
        self.calcs.resolve(val, basis)
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return compute_hidden_layout(self, node_id);
        }
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            let idx = usize::from(node_id);
            let display = tree.nodes[idx].style.display;
            let has_children = !tree.nodes[idx].children.is_empty();
            let is_leaf = tree.nodes[idx].is_leaf || !has_children;
            match (display, is_leaf) {
                (Display::None, _) => compute_hidden_layout(tree, node_id),
                (Display::Block, false) => compute_block_layout(tree, node_id, inputs),
                (Display::Flex, false) => compute_flexbox_layout(tree, node_id, inputs),
                (Display::Grid, false) => compute_grid_layout(tree, node_id, inputs),
                (_, true) => {
                    let external_id = tree.nodes[idx].id;
                    let style = tree.nodes[idx].style.clone();
                    let calcs = &tree.calcs;
                    compute_leaf_layout(
                        inputs,
                        &style,
                        |val, basis| calcs.resolve(val, basis),
                        |known_dimensions, available_space| {
                            let (w, h) = (tree.measure)(MeasureRequest {
                                node_id: external_id,
                                known_width: known_dimensions.width,
                                known_height: known_dimensions.height,
                                available_width: AvailableLimit::from_taffy(available_space.width),
                                available_height: AvailableLimit::from_taffy(available_space.height),
                            });
                            Size {
                                width: w.max(0.0),
                                height: h.max(0.0),
                            }
                        },
                    )
                }
            }
        })
    }
}

impl<F> CacheTree for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    fn cache_get(
        &self,
        node_id: NodeId,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
    ) -> Option<LayoutOutput> {
        self.nodes[usize::from(node_id)]
            .cache
            .get(known_dimensions, available_space, run_mode)
    }

    fn cache_store(
        &mut self,
        node_id: NodeId,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        run_mode: RunMode,
        layout_output: LayoutOutput,
    ) {
        self.nodes[usize::from(node_id)].cache.store(
            known_dimensions,
            available_space,
            run_mode,
            layout_output,
        );
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        self.nodes[usize::from(node_id)].cache.clear();
    }
}

impl<F> LayoutBlockContainer for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }
}

impl<F> LayoutFlexboxContainer for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }
}

impl<F> LayoutGridContainer for SolverTree<'_, F>
where
    F: FnMut(MeasureRequest) -> (f32, f32),
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }
}

pub struct LayoutSolver;

impl LayoutSolver {
    pub fn solve(
        root: &LayoutNodeInput,
        available: (AvailableLimit, AvailableLimit),
        measure: &mut impl FnMut(MeasureRequest) -> (f32, f32),
    ) -> SolvedLayout {
        let normalized = normalize_tree(root);
        let nodes = normalized
            .nodes
            .into_iter()
            .map(|n: NormalizedNode| SolverNode {
                id: n.id,
                style: n.style,
                is_leaf: n.is_leaf,
                children: n.child_indices.into_iter().map(NodeId::from).collect(),
                ordered_child_ids: n.ordered_child_ids,
                layout: Layout::default(),
                cache: Cache::new(),
            })
            .collect();
        let mut tree = SolverTree {
            nodes,
            calcs: normalized.calcs,
            measure,
        };
        let root_node_id = NodeId::from(normalized.root);
        compute_root_layout(
            &mut tree,
            root_node_id,
            Size {
                width: available.0.into_taffy(),
                height: available.1.into_taffy(),
            },
        );

        let mut rects = HashMap::with_capacity(tree.nodes.len());
        let mut ordered_children = HashMap::with_capacity(tree.nodes.len());
        collect_rects(&tree.nodes, normalized.root, 0.0, 0.0, &mut rects, &mut ordered_children);
        SolvedLayout {
            root_id: root.id,
            rects,
            ordered_children,
            flattened_contents: normalized.flattened_contents_ids,
        }
    }
}

fn collect_rects(
    nodes: &[SolverNode],
    idx: usize,
    parent_abs_x: f32,
    parent_abs_y: f32,
    rects: &mut HashMap<u32, ComputedRect>,
    ordered_children: &mut HashMap<u32, Vec<u32>>,
) {
    let node = &nodes[idx];
    let x = node.layout.location.x;
    let y = node.layout.location.y;
    let abs_x = parent_abs_x + x;
    let abs_y = parent_abs_y + y;
    rects.insert(
        node.id,
        ComputedRect {
            x,
            y,
            abs_x,
            abs_y,
            width: node.layout.size.width,
            height: node.layout.size.height,
            content_width: node.layout.content_size.width,
            content_height: node.layout.content_size.height,
        },
    );
    if !node.ordered_child_ids.is_empty() {
        ordered_children.insert(node.id, node.ordered_child_ids.clone());
    }
    for child in &node.children {
        collect_rects(
            nodes,
            usize::from(*child),
            abs_x,
            abs_y,
            rects,
            ordered_children,
        );
    }
}
