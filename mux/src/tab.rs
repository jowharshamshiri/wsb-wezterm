use crate::domain::DomainId;
use crate::pane::*;
use crate::renderable::StableCursorPosition;
use crate::{Mux, MuxNotification, WindowId};
use bintree::PathBranch;
use config::configuration;
use config::keyassignment::PaneDirection;
use parking_lot::Mutex;
use rangeset::intersects_range;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::sync::Arc;
use url::Url;
use wezterm_term::{StableRowIndex, TerminalSize};

pub type Tree = bintree::Tree<Arc<dyn Pane>, SplitDirectionAndSize>;
pub type Cursor = bintree::Cursor<Arc<dyn Pane>, SplitDirectionAndSize>;

static TAB_ID: ::std::sync::atomic::AtomicUsize = ::std::sync::atomic::AtomicUsize::new(0);
pub type TabId = usize;

#[derive(Default)]
struct Recency {
    count: usize,
    by_idx: HashMap<usize, usize>,
}

impl Recency {
    fn tag(&mut self, idx: usize) {
        self.by_idx.insert(idx, self.count);
        self.count += 1;
    }

    fn score(&self, idx: usize) -> usize {
        self.by_idx.get(&idx).copied().unwrap_or(0)
    }
}

struct TabInner {
    id: TabId,
    pane: Option<Tree>,
    size: TerminalSize,
    size_before_zoom: TerminalSize,
    active: usize,
    zoomed: Option<Arc<dyn Pane>>,
    title: String,
    /// Named values a program sets to recognize this tab by (see
    /// `wsb-wezterm cli set-tab-var`). Unlike the title, nothing running in a
    /// pane can change them.
    vars: BTreeMap<String, String>,
    recency: Recency,
    /// The server's tab this tab mirrors, which takes its size and dividers.
    mirror: Option<Arc<dyn TabMirror>>,
}

/// The tab of a multiplexer server that a client's tab mirrors. The server
/// holds the tab's layout: a size or a divider asked of the mirror is asked
/// of the server as one operation on the whole tab, never as a size for each
/// pane, and the mirror and its panes take the server's layout and sizes
/// from its updates. The mirror shows the change at once, sized as the
/// server will size it from the same layout.
pub trait TabMirror: Send + Sync {
    /// Asks the server to size its tab `size` (`ResizeTab`).
    fn resize(&self, size: TerminalSize);
    /// Asks the server to give the first part of the split whose divider is
    /// to the right of (`Horizontal`) or below (`Vertical`) `pane`
    /// `first_cells` cells (`ResizeSplit`).
    fn resize_split(&self, pane: &Arc<dyn Pane>, direction: SplitDirection, first_cells: usize);
}

/// A Tab is a container of Panes
pub struct Tab {
    inner: Mutex<TabInner>,
    tab_id: TabId,
}

#[derive(Clone)]
pub struct PositionedPane {
    /// The topological pane index that can be used to reference this pane
    pub index: usize,
    /// true if this is the active pane at the time the position was computed
    pub is_active: bool,
    /// true if this pane is zoomed
    pub is_zoomed: bool,
    /// The offset from the top left corner of the containing tab to the top
    /// left corner of this pane, in cells.
    pub left: usize,
    /// The offset from the top left corner of the containing tab to the top
    /// left corner of this pane, in cells.
    pub top: usize,
    /// The width of this pane in cells
    pub width: usize,
    pub pixel_width: usize,
    /// The height of this pane in cells
    pub height: usize,
    pub pixel_height: usize,
    /// The pane instance
    pub pane: Arc<dyn Pane>,
}

impl std::fmt::Debug for PositionedPane {
    fn fmt(&self, fmt: &mut std::fmt::Formatter) -> std::result::Result<(), std::fmt::Error> {
        fmt.debug_struct("PositionedPane")
            .field("index", &self.index)
            .field("is_active", &self.is_active)
            .field("left", &self.left)
            .field("top", &self.top)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pane_id", &self.pane.pane_id())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

/// The size is of the (first, second) child of the split
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub struct SplitDirectionAndSize {
    pub direction: SplitDirection,
    pub first: TerminalSize,
    pub second: TerminalSize,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum SplitSize {
    Cells(usize),
    Percent(u8),
}

impl Default for SplitSize {
    fn default() -> Self {
        Self::Percent(50)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub struct SplitRequest {
    pub direction: SplitDirection,
    /// Whether the newly created item will be in the second part
    /// of the split (right/bottom)
    pub target_is_second: bool,
    /// Split across the top of the tab rather than the active pane
    pub top_level: bool,
    /// The size of the new item
    pub size: SplitSize,
}

impl Default for SplitRequest {
    fn default() -> Self {
        Self {
            direction: SplitDirection::Horizontal,
            target_is_second: true,
            top_level: false,
            size: SplitSize::default(),
        }
    }
}

impl SplitDirectionAndSize {
    fn top_of_second(&self) -> usize {
        match self.direction {
            SplitDirection::Horizontal => 0,
            SplitDirection::Vertical => self.first.rows as usize + 1,
        }
    }

    fn left_of_second(&self) -> usize {
        match self.direction {
            SplitDirection::Horizontal => self.first.cols as usize + 1,
            SplitDirection::Vertical => 0,
        }
    }

    pub fn width(&self) -> usize {
        if self.direction == SplitDirection::Horizontal {
            self.first.cols + self.second.cols + 1
        } else {
            self.first.cols
        }
    }

    pub fn height(&self) -> usize {
        if self.direction == SplitDirection::Vertical {
            self.first.rows + self.second.rows + 1
        } else {
            self.first.rows
        }
    }

    pub fn size(&self) -> TerminalSize {
        let cell_width = self.first.pixel_width / self.first.cols;
        let cell_height = self.first.pixel_height / self.first.rows;

        let rows = self.height();
        let cols = self.width();

        TerminalSize {
            rows,
            cols,
            pixel_height: cell_height * rows,
            pixel_width: cell_width * cols,
            dpi: self.first.dpi,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PositionedSplit {
    /// The topological node index that can be used to reference this split
    pub index: usize,
    pub direction: SplitDirection,
    /// The offset from the top left corner of the containing tab to the top
    /// left corner of this split, in cells.
    pub left: usize,
    /// The offset from the top left corner of the containing tab to the top
    /// left corner of this split, in cells.
    pub top: usize,
    /// For Horizontal splits, how tall the split should be, for Vertical
    /// splits how wide it should be
    pub size: usize,
}

fn is_pane(pane: &Arc<dyn Pane>, other: &Option<&Arc<dyn Pane>>) -> bool {
    if let Some(other) = other {
        other.pane_id() == pane.pane_id()
    } else {
        false
    }
}

fn pane_tree(
    tree: &Tree,
    tab_id: TabId,
    window_id: WindowId,
    active: Option<&Arc<dyn Pane>>,
    zoomed: Option<&Arc<dyn Pane>>,
    workspace: &str,
    left_col: usize,
    top_row: usize,
) -> PaneNode {
    match tree {
        Tree::Empty => PaneNode::Empty,
        Tree::Node { left, right, data } => {
            let data = data.unwrap();
            PaneNode::Split {
                left: Box::new(pane_tree(
                    &*left, tab_id, window_id, active, zoomed, workspace, left_col, top_row,
                )),
                right: Box::new(pane_tree(
                    &*right,
                    tab_id,
                    window_id,
                    active,
                    zoomed,
                    workspace,
                    if data.direction == SplitDirection::Vertical {
                        left_col
                    } else {
                        left_col + data.left_of_second()
                    },
                    if data.direction == SplitDirection::Horizontal {
                        top_row
                    } else {
                        top_row + data.top_of_second()
                    },
                )),
                node: data,
            }
        }
        Tree::Leaf(pane) => {
            let dims = pane.get_dimensions();
            let working_dir = pane.get_current_working_dir(CachePolicy::AllowStale);
            let cursor_pos = pane.get_cursor_position();

            PaneNode::Leaf(PaneEntry {
                window_id,
                tab_id,
                pane_id: pane.pane_id(),
                title: pane.get_title(),
                is_active_pane: is_pane(pane, &active),
                is_zoomed_pane: is_pane(pane, &zoomed),
                size: TerminalSize {
                    cols: dims.cols,
                    rows: dims.viewport_rows,
                    pixel_height: dims.pixel_height,
                    pixel_width: dims.pixel_width,
                    dpi: dims.dpi,
                },
                working_dir: working_dir.map(Into::into),
                workspace: workspace.to_string(),
                cursor_pos,
                physical_top: dims.physical_top,
                left_col,
                top_row,
                tty_name: pane.tty_name(),
                foreground_process_name: pane.get_foreground_process_name(CachePolicy::AllowStale),
            })
        }
    }
}

fn build_from_pane_tree<F>(
    tree: bintree::Tree<PaneEntry, SplitDirectionAndSize>,
    active: &mut Option<Arc<dyn Pane>>,
    zoomed: &mut Option<Arc<dyn Pane>>,
    make_pane: &mut F,
) -> Tree
where
    F: FnMut(PaneEntry) -> Arc<dyn Pane>,
{
    match tree {
        bintree::Tree::Empty => Tree::Empty,
        bintree::Tree::Node { left, right, data } => Tree::Node {
            left: Box::new(build_from_pane_tree(*left, active, zoomed, make_pane)),
            right: Box::new(build_from_pane_tree(*right, active, zoomed, make_pane)),
            data,
        },
        bintree::Tree::Leaf(entry) => {
            let is_zoomed_pane = entry.is_zoomed_pane;
            let is_active_pane = entry.is_active_pane;
            let pane = make_pane(entry);
            if is_zoomed_pane {
                zoomed.replace(Arc::clone(&pane));
            }
            if is_active_pane {
                active.replace(Arc::clone(&pane));
            }
            Tree::Leaf(pane)
        }
    }
}

/// Computes the minimum (x, y) size based on the panes in this portion
/// of the tree.
fn compute_min_size(tree: &Tree) -> (usize, usize) {
    match tree {
        Tree::Node { data: None, .. } | Tree::Empty => (1, 1),
        Tree::Node {
            left,
            right,
            data: Some(data),
        } => {
            let (left_x, left_y) = compute_min_size(left);
            let (right_x, right_y) = compute_min_size(right);
            match data.direction {
                SplitDirection::Vertical => (left_x.max(right_x), left_y + right_y + 1),
                SplitDirection::Horizontal => (left_x + right_x + 1, left_y.max(right_y)),
            }
        }
        Tree::Leaf(_) => (1, 1),
    }
}

fn apply_sizes_from_splits(tree: &Tree, size: &TerminalSize) {
    match tree {
        Tree::Empty => return,
        Tree::Node { data: None, .. } => return,
        Tree::Node {
            left,
            right,
            data: Some(data),
        } => {
            apply_sizes_from_splits(&*left, &data.first);
            apply_sizes_from_splits(&*right, &data.second);
        }
        Tree::Leaf(pane) => {
            pane.resize(*size).ok();
        }
    }
}

/// Which part of a split a subtree is: the left or top part comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
    First,
    Second,
}

/// What a split divides: a horizontal split divides columns, a vertical one
/// rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Cols,
    Rows,
}

impl Axis {
    fn of(direction: SplitDirection) -> Self {
        match direction {
            SplitDirection::Horizontal => Self::Cols,
            SplitDirection::Vertical => Self::Rows,
        }
    }

    fn cells(self, size: &TerminalSize) -> usize {
        match self {
            Self::Cols => size.cols,
            Self::Rows => size.rows,
        }
    }

    /// Gives `size` `cells` along this axis, and the pixels that many cells
    /// of size `cell` take.
    fn set_cells(self, size: &mut TerminalSize, cells: usize, cell: &TerminalSize) {
        match self {
            Self::Cols => {
                size.cols = cells;
                size.pixel_width = cells * cell.pixel_width;
            }
            Self::Rows => {
                size.rows = cells;
                size.pixel_height = cells * cell.pixel_height;
            }
        }
        size.dpi = cell.dpi;
    }

    /// The fewest cells along this axis `tree` fits in: one per pane, and
    /// one per divider between them.
    fn min_cells(self, tree: &Tree) -> usize {
        let (cols, rows) = compute_min_size(tree);
        match self {
            Self::Cols => cols,
            Self::Rows => rows,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cols => "columns",
            Self::Rows => "rows",
        }
    }
}

/// The edge of a subtree that moves when it is resized: its start (left or
/// top) or its end (right or bottom).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Start,
    End,
}

/// The path from the top of `tree` to the pane `pane_id`.
fn path_to_pane(tree: &Tree, pane_id: PaneId) -> Option<Vec<Branch>> {
    match tree {
        Tree::Empty => None,
        Tree::Leaf(pane) => (pane.pane_id() == pane_id).then(Vec::new),
        Tree::Node { left, right, .. } => {
            let (branch, path) = match path_to_pane(left, pane_id) {
                Some(path) => (Branch::First, path),
                None => (Branch::Second, path_to_pane(right, pane_id)?),
            };
            Some(std::iter::once(branch).chain(path).collect())
        }
    }
}

/// The path from the top of `tree` to its `n`th split, counted in preorder
/// as `iter_splits` counts them; `n` is what remains of the count.
fn path_to_split(tree: &Tree, n: &mut usize) -> Option<Vec<Branch>> {
    let Tree::Node { left, right, .. } = tree else {
        return None;
    };
    if *n == 0 {
        return Some(vec![]);
    }
    *n -= 1;
    let (branch, path) = match path_to_split(left, n) {
        Some(path) => (Branch::First, path),
        None => (Branch::Second, path_to_split(right, n)?),
    };
    Some(std::iter::once(branch).chain(path).collect())
}

fn subtree<'a>(tree: &'a Tree, path: &[Branch]) -> Option<&'a Tree> {
    match (path.split_first(), tree) {
        (None, _) => Some(tree),
        (Some((Branch::First, rest)), Tree::Node { left, .. }) => subtree(left, rest),
        (Some((Branch::Second, rest)), Tree::Node { right, .. }) => subtree(right, rest),
        (Some(_), _) => None,
    }
}

fn subtree_mut<'a>(tree: &'a mut Tree, path: &[Branch]) -> Option<&'a mut Tree> {
    match (path.split_first(), tree) {
        (None, tree) => Some(tree),
        (Some((Branch::First, rest)), Tree::Node { left, .. }) => subtree_mut(left, rest),
        (Some((Branch::Second, rest)), Tree::Node { right, .. }) => subtree_mut(right, rest),
        (Some(_), _) => None,
    }
}

/// The split at the top of `tree`, if it is one.
fn split_at_top(tree: &Tree) -> Option<&SplitDirectionAndSize> {
    match tree {
        Tree::Node {
            data: Some(data), ..
        } => Some(data),
        _ => None,
    }
}

/// The nearest split above the end of `path` that divides `axis`, as the
/// length of the path to it: the split whose divider touches what `path`
/// leads to, on its far side when `side` is `Some(Branch::First)` (right or
/// below), on either side when `side` is None.
fn nearest_split(tree: &Tree, path: &[Branch], axis: Axis, side: Option<Branch>) -> Option<usize> {
    (0..path.len()).rev().find(|&at| {
        side.map_or(true, |side| path[at] == side)
            && subtree(tree, &path[..at])
                .and_then(split_at_top)
                .map_or(false, |split| Axis::of(split.direction) == axis)
    })
}

/// The cells of the first part of the split at the top of `tree`, and the
/// cells it can have: at least its own minimum, and at most what leaves the
/// second part its minimum.
fn first_part(tree: &Tree) -> Option<(usize, RangeInclusive<usize>)> {
    let Tree::Node {
        left,
        right,
        data: Some(data),
    } = tree
    else {
        return None;
    };
    let axis = Axis::of(data.direction);
    let first = axis.cells(&data.first);
    let total = first + 1 + axis.cells(&data.second);
    let max = total.saturating_sub(1 + axis.min_cells(right));
    Some((first, axis.min_cells(left)..=max))
}

/// Gives the first part of the split at the top of `tree` `first` cells
/// along its axis, and the second part the rest, and resizes the panes in
/// both; the cells come from, or go to, the panes nearest the divider
/// first. `first` is within the range `first_part` gives.
fn set_first_part(tree: &mut Tree, first: usize, cell: &TerminalSize) {
    let Tree::Node {
        left,
        right,
        data: Some(data),
    } = tree
    else {
        return;
    };
    let axis = Axis::of(data.direction);
    let old = axis.cells(&data.first);
    let total = old + 1 + axis.cells(&data.second);
    let delta = first as isize - old as isize;
    resize_subtree(left, axis, delta, Edge::End, cell);
    resize_subtree(right, axis, -delta, Edge::Start, cell);
    axis.set_cells(&mut data.first, first, cell);
    axis.set_cells(&mut data.second, total - 1 - first, cell);
    let size = data.size();
    apply_sizes_from_splits(tree, &size);
}

/// Grows (`delta` > 0) or shrinks the splits of `tree` by `delta` cells
/// along `axis`, its `edge` moving. The panes nearest that edge take the
/// change first: a shrinking pane gives cells down to one, and the next
/// gives the rest. `tree` can shrink by `delta`: it is at least its minimum
/// after. Only the split sizes change; the caller resizes the panes.
fn resize_subtree(tree: &mut Tree, axis: Axis, delta: isize, edge: Edge, cell: &TerminalSize) {
    if delta == 0 {
        return;
    }
    let Tree::Node {
        left,
        right,
        data: Some(data),
    } = tree
    else {
        return;
    };
    if Axis::of(data.direction) != axis {
        // Both parts span the whole of the axis.
        for part in [&mut data.first, &mut data.second] {
            let cells = axis.cells(part) as isize + delta;
            axis.set_cells(part, cells as usize, cell);
        }
        resize_subtree(left, axis, delta, edge, cell);
        resize_subtree(right, axis, delta, edge, cell);
        return;
    }
    let (near, near_size, far, far_size) = match edge {
        Edge::Start => (left, &mut data.first, right, &mut data.second),
        Edge::End => (right, &mut data.second, left, &mut data.first),
    };
    let near_cells = axis.cells(near_size) as isize;
    let near_delta = if delta > 0 {
        delta
    } else {
        delta.max(axis.min_cells(near) as isize - near_cells)
    };
    let far_delta = delta - near_delta;
    axis.set_cells(near_size, (near_cells + near_delta) as usize, cell);
    let far_cells = axis.cells(far_size) as isize + far_delta;
    axis.set_cells(far_size, far_cells as usize, cell);
    resize_subtree(near, axis, near_delta, edge, cell);
    resize_subtree(far, axis, far_delta, edge, cell);
}

/// Sizes `tree` `cells` along `axis`, as a tab resized as a whole does: a
/// split dividing `axis` shares the cells beside its divider out between its
/// parts in proportion to the cells each has now, each part keeping at least
/// its minimum, and both parts of a split across `axis` take all `cells`.
/// Every split is sized from the top, so a tree whose parts did not add up
/// adds up after. `cells` is at least the minimum of `tree` along `axis`.
/// Only the split sizes change; the caller resizes the panes.
fn size_subtree(tree: &mut Tree, axis: Axis, cells: usize, cell: &TerminalSize) {
    let Tree::Node {
        left,
        right,
        data: Some(data),
    } = tree
    else {
        return;
    };
    let (first, second) = if Axis::of(data.direction) == axis {
        let room = cells - 1;
        let old_first = axis.cells(&data.first);
        let old_room = (old_first + axis.cells(&data.second)).max(1);
        let share = (old_first * room + old_room / 2) / old_room;
        let first = share.clamp(axis.min_cells(left), room - axis.min_cells(right));
        (first, room - first)
    } else {
        (cells, cells)
    };
    axis.set_cells(&mut data.first, first, cell);
    axis.set_cells(&mut data.second, second, cell);
    size_subtree(left, axis, first, cell);
    size_subtree(right, axis, second, cell);
}

fn cell_dimensions(size: &TerminalSize) -> TerminalSize {
    TerminalSize {
        rows: 1,
        cols: 1,
        pixel_width: size.pixel_width / size.cols,
        pixel_height: size.pixel_height / size.rows,
        dpi: size.dpi,
    }
}

impl Tab {
    pub fn new(size: &TerminalSize) -> Self {
        let inner = TabInner::new(size);
        let tab_id = inner.id;
        Self {
            inner: Mutex::new(inner),
            tab_id,
        }
    }

    pub fn get_title(&self) -> String {
        self.inner.lock().title.clone()
    }

    pub fn set_title(&self, title: &str) {
        let mut inner = self.inner.lock();
        if inner.title != title {
            inner.title = title.to_string();
            Mux::try_get().map(|mux| {
                mux.notify(MuxNotification::TabTitleChanged {
                    tab_id: inner.id,
                    title: title.to_string(),
                })
            });
        }
    }

    pub fn get_vars(&self) -> BTreeMap<String, String> {
        self.inner.lock().vars.clone()
    }

    /// Set the variable `name` to `value`, or remove it when `value` is None,
    /// notifying listeners if it changed.
    pub fn set_var(&self, name: &str, value: Option<&str>) {
        let mut inner = self.inner.lock();
        if crate::window::set_var(&mut inner.vars, name, value) {
            let tab_id = inner.id;
            drop(inner);
            Mux::try_get().map(|mux| {
                mux.notify(MuxNotification::TabVarChanged {
                    tab_id,
                    name: name.to_string(),
                    value: value.map(str::to_string),
                })
            });
        }
    }

    /// Take the variables a mux server reports for the tab it mirrors,
    /// without notifying: the change is the server's, not one to send back.
    pub fn sync_vars(&self, vars: BTreeMap<String, String>) {
        self.inner.lock().vars = vars;
    }

    /// Take one variable change a mux server reports, without notifying.
    pub fn sync_var(&self, name: &str, value: Option<&str>) {
        crate::window::set_var(&mut self.inner.lock().vars, name, value);
    }

    /// Called by the multiplexer client when building a local tab to
    /// mirror a remote tab.  The supplied `root` is the information
    /// about our counterpart in the remote server.
    /// This method builds a local tree based on the remote tree which
    /// then replaces the local tree structure.
    ///
    /// The `make_pane` function is provided by the caller, and its purpose
    /// is to lookup an existing Pane that corresponds to the provided
    /// PaneEntry, or to create a new Pane from that entry.
    /// make_pane is expected to add the pane to the mux if it creates
    /// a new pane, otherwise the pane won't poll/update in the GUI.
    pub fn sync_with_pane_tree<F>(&self, size: TerminalSize, root: PaneNode, make_pane: F)
    where
        F: FnMut(PaneEntry) -> Arc<dyn Pane>,
    {
        self.inner.lock().sync_with_pane_tree(size, root, make_pane)
    }

    pub fn codec_pane_tree(&self) -> PaneNode {
        self.inner.lock().codec_pane_tree()
    }

    /// Returns a count of how many panes are in this tab
    pub fn count_panes(&self) -> Option<usize> {
        self.inner.try_lock().map(|mut inner| inner.count_panes())
    }

    /// Sets the zoom state, returns the prior state
    pub fn set_zoomed(&self, zoomed: bool) -> bool {
        self.inner.lock().set_zoomed(zoomed)
    }

    pub fn toggle_zoom(&self) {
        self.inner.lock().toggle_zoom()
    }

    pub fn contains_pane(&self, pane: PaneId) -> bool {
        self.inner.lock().contains_pane(pane)
    }

    pub fn iter_panes(&self) -> Vec<PositionedPane> {
        self.inner.lock().iter_panes()
    }

    pub fn iter_panes_ignoring_zoom(&self) -> Vec<PositionedPane> {
        self.inner.lock().iter_panes_ignoring_zoom()
    }

    pub fn rotate_counter_clockwise(&self) {
        self.inner.lock().rotate_counter_clockwise()
    }

    pub fn rotate_clockwise(&self) {
        self.inner.lock().rotate_clockwise()
    }

    pub fn iter_splits(&self) -> Vec<PositionedSplit> {
        self.inner.lock().iter_splits()
    }

    pub fn tab_id(&self) -> TabId {
        self.tab_id
    }

    pub fn get_size(&self) -> TerminalSize {
        self.inner.lock().get_size()
    }

    /// Apply the new size of the tab to the panes contained within.
    /// The delta between the current and the new size is computed,
    /// and is distributed between the splits.  For small resizes
    /// this algorithm biases towards adjusting the left/top nodes
    /// first.  For large resizes this tends to proportionally adjust
    /// the relative sizes of the elements in a split.
    pub fn resize(&self, size: TerminalSize) {
        self.inner.lock().resize(size)
    }

    /// Makes this tab the mirror of a server's tab (`TabMirror`): from now
    /// on its size and dividers are asked of the server.
    pub fn set_mirror(&self, mirror: Arc<dyn TabMirror>) {
        self.inner.lock().mirror.replace(mirror);
    }

    /// Whether this tab mirrors a server's tab (`set_mirror`), whose size is
    /// the server's.
    pub fn is_mirror(&self) -> bool {
        self.inner.lock().mirror.is_some()
    }

    /// The fewest columns and rows the tab's layout fits in: one per pane,
    /// and one per divider between them.
    pub fn min_size(&self) -> (usize, usize) {
        let inner = self.inner.lock();
        compute_min_size(inner.pane.as_ref().expect("a tab has its tree"))
    }

    /// Given split_index, the topological index of a split returned by
    /// iter_splits() as PositionedSplit::index, revised the split position
    /// by the provided delta; positive values move the split to the right/bottom,
    /// and negative values to the left/top.
    /// The split stops where the panes on either side are one cell. The
    /// cells come from, or go to, the panes nearest the divider first, and
    /// the panes are resized accordingly.
    pub fn resize_split_by(&self, split_index: usize, delta: isize) {
        self.inner.lock().resize_split_by(split_index, delta)
    }

    /// Moves the divider of the nearest split around `pane_id` that divides
    /// along `direction` by `amount` cells that way, as `resize_split_by`
    /// does. A pane with no such split, or not in this tab, is left as it is.
    pub fn adjust_pane_size(&self, pane_id: PaneId, direction: PaneDirection, amount: usize) {
        self.inner
            .lock()
            .adjust_pane_size(pane_id, direction, amount)
    }

    /// Gives the first part of the split whose divider is to the right of
    /// (`Horizontal`) or below (`Vertical`) the pane `pane_id` `first` cells,
    /// and the second part the rest: the nearest split around the pane of
    /// that direction whose first part holds it. The cells come from, or go
    /// to, the panes nearest the divider first. Fails, changing nothing, when
    /// there is no such divider, when `first` would leave a pane less than a
    /// cell, or while a pane is zoomed.
    pub fn resize_split(
        &self,
        pane_id: PaneId,
        direction: SplitDirection,
        first: usize,
    ) -> anyhow::Result<()> {
        self.inner.lock().resize_split(pane_id, direction, first)
    }

    /// Swaps two panes of this tab, each taking the other's place and size;
    /// the focus stays with the pane that had it. A zoomed pane is unzoomed
    /// first.
    pub fn swap_panes(&self, a: PaneId, b: PaneId) -> anyhow::Result<()> {
        self.inner.lock().swap_panes(a, b)
    }

    /// Puts `pane` in the place of the pane `pane_id`, at its size, and
    /// returns the pane it replaced. The place keeps the focus if it had it;
    /// a zoomed pane is unzoomed first.
    pub fn replace_pane(
        &self,
        pane_id: PaneId,
        pane: Arc<dyn Pane>,
    ) -> anyhow::Result<Arc<dyn Pane>> {
        self.inner.lock().replace_pane(pane_id, pane)
    }

    /// Replaces the tab's tree with `tree`, whose splits are sized to a tab
    /// of `size`, and resizes its panes to them: when the tab is of another
    /// size, the tree first takes the tab's, shared out as a resize shares
    /// it, each split's first part keeping its share of the cells both parts
    /// share, to the nearest cell. The tab holds the tree's panes and
    /// dividers. `active` gets the focus; without it the pane that had it
    /// keeps it while it is still in the tab, else the first pane gets it.
    /// `zoomed` is zoomed and focused.
    pub fn set_tree(
        &self,
        tree: Tree,
        size: TerminalSize,
        active: Option<PaneId>,
        zoomed: Option<PaneId>,
    ) {
        self.inner.lock().set_tree(tree, size, active, zoomed)
    }

    /// Activate an adjacent pane in the specified direction.
    /// In cases where there are multiple adjacent panes in the
    /// intended direction, we take the pane that has the largest
    /// edge intersection.
    pub fn activate_pane_direction(&self, direction: PaneDirection) {
        self.inner.lock().activate_pane_direction(direction)
    }

    /// Returns an adjacent pane in the specified direction.
    /// In cases where there are multiple adjacent panes in the
    /// intended direction, we take the pane that has the largest
    /// edge intersection.
    pub fn get_pane_direction(&self, direction: PaneDirection, ignore_zoom: bool) -> Option<usize> {
        self.inner.lock().get_pane_direction(direction, ignore_zoom)
    }

    pub fn prune_dead_panes(&self) -> bool {
        self.inner.lock().prune_dead_panes()
    }

    pub fn kill_pane(&self, pane_id: PaneId) -> bool {
        self.inner.lock().kill_pane(pane_id)
    }

    pub fn kill_panes_in_domain(&self, domain: DomainId) -> bool {
        self.inner.lock().kill_panes_in_domain(domain)
    }

    /// Remove pane from tab.
    /// The pane is still live in the mux; the intent is for the pane to
    /// be added to a different tab.
    pub fn remove_pane(&self, pane_id: PaneId) -> Option<Arc<dyn Pane>> {
        self.inner.lock().remove_pane(pane_id)
    }

    pub fn can_close_without_prompting(&self, reason: CloseReason) -> bool {
        self.inner.lock().can_close_without_prompting(reason)
    }

    pub fn is_dead(&self) -> bool {
        self.inner.lock().is_dead()
    }

    pub fn get_active_pane(&self) -> Option<Arc<dyn Pane>> {
        self.inner.lock().get_active_pane()
    }

    #[allow(unused)]
    pub fn get_active_idx(&self) -> usize {
        self.inner.lock().get_active_idx()
    }

    pub fn set_active_pane(&self, pane: &Arc<dyn Pane>) {
        self.inner.lock().set_active_pane(pane)
    }

    pub fn set_active_idx(&self, pane_index: usize) {
        self.inner.lock().set_active_idx(pane_index)
    }

    /// Assigns the root pane.
    /// This is suitable when creating a new tab and then assigning
    /// the initial pane
    pub fn assign_pane(&self, pane: &Arc<dyn Pane>) {
        self.inner.lock().assign_pane(pane)
    }

    /// Swap the active pane with the specified pane_index
    pub fn swap_active_with_index(&self, pane_index: usize, keep_focus: bool) -> Option<()> {
        self.inner
            .lock()
            .swap_active_with_index(pane_index, keep_focus)
    }

    /// Computes the size of the pane that would result if the specified
    /// pane was split in a particular direction.
    /// The intent is to call this prior to spawning the new pane so that
    /// you can create it with the correct size.
    /// May return None if the specified pane_index is invalid.
    pub fn compute_split_size(
        &self,
        pane_index: usize,
        request: SplitRequest,
    ) -> Option<SplitDirectionAndSize> {
        self.inner.lock().compute_split_size(pane_index, request)
    }

    /// The split of the pane that has pane_index that `request` asks for,
    /// refused, naming the sizes, when the tab has no room for it.
    /// Call it before making or taking the pane that goes into the split,
    /// so that a split refused leaves no pane outside a tab.
    pub fn check_split(
        &self,
        pane_index: usize,
        request: SplitRequest,
    ) -> anyhow::Result<SplitDirectionAndSize> {
        self.inner.lock().check_split(pane_index, request)
    }

    /// Refuses moving the pane `moved`, which is in this tab, beside the
    /// pane `beside` as `request` asks, naming the sizes, when the tab
    /// without `moved` has no room for the split. It is tried on a copy of
    /// the tab's tree: no pane changes place or size.
    pub fn check_move_within(
        &self,
        moved: PaneId,
        beside: PaneId,
        request: SplitRequest,
    ) -> anyhow::Result<()> {
        self.inner.lock().check_move_within(moved, beside, request)
    }

    /// Split the pane that has pane_index in the given direction and assign
    /// the right/bottom pane of the newly created split to the provided Pane
    /// instance.  Returns the resultant index of the newly inserted pane.
    /// Both the split and the inserted pane will be resized.
    pub fn split_and_insert(
        &self,
        pane_index: usize,
        request: SplitRequest,
        pane: Arc<dyn Pane>,
    ) -> anyhow::Result<usize> {
        let mut inner = self.inner.lock();
        let index = inner.split_and_insert(pane_index, request, pane)?;
        inner.layout_changed();
        Ok(index)
    }

    pub fn get_zoomed_pane(&self) -> Option<Arc<dyn Pane>> {
        self.inner.lock().get_zoomed_pane()
    }
}

impl TabInner {
    fn new(size: &TerminalSize) -> Self {
        Self {
            id: TAB_ID.fetch_add(1, ::std::sync::atomic::Ordering::Relaxed),
            pane: Some(Tree::new()),
            size: *size,
            size_before_zoom: *size,
            active: 0,
            zoomed: None,
            title: String::new(),
            vars: BTreeMap::new(),
            recency: Recency::default(),
            mirror: None,
        }
    }

    fn sync_with_pane_tree<F>(&mut self, size: TerminalSize, root: PaneNode, mut make_pane: F)
    where
        F: FnMut(PaneEntry) -> Arc<dyn Pane>,
    {
        let mut active = None;
        let mut zoomed = None;

        log::debug!("sync_with_pane_tree with size {:?}", size);

        let t = build_from_pane_tree(root.into_tree(), &mut active, &mut zoomed, &mut make_pane);
        let mut cursor = t.cursor();

        self.active = 0;
        if let Some(active) = active {
            // Resolve the active pane to its index
            let mut index = 0;
            loop {
                if let Some(pane) = cursor.leaf_mut() {
                    if active.pane_id() == pane.pane_id() {
                        // Found it
                        self.active = index;
                        self.recency.tag(index);
                        break;
                    }
                    index += 1;
                }
                match cursor.preorder_next() {
                    Ok(c) => cursor = c,
                    Err(c) => {
                        // Didn't find it
                        cursor = c;
                        break;
                    }
                }
            }
        }
        self.pane.replace(cursor.tree());
        self.zoomed = zoomed;
        // The tree, its split sizes and the size are the server's, and the panes
        // learn their sizes from the server's updates. Resizing them here would
        // ask the server for the size it just reported, undoing any resize asked
        // for since: while a window is resized, each size the server applies
        // would be sent back to it, and the panes would bounce between sizes,
        // ending at a stale one.
        self.size = size;
        self.layout_changed();

        log::debug!(
            "sync tab: {:#?} zoomed: {} {:#?}",
            size,
            self.zoomed.is_some(),
            self.iter_panes()
        );
        assert!(self.pane.is_some());
    }

    fn codec_pane_tree(&mut self) -> PaneNode {
        let mux = Mux::get();
        let tab_id = self.id;
        let window_id = match mux.window_containing_tab(tab_id) {
            Some(w) => w,
            None => {
                log::error!("no window contains tab {}", tab_id);
                return PaneNode::Empty;
            }
        };

        let workspace = match mux
            .get_window(window_id)
            .map(|w| w.get_workspace().to_string())
        {
            Some(ws) => ws,
            None => {
                log::error!("window id {} doesn't have a window!?", window_id);
                return PaneNode::Empty;
            }
        };

        let active = self.get_active_pane();
        let zoomed = self.zoomed.as_ref();
        if let Some(root) = self.pane.as_ref() {
            pane_tree(
                root,
                tab_id,
                window_id,
                active.as_ref(),
                zoomed,
                &workspace,
                0,
                0,
            )
        } else {
            PaneNode::Empty
        }
    }

    /// Returns a count of how many panes are in this tab
    fn count_panes(&mut self) -> usize {
        let mut count = 0;
        let mut cursor = self.pane.take().unwrap().cursor();

        loop {
            if cursor.is_leaf() {
                count += 1;
            }
            match cursor.preorder_next() {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    return count;
                }
            }
        }
    }

    /// Sets the zoom state, returns the prior state
    fn set_zoomed(&mut self, zoomed: bool) -> bool {
        if self.zoomed.is_some() == zoomed {
            // Current zoom state matches intended zoom state,
            // so we have nothing to do.
            return zoomed;
        }
        self.toggle_zoom();
        !zoomed
    }

    fn toggle_zoom(&mut self) {
        let size = self.size;
        if self.zoomed.take().is_some() {
            // We were zoomed, but now we are not.
            // Re-apply the size to the panes
            if let Some(pane) = self.get_active_pane() {
                pane.set_zoomed(false);
            }
            self.size = self.size_before_zoom;
            self.resize_here(size);
        } else {
            // We weren't zoomed, but now we want to zoom.
            // Locate the active pane
            self.size_before_zoom = size;
            if let Some(pane) = self.get_active_pane() {
                pane.set_zoomed(true);
                pane.resize(size).ok();
                self.zoomed.replace(pane);
            }
        }
        self.layout_changed();
    }

    fn contains_pane(&self, pane: PaneId) -> bool {
        fn contains(tree: &Tree, pane: PaneId) -> bool {
            match tree {
                Tree::Empty => false,
                Tree::Node { left, right, .. } => contains(left, pane) || contains(right, pane),
                Tree::Leaf(p) => p.pane_id() == pane,
            }
        }
        match &self.pane {
            Some(root) => contains(root, pane),
            None => false,
        }
    }

    /// Walks the pane tree to produce the topologically ordered flattened
    /// list of PositionedPane instances along with their positioning information.
    fn iter_panes(&mut self) -> Vec<PositionedPane> {
        self.iter_panes_impl(true)
    }

    /// Like iter_panes, except that it will include all panes, regardless of
    /// whether one of them is currently zoomed.
    fn iter_panes_ignoring_zoom(&mut self) -> Vec<PositionedPane> {
        self.iter_panes_impl(false)
    }

    fn rotate_counter_clockwise(&mut self) {
        let panes = self.iter_panes_ignoring_zoom();
        if panes.is_empty() {
            // Shouldn't happen, but we check for this here so that the
            // expect below cannot trigger a panic
            return;
        }
        let mut pane_to_swap = panes
            .first()
            .map(|p| p.pane.clone())
            .expect("at least one pane");

        let mut cursor = self.pane.take().unwrap().cursor();

        loop {
            if cursor.is_leaf() {
                std::mem::swap(&mut pane_to_swap, cursor.leaf_mut().unwrap());
            }

            match cursor.postorder_next() {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    let size = self.size;
                    apply_sizes_from_splits(self.pane.as_mut().unwrap(), &size);
                    break;
                }
            }
        }
    }

    fn rotate_clockwise(&mut self) {
        let panes = self.iter_panes_ignoring_zoom();
        if panes.is_empty() {
            // Shouldn't happen, but we check for this here so that the
            // expect below cannot trigger a panic
            return;
        }
        let mut pane_to_swap = panes
            .last()
            .map(|p| p.pane.clone())
            .expect("at least one pane");

        let mut cursor = self.pane.take().unwrap().cursor();

        loop {
            if cursor.is_leaf() {
                std::mem::swap(&mut pane_to_swap, cursor.leaf_mut().unwrap());
            }

            match cursor.preorder_next() {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    let size = self.size;
                    apply_sizes_from_splits(self.pane.as_mut().unwrap(), &size);
                    break;
                }
            }
        }
        self.layout_changed();
    }

    fn iter_panes_impl(&mut self, respect_zoom_state: bool) -> Vec<PositionedPane> {
        let mut panes = vec![];

        if respect_zoom_state {
            if let Some(zoomed) = self.zoomed.as_ref() {
                let size = self.size;
                panes.push(PositionedPane {
                    index: 0,
                    is_active: true,
                    is_zoomed: true,
                    left: 0,
                    top: 0,
                    width: size.cols.into(),
                    pixel_width: size.pixel_width.into(),
                    height: size.rows.into(),
                    pixel_height: size.pixel_height.into(),
                    pane: Arc::clone(zoomed),
                });
                return panes;
            }
        }

        let active_idx = self.active;
        let zoomed_id = self.zoomed.as_ref().map(|p| p.pane_id());
        let root_size = self.size;
        let mut cursor = self.pane.take().unwrap().cursor();

        loop {
            if cursor.is_leaf() {
                let index = panes.len();
                let mut left = 0usize;
                let mut top = 0usize;
                let mut parent_size = None;
                for (branch, node) in cursor.path_to_root() {
                    if let Some(node) = node {
                        if parent_size.is_none() {
                            parent_size.replace(if branch == PathBranch::IsRight {
                                node.second
                            } else {
                                node.first
                            });
                        }
                        if branch == PathBranch::IsRight {
                            top += node.top_of_second();
                            left += node.left_of_second();
                        }
                    }
                }

                let pane = Arc::clone(cursor.leaf_mut().unwrap());
                let dims = parent_size.unwrap_or_else(|| root_size);

                panes.push(PositionedPane {
                    index,
                    is_active: index == active_idx,
                    is_zoomed: zoomed_id == Some(pane.pane_id()),
                    left,
                    top,
                    width: dims.cols as _,
                    height: dims.rows as _,
                    pixel_width: dims.pixel_width as _,
                    pixel_height: dims.pixel_height as _,
                    pane,
                });
            }

            match cursor.preorder_next() {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    break;
                }
            }
        }

        panes
    }

    fn iter_splits(&mut self) -> Vec<PositionedSplit> {
        let mut dividers = vec![];
        if self.zoomed.is_some() {
            return dividers;
        }

        let mut cursor = self.pane.take().unwrap().cursor();
        let mut index = 0;

        loop {
            if !cursor.is_leaf() {
                let mut left = 0usize;
                let mut top = 0usize;
                for (branch, p) in cursor.path_to_root() {
                    if let Some(p) = p {
                        if branch == PathBranch::IsRight {
                            left += p.left_of_second();
                            top += p.top_of_second();
                        }
                    }
                }
                if let Ok(Some(node)) = cursor.node_mut() {
                    match node.direction {
                        SplitDirection::Horizontal => left += node.first.cols as usize,
                        SplitDirection::Vertical => top += node.first.rows as usize,
                    }

                    dividers.push(PositionedSplit {
                        index,
                        direction: node.direction,
                        left,
                        top,
                        size: if node.direction == SplitDirection::Horizontal {
                            node.height() as usize
                        } else {
                            node.width() as usize
                        },
                    })
                }
                index += 1;
            }

            match cursor.preorder_next() {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    break;
                }
            }
        }

        dividers
    }

    fn get_size(&self) -> TerminalSize {
        self.size
    }

    /// Resizes the tab, and asks the server for that size when the tab
    /// mirrors one.
    fn resize(&mut self, size: TerminalSize) {
        if size.rows == 0 || size.cols == 0 {
            // Ignore "impossible" resize requests
            return;
        }
        self.resize_here(size);
        if let Some(mirror) = &self.mirror {
            mirror.resize(self.size);
        }
    }

    /// Resizes the tab and its panes, here only.
    fn resize_here(&mut self, size: TerminalSize) {
        if size.rows == 0 || size.cols == 0 {
            // Ignore "impossible" resize requests
            return;
        }

        if let Some(zoomed) = &self.zoomed {
            self.size = size;
            zoomed.resize(size).ok();
        } else {
            let dims = cell_dimensions(&size);
            let tree = self.pane.as_mut().unwrap();
            let (min_x, min_y) = compute_min_size(tree);

            // Constrain the new size to the minimum possible dimensions
            let cols = size.cols.max(min_x);
            let rows = size.rows.max(min_y);
            let size = TerminalSize {
                rows,
                cols,
                pixel_width: cols * dims.pixel_width,
                pixel_height: rows * dims.pixel_height,
                dpi: dims.dpi,
            };

            // Size the splits, and then each pane as its split says.
            size_subtree(tree, Axis::Cols, cols, &dims);
            size_subtree(tree, Axis::Rows, rows, &dims);
            apply_sizes_from_splits(tree, &size);
            self.size = size;
        }

        self.layout_changed();
    }

    fn apply_pane_size(&mut self, pane_size: TerminalSize, cursor: &mut Cursor) {
        let cell_width = pane_size
            .pixel_width
            .checked_div(pane_size.cols)
            .unwrap_or(1);
        let cell_height = pane_size
            .pixel_height
            .checked_div(pane_size.rows)
            .unwrap_or(1);
        if let Ok(Some(node)) = cursor.node_mut() {
            // Adjust the size of the node; we preserve the size of the first
            // child and adjust the second, so if we are split down the middle
            // and the window is made wider, the right column will grow in
            // size, leaving the left at its current width.
            if node.direction == SplitDirection::Horizontal {
                node.first.rows = pane_size.rows;
                node.second.rows = pane_size.rows;

                node.second.cols = pane_size.cols.saturating_sub(1 + node.first.cols);
            } else {
                node.first.cols = pane_size.cols;
                node.second.cols = pane_size.cols;

                node.second.rows = pane_size.rows.saturating_sub(1 + node.first.rows);
            }
            node.first.pixel_width = node.first.cols * cell_width;
            node.first.pixel_height = node.first.rows * cell_height;

            node.second.pixel_width = node.second.cols * cell_width;
            node.second.pixel_height = node.second.rows * cell_height;
        }
    }

    /// Tells the mux's subscribers the tab's layout changed.
    fn layout_changed(&self) {
        if let Some(mux) = Mux::try_get() {
            mux.notify(MuxNotification::TabLayoutChanged(self.id));
        }
    }

    /// Moves the divider of the split at `path` by `delta` cells, as far as
    /// the panes on either side of it let it go.
    fn move_divider(&mut self, path: &[Branch], delta: isize) {
        let cell = self.cell_dimensions();
        let Some(split) = self.pane.as_mut().and_then(|root| subtree_mut(root, path)) else {
            return;
        };
        let Some((first, range)) = first_part(split) else {
            return;
        };
        let moved = (first as isize)
            .saturating_add(delta)
            .clamp(*range.start() as isize, *range.end() as isize) as usize;
        if moved != first {
            set_first_part(split, moved, &cell);
            self.divider_moved(path);
            self.layout_changed();
        }
    }

    /// Asks the server for the divider of the split at `path` where it now
    /// is, when this tab mirrors one: through the pane nearest the divider
    /// in the split's first part, the last of it, whose nearest split of that
    /// direction with it in the first part is this one.
    fn divider_moved(&self, path: &[Branch]) {
        let Some(mirror) = &self.mirror else {
            return;
        };
        let Some(split) = self.pane.as_ref().and_then(|root| subtree(root, path)) else {
            return;
        };
        let Tree::Node {
            left,
            data: Some(data),
            ..
        } = split
        else {
            return;
        };
        let mut nearest: &Tree = left;
        let pane = loop {
            match nearest {
                Tree::Node { right, .. } => nearest = right,
                Tree::Leaf(pane) => break pane,
                Tree::Empty => return,
            }
        };
        mirror.resize_split(
            pane,
            data.direction,
            Axis::of(data.direction).cells(&data.first),
        );
    }

    fn resize_split_by(&mut self, split_index: usize, delta: isize) {
        if self.zoomed.is_some() {
            return;
        }
        let Some(path) = self
            .pane
            .as_ref()
            .and_then(|root| path_to_split(root, &mut split_index.clone()))
        else {
            return;
        };
        self.move_divider(&path, delta);
    }

    fn adjust_pane_size(&mut self, pane_id: PaneId, direction: PaneDirection, amount: usize) {
        if self.zoomed.is_some() {
            return;
        }
        let (axis, delta) = match direction {
            PaneDirection::Left => (Axis::Cols, -(amount as isize)),
            PaneDirection::Right => (Axis::Cols, amount as isize),
            PaneDirection::Up => (Axis::Rows, -(amount as isize)),
            PaneDirection::Down => (Axis::Rows, amount as isize),
            PaneDirection::Next | PaneDirection::Prev => return,
        };
        let Some(root) = self.pane.as_ref() else {
            return;
        };
        let Some(path) = path_to_pane(root, pane_id) else {
            return;
        };
        if let Some(at) = nearest_split(root, &path, axis, None) {
            self.move_divider(&path[..at], delta);
        }
    }

    fn resize_split(
        &mut self,
        pane_id: PaneId,
        direction: SplitDirection,
        first: usize,
    ) -> anyhow::Result<()> {
        if let Some(zoomed) = &self.zoomed {
            anyhow::bail!(
                "pane {} of tab {} is zoomed; unzoom it before resizing a split",
                zoomed.pane_id(),
                self.id
            );
        }
        let axis = Axis::of(direction);
        let side = match direction {
            SplitDirection::Horizontal => "to the right of",
            SplitDirection::Vertical => "below",
        };
        let cell = self.cell_dimensions();
        let tab_id = self.id;
        let root = self.pane.as_mut().expect("a tab has its tree");
        let path = path_to_pane(root, pane_id)
            .ok_or_else(|| anyhow::anyhow!("pane {pane_id} is not in tab {tab_id}"))?;
        let at = nearest_split(root, &path, axis, Some(Branch::First))
            .ok_or_else(|| anyhow::anyhow!("there is no divider {side} pane {pane_id}"))?;
        let split = subtree_mut(root, &path[..at]).expect("the path leads to the split");
        let (_, range) = first_part(split).expect("the path leads to a split");
        if !range.contains(&first) {
            anyhow::bail!(
                "the split with the divider {side} pane {pane_id} can give its first part \
                 {} to {} {}, not {first}",
                range.start(),
                range.end(),
                axis.name()
            );
        }
        set_first_part(split, first, &cell);
        let path = path[..at].to_vec();
        self.divider_moved(&path);
        self.layout_changed();
        Ok(())
    }

    /// The index of the pane `pane_id`, counting the panes in the order
    /// `iter_panes` gives them.
    fn pane_index(&mut self, pane_id: PaneId) -> Option<usize> {
        self.iter_panes_ignoring_zoom()
            .iter()
            .find(|p| p.pane.pane_id() == pane_id)
            .map(|p| p.index)
    }

    /// Swaps two panes of this tab, each taking the other's place and size.
    /// The focus stays with the pane that had it.
    fn swap_panes(&mut self, a: PaneId, b: PaneId) -> anyhow::Result<()> {
        if a == b {
            anyhow::bail!("pane {a} cannot be swapped with itself");
        }
        let root = self.pane.as_ref().expect("a tab has its tree");
        let path_a = path_to_pane(root, a)
            .ok_or_else(|| anyhow::anyhow!("pane {a} is not in tab {}", self.id))?;
        let path_b = path_to_pane(root, b)
            .ok_or_else(|| anyhow::anyhow!("pane {b} is not in tab {}", self.id))?;
        self.set_zoomed(false);
        let active = self.get_active_pane().map(|pane| pane.pane_id());
        let size = self.size;
        let root = self.pane.as_mut().expect("a tab has its tree");
        let pane_a = match subtree_mut(root, &path_a) {
            Some(Tree::Leaf(pane)) => Arc::clone(pane),
            _ => unreachable!("the path leads to pane {}", a),
        };
        let pane_b = match subtree_mut(root, &path_b) {
            Some(Tree::Leaf(pane)) => std::mem::replace(pane, pane_a),
            _ => unreachable!("the path leads to pane {}", b),
        };
        if let Some(Tree::Leaf(pane)) = subtree_mut(root, &path_a) {
            *pane = pane_b;
        }
        apply_sizes_from_splits(root, &size);
        if let Some(index) = active.and_then(|id| self.pane_index(id)) {
            self.active = index;
            self.recency.tag(index);
        }
        self.layout_changed();
        Ok(())
    }

    /// Puts `pane` in the place of the pane `pane_id`, at its size, and
    /// returns that pane. The place keeps the focus if it had it.
    fn replace_pane(
        &mut self,
        pane_id: PaneId,
        pane: Arc<dyn Pane>,
    ) -> anyhow::Result<Arc<dyn Pane>> {
        let path = self
            .pane
            .as_ref()
            .and_then(|root| path_to_pane(root, pane_id))
            .ok_or_else(|| anyhow::anyhow!("pane {pane_id} is not in tab {}", self.id))?;
        self.set_zoomed(false);
        let prior = self.get_active_pane();
        let size = self.size;
        let root = self.pane.as_mut().expect("a tab has its tree");
        let replaced = match subtree_mut(root, &path) {
            Some(Tree::Leaf(leaf)) => std::mem::replace(leaf, pane),
            _ => unreachable!("the path leads to pane {}", pane_id),
        };
        apply_sizes_from_splits(root, &size);
        self.advise_focus_change(prior);
        self.layout_changed();
        Ok(replaced)
    }

    /// Replaces the tree with `tree`, whose splits are sized for a tab of
    /// `built_for`, scaled to this tab's size as `resize_here` scales a tree
    /// when it is another, and resizes its panes to them. `active` gets the
    /// focus; without it the pane that had it keeps it if it is still in the
    /// tab, else the first pane gets it. `zoomed` is zoomed, and focused.
    fn set_tree(
        &mut self,
        mut tree: Tree,
        built_for: TerminalSize,
        active: Option<PaneId>,
        zoomed: Option<PaneId>,
    ) {
        let prior = self.get_active_pane();
        if let Some(pane) = self.zoomed.take() {
            pane.set_zoomed(false);
        }
        let size = self.size;
        if (built_for.cols, built_for.rows) != (size.cols, size.rows) {
            let cell = cell_dimensions(&size);
            size_subtree(&mut tree, Axis::Cols, size.cols, &cell);
            size_subtree(&mut tree, Axis::Rows, size.rows, &cell);
        }
        apply_sizes_from_splits(&tree, &size);
        self.pane = Some(tree);
        let focus = zoomed
            .or(active)
            .or_else(|| prior.as_ref().map(|pane| pane.pane_id()));
        self.active = focus.and_then(|id| self.pane_index(id)).unwrap_or(0);
        self.recency.tag(self.active);
        self.advise_focus_change(prior);
        if zoomed.is_some() {
            self.toggle_zoom();
        }
        self.layout_changed();
    }

    fn activate_pane_direction(&mut self, direction: PaneDirection) {
        if self.zoomed.is_some() {
            if !configuration().unzoom_on_switch_pane {
                return;
            }
            self.toggle_zoom();
        }
        if let Some(panel_idx) = self.get_pane_direction(direction, false) {
            self.set_active_idx(panel_idx);
        }
        let mux = Mux::get();
        if let Some(window_id) = mux.window_containing_tab(self.id) {
            mux.notify(MuxNotification::WindowInvalidated(window_id));
        }
    }

    fn get_pane_direction(&mut self, direction: PaneDirection, ignore_zoom: bool) -> Option<usize> {
        let panes = if ignore_zoom {
            self.iter_panes_ignoring_zoom()
        } else {
            self.iter_panes()
        };

        let active = match panes.iter().find(|pane| pane.is_active) {
            Some(p) => p,
            None => {
                // No active pane somehow...
                return Some(0);
            }
        };

        if matches!(direction, PaneDirection::Next | PaneDirection::Prev) {
            let max_pane_id = panes.iter().map(|p| p.index).max().unwrap_or(active.index);

            return Some(if direction == PaneDirection::Next {
                if active.index == max_pane_id {
                    0
                } else {
                    active.index + 1
                }
            } else {
                if active.index == 0 {
                    max_pane_id
                } else {
                    active.index - 1
                }
            });
        }

        let mut best = None;

        let recency = &self.recency;

        fn edge_intersects(
            active_start: usize,
            active_size: usize,
            current_start: usize,
            current_size: usize,
        ) -> bool {
            intersects_range(
                &(active_start..active_start + active_size),
                &(current_start..current_start + current_size),
            )
        }

        for pane in &panes {
            let score = match direction {
                PaneDirection::Right => {
                    if pane.left == active.left + active.width + 1
                        && edge_intersects(active.top, active.height, pane.top, pane.height)
                    {
                        1 + recency.score(pane.index)
                    } else {
                        0
                    }
                }
                PaneDirection::Left => {
                    if pane.left + pane.width + 1 == active.left
                        && edge_intersects(active.top, active.height, pane.top, pane.height)
                    {
                        1 + recency.score(pane.index)
                    } else {
                        0
                    }
                }
                PaneDirection::Up => {
                    if pane.top + pane.height + 1 == active.top
                        && edge_intersects(active.left, active.width, pane.left, pane.width)
                    {
                        1 + recency.score(pane.index)
                    } else {
                        0
                    }
                }
                PaneDirection::Down => {
                    if active.top + active.height + 1 == pane.top
                        && edge_intersects(active.left, active.width, pane.left, pane.width)
                    {
                        1 + recency.score(pane.index)
                    } else {
                        0
                    }
                }
                PaneDirection::Next | PaneDirection::Prev => unreachable!(),
            };

            if score > 0 {
                let target = match best.take() {
                    Some((best_score, best_pane)) if best_score > score => (best_score, best_pane),
                    _ => (score, pane),
                };
                best.replace(target);
            }
        }

        if let Some((_, target)) = best.take() {
            return Some(target.index);
        }
        None
    }

    fn prune_dead_panes(&mut self) -> bool {
        let mux = Mux::get();
        !self
            .remove_pane_if(
                |_, pane| {
                    // If the pane is no longer known to the mux, then its liveness
                    // state isn't guaranteed to be monitored or updated, so let's
                    // consider the pane effectively dead if it isn't in the mux.
                    // <https://github.com/wezterm/wezterm/issues/4030>
                    let in_mux = mux.get_pane(pane.pane_id()).is_some();
                    let dead = pane.is_dead();
                    log::trace!(
                        "prune_dead_panes: pane_id={} dead={} in_mux={}",
                        pane.pane_id(),
                        dead,
                        in_mux
                    );
                    dead || !in_mux
                },
                true,
            )
            .is_empty()
    }

    fn kill_pane(&mut self, pane_id: PaneId) -> bool {
        !self
            .remove_pane_if(|_, pane| pane.pane_id() == pane_id, true)
            .is_empty()
    }

    fn kill_panes_in_domain(&mut self, domain: DomainId) -> bool {
        !self
            .remove_pane_if(|_, pane| pane.domain_id() == domain, true)
            .is_empty()
    }

    fn remove_pane(&mut self, pane_id: PaneId) -> Option<Arc<dyn Pane>> {
        let panes = self.remove_pane_if(|_, pane| pane.pane_id() == pane_id, false);
        for pane in panes {
            return Some(pane);
        }
        None
    }

    fn remove_pane_if<F>(&mut self, f: F, kill: bool) -> Vec<Arc<dyn Pane>>
    where
        F: Fn(usize, &Arc<dyn Pane>) -> bool,
    {
        let (dead_panes, resizes) = self.take_panes_if(f);

        // Apply the revised sizes to the ttys
        for (pane, size) in resizes {
            pane.resize(size).ok();
        }

        if !dead_panes.is_empty() {
            self.layout_changed();
        }

        if !dead_panes.is_empty() && kill {
            let to_kill: Vec<_> = dead_panes.iter().map(|p| p.pane_id()).collect();
            promise::spawn::spawn_into_main_thread(async move {
                let mux = Mux::get();
                for pane_id in to_kill.into_iter() {
                    mux.remove_pane(pane_id);
                }
            })
            .detach();
        }
        dead_panes
    }

    /// Takes the panes `f` picks out of the tree, giving their space to
    /// their neighbours. Returns the panes taken, and the size each pane
    /// left in the tree is to be given; no pane is resized here.
    fn take_panes_if<F>(&mut self, f: F) -> (Vec<Arc<dyn Pane>>, Vec<(Arc<dyn Pane>, TerminalSize)>)
    where
        F: Fn(usize, &Arc<dyn Pane>) -> bool,
    {
        let mut dead_panes = vec![];
        let mut resizes = vec![];
        let zoomed_pane = self.zoomed.as_ref().map(|p| p.pane_id());

        {
            let root_size = self.size;
            let mut cursor = self.pane.take().unwrap().cursor();
            let mut pane_index = 0;
            let mut removed_indices = vec![];
            let cell_dims = self.cell_dimensions();

            loop {
                // Figure out the available size by looking at our immediate parent node.
                // If we are the root, look at the tab size
                let pane_size = if let Some((branch, Some(parent))) = cursor.path_to_root().next() {
                    if branch == PathBranch::IsRight {
                        parent.second
                    } else {
                        parent.first
                    }
                } else {
                    root_size
                };

                if cursor.is_leaf() {
                    let pane = Arc::clone(cursor.leaf_mut().unwrap());
                    if f(pane_index, &pane) {
                        removed_indices.push(pane_index);
                        if Some(pane.pane_id()) == zoomed_pane {
                            // If we removed the zoomed pane, un-zoom our state!
                            self.zoomed.take();
                        }
                        let parent;
                        match cursor.unsplit_leaf() {
                            Ok((c, dead, p)) => {
                                dead_panes.push(dead);
                                parent = p.unwrap();
                                cursor = c;
                            }
                            Err(c) => {
                                // We might be the root, for example
                                if c.is_top() && c.is_leaf() {
                                    self.pane.replace(Tree::Empty);
                                    dead_panes.push(pane);
                                } else {
                                    self.pane.replace(c.tree());
                                }
                                break;
                            }
                        };

                        // Now we need to increase the size of the current node
                        // and propagate the revised size to its children.
                        let size = TerminalSize {
                            rows: parent.height(),
                            cols: parent.width(),
                            pixel_width: cell_dims.pixel_width * parent.width(),
                            pixel_height: cell_dims.pixel_height * parent.height(),
                            dpi: cell_dims.dpi,
                        };

                        if let Some(unsplit) = cursor.leaf_mut() {
                            resizes.push((Arc::clone(unsplit), size));
                        } else {
                            self.apply_pane_size(size, &mut cursor);
                        }
                    } else if !dead_panes.is_empty() {
                        resizes.push((pane, pane_size));
                    }

                    pane_index += 1;
                } else if !dead_panes.is_empty() {
                    self.apply_pane_size(pane_size, &mut cursor);
                }
                match cursor.preorder_next() {
                    Ok(c) => cursor = c,
                    Err(c) => {
                        self.pane.replace(c.tree());
                        break;
                    }
                }
            }

            // Figure out which pane should now be active.
            // If panes earlier than the active pane were closed, then we
            // need to shift the active pane down
            let active_idx = self.active;
            removed_indices.retain(|&idx| idx <= active_idx);
            self.active = active_idx.saturating_sub(removed_indices.len());
        }

        (dead_panes, resizes)
    }

    fn can_close_without_prompting(&mut self, reason: CloseReason) -> bool {
        let panes = self.iter_panes_ignoring_zoom();
        for pos in &panes {
            if !pos.pane.can_close_without_prompting(reason) {
                return false;
            }
        }
        true
    }

    fn is_dead(&mut self) -> bool {
        // Make sure we account for all panes, so that we don't
        // kill the whole tab if the zoomed pane is dead!
        let panes = self.iter_panes_ignoring_zoom();
        let mut dead_count = 0;
        for pos in &panes {
            if pos.pane.is_dead() {
                dead_count += 1;
            }
        }
        dead_count == panes.len()
    }

    fn get_active_pane(&mut self) -> Option<Arc<dyn Pane>> {
        if let Some(zoomed) = self.zoomed.as_ref() {
            return Some(Arc::clone(zoomed));
        }

        self.iter_panes_ignoring_zoom()
            .iter()
            .nth(self.active)
            .map(|p| Arc::clone(&p.pane))
    }

    fn get_active_idx(&self) -> usize {
        self.active
    }

    fn set_active_pane(&mut self, pane: &Arc<dyn Pane>) {
        let prior = self.get_active_pane();

        if is_pane(pane, &prior.as_ref()) {
            return;
        }

        if self.zoomed.is_some() {
            if !configuration().unzoom_on_switch_pane {
                return;
            }
            self.toggle_zoom();
        }

        if let Some(item) = self
            .iter_panes_ignoring_zoom()
            .iter()
            .find(|p| p.pane.pane_id() == pane.pane_id())
        {
            self.active = item.index;
            self.recency.tag(item.index);
            self.advise_focus_change(prior);
        }
    }

    fn advise_focus_change(&mut self, prior: Option<Arc<dyn Pane>>) {
        let current = self.get_active_pane();
        let focused = match (prior, current) {
            (Some(prior), Some(current)) if prior.pane_id() != current.pane_id() => {
                prior.focus_changed(false);
                current.focus_changed(true);
                Some(current.pane_id())
            }
            (None, Some(current)) => {
                current.focus_changed(true);
                Some(current.pane_id())
            }
            (Some(prior), None) => {
                prior.focus_changed(false);
                None
            }
            (Some(_), Some(_)) | (None, None) => {
                // no change
                return;
            }
        };
        if let (Some(mux), Some(pane_id)) = (Mux::try_get(), focused) {
            mux.notify(MuxNotification::PaneFocused(pane_id));
        }
        self.layout_changed();
    }

    fn set_active_idx(&mut self, pane_index: usize) {
        let prior = self.get_active_pane();
        self.active = pane_index;
        self.recency.tag(pane_index);
        self.advise_focus_change(prior);
    }

    fn assign_pane(&mut self, pane: &Arc<dyn Pane>) {
        match Tree::new().cursor().assign_top(Arc::clone(pane)) {
            Ok(c) => self.pane = Some(c.tree()),
            Err(_) => panic!("tried to assign root pane to non-empty tree"),
        }
        self.layout_changed();
    }

    fn cell_dimensions(&self) -> TerminalSize {
        cell_dimensions(&self.size)
    }

    fn swap_active_with_index(&mut self, pane_index: usize, keep_focus: bool) -> Option<()> {
        let active_idx = self.get_active_idx();
        let mut pane = self.get_active_pane()?;
        log::trace!(
            "swap_active_with_index: pane_index {} active {}",
            pane_index,
            active_idx
        );

        {
            let mut cursor = self.pane.take().unwrap().cursor();

            // locate the requested index
            match cursor.go_to_nth_leaf(pane_index) {
                Ok(c) => cursor = c,
                Err(c) => {
                    log::trace!("didn't find pane {pane_index}");
                    self.pane.replace(c.tree());
                    return None;
                }
            };

            std::mem::swap(&mut pane, cursor.leaf_mut().unwrap());

            // re-position to the root
            cursor = cursor.tree().cursor();

            // and now go and update the active idx
            match cursor.go_to_nth_leaf(active_idx) {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    log::trace!("didn't find active {active_idx}");
                    return None;
                }
            };

            std::mem::swap(&mut pane, cursor.leaf_mut().unwrap());
            self.pane.replace(cursor.tree());

            // Advise the panes of their new sizes
            let size = self.size;
            apply_sizes_from_splits(self.pane.as_mut().unwrap(), &size);
        }

        // And update focus
        if keep_focus {
            self.set_active_idx(pane_index);
        } else {
            self.advise_focus_change(Some(pane));
        }
        self.layout_changed();
        None
    }

    fn compute_split_size(
        &mut self,
        pane_index: usize,
        request: SplitRequest,
    ) -> Option<SplitDirectionAndSize> {
        let cell_dims = self.cell_dimensions();

        fn split_dimension(dim: usize, request: SplitRequest) -> (usize, usize) {
            let target_size = match request.size {
                SplitSize::Cells(n) => n,
                SplitSize::Percent(n) => (dim * (n as usize)) / 100,
            }
            .max(1);

            let remain = dim.saturating_sub(target_size + 1);

            if request.target_is_second {
                (remain, target_size)
            } else {
                (target_size, remain)
            }
        }

        if request.top_level {
            let size = self.size;

            let ((width1, width2), (height1, height2)) = match request.direction {
                SplitDirection::Horizontal => (
                    split_dimension(size.cols as usize, request),
                    (size.rows as usize, size.rows as usize),
                ),
                SplitDirection::Vertical => (
                    (size.cols as usize, size.cols as usize),
                    split_dimension(size.rows as usize, request),
                ),
            };

            return Some(SplitDirectionAndSize {
                direction: request.direction,
                first: TerminalSize {
                    rows: height1 as _,
                    cols: width1 as _,
                    pixel_height: cell_dims.pixel_height * height1,
                    pixel_width: cell_dims.pixel_width * width1,
                    dpi: cell_dims.dpi,
                },
                second: TerminalSize {
                    rows: height2 as _,
                    cols: width2 as _,
                    pixel_height: cell_dims.pixel_height * height2,
                    pixel_width: cell_dims.pixel_width * width2,
                    dpi: cell_dims.dpi,
                },
            });
        }

        // Ensure that we're not zoomed, otherwise we'll end up in
        // a bogus split state (https://github.com/wezterm/wezterm/issues/723)
        self.set_zoomed(false);

        self.iter_panes().iter().nth(pane_index).map(|pos| {
            let ((width1, width2), (height1, height2)) = match request.direction {
                SplitDirection::Horizontal => (
                    split_dimension(pos.width, request),
                    (pos.height, pos.height),
                ),
                SplitDirection::Vertical => {
                    ((pos.width, pos.width), split_dimension(pos.height, request))
                }
            };

            SplitDirectionAndSize {
                direction: request.direction,
                first: TerminalSize {
                    rows: height1 as _,
                    cols: width1 as _,
                    pixel_height: cell_dims.pixel_height * height1,
                    pixel_width: cell_dims.pixel_width * width1,
                    dpi: cell_dims.dpi,
                },
                second: TerminalSize {
                    rows: height2 as _,
                    cols: width2 as _,
                    pixel_height: cell_dims.pixel_height * height2,
                    pixel_width: cell_dims.pixel_width * width2,
                    dpi: cell_dims.dpi,
                },
            }
        })
    }

    fn check_split(
        &mut self,
        pane_index: usize,
        request: SplitRequest,
    ) -> anyhow::Result<SplitDirectionAndSize> {
        let split_info = self
            .compute_split_size(pane_index, request)
            .ok_or_else(|| anyhow::anyhow!("invalid pane_index {}; cannot split!", pane_index))?;

        let tab_size = self.size;
        let fits = split_info.first.rows > 0
            && split_info.first.cols > 0
            && split_info.second.rows > 0
            && split_info.second.cols > 0;
        let within_tab = split_info.top_of_second() + split_info.second.rows <= tab_size.rows
            && split_info.left_of_second() + split_info.second.cols <= tab_size.cols;
        if fits && within_tab {
            return Ok(split_info);
        }

        let side = match (request.direction, request.target_is_second) {
            (SplitDirection::Horizontal, true) => "on the right of",
            (SplitDirection::Horizontal, false) => "on the left of",
            (SplitDirection::Vertical, true) => "below",
            (SplitDirection::Vertical, false) => "above",
        };
        let size = match request.size {
            SplitSize::Cells(1) => "1 cell".to_string(),
            SplitSize::Cells(n) => format!("{n} cells"),
            SplitSize::Percent(n) => format!("{n}%"),
        };
        let (split, cols, rows) = if request.top_level {
            (format!("tab {}", self.id), tab_size.cols, tab_size.rows)
        } else {
            let pos = self
                .iter_panes()
                .into_iter()
                .nth(pane_index)
                .ok_or_else(|| {
                    anyhow::anyhow!("invalid pane_index {}; cannot split!", pane_index)
                })?;
            (
                format!("pane {}", pos.pane.pane_id()),
                pos.width,
                pos.height,
            )
        };
        let wanted =
            format!("no room for a pane of {size} {side} {split}, which is {cols}x{rows} cells");
        let (first, second) = (&split_info.first, &split_info.second);
        if !fits {
            anyhow::bail!(
                "{wanted}: the split would leave parts of {}x{} and {}x{} cells, \
                 and each needs at least 1x1 beside the divider",
                first.cols,
                first.rows,
                second.cols,
                second.rows
            );
        }
        anyhow::bail!(
            "{wanted}: the split's second part, {}x{} cells from column {} and row {}, \
             would reach past the tab's {}x{} cells",
            second.cols,
            second.rows,
            split_info.left_of_second(),
            split_info.top_of_second(),
            tab_size.cols,
            tab_size.rows
        );
    }

    fn check_move_within(
        &mut self,
        moved: PaneId,
        beside: PaneId,
        request: SplitRequest,
    ) -> anyhow::Result<()> {
        // The split unzooms the tab, as the move will.
        self.set_zoomed(false);
        let mut without = TabInner {
            id: self.id,
            pane: self.pane.clone(),
            size: self.size,
            size_before_zoom: self.size_before_zoom,
            active: self.active,
            zoomed: None,
            title: String::new(),
            vars: BTreeMap::new(),
            recency: Recency::default(),
            mirror: None,
        };
        let (taken, _resizes) = without.take_panes_if(|_, pane| pane.pane_id() == moved);
        if taken.is_empty() {
            anyhow::bail!("pane {moved} is not in tab {}", self.id);
        }
        let index = without
            .iter_panes_ignoring_zoom()
            .iter()
            .find(|pos| pos.pane.pane_id() == beside)
            .map(|pos| pos.index)
            .ok_or_else(|| anyhow::anyhow!("pane {beside} is not in tab {}", self.id))?;
        without.check_split(index, request).map(|_| ())
    }

    fn split_and_insert(
        &mut self,
        pane_index: usize,
        request: SplitRequest,
        pane: Arc<dyn Pane>,
    ) -> anyhow::Result<usize> {
        if self.zoomed.is_some() {
            anyhow::bail!("cannot split while zoomed");
        }

        {
            let split_info = self.check_split(pane_index, request)?;

            let needs_resize = if request.top_level {
                self.pane.as_ref().unwrap().num_leaves() > 1
            } else {
                false
            };

            if needs_resize {
                // Pre-emptively resize the tab contents down to
                // match the target size; it's easier to reuse
                // existing resize logic that way
                if request.target_is_second {
                    self.resize_here(split_info.first);
                } else {
                    self.resize_here(split_info.second);
                }
            }

            let mut cursor = self.pane.take().unwrap().cursor();

            if request.top_level && !cursor.is_leaf() {
                let result = if request.target_is_second {
                    cursor.split_node_and_insert_right(Arc::clone(&pane))
                } else {
                    cursor.split_node_and_insert_left(Arc::clone(&pane))
                };
                cursor = match result {
                    Ok(c) => {
                        cursor = match c.assign_node(Some(split_info)) {
                            Err(c) | Ok(c) => c,
                        };

                        self.pane.replace(cursor.tree());

                        let pane_index = if request.target_is_second {
                            self.pane.as_ref().unwrap().num_leaves().saturating_sub(1)
                        } else {
                            0
                        };

                        self.active = pane_index;
                        self.recency.tag(pane_index);
                        return Ok(pane_index);
                    }
                    Err(cursor) => cursor,
                };
            }

            match cursor.go_to_nth_leaf(pane_index) {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    anyhow::bail!("invalid pane_index {}; cannot split!", pane_index);
                }
            };

            let existing_pane = Arc::clone(cursor.leaf_mut().unwrap());

            let (pane1, pane2) = if request.target_is_second {
                (existing_pane, pane)
            } else {
                (pane, existing_pane)
            };

            pane1.resize(split_info.first)?;
            pane2.resize(split_info.second.clone())?;

            *cursor.leaf_mut().unwrap() = pane1;

            match cursor.split_leaf_and_insert_right(pane2) {
                Ok(c) => cursor = c,
                Err(c) => {
                    self.pane.replace(c.tree());
                    anyhow::bail!("invalid pane_index {}; cannot split!", pane_index);
                }
            };

            // cursor now points to the newly created split node;
            // we need to populate its split information
            match cursor.assign_node(Some(split_info)) {
                Err(c) | Ok(c) => self.pane.replace(c.tree()),
            };

            if request.target_is_second {
                self.active = pane_index + 1;
                self.recency.tag(pane_index + 1);
            }
        }

        log::debug!("split info after split: {:#?}", self.iter_splits());
        log::debug!("pane info after split: {:#?}", self.iter_panes());

        Ok(if request.target_is_second {
            pane_index + 1
        } else {
            pane_index
        })
    }

    fn get_zoomed_pane(&self) -> Option<Arc<dyn Pane>> {
        self.zoomed.clone()
    }
}

/// This type is used directly by the codec, take care to bump
/// the codec version if you change this
#[derive(Deserialize, Serialize, PartialEq, Debug)]
pub enum PaneNode {
    Empty,
    Split {
        left: Box<PaneNode>,
        right: Box<PaneNode>,
        node: SplitDirectionAndSize,
    },
    Leaf(PaneEntry),
}

impl PaneNode {
    pub fn into_tree(self) -> bintree::Tree<PaneEntry, SplitDirectionAndSize> {
        match self {
            PaneNode::Empty => bintree::Tree::Empty,
            PaneNode::Split { left, right, node } => bintree::Tree::Node {
                left: Box::new((*left).into_tree()),
                right: Box::new((*right).into_tree()),
                data: Some(node),
            },
            PaneNode::Leaf(e) => bintree::Tree::Leaf(e),
        }
    }

    pub fn root_size(&self) -> Option<TerminalSize> {
        match self {
            PaneNode::Empty => None,
            PaneNode::Split { node, .. } => Some(node.size()),
            PaneNode::Leaf(entry) => Some(entry.size),
        }
    }

    pub fn window_and_tab_ids(&self) -> Option<(WindowId, TabId)> {
        match self {
            PaneNode::Empty => None,
            PaneNode::Split { left, right, .. } => match left.window_and_tab_ids() {
                Some(res) => Some(res),
                None => right.window_and_tab_ids(),
            },
            PaneNode::Leaf(entry) => Some((entry.window_id, entry.tab_id)),
        }
    }
}

/// This type is used directly by the codec, take care to bump
/// the codec version if you change this
#[derive(Deserialize, Serialize, PartialEq, Debug, Clone)]
pub struct PaneEntry {
    pub window_id: WindowId,
    pub tab_id: TabId,
    pub pane_id: PaneId,
    pub title: String,
    pub size: TerminalSize,
    pub working_dir: Option<SerdeUrl>,
    pub is_active_pane: bool,
    pub is_zoomed_pane: bool,
    pub workspace: String,
    pub cursor_pos: StableCursorPosition,
    pub physical_top: StableRowIndex,
    pub top_row: usize,
    pub left_col: usize,
    pub tty_name: Option<String>,
    /// The program in the foreground of the pane's terminal, as the path of
    /// its executable, where the pane's domain can tell.
    pub foreground_process_name: Option<String>,
}

#[derive(Deserialize, Clone, Serialize, PartialEq, Debug)]
#[serde(try_from = "String", into = "String")]
pub struct SerdeUrl {
    pub url: Url,
}

impl std::convert::TryFrom<String> for SerdeUrl {
    type Error = url::ParseError;
    fn try_from(s: String) -> Result<SerdeUrl, url::ParseError> {
        let url = Url::parse(&s)?;
        Ok(SerdeUrl { url })
    }
}

impl From<Url> for SerdeUrl {
    fn from(url: Url) -> SerdeUrl {
        SerdeUrl { url }
    }
}

impl Into<Url> for SerdeUrl {
    fn into(self) -> Url {
        self.url
    }
}

impl Into<String> for SerdeUrl {
    fn into(self) -> String {
        self.url.as_str().into()
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::renderable::*;
    use parking_lot::{MappedMutexGuard, Mutex};
    use rangeset::RangeSet;
    use std::ops::Range;
    use termwiz::surface::SequenceNo;
    use url::Url;
    use wezterm_term::color::ColorPalette;
    use wezterm_term::{KeyCode, KeyModifiers, Line, MouseEvent, StableRowIndex};

    struct FakePane {
        id: PaneId,
        size: Mutex<TerminalSize>,
    }

    impl FakePane {
        fn new(id: PaneId, size: TerminalSize) -> Arc<dyn Pane> {
            Arc::new(Self {
                id,
                size: Mutex::new(size),
            })
        }
    }

    impl Pane for FakePane {
        fn pane_id(&self) -> PaneId {
            self.id
        }

        fn get_cursor_position(&self) -> StableCursorPosition {
            unimplemented!();
        }

        fn get_current_seqno(&self) -> SequenceNo {
            unimplemented!();
        }

        fn get_changed_since(
            &self,
            _lines: Range<StableRowIndex>,
            _: SequenceNo,
        ) -> RangeSet<StableRowIndex> {
            unimplemented!();
        }

        fn with_lines_mut(
            &self,
            _stable_range: Range<StableRowIndex>,
            _with_lines: &mut dyn WithPaneLines,
        ) {
            unimplemented!();
        }

        fn for_each_logical_line_in_stable_range_mut(
            &self,
            _lines: Range<StableRowIndex>,
            _for_line: &mut dyn ForEachPaneLogicalLine,
        ) {
            unimplemented!();
        }

        fn get_lines(&self, _lines: Range<StableRowIndex>) -> (StableRowIndex, Vec<Line>) {
            unimplemented!();
        }

        fn get_logical_lines(&self, _lines: Range<StableRowIndex>) -> Vec<LogicalLine> {
            unimplemented!();
        }

        fn get_dimensions(&self) -> RenderableDimensions {
            let size = *self.size.lock();
            RenderableDimensions {
                cols: size.cols,
                viewport_rows: size.rows,
                scrollback_rows: size.rows,
                physical_top: 0,
                scrollback_top: 0,
                dpi: size.dpi,
                pixel_width: size.pixel_width,
                pixel_height: size.pixel_height,
                reverse_video: false,
            }
        }

        fn get_title(&self) -> String {
            unimplemented!()
        }
        fn send_paste(&self, _text: &str) -> anyhow::Result<()> {
            unimplemented!()
        }
        fn reader(&self) -> anyhow::Result<Option<Box<dyn std::io::Read + Send>>> {
            Ok(None)
        }
        fn writer(&self) -> MappedMutexGuard<'_, dyn std::io::Write> {
            unimplemented!()
        }
        fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
            *self.size.lock() = size;
            Ok(())
        }

        fn key_down(&self, _key: KeyCode, _mods: KeyModifiers) -> anyhow::Result<()> {
            unimplemented!()
        }
        fn key_up(&self, _: KeyCode, _: KeyModifiers) -> anyhow::Result<()> {
            unimplemented!()
        }
        fn mouse_event(&self, _event: MouseEvent) -> anyhow::Result<()> {
            unimplemented!()
        }
        fn is_dead(&self) -> bool {
            false
        }
        fn palette(&self) -> ColorPalette {
            unimplemented!()
        }
        fn domain_id(&self) -> DomainId {
            1
        }
        fn is_mouse_grabbed(&self) -> bool {
            false
        }
        fn is_alt_screen_active(&self) -> bool {
            false
        }
        fn get_current_working_dir(&self, _policy: CachePolicy) -> Option<Url> {
            None
        }
    }

    #[test]
    fn tab_splitting() {
        let size = TerminalSize {
            rows: 24,
            cols: 80,
            pixel_width: 800,
            pixel_height: 600,
            dpi: 96,
        };

        let tab = Tab::new(&size);
        tab.assign_pane(&FakePane::new(1, size));

        let panes = tab.iter_panes();
        assert_eq!(1, panes.len());
        assert_eq!(0, panes[0].index);
        assert_eq!(true, panes[0].is_active);
        assert_eq!(0, panes[0].left);
        assert_eq!(0, panes[0].top);
        assert_eq!(80, panes[0].width);
        assert_eq!(24, panes[0].height);

        assert!(tab
            .compute_split_size(
                1,
                SplitRequest {
                    direction: SplitDirection::Horizontal,
                    ..Default::default()
                }
            )
            .is_none());

        let horz_size = tab
            .compute_split_size(
                0,
                SplitRequest {
                    direction: SplitDirection::Horizontal,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            horz_size,
            SplitDirectionAndSize {
                direction: SplitDirection::Horizontal,
                second: TerminalSize {
                    rows: 24,
                    cols: 40,
                    pixel_width: 400,
                    pixel_height: 600,
                    dpi: 96,
                },
                first: TerminalSize {
                    rows: 24,
                    cols: 39,
                    pixel_width: 390,
                    pixel_height: 600,
                    dpi: 96,
                },
            }
        );

        let vert_size = tab
            .compute_split_size(
                0,
                SplitRequest {
                    direction: SplitDirection::Vertical,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            vert_size,
            SplitDirectionAndSize {
                direction: SplitDirection::Vertical,
                second: TerminalSize {
                    rows: 12,
                    cols: 80,
                    pixel_width: 800,
                    pixel_height: 300,
                    dpi: 96,
                },
                first: TerminalSize {
                    rows: 11,
                    cols: 80,
                    pixel_width: 800,
                    pixel_height: 275,
                    dpi: 96,
                }
            }
        );

        let new_index = tab
            .split_and_insert(
                0,
                SplitRequest {
                    direction: SplitDirection::Horizontal,
                    ..Default::default()
                },
                FakePane::new(2, horz_size.second),
            )
            .unwrap();
        assert_eq!(new_index, 1);

        let panes = tab.iter_panes();
        assert_eq!(2, panes.len());

        assert_eq!(0, panes[0].index);
        assert_eq!(false, panes[0].is_active);
        assert_eq!(0, panes[0].left);
        assert_eq!(0, panes[0].top);
        assert_eq!(39, panes[0].width);
        assert_eq!(24, panes[0].height);
        assert_eq!(390, panes[0].pixel_width);
        assert_eq!(600, panes[0].pixel_height);
        assert_eq!(1, panes[0].pane.pane_id());

        assert_eq!(1, panes[1].index);
        assert_eq!(true, panes[1].is_active);
        assert_eq!(40, panes[1].left);
        assert_eq!(0, panes[1].top);
        assert_eq!(40, panes[1].width);
        assert_eq!(24, panes[1].height);
        assert_eq!(400, panes[1].pixel_width);
        assert_eq!(600, panes[1].pixel_height);
        assert_eq!(2, panes[1].pane.pane_id());

        let vert_size = tab
            .compute_split_size(
                0,
                SplitRequest {
                    direction: SplitDirection::Vertical,
                    ..Default::default()
                },
            )
            .unwrap();
        let new_index = tab
            .split_and_insert(
                0,
                SplitRequest {
                    direction: SplitDirection::Vertical,
                    top_level: false,
                    target_is_second: true,
                    size: Default::default(),
                },
                FakePane::new(3, vert_size.second),
            )
            .unwrap();
        assert_eq!(new_index, 1);

        let panes = tab.iter_panes();
        assert_eq!(3, panes.len());

        assert_eq!(0, panes[0].index);
        assert_eq!(false, panes[0].is_active);
        assert_eq!(0, panes[0].left);
        assert_eq!(0, panes[0].top);
        assert_eq!(39, panes[0].width);
        assert_eq!(11, panes[0].height);
        assert_eq!(390, panes[0].pixel_width);
        assert_eq!(275, panes[0].pixel_height);
        assert_eq!(1, panes[0].pane.pane_id());

        assert_eq!(1, panes[1].index);
        assert_eq!(true, panes[1].is_active);
        assert_eq!(0, panes[1].left);
        assert_eq!(12, panes[1].top);
        assert_eq!(39, panes[1].width);
        assert_eq!(12, panes[1].height);
        assert_eq!(390, panes[1].pixel_width);
        assert_eq!(300, panes[1].pixel_height);
        assert_eq!(3, panes[1].pane.pane_id());

        assert_eq!(2, panes[2].index);
        assert_eq!(false, panes[2].is_active);
        assert_eq!(40, panes[2].left);
        assert_eq!(0, panes[2].top);
        assert_eq!(40, panes[2].width);
        assert_eq!(24, panes[2].height);
        assert_eq!(400, panes[2].pixel_width);
        assert_eq!(600, panes[2].pixel_height);
        assert_eq!(2, panes[2].pane.pane_id());

        tab.resize_split_by(1, 1);
        let panes = tab.iter_panes();
        assert_eq!(39, panes[0].width);
        assert_eq!(12, panes[0].height);
        assert_eq!(390, panes[0].pixel_width);
        assert_eq!(300, panes[0].pixel_height);

        assert_eq!(39, panes[1].width);
        assert_eq!(11, panes[1].height);
        assert_eq!(390, panes[1].pixel_width);
        assert_eq!(275, panes[1].pixel_height);

        assert_eq!(40, panes[2].width);
        assert_eq!(24, panes[2].height);
        assert_eq!(400, panes[2].pixel_width);
        assert_eq!(600, panes[2].pixel_height);
    }

    /// Splits the pane at `index` along `direction`, the new pane `id`
    /// taking the second half.
    fn split(tab: &Tab, index: usize, direction: SplitDirection, id: PaneId) {
        let request = SplitRequest {
            direction,
            ..Default::default()
        };
        let size = tab.compute_split_size(index, request).unwrap();
        tab.split_and_insert(index, request, FakePane::new(id, size.second))
            .unwrap();
    }

    /// Each pane's id, left column, width, and the width its terminal was
    /// given, left to right.
    fn columns(tab: &Tab) -> Vec<(PaneId, usize, usize, usize)> {
        tab.iter_panes()
            .iter()
            .map(|p| {
                (
                    p.pane.pane_id(),
                    p.left,
                    p.width,
                    p.pane.get_dimensions().cols,
                )
            })
            .collect()
    }

    /// 80 columns: pane 1 (39) | pane 2 (19) | pane 3 (20), the last two in
    /// a split of their own.
    fn three_columns() -> Tab {
        let tab = Tab::new(&size());
        tab.assign_pane(&FakePane::new(1, size()));
        split(&tab, 0, SplitDirection::Horizontal, 2);
        split(&tab, 1, SplitDirection::Horizontal, 3);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 39, 39), (2, 40, 19, 19), (3, 60, 20, 20)]
        );
        tab
    }

    #[test]
    fn a_move_within_the_tab_is_checked_on_the_tab_without_the_pane_and_changes_nothing() {
        let tab = three_columns();
        let before = columns(&tab);
        let right = |cells| SplitRequest {
            direction: SplitDirection::Horizontal,
            size: SplitSize::Cells(cells),
            ..Default::default()
        };

        // Without pane 2, pane 1 keeps its 39 columns: 50 more do not fit.
        let err = tab.check_move_within(2, 1, right(50)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no room for a pane of 50 cells on the right of pane 1, which is 39x24 cells: \
             the split would leave parts of 0x24 and 50x24 cells, \
             and each needs at least 1x1 beside the divider"
        );
        assert_eq!(columns(&tab), before);

        // Without pane 2, pane 3 has 40 columns, room for 30 more; the tab is
        // still as it was, every terminal at its size.
        tab.check_move_within(2, 3, right(30)).unwrap();
        assert_eq!(columns(&tab), before);

        assert_eq!(
            tab.check_move_within(4, 3, right(10))
                .unwrap_err()
                .to_string(),
            format!("pane 4 is not in tab {}", tab.tab_id())
        );
    }

    #[test]
    fn moving_a_divider_into_a_nested_split_shrinks_the_panes_beside_it_first() {
        let tab = three_columns();
        // The root divider moves 30 columns right: pane 2, beside it, gives
        // all it can, and pane 3 the rest.
        tab.resize_split_by(0, 30);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 69, 69), (2, 70, 1, 1), (3, 72, 8, 8)]
        );
        // Moving it back gives the columns to pane 2, beside it.
        tab.resize_split_by(0, -30);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 39, 39), (2, 40, 31, 31), (3, 72, 8, 8)]
        );
    }

    #[test]
    fn a_divider_stops_where_the_panes_beyond_it_are_one_cell() {
        let tab = three_columns();
        tab.resize_split_by(0, 1000);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 76, 76), (2, 77, 1, 1), (3, 79, 1, 1)]
        );
        // Every column the divider gives back goes to pane 2, beside it.
        tab.resize_split_by(0, -1000);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 1, 1), (2, 2, 76, 76), (3, 79, 1, 1)]
        );
    }

    #[test]
    fn a_split_is_resized_by_the_pane_before_its_divider() {
        // 80 columns: [pane 1 (39) | pane 2 (40)], then pane 1 split again:
        // [[pane 1 (19) | pane 3 (19)] | pane 2 (40)].
        let tab = Tab::new(&size());
        tab.assign_pane(&FakePane::new(1, size()));
        split(&tab, 0, SplitDirection::Horizontal, 2);
        split(&tab, 0, SplitDirection::Horizontal, 3);
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 19, 19), (3, 20, 19, 19), (2, 40, 40, 40)]
        );
        // Pane 3 is before the root divider: its first part becomes 50.
        tab.resize_split(3, SplitDirection::Horizontal, 50).unwrap();
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 19, 19), (3, 20, 30, 30), (2, 51, 29, 29)]
        );
        // Pane 1 is before the inner divider.
        tab.resize_split(1, SplitDirection::Horizontal, 10).unwrap();
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 10, 10), (3, 11, 39, 39), (2, 51, 29, 29)]
        );
        assert_eq!(
            tab.resize_split(2, SplitDirection::Horizontal, 10)
                .unwrap_err()
                .to_string(),
            "there is no divider to the right of pane 2"
        );
        assert_eq!(
            tab.resize_split(1, SplitDirection::Vertical, 10)
                .unwrap_err()
                .to_string(),
            "there is no divider below pane 1"
        );
        assert_eq!(
            tab.resize_split(3, SplitDirection::Horizontal, 79)
                .unwrap_err()
                .to_string(),
            "the split with the divider to the right of pane 3 can give its first part \
             3 to 78 columns, not 79"
        );
        assert_eq!(
            columns(&tab),
            vec![(1, 0, 10, 10), (3, 11, 39, 39), (2, 51, 29, 29)]
        );
    }

    #[test]
    fn swapped_panes_trade_places_and_sizes_and_the_focus_follows_its_pane() {
        let tab = three_columns();
        let active = tab.get_active_pane().unwrap().pane_id();
        assert_eq!(active, 3);
        tab.swap_panes(1, 3).unwrap();
        assert_eq!(
            columns(&tab),
            vec![(3, 0, 39, 39), (2, 40, 19, 19), (1, 60, 20, 20)]
        );
        assert_eq!(tab.get_active_pane().unwrap().pane_id(), 3);
        assert_eq!(
            tab.swap_panes(1, 9).unwrap_err().to_string(),
            format!("pane 9 is not in tab {}", tab.tab_id())
        );
    }

    fn is_send_and_sync<T: Send + Sync>() -> bool {
        true
    }

    #[test]
    fn tab_is_send_and_sync() {
        assert!(is_send_and_sync::<Tab>());
    }

    fn size() -> TerminalSize {
        TerminalSize {
            rows: 24,
            cols: 80,
            pixel_width: 800,
            pixel_height: 600,
            dpi: 96,
        }
    }

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_variable_is_set_replaced_and_removed() {
        let tab = Tab::new(&size());
        assert_eq!(tab.get_vars(), vars(&[]));
        tab.set_var("session.id", Some("a1"));
        tab.set_var("other", Some("x"));
        assert_eq!(
            tab.get_vars(),
            vars(&[("other", "x"), ("session.id", "a1")])
        );
        tab.set_var("session.id", Some("b2"));
        assert_eq!(
            tab.get_vars(),
            vars(&[("other", "x"), ("session.id", "b2")])
        );
        tab.set_var("session.id", None);
        assert_eq!(tab.get_vars(), vars(&[("other", "x")]));
        // Removing a variable that is not there changes nothing.
        tab.set_var("session.id", None);
        assert_eq!(tab.get_vars(), vars(&[("other", "x")]));
    }

    #[test]
    fn a_title_does_not_touch_the_variables() {
        let tab = Tab::new(&size());
        tab.set_var("session.id", Some("a1"));
        tab.set_title("✳ renamed by the program in the pane");
        assert_eq!(tab.get_vars(), vars(&[("session.id", "a1")]));
    }

    #[test]
    fn a_sync_takes_the_servers_variables_as_they_are() {
        let tab = Tab::new(&size());
        tab.set_var("stale", Some("1"));
        tab.sync_vars(vars(&[("session.id", "a1")]));
        assert_eq!(tab.get_vars(), vars(&[("session.id", "a1")]));
        tab.sync_var("session.id", Some("b2"));
        tab.sync_var("gone", None);
        assert_eq!(tab.get_vars(), vars(&[("session.id", "b2")]));
    }

    #[test]
    fn set_var_reports_only_real_changes() {
        // Listeners are notified, and clients send a change on, only when it is one.
        let mut map = BTreeMap::new();
        assert!(crate::window::set_var(&mut map, "name", Some("v")));
        assert!(!crate::window::set_var(&mut map, "name", Some("v")));
        assert!(crate::window::set_var(&mut map, "name", Some("w")));
        assert!(crate::window::set_var(&mut map, "name", None));
        assert!(!crate::window::set_var(&mut map, "name", None));
        assert!(map.is_empty());
    }

    /// The tree of `tab` in short: a pane as `id:COLSxROWS` (its terminal's
    /// size), a split as `[FIRST | SECOND]` (horizontal) or `[FIRST / SECOND]`
    /// (vertical), each part prefixed with the size the split gives it.
    fn describe(tree: &Tree) -> String {
        match tree {
            Tree::Empty => "empty".to_string(),
            Tree::Leaf(pane) => {
                let dims = pane.get_dimensions();
                format!("{}:{}x{}", pane.pane_id(), dims.cols, dims.viewport_rows)
            }
            Tree::Node { data: None, .. } => "unsized".to_string(),
            Tree::Node {
                left,
                right,
                data: Some(data),
            } => format!(
                "[{}x{}={} {} {}x{}={}]",
                data.first.cols,
                data.first.rows,
                describe(left),
                match data.direction {
                    SplitDirection::Horizontal => "|",
                    SplitDirection::Vertical => "/",
                },
                data.second.cols,
                data.second.rows,
                describe(right)
            ),
        }
    }

    /// Checks that the splits of `tab` fill the tab exactly, and that each
    /// pane's terminal is the size of its place.
    fn assert_fills(tab: &Tab, what: &str) {
        fn fills(tree: &Tree, cols: usize, rows: usize) -> bool {
            match tree {
                Tree::Empty | Tree::Node { data: None, .. } => false,
                Tree::Leaf(pane) => {
                    let dims = pane.get_dimensions();
                    (dims.cols, dims.viewport_rows) == (cols, rows)
                }
                Tree::Node {
                    left,
                    right,
                    data: Some(data),
                } => {
                    let (first, second) = (&data.first, &data.second);
                    let adds_up = match data.direction {
                        SplitDirection::Horizontal => {
                            first.rows == rows
                                && second.rows == rows
                                && first.cols + 1 + second.cols == cols
                        }
                        SplitDirection::Vertical => {
                            first.cols == cols
                                && second.cols == cols
                                && first.rows + 1 + second.rows == rows
                        }
                    };
                    adds_up
                        && fills(left, first.cols, first.rows)
                        && fills(right, second.cols, second.rows)
                }
            }
        }
        let inner = tab.inner.lock();
        let tree = inner.pane.as_ref().unwrap();
        assert!(
            fills(tree, inner.size.cols, inner.size.rows),
            "{what}: the tree does not fill its {}x{} tab: {}",
            inner.size.cols,
            inner.size.rows,
            describe(tree)
        );
    }

    fn sized(cols: usize, rows: usize) -> TerminalSize {
        TerminalSize {
            rows,
            cols,
            pixel_width: cols * 10,
            pixel_height: rows * 25,
            dpi: 96,
        }
    }

    /// Splits the pane `pane` of `tab` as `request` asks, the new pane `id`.
    fn split_as(tab: &Tab, pane: PaneId, request: SplitRequest, id: PaneId) {
        let index = tab
            .iter_panes()
            .iter()
            .position(|p| p.pane.pane_id() == pane)
            .unwrap();
        let size = tab.compute_split_size(index, request).unwrap();
        let new_size = if request.target_is_second {
            size.second
        } else {
            size.first
        };
        tab.split_and_insert(index, request, FakePane::new(id, new_size))
            .unwrap();
    }

    fn request(direction: SplitDirection, target_is_second: bool, size: SplitSize) -> SplitRequest {
        SplitRequest {
            direction,
            target_is_second,
            top_level: false,
            size,
        }
    }

    #[test]
    fn a_tab_resized_shares_its_size_between_a_splits_parts_in_proportion() {
        let tab = Tab::new(&sized(80, 24));
        tab.assign_pane(&FakePane::new(0, sized(80, 24)));
        split_as(
            &tab,
            0,
            request(SplitDirection::Horizontal, true, SplitSize::Percent(45)),
            5,
        );
        let places = |tab: &Tab| {
            tab.iter_panes()
                .iter()
                .map(|p| {
                    let dims = p.pane.get_dimensions();
                    (
                        p.pane.pane_id(),
                        (p.left, p.width, p.height),
                        (dims.cols, dims.viewport_rows),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            places(&tab),
            vec![(0, (0, 43, 24), (43, 24)), (5, (44, 36, 24), (36, 24))]
        );
        // 119 columns beside the divider, shared 43:36.
        tab.resize(sized(120, 46));
        assert_eq!(
            places(&tab),
            vec![(0, (0, 65, 46), (65, 46)), (5, (66, 54, 46), (54, 46))]
        );
        tab.resize(sized(80, 24));
        assert_eq!(
            places(&tab),
            vec![(0, (0, 43, 24), (43, 24)), (5, (44, 36, 24), (36, 24))]
        );
    }

    #[test]
    fn a_tab_resized_resizes_every_pane_of_its_splits() {
        use SplitDirection::{Horizontal, Vertical};
        // Each layout: the splits made from an 80x24 tab holding pane 0, as
        // (pane split, request, new pane).
        type Splits = Vec<(PaneId, SplitRequest, PaneId)>;
        let layouts: Vec<(&str, Splits)> = vec![
            (
                "right at 45%",
                vec![(0, request(Horizontal, true, SplitSize::Percent(45)), 5)],
            ),
            (
                "left at 30 cells",
                vec![(0, request(Horizontal, false, SplitSize::Cells(30)), 5)],
            ),
            (
                "bottom at 25%",
                vec![(0, request(Vertical, true, SplitSize::Percent(25)), 5)],
            ),
            (
                "top at 5 cells",
                vec![(0, request(Vertical, false, SplitSize::Cells(5)), 5)],
            ),
            (
                "a side panel: right, its right side split down",
                vec![
                    (0, request(Horizontal, true, SplitSize::Cells(32)), 1),
                    (1, request(Vertical, true, SplitSize::Percent(50)), 2),
                ],
            ),
            (
                "three rows, the top one split again",
                vec![
                    (0, request(Vertical, true, SplitSize::Percent(50)), 1),
                    (0, request(Vertical, true, SplitSize::Percent(50)), 2),
                ],
            ),
            (
                "three columns, the left one split again",
                vec![
                    (0, request(Horizontal, true, SplitSize::Percent(50)), 1),
                    (0, request(Horizontal, true, SplitSize::Percent(50)), 2),
                ],
            ),
            (
                "a grid of four",
                vec![
                    (0, request(Horizontal, true, SplitSize::Percent(50)), 1),
                    (0, request(Vertical, true, SplitSize::Percent(50)), 2),
                    (1, request(Vertical, false, SplitSize::Cells(3)), 3),
                ],
            ),
            (
                "a column of rows beside a row of columns",
                vec![
                    (0, request(Horizontal, true, SplitSize::Percent(60)), 1),
                    (0, request(Vertical, true, SplitSize::Percent(50)), 2),
                    (2, request(Vertical, true, SplitSize::Percent(50)), 3),
                    (1, request(Horizontal, true, SplitSize::Percent(50)), 4),
                    (4, request(Horizontal, false, SplitSize::Cells(4)), 5),
                ],
            ),
        ];
        // Larger, then down to the least each layout fits in, odd sizes, and
        // back.
        let sizes = [
            (120, 46),
            (81, 25),
            (1, 1),
            (7, 3),
            (200, 60),
            (30, 7),
            (80, 24),
        ];
        for (name, splits) in layouts {
            let tab = Tab::new(&sized(80, 24));
            tab.assign_pane(&FakePane::new(0, sized(80, 24)));
            for (pane, request, id) in splits {
                split_as(&tab, pane, request, id);
            }
            assert_fills(&tab, &format!("{name}, as split"));
            let panes = tab.iter_panes().len();
            let tab = Arc::new(tab);
            for (cols, rows) in sizes {
                // A resize that never returns fails the test, rather than
                // hanging it.
                let (done, finished) = std::sync::mpsc::channel();
                let resized = Arc::clone(&tab);
                std::thread::spawn(move || {
                    resized.resize(sized(cols, rows));
                    done.send(()).ok();
                });
                finished
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap_or_else(|_| {
                        panic!("{}: the resize to {}x{} never returned", name, cols, rows)
                    });
                let (min_cols, min_rows) = tab.min_size();
                assert_eq!(
                    (tab.get_size().cols, tab.get_size().rows),
                    (cols.max(min_cols), rows.max(min_rows)),
                    "{name}: resized to {cols}x{rows}"
                );
                assert_eq!(tab.iter_panes().len(), panes, "{name}");
                assert_fills(&tab, &format!("{name}, resized to {cols}x{rows}"));
            }
        }
    }
}
