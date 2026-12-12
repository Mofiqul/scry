//! Tabs and panes (spec 9.8): a project has tabs (shown in the title bar), each a tree of splits
//! whose leaves are panes, each pane showing one item. [`Layout`] is the tree as plain data (ids
//! and ratios), so splitting, closing and moving focus between panes are tested without a UI; the
//! panes themselves ([`Group`]s) live in the project.

use gpui::{Entity, Task};
use scry_core::Change;

use crate::diff_view::DiffView;
use crate::editor_area::Tabs;
use crate::file_editor::FileEditor;
use crate::terminal::TerminalView;

/// What a pane shows (spec 9.1).
pub enum EditorItem {
    /// A terminal (Article 12).
    Terminal(Entity<TerminalView>),
    File(Entity<FileEditor>),
    /// Diff tabs in a group share its diff view; activating one loads its change.
    Diff(Change),
    /// A file's change in a commit (from the Graph): read-only, shown in the same diff view.
    Commit { commit: String, change: Change },
}

pub type GroupId = u64;

/// One pane: its item, and the diff view it shows a diff in.
pub struct Group {
    pub id: GroupId,
    /// The pane's item: at most one tab (`Tabs` keeps its key and preview state).
    pub tabs: Tabs<EditorItem>,
    pub diff_view: Entity<DiffView>,
    /// The change the diff view shows (a diff tab is active), reloaded by refreshes.
    pub selected: Option<Change>,
    pub diff_task: Option<Task<()>>,
}

impl Group {
    /// The item the pane shows.
    pub fn item(&self) -> Option<&EditorItem> {
        self.tabs.active_tab().map(|t| &t.item)
    }
}

/// One tab of a project (spec 9.8): its split tree of panes, the focused pane, and the last pane
/// that showed a file or diff (where the next one opens).
pub struct Space {
    /// Stable across moves and restarts of the drawing, for animations (spec 4.9).
    pub id: u64,
    pub layout: Layout,
    pub active: GroupId,
    pub last_editor: Option<GroupId>,
    /// Panes floating above the splits (spec 9.8).
    pub floating: Vec<Floating>,
    /// The split pane filling the tab, while zoomed ("full").
    pub zoomed: Option<GroupId>,
}

impl Space {
    pub fn new(id: u64, pane: GroupId) -> Self {
        Self { id, layout: Layout::Group(pane), active: pane, last_editor: None, floating: Vec::new(), zoomed: None }
    }

    /// Whether pane `id` is in this tab, split or floating.
    pub fn contains(&self, id: GroupId) -> bool {
        self.layout.groups().contains(&id) || self.floating.iter().any(|f| f.id == id)
    }

    /// The split panes then the floating ones.
    pub fn panes(&self) -> Vec<GroupId> {
        let mut panes = self.layout.groups();
        panes.extend(self.floating.iter().map(|f| f.id));
        panes
    }
}

/// A floating pane and its place, as fractions of the tab's area (spec 9.8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Floating {
    pub id: GroupId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A floating pane's least size, as a fraction of the area each way.
pub const MIN_FLOAT: f32 = 0.2;

impl Floating {
    /// A new float, 60 % each way, centred and nudged 4 % for each float already there.
    pub fn new(id: GroupId, others: usize) -> Self {
        let nudge = 0.04 * (others % 5) as f32;
        Self { id, x: 0.2 + nudge, y: 0.2 + nudge, w: 0.6, h: 0.6 }
    }

    /// Moved by a fraction of the area, kept inside it.
    pub fn moved(self, dx: f32, dy: f32) -> Self {
        Self { x: (self.x + dx).clamp(0.0, 1.0 - self.w), y: (self.y + dy).clamp(0.0, 1.0 - self.h), ..self }
    }

    /// Resized from its bottom-right corner, kept inside the area and at least [`MIN_FLOAT`].
    pub fn resized(self, dw: f32, dh: f32) -> Self {
        self.resized_by(Edges { right: true, bottom: true, ..Edges::default() }, dw, dh)
    }

    /// Resized by dragging `edges` (a corner is two), kept inside the area and at least
    /// [`MIN_FLOAT`] each way; the opposite edges stay put.
    pub fn resized_by(self, edges: Edges, dx: f32, dy: f32) -> Self {
        let (mut left, mut top, mut right, mut bottom) = (self.x, self.y, self.x + self.w, self.y + self.h);
        if edges.left {
            left = (left + dx).clamp(0.0, right - MIN_FLOAT);
        }
        if edges.right {
            right = (right + dx).clamp(left + MIN_FLOAT, 1.0);
        }
        if edges.top {
            top = (top + dy).clamp(0.0, bottom - MIN_FLOAT);
        }
        if edges.bottom {
            bottom = (bottom + dy).clamp(top + MIN_FLOAT, 1.0);
        }
        Self { x: left, y: top, w: right - left, h: bottom - top, ..self }
    }
}

/// Which edges of a floating pane are dragged (a corner is two of them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

/// Side by side (a row) or one above the other (a column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Row,
    Column,
}

/// Where to move focus from a group (⌘K ⌘←, vim `⌃w h`…).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Where a pane dragged over another lands (spec 9.8): beside it, or in its place (a swap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropZone {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

impl DropZone {
    /// The zone at a point given as fractions (0–1) of the pane's width and height: the nearest
    /// edge within its outer quarter, else the middle.
    pub fn at(x: f32, y: f32) -> Self {
        let edges = [(x, DropZone::Left), (1.0 - x, DropZone::Right), (y, DropZone::Top), (1.0 - y, DropZone::Bottom)];
        let (distance, zone) = edges.into_iter().fold((f32::INFINITY, DropZone::Center), |best, e| if e.0 < best.0 { e } else { best });
        if distance < 0.25 { zone } else { DropZone::Center }
    }

    /// The split a side drop makes: its axis, and whether the pane goes first.
    pub fn split(self) -> Option<(Axis, bool)> {
        match self {
            DropZone::Center => None,
            DropZone::Left => Some((Axis::Row, true)),
            DropZone::Right => Some((Axis::Row, false)),
            DropZone::Top => Some((Axis::Column, true)),
            DropZone::Bottom => Some((Axis::Column, false)),
        }
    }
}

/// The least share a group keeps when a sash is dragged (spec 9.6's 15%).
pub const MIN_RATIO: f32 = 0.15;

#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    Group(GroupId),
    /// Children side by side (`Row`) or stacked (`Column`), each with its share (summing to 1).
    Split { axis: Axis, children: Vec<Layout>, ratios: Vec<f32> },
}

/// A group's place in the unit square, for moving focus between groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Layout {
    /// Every group, in reading order (left to right, top to bottom).
    pub fn groups(&self) -> Vec<GroupId> {
        match self {
            Layout::Group(id) => vec![*id],
            Layout::Split { children, .. } => children.iter().flat_map(Layout::groups).collect(),
        }
    }

    /// The axis of the split directly holding group `id` (the one it shares with its neighbours).
    pub fn parent_axis(&self, id: GroupId) -> Option<Axis> {
        let Layout::Split { axis, children, .. } = self else { return None };
        if children.contains(&Layout::Group(id)) {
            return Some(*axis);
        }
        children.iter().find_map(|c| c.parent_axis(id))
    }

    /// Splits `target` along `axis`, putting `new` after it, sharing `target`'s space evenly. A
    /// split in the same direction as its parent joins the parent instead of nesting.
    pub fn split(&mut self, target: GroupId, axis: Axis, new: GroupId) -> bool {
        self.split_side(target, axis, new, false)
    }

    /// Like [`split`](Self::split), with `new` before `target` (left / above) when `before`.
    pub fn split_side(&mut self, target: GroupId, axis: Axis, new: GroupId, before: bool) -> bool {
        match self {
            Layout::Group(id) if *id == target => {
                let pair = if before { [new, target] } else { [target, new] };
                *self = Layout::Split { axis, children: pair.map(Layout::Group).to_vec(), ratios: vec![0.5, 0.5] };
                true
            }
            Layout::Group(_) => false,
            Layout::Split { axis: own, children, ratios } => {
                if *own == axis
                    && let Some(i) = children.iter().position(|c| *c == Layout::Group(target))
                {
                    let half = ratios[i] / 2.0;
                    ratios[i] = half;
                    let at = if before { i } else { i + 1 };
                    ratios.insert(at, half);
                    children.insert(at, Layout::Group(new));
                    return true;
                }
                children.iter_mut().any(|c| c.split_side(target, axis, new, before))
            }
        }
    }

    /// Puts group `new` where group `old` is. `false` when `old` isn't in the tree.
    pub fn replace(&mut self, old: GroupId, new: GroupId) -> bool {
        match self {
            Layout::Group(id) if *id == old => {
                *id = new;
                true
            }
            Layout::Group(_) => false,
            Layout::Split { children, .. } => children.iter_mut().any(|c| c.replace(old, new)),
        }
    }

    /// Swaps two groups of the tree.
    pub fn swap(&mut self, a: GroupId, b: GroupId) {
        const PARKED: GroupId = GroupId::MAX;
        if self.replace(a, PARKED) {
            self.replace(b, a);
            self.replace(PARKED, b);
        }
    }

    /// Removes a group; its space goes to its neighbours, and a split left with one child is
    /// replaced by it. `false` when it's the last group (which stays).
    pub fn remove(&mut self, id: GroupId) -> bool {
        let Layout::Split { children, ratios, .. } = self else { return false };
        if let Some(i) = children.iter().position(|c| *c == Layout::Group(id)) {
            let freed = ratios.remove(i);
            children.remove(i);
            let total: f32 = ratios.iter().sum();
            for r in ratios.iter_mut() {
                *r += freed * *r / total.max(f32::EPSILON);
            }
        } else if !children.iter_mut().any(|c| c.remove(id)) {
            return false;
        }
        if children.len() == 1 {
            *self = children.remove(0);
        }
        true
    }

    /// The split at `path` (child indices from the root), if there is one.
    pub fn split_at_mut(&mut self, path: &[usize]) -> Option<(&mut Axis, &mut Vec<f32>)> {
        match self {
            Layout::Group(_) => None,
            Layout::Split { axis, children, ratios } => match path.split_first() {
                None => Some((axis, ratios)),
                Some((&i, rest)) => children.get_mut(i)?.split_at_mut(rest),
            },
        }
    }

    /// Moves the sash between children `index` and `index + 1` of the split at `path` to
    /// `fraction` of that split's size (0–1), each side keeping at least [`MIN_RATIO`] of it.
    pub fn drag_sash(&mut self, path: &[usize], index: usize, fraction: f32) {
        let Some((_, ratios)) = self.split_at_mut(path) else { return };
        if index + 1 >= ratios.len() {
            return;
        }
        let before: f32 = ratios[..index].iter().sum();
        let pair = ratios[index] + ratios[index + 1];
        let low = before + MIN_RATIO.min(pair / 2.0);
        let high = before + pair - MIN_RATIO.min(pair / 2.0);
        let at = fraction.clamp(low, high);
        ratios[index] = at - before;
        ratios[index + 1] = pair - ratios[index];
    }

    /// Evens out the split at `path` (double-clicking a sash).
    pub fn even_out(&mut self, path: &[usize]) {
        if let Some((_, ratios)) = self.split_at_mut(path) {
            let n = ratios.len() as f32;
            ratios.iter_mut().for_each(|r| *r = 1.0 / n);
        }
    }

    /// Each group's rectangle within the unit square.
    pub fn rects(&self) -> Vec<(GroupId, Rect)> {
        let mut out = Vec::new();
        self.collect_rects(Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, &mut out);
        out
    }

    fn collect_rects(&self, rect: Rect, out: &mut Vec<(GroupId, Rect)>) {
        match self {
            Layout::Group(id) => out.push((*id, rect)),
            Layout::Split { axis, children, ratios } => {
                let mut offset = 0.0;
                for (child, ratio) in children.iter().zip(ratios) {
                    let part = match axis {
                        Axis::Row => Rect { x: rect.x + offset * rect.w, y: rect.y, w: ratio * rect.w, h: rect.h },
                        Axis::Column => Rect { x: rect.x, y: rect.y + offset * rect.h, w: rect.w, h: ratio * rect.h },
                    };
                    child.collect_rects(part, out);
                    offset += ratio;
                }
            }
        }
    }

    /// The group next to `from` in `direction`: of the groups that touch its edge on that side
    /// and overlap it across, the one overlapping most.
    pub fn neighbor(&self, from: GroupId, direction: Direction) -> Option<GroupId> {
        const EPS: f32 = 1e-4;
        let rects = self.rects();
        let (_, a) = *rects.iter().find(|(id, _)| *id == from)?;
        let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| (a1.min(b1) - a0.max(b0)).max(0.0);
        rects
            .iter()
            .filter(|(id, _)| *id != from)
            .filter_map(|&(id, b)| {
                let (touches, shared) = match direction {
                    Direction::Left => ((b.x + b.w - a.x).abs() < EPS, overlap(a.y, a.y + a.h, b.y, b.y + b.h)),
                    Direction::Right => ((a.x + a.w - b.x).abs() < EPS, overlap(a.y, a.y + a.h, b.y, b.y + b.h)),
                    Direction::Up => ((b.y + b.h - a.y).abs() < EPS, overlap(a.x, a.x + a.w, b.x, b.x + b.w)),
                    Direction::Down => ((a.y + a.h - b.y).abs() < EPS, overlap(a.x, a.x + a.w, b.x, b.x + b.w)),
                };
                (touches && shared > EPS).then_some((id, shared))
            })
            // The most overlap; on a tie, the first in reading order.
            .min_by(|x, y| y.1.total_cmp(&x.1))
            .map(|(id, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_stay_inside_the_area() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
        let float = Floating::new(1, 0);
        assert!(near(float.x, 0.2) && near(float.w, 0.6));
        assert!(near(Floating::new(1, 2).x, 0.28), "nudged per float already there");
        let moved = float.moved(0.5, -0.5);
        assert!(near(moved.x, 0.4) && near(moved.y, 0.0), "kept inside: {moved:?}");
        let small = float.resized(-1.0, 0.1);
        assert!(near(small.w, MIN_FLOAT) && near(small.h, 0.7), "{small:?}");
        assert!(near(float.resized(1.0, 1.0).w, 0.8), "up to the area's edge");
        // The left edge: moves x, keeps the right edge.
        let left = float.resized_by(Edges { left: true, ..Edges::default() }, -0.1, 0.0);
        assert!(near(left.x, 0.1) && near(left.x + left.w, 0.8), "{left:?}");
        // The top-left corner can't pass the minimum size.
        let corner = float.resized_by(Edges { left: true, top: true, ..Edges::default() }, 1.0, 1.0);
        assert!(near(corner.w, MIN_FLOAT) && near(corner.x + corner.w, 0.8) && near(corner.h, MIN_FLOAT), "{corner:?}");
    }

    #[test]
    fn parent_axis_is_the_split_holding_the_group() {
        let mut layout = Layout::Group(1);
        assert_eq!(layout.parent_axis(1), None, "alone");
        layout.split(1, Axis::Row, 2);
        layout.split(2, Axis::Column, 3);
        assert_eq!((layout.parent_axis(1), layout.parent_axis(3)), (Some(Axis::Row), Some(Axis::Column)));
    }

    #[test]
    fn drops_split_beside_or_swap() {
        let mut layout = Layout::Group(1);
        assert!(layout.split_side(1, Axis::Row, 2, true));
        assert_eq!(layout.groups(), [2, 1], "before: to the left");
        layout.split_side(1, Axis::Column, 3, true);
        assert_eq!(layout.groups(), [2, 3, 1], "above, nested");
        layout.swap(2, 1);
        assert_eq!(layout.groups(), [1, 3, 2]);
        assert!(!layout.replace(9, 4));

        assert_eq!(DropZone::at(0.5, 0.5), DropZone::Center);
        assert_eq!(DropZone::at(0.1, 0.5), DropZone::Left);
        assert_eq!(DropZone::at(0.9, 0.4), DropZone::Right);
        assert_eq!(DropZone::at(0.5, 0.05), DropZone::Top);
        assert_eq!(DropZone::at(0.3, 0.95), DropZone::Bottom);
        assert_eq!(DropZone::at(0.05, 0.1), DropZone::Left, "the nearest edge wins");
    }

    #[test]
    fn splits_nest_and_join() {
        let mut layout = Layout::Group(1);
        assert!(layout.split(1, Axis::Row, 2));
        // Splitting right again joins the row rather than nesting.
        assert!(layout.split(2, Axis::Row, 3));
        assert_eq!(layout, Layout::Split { axis: Axis::Row, children: vec![Layout::Group(1), Layout::Group(2), Layout::Group(3)], ratios: vec![0.5, 0.25, 0.25] });
        // Splitting down nests a column.
        assert!(layout.split(2, Axis::Column, 4));
        assert_eq!(layout.groups(), [1, 2, 4, 3]);
        assert!(!layout.split(9, Axis::Row, 5), "no such group");
    }

    #[test]
    fn removing_gives_the_space_back_and_collapses() {
        let mut layout = Layout::Group(1);
        layout.split(1, Axis::Row, 2);
        layout.split(2, Axis::Column, 3);
        assert!(layout.remove(3));
        assert_eq!(layout, Layout::Split { axis: Axis::Row, children: vec![Layout::Group(1), Layout::Group(2)], ratios: vec![0.5, 0.5] });
        assert!(layout.remove(1));
        assert_eq!(layout, Layout::Group(2));
        assert!(!layout.remove(2), "the last group stays");

        let mut three = Layout::Group(1);
        three.split(1, Axis::Row, 2);
        three.split(2, Axis::Row, 3); // 0.5, 0.25, 0.25
        three.remove(1);
        let Layout::Split { ratios, .. } = &three else { panic!() };
        assert!((ratios[0] - 0.5).abs() < 1e-6 && (ratios[1] - 0.5).abs() < 1e-6, "{ratios:?}");
    }

    #[test]
    fn sashes_keep_each_side_a_minimum() {
        let mut layout = Layout::Group(1);
        layout.split(1, Axis::Row, 2);
        layout.drag_sash(&[], 0, 0.3);
        assert_eq!(layout.split_at_mut(&[]).unwrap().1.clone(), vec![0.3, 0.7]);
        layout.drag_sash(&[], 0, 0.01);
        assert_eq!(layout.split_at_mut(&[]).unwrap().1.clone(), vec![MIN_RATIO, 1.0 - MIN_RATIO]);
        layout.drag_sash(&[], 0, 0.99);
        assert!((layout.split_at_mut(&[]).unwrap().1[1] - MIN_RATIO).abs() < 1e-6);
        layout.even_out(&[]);
        assert_eq!(layout.split_at_mut(&[]).unwrap().1.clone(), vec![0.5, 0.5]);
    }

    #[test]
    fn focus_moves_to_the_adjacent_group() {
        // [1 | [2 / 3]]
        let mut layout = Layout::Group(1);
        layout.split(1, Axis::Row, 2);
        layout.split(2, Axis::Column, 3);
        assert_eq!(layout.neighbor(1, Direction::Right), Some(2));
        assert_eq!(layout.neighbor(2, Direction::Down), Some(3));
        assert_eq!(layout.neighbor(3, Direction::Up), Some(2));
        assert_eq!(layout.neighbor(3, Direction::Left), Some(1));
        assert_eq!(layout.neighbor(1, Direction::Left), None);
        assert_eq!(layout.neighbor(1, Direction::Up), None);
    }
}
