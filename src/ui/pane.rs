use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, Bounds, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, div};
use gpui::{Axis, Entity, InteractiveElement as _, prelude::*, px};

use crate::terminal::view::TerminalView;
use crate::ui::pending_pane::PendingPane;

const MIN_RATIO: f32 = 0.1;
const MAX_RATIO: f32 = 0.9;
const DIVIDER_THICKNESS: f32 = 5.;

/// The beat a pane takes to grow into a split, and the one it takes to leave.
/// One clock for both: the width is the same width being handed over, and two
/// lengths would read as the newcomer and the leaver moving at two speeds.
pub(crate) const LAYOUT_MOTION_MS: u64 = 650;

/// One critically damped spring progress for geometry and paint. No overshoot
/// in terminal geometry; response is a tuning parameter, not a deadline.
pub(crate) fn layout_progress(seconds: f32) -> f32 {
    let x = (2. * std::f32::consts::PI / 0.36) * seconds.max(0.);
    let z = 0.9_f32;
    let d = (1. - z * z).sqrt();
    (1. - (-z * x).exp() * ((d * x).cos() + z / d * (d * x).sin())).clamp(0., 1.)
}

static MOVING_SPLITS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

fn display_ratio(ratio: &Rc<Cell<f32>>, room: f32, a: f32, b: f32) -> f32 {
    if MOVING_SPLITS
        .lock()
        .unwrap()
        .contains(&(ratio.as_ptr() as usize))
    {
        ratio.get().clamp(0., 1.)
    } else {
        constrained_ratio(ratio.get(), room, a, b)
    }
}

static LAYOUT_MOTION: std::sync::Mutex<Vec<(u64, std::time::Instant, bool, f32)>> =
    std::sync::Mutex::new(Vec::new());

fn live_layout_motions(
    now: std::time::Instant,
) -> std::sync::MutexGuard<'static, Vec<(u64, std::time::Instant, bool, f32)>> {
    let mut table = LAYOUT_MOTION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.retain(|(_, started, _, _)| {
        now.saturating_duration_since(*started).as_millis() < LAYOUT_MOTION_MS as u128
    });
    table
}

/// Puts `id` on the beat: it is arriving (`leaving == false`) or leaving.
pub(crate) fn start_layout_motion(id: gpui::EntityId, leaving: bool) {
    let now = std::time::Instant::now();
    let mut table = live_layout_motions(now);
    table.retain(|(entry, _, _, _)| *entry != id.as_u64());
    table.push((id.as_u64(), now, leaving, 0.));
}

pub(crate) fn update_layout_progress(id: gpui::EntityId, progress: f32) {
    if let Some(entry) = live_layout_motions(std::time::Instant::now())
        .iter_mut()
        .find(|e| e.0 == id.as_u64())
    {
        entry.3 = progress;
    }
}

/// `Some(leaving)` while `id` is on the beat — the pane owes a repaint until
/// this answers `None` again.
pub(crate) fn layout_motion(id: gpui::EntityId) -> Option<bool> {
    let now = std::time::Instant::now();
    live_layout_motions(now)
        .iter()
        .find(|(entry, _, _, _)| *entry == id.as_u64())
        .map(|(_, _, leaving, _)| *leaving)
}

pub(crate) fn clear_layout_motion(id: gpui::EntityId) {
    live_layout_motions(std::time::Instant::now()).retain(|(entry, _, _, _)| *entry != id.as_u64());
}

fn constrained_ratio(ratio: f32, room: f32, minimum_a: f32, minimum_b: f32) -> f32 {
    let ratio = ratio.clamp(MIN_RATIO, MAX_RATIO);
    let minimum = minimum_a + minimum_b;
    if minimum == 0. {
        ratio
    } else if room <= minimum {
        minimum_a / minimum
    } else {
        ratio.clamp(minimum_a / room, 1. - minimum_b / room)
    }
}

/// How opaque a dragged (lifted) pane's terminal paints, blended toward the
/// window background. The terminal reads it through `TerminalView::dim`; kept
/// here so that field's docs can point at the real numbers instead of
/// duplicating them.
pub(crate) const LIFTED_DIM: f32 = 0.45;

#[derive(Clone)]
pub enum PaneSlot {
    Ready(Entity<TerminalView>),
    Connecting(Entity<PendingPane>),
}

/// Two slots are the same pane when they hold the same view. The payload is a
/// handle, so identity is all there is to compare — and it is what the layout
/// operations below need in order to tell "this changed nothing" from a move.
impl PartialEq for PaneSlot {
    fn eq(&self, other: &Self) -> bool {
        self.entity_id() == other.entity_id()
    }
}

impl PaneSlot {
    pub fn entity_id(&self) -> gpui::EntityId {
        match self {
            PaneSlot::Ready(v) => v.entity_id(),
            PaneSlot::Connecting(v) => v.entity_id(),
        }
    }

    pub fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            PaneSlot::Ready(v) => Some(v),
            PaneSlot::Connecting(_) => None,
        }
    }

    pub fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            PaneSlot::Ready(v) => v.read(cx).focus_handle.contains_focused(window, cx),
            PaneSlot::Connecting(v) => v.read(cx).focus_handle.contains_focused(window, cx),
        }
    }

    pub fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        match self {
            PaneSlot::Ready(v) => v.read(cx).focus_handle.clone(),
            PaneSlot::Connecting(v) => v.read(cx).focus_handle.clone(),
        }
    }
}

/// Deliberately not `Clone`: the two copies a tree can be asked for differ in
/// whether they share their splits' sizes, and that is not a difference to
/// leave to whichever one `.clone()` happens to mean. See
/// [`Pane::shallow_clone`] and [`Pane::deep_clone`].
pub enum Pane<L = PaneSlot> {
    Leaf(L),
    Split {
        axis: Axis,
        a: Box<Pane<L>>,
        b: Box<Pane<L>>,
        ratio: Rc<Cell<f32>>,
        dragging: Rc<Cell<bool>>,
    },
    Empty,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn axis(self) -> Axis {
        match self {
            Dir::Left | Dir::Right => Axis::Horizontal,
            Dir::Up | Dir::Down => Axis::Vertical,
        }
    }

    /// Whether a pane placed on this side lands in the `a` child of the split
    /// that holds it — the side the layout draws first.
    pub fn leads(self) -> bool {
        matches!(self, Dir::Left | Dir::Up)
    }

    fn grows(self) -> bool {
        matches!(self, Dir::Right | Dir::Down)
    }

    /// The direction that undoes a move this way.
    pub fn opposite(self) -> Dir {
        match self {
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
        }
    }
}

/// What a tab wants drawn around its panes this frame.
pub(crate) struct PaneChrome {
    /// Tint only the background of panes other than `current`.
    pub dim_inactive: bool,
    pub current: Option<gpui::EntityId>,
    pub reservations:
        std::collections::HashMap<gpui::EntityId, crate::ui::pane_header::Reservation>,
    /// The pane being dragged, drawn faded where it came from.
    pub lifted: Option<gpui::EntityId>,
    /// Per-pane inactive fade, sampled from the focus motion.
    pub inactive_fade: std::collections::HashMap<gpui::EntityId, f32>,
    /// Pane-local border ink; its geometry is sampled at paint time.
    pub focus_ink: std::collections::HashMap<gpui::EntityId, super::pane_focus::FocusInk>,
    /// Headers are built by the owning app, then consumed by their leaves.
    pub headers: std::collections::HashMap<gpui::EntityId, gpui::AnyElement>,
    /// Each pane's ambient side surface (the subagent strip), built by the
    /// owning app and consumed by its leaf. A split therefore draws one side
    /// per pane instead of one for the whole workspace.
    pub sides: std::collections::HashMap<gpui::EntityId, gpui::AnyElement>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

fn overlap_1d(a0: f32, alen: f32, b0: f32, blen: f32) -> f32 {
    ((a0 + alen).min(b0 + blen) - a0.max(b0)).max(0.0)
}

/// Slack for the arithmetic behind `leaf_rects`: ratios multiply out down the
/// tree, so edges that meet exactly in the layout can differ in the last bits.
const ADJACENCY_EPS: f32 = 1e-4;

/// How far `c` lies from `f` in `dir` and how much edge the two share, or
/// `None` when `c` is not on that side of `f` or only touches it at a corner.
fn adjacency(f: Rect, c: Rect, dir: Dir) -> Option<(f32, f32)> {
    let (dist, overlap) = match dir {
        Dir::Left => (f.x - (c.x + c.w), overlap_1d(f.y, f.h, c.y, c.h)),
        Dir::Right => (c.x - (f.x + f.w), overlap_1d(f.y, f.h, c.y, c.h)),
        Dir::Up => (f.y - (c.y + c.h), overlap_1d(f.x, f.w, c.x, c.w)),
        Dir::Down => (c.y - (f.y + f.h), overlap_1d(f.x, f.w, c.x, c.w)),
    };
    (dist >= -ADJACENCY_EPS && overlap > ADJACENCY_EPS).then_some((dist, overlap))
}

pub enum CloseOutcome {
    NotFound,
    Collapsed,
    RemoveSelf,
}

/// One split's live width, as something outside the tree can drive: the pane
/// tree owns the number, the app animates it while a pane arrives or leaves.
#[derive(Clone)]
pub struct SplitHandle {
    ratio: Rc<Cell<f32>>,
    dragging: Rc<Cell<bool>>,
    /// Which side of the split the pane in question lives on.
    in_a: bool,
    /// Every leaf whose width this split is moving, both sides included.
    moved: Vec<gpui::EntityId>,
}

impl SplitHandle {
    /// The width the first pane holds, as it stands right now.
    pub fn ratio(&self) -> f32 {
        self.ratio.get()
    }

    /// Writes the width. A user dragging the divider owns it from then on, so
    /// this answers `false` once they have taken hold, and the caller's
    /// animation should stop rather than fight them for the number.
    pub fn set(&self, ratio: f32) -> bool {
        if self.dragging.get() {
            return false;
        }
        self.ratio.set(ratio.clamp(0., 1.));
        true
    }

    /// Which side of the split the pane in question lives on.
    pub fn in_a(&self) -> bool {
        self.in_a
    }

    /// The width that leaves the pane in question holding none of the split.
    pub fn collapsed(&self) -> f32 {
        if self.in_a { 0. } else { 1. }
    }

    pub(crate) fn set_moving(&self, moving: bool) {
        let key = self.ratio.as_ptr() as usize;
        let mut entries = MOVING_SPLITS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.retain(|entry| *entry != key);
        if moving {
            entries.push(key);
        }
    }

    /// Holds every terminal on both sides of this split at its current grid
    /// size until the beat lands, so the split's per-frame width does not
    /// become a per-frame PTY resize.
    pub(crate) fn freeze_grids(&self) {
        crate::terminal::element::freeze_grids(&self.moved);
    }

    /// The pane arriving has nothing to reflow yet — its terminal is blank and
    /// still sizing itself — so opening freezes only the terminals handing the
    /// width over.
    pub(crate) fn freeze_neighbour_grid(&self, arriving: gpui::EntityId) {
        let neighbours: Vec<gpui::EntityId> = self
            .moved
            .iter()
            .copied()
            .filter(|id| *id != arriving)
            .collect();
        crate::terminal::element::freeze_grids(&neighbours);
    }

    /// The width the split opens from: the pane in question holding none of
    /// it, before it grows in.
    pub fn opened(&self) -> f32 {
        self.collapsed()
    }
}

impl<L: Clone> Pane<L> {
    pub fn leaf(view: L) -> Self {
        Pane::Leaf(view)
    }

    pub fn split_node(axis: Axis, ratio: f32, a: Pane<L>, b: Pane<L>) -> Self {
        Pane::Split {
            axis,
            a: Box::new(a),
            b: Box::new(b),
            ratio: Rc::new(Cell::new(ratio.clamp(MIN_RATIO, MAX_RATIO))),
            dragging: Rc::new(Cell::new(false)),
        }
    }

    pub fn collect_leaves<'a>(&'a self, out: &mut Vec<L>) {
        match self {
            Pane::Leaf(v) => out.push(v.clone()),
            Pane::Split { a, b, .. } => {
                a.collect_leaves(out);
                b.collect_leaves(out);
            }
            Pane::Empty => {}
        }
    }

    pub fn leaves(&self) -> Vec<L> {
        let mut v = Vec::new();
        self.collect_leaves(&mut v);
        v
    }

    pub fn first_leaf(&self) -> Option<L> {
        match self {
            Pane::Leaf(v) => Some(v.clone()),
            Pane::Split { a, b, .. } => a.first_leaf().or_else(|| b.first_leaf()),
            Pane::Empty => None,
        }
    }

    /// Whether zooming the leaf `pred` names would actually hide anything.
    ///
    /// The zoom that gets marked in the chrome is the one a reader cannot see
    /// for themselves: a zoom naming a pane that has since exited names no
    /// leaf here, and a zoom over the last pane standing covers nothing. Both
    /// look exactly like an unzoomed single pane, so neither earns a badge.
    pub fn zoom_hides_siblings(&self, pred: impl Fn(&L) -> bool) -> bool {
        let leaves = self.leaves();
        leaves.len() > 1 && leaves.iter().any(pred)
    }

    pub fn leaf_matching_or_first(&self, pred: impl Fn(&L) -> bool) -> Option<L> {
        self.leaves()
            .into_iter()
            .find(|l| pred(l))
            .or_else(|| self.first_leaf())
    }

    fn split_leaf_where(
        &mut self,
        is_target: &impl Fn(&L) -> bool,
        axis: Axis,
        before: bool,
        new: L,
    ) -> bool {
        match self {
            Pane::Leaf(v) => {
                if is_target(v) {
                    let old = Pane::Leaf(v.clone());
                    let new = Pane::Leaf(new);
                    let (a, b) = if before { (new, old) } else { (old, new) };
                    *self = Pane::split_node(axis, 0.5, a, b);
                    true
                } else {
                    false
                }
            }
            Pane::Split { a, b, .. } => {
                a.split_leaf_where(is_target, axis, before, new.clone())
                    || b.split_leaf_where(is_target, axis, before, new)
            }
            Pane::Empty => false,
        }
    }

    /// Puts a whole subtree where the leaf `is_target` names stands.
    ///
    /// The subtree arrives in an `Option` the walk takes it out of: a tree of
    /// live panes cannot be cloned for every branch that might hold the target,
    /// and a caller whose target was not there gets it back to put somewhere
    /// else.
    fn replace_leaf_with(
        &mut self,
        is_target: &impl Fn(&L) -> bool,
        new: &mut Option<Pane<L>>,
    ) -> bool {
        match self {
            Pane::Leaf(v) => {
                if !is_target(v) {
                    return false;
                }
                let Some(new) = new.take() else {
                    return false;
                };
                *self = new;
                true
            }
            Pane::Split { a, b, .. } => {
                a.replace_leaf_with(is_target, new) || b.replace_leaf_with(is_target, new)
            }
            Pane::Empty => false,
        }
    }

    fn replace_leaf_where(&mut self, is_target: &impl Fn(&L) -> bool, new: L) -> bool {
        match self {
            Pane::Leaf(v) => {
                if is_target(v) {
                    *v = new;
                    true
                } else {
                    false
                }
            }
            Pane::Split { a, b, .. } => {
                a.replace_leaf_where(is_target, new.clone()) || b.replace_leaf_where(is_target, new)
            }
            Pane::Empty => false,
        }
    }

    fn close_leaf_where(&mut self, is_target: &impl Fn(&L) -> bool) -> CloseOutcome {
        match self {
            Pane::Leaf(v) => {
                if is_target(v) {
                    CloseOutcome::RemoveSelf
                } else {
                    CloseOutcome::NotFound
                }
            }
            Pane::Split { .. } => {
                let a_outcome = if let Pane::Split { a, .. } = self {
                    a.close_leaf_where(is_target)
                } else {
                    unreachable!()
                };
                match a_outcome {
                    CloseOutcome::RemoveSelf => {
                        if let Pane::Split { b, .. } = std::mem::replace(self, Pane::Empty) {
                            *self = *b;
                        }
                        return CloseOutcome::Collapsed;
                    }
                    CloseOutcome::Collapsed => return CloseOutcome::Collapsed,
                    CloseOutcome::NotFound => {}
                }

                let b_outcome = if let Pane::Split { b, .. } = self {
                    b.close_leaf_where(is_target)
                } else {
                    unreachable!()
                };
                match b_outcome {
                    CloseOutcome::RemoveSelf => {
                        if let Pane::Split { a, .. } = std::mem::replace(self, Pane::Empty) {
                            *self = *a;
                        }
                        CloseOutcome::Collapsed
                    }
                    other => other,
                }
            }
            Pane::Empty => CloseOutcome::NotFound,
        }
    }

    /// Lifts a leaf out of the tree, collapsing the split that held it.
    ///
    /// Answers `None` for the last pane in the tab: there is nowhere to put it
    /// back that is not where it already is, and a tree with no leaves is not a
    /// state this type is allowed to be in.
    fn take_leaf_where(&mut self, is_target: &impl Fn(&L) -> bool) -> Option<L> {
        let taken = self.leaves().into_iter().find(|l| is_target(l))?;
        match self.close_leaf_where(is_target) {
            CloseOutcome::Collapsed => Some(taken),
            CloseOutcome::RemoveSelf | CloseOutcome::NotFound => None,
        }
    }

    /// A copy that shares its splits' sizes with the original.
    ///
    /// What the layout edits below want: they build the next shape on one of
    /// these and install it only once it is known to be a real change, and a
    /// split that survives the edit must keep the size the user dragged it to.
    fn shallow_clone(&self) -> Self {
        match self {
            Pane::Leaf(v) => Pane::Leaf(v.clone()),
            Pane::Empty => Pane::Empty,
            Pane::Split {
                axis,
                a,
                b,
                ratio,
                dragging,
            } => Pane::Split {
                axis: *axis,
                a: Box::new(a.shallow_clone()),
                b: Box::new(b.shallow_clone()),
                ratio: ratio.clone(),
                dragging: dragging.clone(),
            },
        }
    }

    /// A copy with sizes of its own, safe to try a rearrangement out on.
    ///
    /// The shared-size copy above is what an edit about to be installed wants,
    /// but not what a hover wants: resizing the tried-out tree would resize the
    /// one still on screen.
    pub fn deep_clone(&self) -> Self {
        match self {
            Pane::Leaf(v) => Pane::Leaf(v.clone()),
            Pane::Empty => Pane::Empty,
            Pane::Split {
                axis, ratio, a, b, ..
            } => Pane::split_node(*axis, ratio.get(), a.deep_clone(), b.deep_clone()),
        }
    }

    fn holds(&self, pred: &impl Fn(&L) -> bool) -> bool {
        self.leaves().iter().any(pred)
    }

    /// The node heading the run of `axis` splits that lays out the leaf `pred`
    /// names — the row it is a cell of, or the column.
    ///
    /// `None` when nothing along the way splits on that axis: the leaf is not
    /// part of a run in that direction, so there is no row to share out.
    fn run_head_mut(&mut self, axis: Axis, pred: &impl Fn(&L) -> bool) -> Option<&mut Pane<L>> {
        if !self.holds(pred) {
            return None;
        }
        if matches!(self, Pane::Split { axis: a, .. } if *a == axis) {
            return Some(self);
        }
        match self {
            Pane::Split { a, b, .. } => {
                if a.holds(pred) {
                    a.run_head_mut(axis, pred)
                } else {
                    b.run_head_mut(axis, pred)
                }
            }
            _ => None,
        }
    }

    /// What each piece of this run takes of it, in the order they are laid out.
    fn run_shares(&self, axis: Axis, of: f32, out: &mut Vec<f32>) {
        match self {
            Pane::Split {
                axis: split,
                ratio,
                a,
                b,
                ..
            } if *split == axis => {
                let r = ratio.get().clamp(MIN_RATIO, MAX_RATIO);
                a.run_shares(axis, of * r, out);
                b.run_shares(axis, of * (1. - r), out);
            }
            _ => out.push(of),
        }
    }

    /// Hands the run back its shares, in that same order, answering the total
    /// it took so each split above can be set from the two sides it holds.
    fn set_run_shares(&mut self, axis: Axis, shares: &mut impl Iterator<Item = f32>) -> f32 {
        match self {
            Pane::Split {
                axis: split,
                ratio,
                a,
                b,
                ..
            } if *split == axis => {
                let left = a.set_run_shares(axis, shares);
                let right = b.set_run_shares(axis, shares);
                let total = left + right;
                if total > 0. {
                    ratio.set((left / total).clamp(MIN_RATIO, MAX_RATIO));
                }
                total
            }
            _ => shares.next().unwrap_or(0.),
        }
    }

    /// Which piece of the run is the leaf `pred` names, when it is a piece of
    /// the run in its own right rather than something nested inside one.
    fn run_index(&self, axis: Axis, pred: &impl Fn(&L) -> bool, at: &mut usize) -> Option<usize> {
        match self {
            Pane::Split {
                axis: split, a, b, ..
            } if *split == axis => a
                .run_index(axis, pred, at)
                .or_else(|| b.run_index(axis, pred, at)),
            Pane::Leaf(v) if pred(v) => Some(*at),
            _ => {
                *at += 1;
                None
            }
        }
    }

    /// Shares a newly inserted pane into the run it joined, giving it an even
    /// piece and taking that piece off the others in proportion.
    ///
    /// This is the difference between dropping a pane against its neighbour and
    /// carving up the neighbour: three equal columns rather than one of them
    /// quartered. A pane that landed inside a run's piece instead of beside it
    /// keeps the half of its target it was given — there is no row it joined.
    fn share_out_run(&mut self, axis: Axis, is_new: &impl Fn(&L) -> bool, leads: bool) {
        let Some(head) = self.run_head_mut(axis, is_new) else {
            return;
        };
        let mut shares = Vec::new();
        head.run_shares(axis, 1., &mut shares);
        let Some(new) = head.run_index(axis, is_new, &mut 0) else {
            return;
        };
        let n = shares.len();
        // The newcomer went in beside the pane it split, on the side the drop
        // named, and the two of them are holding that pane's old piece between
        // them. Everyone else keeps what they had, less the newcomer's share.
        let split = if leads { new + 1 } else { new.wrapping_sub(1) };
        let (Some(&mine), Some(&theirs)) = (shares.get(new), shares.get(split)) else {
            return;
        };
        let keep = (n - 1) as f32 / n as f32;
        let mut want: Vec<f32> = shares.iter().map(|s| s * keep).collect();
        want[new] = 1. / n as f32;
        want[split] = (mine + theirs) * keep;
        head.set_run_shares(axis, &mut want.into_iter());
    }

    /// Whether two trees put the same panes in the same places. Ratios are not
    /// part of it: what this answers is "did the drag change anything".
    fn same_layout(&self, other: &Self) -> bool
    where
        L: PartialEq,
    {
        match (self, other) {
            (Pane::Leaf(a), Pane::Leaf(b)) => a == b,
            (
                Pane::Split {
                    axis: ax,
                    a: aa,
                    b: ab,
                    ..
                },
                Pane::Split {
                    axis: bx,
                    a: ba,
                    b: bb,
                    ..
                },
            ) => ax == bx && aa.same_layout(ba) && ab.same_layout(bb),
            (Pane::Empty, Pane::Empty) => true,
            _ => false,
        }
    }

    /// Moves one leaf to `dir` of another, splitting the destination.
    ///
    /// The source is lifted out first, so the destination is the tree as it
    /// stands *after* the collapse — dropping a pane next to its own sibling
    /// therefore lands where the eye expects rather than nesting a split that
    /// is about to disappear. A move that would redraw the same layout is
    /// refused, so an idle drag does not churn the session file.
    fn move_leaf_where(
        &mut self,
        is_src: &impl Fn(&L) -> bool,
        is_dst: &impl Fn(&L) -> bool,
        dir: Dir,
    ) -> bool
    where
        L: PartialEq,
    {
        let mut next = self.shallow_clone();
        let Some(moved) = next.take_leaf_where(is_src) else {
            return false;
        };
        if !next.split_leaf_where(is_dst, dir.axis(), dir.leads(), moved) {
            return false;
        }
        if next.same_layout(self) {
            return false;
        }
        // Only once the move is going to happen: sharing the run out writes
        // ratios that this tree's splits hold in common with the one on screen.
        next.share_out_run(dir.axis(), is_src, dir.leads());
        *self = next;
        true
    }

    /// How many bands this layout already presents along `axis` — the columns
    /// you would count across it, or the rows down it.
    ///
    /// Splits on that axis add their sides up; splits across it stack, so the
    /// count is the widest of the two rather than their sum. A 2×2 therefore
    /// answers two columns even though no single node cuts it into two.
    fn slices_along(&self, axis: Axis) -> usize {
        match self {
            Pane::Leaf(_) => 1,
            Pane::Empty => 0,
            Pane::Split {
                axis: split, a, b, ..
            } => {
                let (l, r) = (a.slices_along(axis), b.slices_along(axis));
                if *split == axis { l + r } else { l.max(r) }
            }
        }
    }

    /// Lifts a leaf out and works out the share of the tab it should take back
    /// as a band along `dir`: one more band than the layout already has, each
    /// of them the same width. A tab already cut into two columns therefore
    /// receives a third column, not a half.
    fn edge_landing(&self, is_src: &impl Fn(&L) -> bool, dir: Dir) -> Option<Pane<L>> {
        let mut rest = self.shallow_clone();
        let moved = rest.take_leaf_where(is_src)?;
        let slices = rest.slices_along(dir.axis()).max(1);
        let share = 1. / (slices + 1) as f32;
        let (a, b) = if dir.leads() {
            (Pane::Leaf(moved), rest)
        } else {
            (rest, Pane::Leaf(moved))
        };
        let ratio = if dir.leads() { share } else { 1. - share };
        Some(Pane::split_node(dir.axis(), ratio, a, b))
    }

    /// Moves one leaf against an outer edge of the whole tab, as a full-width
    /// or full-height band beside everything that is left.
    fn move_leaf_to_edge_where(&mut self, is_src: &impl Fn(&L) -> bool, dir: Dir) -> bool
    where
        L: PartialEq,
    {
        let Some(next) = self.edge_landing(is_src, dir) else {
            return false;
        };
        if next.same_layout(self) {
            return false;
        }
        *self = next;
        true
    }

    /// Drops `src` on the `dir` side of `dst`, splitting `dst` to make room —
    /// or, when that side faces a neighbour in the same row or column, joining
    /// them as an equal instead.
    pub fn move_leaf_beside(&mut self, src: &L, dst: &L, dir: Dir) -> bool
    where
        L: PartialEq,
    {
        src != dst && self.move_leaf_where(&|v| v == src, &|v| v == dst, dir)
    }

    /// Drops `src` against the `dir` edge of the tab, beside every other pane.
    pub fn move_leaf_to_edge(&mut self, src: &L, dir: Dir) -> bool
    where
        L: PartialEq,
    {
        self.move_leaf_to_edge_where(&|v| v == src, dir)
    }

    /// Lifts a leaf out of this tree, for whoever is taking it somewhere this
    /// tree cannot reach — a tab of its own, say.
    ///
    /// `None` when the tree holds nothing else: the last pane in a tab has
    /// nowhere to go that is not where it already is.
    pub fn take_leaf(&mut self, target: &L) -> Option<L>
    where
        L: PartialEq,
    {
        self.take_leaf_where(&|v| v == target)
    }

    /// Grafts a whole subtree in on the `dir` side of `dst`.
    ///
    /// The same reading as [`Self::move_leaf_beside`], with a tab's worth of
    /// panes arriving instead of one of this tab's own: the newcomer joins the
    /// run it faces as an equal where there is one, and splits `dst` where
    /// there is not. Whatever shape it brought with it it keeps.
    ///
    /// A graft with nowhere to go hands the subtree back rather than dropping
    /// it: what is being passed around is the live panes themselves, and a
    /// refusal that swallowed them would take a tab's worth of terminals down.
    ///
    /// Carried out as a one-pane move and then a swap — one of the newcomer's
    /// own panes goes in first and is traded for the whole tab once the row it
    /// joined has shared itself out. Grafting the tab straight in would have it
    /// dissolve into that row wherever the two split the same way: three panes
    /// arriving into a row of two would come out as five columns sharing a
    /// fifth each, rather than as one column of three beside the other two.
    pub fn graft_beside(&mut self, sub: Pane<L>, dst: &L, dir: Dir) -> Result<(), Pane<L>>
    where
        L: PartialEq,
    {
        let Some(anchor) = sub.first_leaf() else {
            return Err(sub);
        };
        let mut next = self.shallow_clone();
        if !next.split_leaf_where(&|v| v == dst, dir.axis(), dir.leads(), anchor.clone()) {
            return Err(sub);
        }
        next.share_out_run(dir.axis(), &|v| *v == anchor, dir.leads());
        let mut held = Some(sub);
        if !next.replace_leaf_with(&|v| *v == anchor, &mut held) {
            return Err(held.expect("the anchor this graft just planted is still here"));
        }
        *self = next;
        Ok(())
    }

    /// Grafts a whole subtree against an outer edge of the tab, beside
    /// everything already here — one more band along `dir`, sized like the
    /// bands it joins. Refused the same way as [`Self::graft_beside`].
    pub fn graft_at_edge(&mut self, sub: Pane<L>, dir: Dir) -> Result<(), Pane<L>> {
        if sub.leaves().is_empty() || matches!(self, Pane::Empty) {
            return Err(sub);
        }
        let slices = self.slices_along(dir.axis()).max(1);
        let share = 1. / (slices + 1) as f32;
        let rest = self.shallow_clone();
        let (a, b) = if dir.leads() {
            (sub, rest)
        } else {
            (rest, sub)
        };
        let ratio = if dir.leads() { share } else { 1. - share };
        *self = Pane::split_node(dir.axis(), ratio, a, b);
        Ok(())
    }

    /// Trades two panes' places, each keeping the other's size.
    pub fn swap_leaves(&mut self, a: &L, b: &L) -> bool
    where
        L: PartialEq,
    {
        a != b && self.swap_leaves_where(&|v| v == a, &|v| v == b)
    }

    fn swap_leaves_where(
        &mut self,
        is_a: &impl Fn(&L) -> bool,
        is_b: &impl Fn(&L) -> bool,
    ) -> bool {
        let leaves = self.leaves();
        let Some(i) = leaves.iter().position(is_a) else {
            return false;
        };
        let Some(j) = leaves.iter().position(is_b) else {
            return false;
        };
        self.swap_leaf_indices(i, j)
    }

    fn collect_leaves_mut<'a>(&'a mut self, out: &mut Vec<&'a mut L>) {
        match self {
            Pane::Leaf(v) => out.push(v),
            Pane::Split { a, b, .. } => {
                a.collect_leaves_mut(out);
                b.collect_leaves_mut(out);
            }
            Pane::Empty => {}
        }
    }

    pub fn swap_leaf_indices(&mut self, i: usize, j: usize) -> bool {
        if i == j {
            return false;
        }
        let mut refs: Vec<&mut L> = Vec::new();
        self.collect_leaves_mut(&mut refs);
        let (lo, hi) = (i.min(j), i.max(j));
        if hi >= refs.len() {
            return false;
        }
        let (left, right) = refs.split_at_mut(hi);
        std::mem::swap(&mut *left[lo], &mut *right[0]);
        true
    }

    pub fn leaf_rects(&self) -> Vec<(L, Rect)> {
        let mut out = Vec::new();
        self.collect_rects(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            &mut out,
        );
        out
    }

    /// Minimum space for title actions, independent of the requested split ratio.
    pub(crate) fn minimum_width(&self, left: f32, right: f32) -> f32 {
        match self {
            Pane::Empty => 0.,
            Pane::Leaf(_) => 84. + left + right,
            Pane::Split { axis, a, b, .. } => {
                if *axis == Axis::Horizontal {
                    a.minimum_width(left, 0.) + b.minimum_width(0., right) + DIVIDER_THICKNESS
                } else {
                    a.minimum_width(left, right)
                        .max(b.minimum_width(left, right))
                }
            }
        }
    }

    fn split_minimums(&self, edges: Option<(f32, f32)>) -> (f32, f32) {
        match (self, edges) {
            (
                Pane::Split {
                    axis: Axis::Horizontal,
                    a,
                    b,
                    ..
                },
                Some((left, right)),
            ) => (a.minimum_width(left, 0.), b.minimum_width(0., right)),
            _ => (0., 0.),
        }
    }

    /// Pixel layout includes the gutter and the same constraints used by rendering.
    pub(crate) fn pixel_rects(&self, area: Rect, edges: Option<(f32, f32)>) -> Vec<(L, Rect)> {
        let mut out = Vec::new();
        self.collect_pixel_rects(area, edges, &mut out);
        out
    }

    fn collect_pixel_rects(&self, area: Rect, edges: Option<(f32, f32)>, out: &mut Vec<(L, Rect)>) {
        match self {
            Pane::Empty => {}
            Pane::Leaf(v) => out.push((v.clone(), area)),
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                let r = ratio.get().clamp(MIN_RATIO, MAX_RATIO);
                if *axis == Axis::Horizontal {
                    let room = (area.w - DIVIDER_THICKNESS).max(0.);
                    let (minimum_a, minimum_b) = self.split_minimums(edges);
                    let r = display_ratio(ratio, room, minimum_a, minimum_b);
                    a.collect_pixel_rects(
                        Rect {
                            w: room * r,
                            ..area
                        },
                        edges.map(|(left, _)| (left, 0.)),
                        out,
                    );
                    b.collect_pixel_rects(
                        Rect {
                            x: area.x + room * r + DIVIDER_THICKNESS,
                            w: room * (1. - r),
                            ..area
                        },
                        edges.map(|(_, right)| (0., right)),
                        out,
                    );
                } else {
                    let room = (area.h - DIVIDER_THICKNESS).max(0.);
                    a.collect_pixel_rects(
                        Rect {
                            h: room * r,
                            ..area
                        },
                        edges,
                        out,
                    );
                    b.collect_pixel_rects(
                        Rect {
                            y: area.y + room * r + DIVIDER_THICKNESS,
                            h: room * (1. - r),
                            ..area
                        },
                        edges,
                        out,
                    );
                }
            }
        }
    }

    fn collect_rects(&self, area: Rect, out: &mut Vec<(L, Rect)>) {
        match self {
            Pane::Leaf(v) => out.push((v.clone(), area)),
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                let r = ratio.get().clamp(MIN_RATIO, MAX_RATIO);
                match axis {
                    Axis::Horizontal => {
                        let aw = area.w * r;
                        a.collect_rects(Rect { w: aw, ..area }, out);
                        b.collect_rects(
                            Rect {
                                x: area.x + aw,
                                w: area.w - aw,
                                ..area
                            },
                            out,
                        );
                    }
                    Axis::Vertical => {
                        let ah = area.h * r;
                        a.collect_rects(Rect { h: ah, ..area }, out);
                        b.collect_rects(
                            Rect {
                                y: area.y + ah,
                                h: area.h - ah,
                                ..area
                            },
                            out,
                        );
                    }
                }
            }
            Pane::Empty => {}
        }
    }

    pub fn neighbor_in_direction(&self, from: usize, dir: Dir) -> Option<usize> {
        let rects = self.leaf_rects();
        Self::ranked_neighbor(&rects, from, dir).map(|(i, _)| i)
    }

    /// The pane a move in `dir` lands on and how far off it sits: nearest wins,
    /// and the widest shared edge breaks a tie.
    fn ranked_neighbor(rects: &[(L, Rect)], from: usize, dir: Dir) -> Option<(usize, f32)> {
        let f = rects.get(from)?.1;
        const EPS: f32 = ADJACENCY_EPS;
        let mut best: Option<(usize, f32, f32)> = None;
        for (i, (_, c)) in rects.iter().enumerate() {
            if i == from {
                continue;
            }
            let Some((dist, overlap)) = adjacency(f, *c, dir) else {
                continue;
            };
            let better = match best {
                None => true,
                Some((_, bd, bo)) => dist < bd - EPS || (dist <= bd + EPS && overlap > bo + EPS),
            };
            if better {
                best = Some((i, dist, overlap));
            }
        }
        best.map(|(i, dist, _)| (i, dist))
    }

    /// Whether a move in `dir` could land on `to` without stepping over
    /// anything: `to` shares an edge with that side of `from`, and nothing in
    /// that direction sits nearer.
    ///
    /// Lying on the right side is not enough on its own. In a row of three
    /// columns the far one also sits to the right of the first with a full edge
    /// in common, and treating that as adjacent would skip the column between
    /// them.
    pub fn is_adjacent_in_direction(&self, from: usize, to: usize, dir: Dir) -> bool {
        if from == to {
            return false;
        }
        let rects = self.leaf_rects();
        let (Some((_, f)), Some((_, c))) = (rects.get(from), rects.get(to)) else {
            return false;
        };
        let Some((dist, _)) = adjacency(*f, *c, dir) else {
            return false;
        };
        Self::ranked_neighbor(&rects, from, dir)
            .is_some_and(|(_, nearest)| dist <= nearest + ADJACENCY_EPS)
    }

    /// The pane a move in `dir` lands on, preferring `back` — where the last
    /// move the other way started — as long as it is still adjacent.
    ///
    /// Among the panes actually next to `from`, geometry can only rank by
    /// shared edge, so at a T-junction (one tall pane facing a stack) the
    /// reverse move lands on the same member of the stack whichever one you
    /// left, and going back and forth drifts (#738). Preferring where you came
    /// from settles that tie the only way the user can mean it.
    ///
    /// It settles a tie and nothing more: `back` still has to be one of the
    /// nearest panes that way, so a move can never step over the pane in
    /// between, however out of date the caller's memory is.
    pub fn focus_target_in_direction(
        &self,
        from: usize,
        dir: Dir,
        back: Option<usize>,
    ) -> Option<usize> {
        back.filter(|&back| self.is_adjacent_in_direction(from, back, dir))
            .or_else(|| self.neighbor_in_direction(from, dir))
    }

    pub fn resize_focused(&self, is_focused: &impl Fn(&L) -> bool, dir: Dir, step: f32) -> bool {
        let mut path: Vec<(&Pane<L>, bool)> = Vec::new();
        if !self.focus_path(is_focused, &mut path) {
            return false;
        }
        let target_axis = dir.axis();
        for (node, went_a) in path.iter().rev() {
            if let Pane::Split { axis, ratio, .. } = node {
                if *axis == target_axis {
                    let delta = if *went_a == dir.grows() { step } else { -step };
                    let r = (ratio.get() + delta).clamp(MIN_RATIO, MAX_RATIO);
                    ratio.set(r);
                    return true;
                }
            }
        }
        false
    }

    fn focus_path<'a>(
        &'a self,
        is_focused: &impl Fn(&L) -> bool,
        path: &mut Vec<(&'a Pane<L>, bool)>,
    ) -> bool {
        match self {
            Pane::Leaf(v) => is_focused(v),
            Pane::Split { a, b, .. } => {
                path.push((self, true));
                if a.focus_path(is_focused, path) {
                    return true;
                }
                path.pop();
                path.push((self, false));
                if b.focus_path(is_focused, path) {
                    return true;
                }
                path.pop();
                false
            }
            Pane::Empty => false,
        }
    }

    /// The split whose own two children carry this leaf directly — the one
    /// whose width is shared with the pane staying behind. `holds` decides
    /// which leaf is meant.
    pub fn split_holding(&self, holds: &dyn Fn(&L) -> bool) -> Option<SplitHandle> {
        let Pane::Split {
            a,
            b,
            ratio,
            dragging,
            ..
        } = self
        else {
            return None;
        };
        let direct = |pane: &Pane<L>| match pane {
            Pane::Leaf(v) => holds(v),
            _ => false,
        };
        if direct(a) {
            return Some(SplitHandle {
                ratio: ratio.clone(),
                dragging: dragging.clone(),
                in_a: true,
                moved: Vec::new(),
            });
        }
        if direct(b) {
            return Some(SplitHandle {
                ratio: ratio.clone(),
                dragging: dragging.clone(),
                in_a: false,
                moved: Vec::new(),
            });
        }
        a.split_holding(holds).or_else(|| b.split_holding(holds))
    }
}

impl Pane<PaneSlot> {
    pub fn focused_leaf(&self, window: &Window, cx: &App) -> Option<PaneSlot> {
        match self {
            Pane::Leaf(v) => v.contains_focused(window, cx).then(|| v.clone()),
            Pane::Split { a, b, .. } => a
                .focused_leaf(window, cx)
                .or_else(|| b.focused_leaf(window, cx)),
            Pane::Empty => None,
        }
    }

    pub fn focused_or_first_slot(&self, window: &Window, cx: &App) -> Option<PaneSlot> {
        self.focused_leaf(window, cx).or_else(|| self.first_leaf())
    }

    pub fn focused_or_first(&self, window: &Window, cx: &App) -> Option<Entity<TerminalView>> {
        self.focused_or_first_slot(window, cx)
            .and_then(|slot| slot.terminal().cloned())
    }

    pub fn terminals(&self) -> Vec<Entity<TerminalView>> {
        self.leaves()
            .iter()
            .filter_map(|slot| slot.terminal().cloned())
            .collect()
    }

    /// The pane focus moves to, `back` naming the pane the last move the other
    /// way started from. A `back` that is no longer a leaf here — closed, or
    /// left behind in another tab — is simply not found; one that is still here
    /// but no longer next to `from` loses to the pane that is.
    pub fn neighbor_in_dir(
        &self,
        dir: Dir,
        back: Option<gpui::EntityId>,
        window: &Window,
        cx: &App,
    ) -> Option<PaneSlot> {
        let focused = self.focused_leaf(window, cx)?;
        let leaves = self.leaves();
        let from = leaves
            .iter()
            .position(|l| l.entity_id() == focused.entity_id())?;
        let back = back.and_then(|id| leaves.iter().position(|l| l.entity_id() == id));
        let target = self.focus_target_in_direction(from, dir, back)?;
        leaves.get(target).cloned()
    }

    pub fn resize_focused_pane(&self, dir: Dir, step: f32, window: &Window, cx: &App) -> bool {
        let Some(focused) = self.focused_leaf(window, cx) else {
            return false;
        };
        self.resize_focused(&|v| v.entity_id() == focused.entity_id(), dir, step)
    }

    pub fn focused_index(&self, window: &Window, cx: &App) -> Option<usize> {
        let focused = self.focused_leaf(window, cx)?;
        self.leaves()
            .iter()
            .position(|l| l.entity_id() == focused.entity_id())
    }

    pub fn split_leaf(
        &mut self,
        target: gpui::EntityId,
        axis: Axis,
        before: bool,
        new: PaneSlot,
    ) -> bool {
        self.split_leaf_where(&|v| v.entity_id() == target, axis, before, new)
    }

    /// The split that directly holds `target`, when there is one.
    ///
    /// A pane opening or closing hands its width over through exactly one
    /// split — the one it shares with the pane staying behind. Callers getting
    /// this back can move that width instead of snapping it.
    pub fn split_above(&self, target: gpui::EntityId) -> Option<SplitHandle> {
        let mut handle = self.split_holding(&|slot: &PaneSlot| slot.entity_id() == target)?;
        handle.moved = self.moved_leaves(target).unwrap_or_default();
        Some(handle)
    }

    /// Every leaf whose width moves when the split directly holding `target`
    /// changes — both sides, at every depth.
    fn moved_leaves(&self, target: gpui::EntityId) -> Option<Vec<gpui::EntityId>> {
        let Pane::Split { a, b, .. } = self else {
            return None;
        };
        let holds =
            |pane: &Pane<PaneSlot>| matches!(pane, Pane::Leaf(slot) if slot.entity_id() == target);
        if !holds(a) && !holds(b) {
            return a.moved_leaves(target).or_else(|| b.moved_leaves(target));
        }
        let ids = |pane: &Pane<PaneSlot>| -> Vec<gpui::EntityId> {
            pane.leaves().iter().map(|slot| slot.entity_id()).collect()
        };
        Some(ids(a).into_iter().chain(ids(b)).collect())
    }

    pub fn replace_leaf(&mut self, target: gpui::EntityId, new: PaneSlot) -> bool {
        self.replace_leaf_where(&|v| v.entity_id() == target, new)
    }

    pub fn close_focused(&mut self, window: &Window, cx: &App) -> CloseOutcome {
        self.close_leaf_where(&|v| v.contains_focused(window, cx))
    }

    pub fn close_leaf(&mut self, target: gpui::EntityId) -> CloseOutcome {
        self.close_leaf_where(&|v| v.entity_id() == target)
    }

    pub(crate) fn render(
        &self,
        chrome: &mut PaneChrome,
        width: f32,
        edges: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::AnyElement {
        match self {
            Pane::Empty => div().into_any_element(),
            Pane::Leaf(v) => {
                let id = v.entity_id();
                let focused = chrome.current == Some(id);
                let lifted = chrome.lifted == Some(id);
                let header = chrome.headers.remove(&id);
                let has_header = header.is_some();
                let inactive = chrome.inactive_fade.get(&id).copied().unwrap_or(
                    if chrome.dim_inactive && !focused {
                        1.
                    } else {
                        0.
                    },
                );
                let dim = if lifted {
                    LIFTED_DIM
                } else {
                    1. - 0.45 * inactive
                };
                let reservation = chrome.reservations.remove(&id).unwrap_or_default();
                // The pane's own panel: an overlay on the terminal, so it
                // never takes a column from the grid underneath.
                let side = chrome.sides.remove(&id);
                let pane = div()
                    .id(("terminal-pane", id.as_u64() as usize))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || format!("terminal-pane-{}", id.as_u64()).into())
                    })
                    .size_full()
                    .relative()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(crate::ui::pane_surface::backdrop(inactive, cx))
                    .when_some(header, |d, header| d.child(header))
                    .child(
                        div()
                            .when(cfg!(test), |d| d.debug_selector(|| "pane-body".into()))
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .relative()
                            .flex()
                            .flex_row()
                            .child(
                                div()
                                    .when(cfg!(test), |d| {
                                        d.debug_selector(|| "terminal-body".into())
                                    })
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .pt(px(reservation.body_top))
                                    .px(px(crate::ui::pane_header::CONTENT_INSET))
                                    .pb(px(crate::ui::pane_header::CONTENT_INSET))
                                    .when(!has_header, |d| {
                                        d.pt(px(crate::ui::pane_header::CONTENT_INSET))
                                    })
                                    .map(|d| match v {
                                        PaneSlot::Ready(t) => {
                                            t.update(cx, |v, _cx| v.set_dim(dim));
                                            d.child(t.clone())
                                        }
                                        PaneSlot::Connecting(p) => {
                                            d.when(dim < 1., |d| d.opacity(dim)).child(p.clone())
                                        }
                                    }),
                            )
                            .when_some(side, |row, side| row.child(side)),
                    )
                    .child(crate::ui::pane_surface::frame(cx))
                    .when_some(
                        chrome.focus_ink.remove(&id).filter(|ink| ink.opacity > 0.),
                        |pane, ink| pane.child(crate::ui::pane_surface::focus_ring(ink, cx)),
                    );
                match layout_motion(id) {
                    // The width is already moving underneath — the pane grows
                    // in from nothing as its share of the split opens. What is
                    // left is the light: the newcomer comes up out of the
                    // workspace colour, the leaver sinks back into it.
                    Some(leaving) => {
                        let t = live_layout_motions(std::time::Instant::now())
                            .iter()
                            .find(|e| e.0 == id.as_u64())
                            .map(|e| e.3)
                            .unwrap_or(1.);
                        // Light leads the geometry: the newcomer has caught up
                        // at two thirds of the travel, and the leaver is gone by
                        // then, so neither is seen as a half-drawn pane.
                        let q = if leaving { 1. - t } else { t };
                        pane.opacity((q * 1.45).min(1.)).into_any_element()
                    }
                    None => pane.into_any_element(),
                }
            }
            Pane::Split {
                axis,
                a,
                b,
                ratio,
                dragging,
            } => {
                let row = *axis == Axis::Horizontal;
                let (minimum_a, minimum_b) = self.split_minimums(edges);
                let room = (width - DIVIDER_THICKNESS).max(0.);
                let r = display_ratio(ratio, room, minimum_a, minimum_b);

                let container: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));

                let backing = canvas(
                    {
                        let container = container.clone();
                        move |bounds, _window, _cx| container.set(Some(bounds))
                    },
                    {
                        let container = container.clone();
                        let ratio = ratio.clone();
                        let dragging = dragging.clone();
                        move |_bounds, _state, window, _cx| {
                            window.on_mouse_event({
                                let container = container.clone();
                                let ratio = ratio.clone();
                                let dragging = dragging.clone();
                                move |ev: &MouseMoveEvent, _phase, window, _cx| {
                                    if !dragging.get() {
                                        return;
                                    }
                                    let Some(b) = container.get() else {
                                        return;
                                    };
                                    let span = if row { b.size.width } else { b.size.height };
                                    if span.as_f32() <= 0.0 {
                                        return;
                                    }
                                    let offset = if row {
                                        ev.position.x - b.origin.x
                                    } else {
                                        ev.position.y - b.origin.y
                                    };
                                    let room = (span.as_f32() - DIVIDER_THICKNESS).max(0.);
                                    if room == 0. {
                                        return;
                                    }
                                    let new_ratio =
                                        (offset.as_f32() - DIVIDER_THICKNESS / 2.) / room;
                                    ratio.set(constrained_ratio(
                                        new_ratio, room, minimum_a, minimum_b,
                                    ));
                                    window.refresh();
                                }
                            });
                            window.on_mouse_event({
                                let dragging = dragging.clone();
                                move |_ev: &MouseUpEvent, _phase, window, cx| {
                                    if dragging.get() {
                                        dragging.set(false);
                                        if let Some(app) =
                                            crate::ui::windows::WindowRegistry::app_in(cx, window)
                                        {
                                            app.update(cx, |app, cx| app.save_session(cx));
                                        }
                                        window.refresh();
                                    }
                                }
                            });
                        }
                    },
                )
                .absolute()
                .size_full();

                // The gutter stays 5px; the target
                // is the 8px the sidebar and right-panel edges already hand
                // you. The extra 1.5px a side reaches into the pane's own 8px
                // GRID_PAD_X, so it never covers a cell of terminal text.
                let overhang =
                    (crate::ui::right_panel::RESIZE_HANDLE_WIDTH - DIVIDER_THICKNESS).max(0.) / 2.;
                let grab = div()
                    .occlude()
                    .absolute()
                    .when(row, |d| {
                        d.top_0()
                            .h_full()
                            .left(px(-overhang))
                            .w(px(DIVIDER_THICKNESS + overhang * 2.))
                            .cursor_col_resize()
                    })
                    .when(!row, |d| {
                        d.left_0()
                            .w_full()
                            .top(px(-overhang))
                            .h(px(DIVIDER_THICKNESS + overhang * 2.))
                            .cursor_row_resize()
                    })
                    .on_mouse_down(MouseButton::Left, {
                        let dragging = dragging.clone();
                        move |_ev, window, _cx| {
                            dragging.set(true);
                            window.refresh();
                        }
                    });
                let divider = div()
                    .group("split-divider")
                    .bg(crate::ui::pane_surface::workspace_color(cx))
                    .flex_none()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(row, |d| d.w(px(DIVIDER_THICKNESS)).h_full())
                    .when(!row, |d| d.h(px(DIVIDER_THICKNESS)).w_full())
                    // Keep the gutter and drag target, but do not paint a
                    // visible rule between split panes.
                    .child(grab);

                div()
                    .size_full()
                    .relative()
                    .flex()
                    .when(row, |d| d.flex_row())
                    .when(!row, |d| d.flex_col())
                    .child(backing)
                    .child(
                        div()
                            .flex_grow(r)
                            .flex_shrink(1.)
                            .flex_basis(px(0.))
                            .min_w_0()
                            .min_h_0()
                            .child(a.render(
                                chrome,
                                if row { room * r } else { width },
                                if row {
                                    edges.map(|(left, _)| (left, 0.))
                                } else {
                                    edges
                                },
                                window,
                                cx,
                            )),
                    )
                    .child(divider)
                    .child(
                        div()
                            .flex_grow(1. - r)
                            .flex_shrink(1.)
                            .flex_basis(px(0.))
                            .min_w_0()
                            .min_h_0()
                            .child(b.render(
                                chrome,
                                if row { room * (1. - r) } else { width },
                                if row {
                                    edges.map(|(_, right)| (0., right))
                                } else {
                                    edges
                                },
                                window,
                                cx,
                            )),
                    )
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestPane = Pane<u32>;

    fn is(id: u32) -> impl Fn(&u32) -> bool {
        move |v| *v == id
    }

    fn assert_well_formed(pane: &TestPane) {
        match pane {
            Pane::Leaf(_) => {}
            Pane::Split { a, b, ratio, .. } => {
                let r = ratio.get();
                assert!(
                    (MIN_RATIO..=MAX_RATIO).contains(&r),
                    "split ratio {r} escaped the legal band"
                );
                assert!(!matches!(**a, Pane::Empty), "split kept an Empty `a` child");
                assert!(!matches!(**b, Pane::Empty), "split kept an Empty `b` child");
                assert_well_formed(a);
                assert_well_formed(b);
            }
            Pane::Empty => panic!("Empty node left in a live tree"),
        }
    }

    fn split(pane: &mut TestPane, target: u32, axis: Axis, new: u32) {
        assert!(
            pane.split_leaf_where(&is(target), axis, false, new),
            "split target {target} not found"
        );
    }

    #[test]
    fn split_leaf_replaces_target_with_split_keeping_original_first() {
        let mut pane = TestPane::leaf(0);
        assert!(pane.split_leaf_where(&is(0), Axis::Horizontal, false, 1));
        match &pane {
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                assert!(matches!(axis, Axis::Horizontal));
                assert_eq!(ratio.get(), 0.5);
                assert!(matches!(**a, Pane::Leaf(0)));
                assert!(matches!(**b, Pane::Leaf(1)));
            }
            _ => panic!("split_leaf should replace the leaf with a Split node"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn split_leaf_before_puts_the_new_pane_first() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(pane.split_leaf_where(&is(1), Axis::Horizontal, true, 2));
        assert_eq!(pane.leaves(), vec![0, 2, 1]);
        match &pane {
            Pane::Split { a, b, .. } => {
                assert!(matches!(**a, Pane::Leaf(0)), "sibling must not move");
                match &**b {
                    Pane::Split { a, b, .. } => {
                        assert!(matches!(**a, Pane::Leaf(2)));
                        assert!(matches!(**b, Pane::Leaf(1)));
                    }
                    _ => panic!("targeted leaf should have become a nested split"),
                }
            }
            _ => panic!("root should still be the original horizontal split"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn split_leaf_splits_only_the_matching_leaf() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);

        match &pane {
            Pane::Split { axis, a, b, .. } => {
                assert!(matches!(axis, Axis::Horizontal));
                assert!(
                    matches!(**a, Pane::Leaf(0)),
                    "untargeted leaf must stay a leaf"
                );
                match &**b {
                    Pane::Split { axis, a, b, .. } => {
                        assert!(matches!(axis, Axis::Vertical));
                        assert!(matches!(**a, Pane::Leaf(1)));
                        assert!(matches!(**b, Pane::Leaf(2)));
                    }
                    _ => panic!("targeted leaf should have become a nested split"),
                }
            }
            _ => panic!("root should still be the original horizontal split"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn spring_progress_is_bounded_and_settles() {
        assert_eq!(layout_progress(0.), 0.);
        assert!(layout_progress(0.1) > 0.45);
        assert!(layout_progress(0.36) > 0.98);
        for frame in 0..1000 {
            assert!((0. ..=1.).contains(&layout_progress(frame as f32 / 1000.)));
        }
        assert!((layout_progress(0.65) - 1.).abs() < 0.001);
    }

    #[test]
    fn animated_split_can_reach_zero_without_changing_manual_limits() {
        let pane =
            TestPane::split_node(Axis::Horizontal, 0.5, TestPane::leaf(0), TestPane::leaf(1));
        let split = pane.split_holding(&is(0)).unwrap();
        split.set_moving(true);
        assert!(split.set(split.collapsed()));
        assert_eq!(display_ratio(&split.ratio, 1000., 84., 84.), 0.);
        split.set_moving(false);
        assert_eq!(display_ratio(&split.ratio, 1000., 84., 84.), MIN_RATIO);
    }

    #[test]
    fn grid_freeze_holds_both_sides_until_cleared() {
        let a = gpui::EntityId::from(0x_5F1_u64);
        let b = gpui::EntityId::from(0x_5F2_u64);
        crate::terminal::element::freeze_grids(&[a, b]);
        assert!(crate::terminal::element::grid_frozen(a));
        assert!(crate::terminal::element::grid_frozen(b));
        assert!(!crate::terminal::element::grid_frozen(
            gpui::EntityId::from(0x_5F3_u64)
        ));
        crate::terminal::element::clear_frozen_grids();
        assert!(!crate::terminal::element::grid_frozen(a));
        assert!(!crate::terminal::element::grid_frozen(b));
    }

    #[test]
    fn split_above_finds_the_direct_parent_not_an_ancestor() {
        // Leaf 2 is nested under the root's `b`; the width it shares with 1
        // belongs to that inner split, never to the root divider between 0 and
        // [1, 2]. Returning the root here would collapse the whole window.
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        let inner = pane.split_holding(&is(2)).expect("inner split");
        assert!(!inner.in_a);
        let Pane::Split { b, .. } = &pane else {
            panic!("root should be a split");
        };
        let Pane::Split { ratio, .. } = b.as_ref() else {
            panic!("b should be the inner split");
        };
        assert!(std::rc::Rc::ptr_eq(&inner.ratio, ratio));
        assert!(pane.split_holding(&is(0)).is_some_and(|s| s.in_a));
        assert!(pane.split_holding(&is(99)).is_none());
    }

    #[test]
    fn split_leaf_reports_missing_target_without_changing_tree() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(!pane.split_leaf_where(&is(99), Axis::Vertical, false, 2));
        assert_eq!(pane.leaves(), vec![0, 1]);
        assert_well_formed(&pane);
    }

    #[test]
    fn split_node_clamps_restored_ratio_into_legal_band() {
        for (given, expected) in [
            (0.0, MIN_RATIO),
            (-1.0, MIN_RATIO),
            (1.0, MAX_RATIO),
            (7.5, MAX_RATIO),
            (0.3, 0.3),
        ] {
            let node = TestPane::split_node(Axis::Vertical, given, Pane::Leaf(1), Pane::Leaf(2));
            match &node {
                Pane::Split { ratio, .. } => assert_eq!(ratio.get(), expected),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn leaves_and_first_leaf_follow_depth_first_a_before_b_order() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        split(&mut pane, 0, Axis::Vertical, 3);
        assert_eq!(pane.leaves(), vec![0, 3, 1, 2]);
        assert_eq!(pane.first_leaf(), Some(0));
    }

    #[test]
    fn pixel_layout_and_minimum_width_preserve_gutters_and_ratios() {
        let pane = TestPane::split_node(
            Axis::Horizontal,
            0.25,
            TestPane::leaf(0),
            TestPane::split_node(Axis::Vertical, 0.5, TestPane::leaf(1), TestPane::leaf(2)),
        );
        let area = Rect {
            x: 5.,
            y: 5.,
            w: 405.,
            h: 205.,
        };
        let rects = pane.pixel_rects(area, None);
        assert_eq!(
            rects,
            vec![
                (
                    0,
                    Rect {
                        x: 5.,
                        y: 5.,
                        w: 100.,
                        h: 205.
                    }
                ),
                (
                    1,
                    Rect {
                        x: 110.,
                        y: 5.,
                        w: 300.,
                        h: 100.
                    }
                ),
                (
                    2,
                    Rect {
                        x: 110.,
                        y: 110.,
                        w: 300.,
                        h: 100.
                    }
                ),
            ]
        );
        let width = pane.minimum_width(100., 172.);
        for (leaf, rect) in pane.pixel_rects(Rect { w: width, ..area }, Some((100., 172.))) {
            let reserve = if leaf == 0 { 100. } else { 172. };
            assert!(rect.w >= 84. + reserve - 0.001);
        }
    }

    #[test]
    fn leaf_matching_or_first_prefers_the_match_then_falls_back_to_first() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        assert_eq!(pane.leaves(), vec![0, 1, 2]);

        assert_eq!(pane.leaf_matching_or_first(is(2)), Some(2));
        assert_eq!(pane.leaf_matching_or_first(is(1)), Some(1));
        assert_eq!(pane.leaf_matching_or_first(is(99)), Some(0));
        assert_eq!(TestPane::Empty.leaf_matching_or_first(is(0)), None);
    }

    #[test]
    fn a_zoom_is_only_worth_marking_while_it_covers_something() {
        let mut pane = TestPane::leaf(0);
        assert!(
            !pane.zoom_hides_siblings(is(0)),
            "zooming the only pane covers nothing"
        );

        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(pane.zoom_hides_siblings(is(0)));
        assert!(pane.zoom_hides_siblings(is(1)));
        assert!(
            !pane.zoom_hides_siblings(is(99)),
            "a zoom whose pane has exited is not a zoom"
        );
        assert!(!TestPane::Empty.zoom_hides_siblings(is(0)));
    }

    #[test]
    fn closing_the_root_leaf_defers_removal_to_the_caller() {
        let mut pane = TestPane::leaf(7);
        assert!(matches!(
            pane.close_leaf_where(&is(7)),
            CloseOutcome::RemoveSelf
        ));
        assert!(matches!(pane, Pane::Leaf(7)));
    }

    #[test]
    fn closing_first_child_promotes_second_child_to_root() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(matches!(
            pane.close_leaf_where(&is(0)),
            CloseOutcome::Collapsed
        ));
        assert!(matches!(pane, Pane::Leaf(1)));
    }

    #[test]
    fn closing_second_child_promotes_first_child_to_root() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(matches!(
            pane.close_leaf_where(&is(1)),
            CloseOutcome::Collapsed
        ));
        assert!(matches!(pane, Pane::Leaf(0)));
    }

    #[test]
    fn closing_nested_leaf_collapses_only_its_parent_split() {
        let mut pane = TestPane::split_node(
            Axis::Horizontal,
            0.3,
            Pane::Leaf(1),
            Pane::split_node(Axis::Vertical, 0.7, Pane::Leaf(2), Pane::Leaf(3)),
        );
        assert!(matches!(
            pane.close_leaf_where(&is(2)),
            CloseOutcome::Collapsed
        ));
        match &pane {
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                assert!(matches!(axis, Axis::Horizontal));
                assert_eq!(
                    ratio.get(),
                    0.3,
                    "outer split ratio must survive the collapse"
                );
                assert!(matches!(**a, Pane::Leaf(1)));
                assert!(matches!(**b, Pane::Leaf(3)));
            }
            _ => panic!("outer split must survive an inner collapse"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn closing_a_leaf_promotes_entire_sibling_subtree() {
        let mut pane = TestPane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::split_node(Axis::Vertical, 0.7, Pane::Leaf(1), Pane::Leaf(2)),
            Pane::Leaf(3),
        );
        assert!(matches!(
            pane.close_leaf_where(&is(3)),
            CloseOutcome::Collapsed
        ));
        match &pane {
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                assert!(matches!(axis, Axis::Vertical));
                assert_eq!(ratio.get(), 0.7, "promoted subtree must keep its own ratio");
                assert!(matches!(**a, Pane::Leaf(1)));
                assert!(matches!(**b, Pane::Leaf(2)));
            }
            _ => panic!("sibling subtree should have been promoted to the root"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn close_reports_not_found_and_leaves_tree_untouched() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(matches!(
            pane.close_leaf_where(&is(99)),
            CloseOutcome::NotFound
        ));
        assert_eq!(pane.leaves(), vec![0, 1]);
        assert_well_formed(&pane);
    }

    #[test]
    fn close_removes_only_first_match_in_traversal_order() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        assert!(matches!(
            pane.close_leaf_where(&|_| true),
            CloseOutcome::Collapsed
        ));
        assert_eq!(pane.leaves(), vec![1, 2]);
        assert_well_formed(&pane);
    }

    #[test]
    fn deep_split_close_sequence_preserves_invariants_and_leaf_order() {
        enum Op {
            Split(u32, Axis, u32),
            Close(u32),
        }
        use Op::*;
        let script = [
            Split(0, Axis::Horizontal, 1),
            Split(1, Axis::Vertical, 2),
            Split(0, Axis::Vertical, 3),
            Split(2, Axis::Horizontal, 4),
            Split(3, Axis::Horizontal, 5),
            Close(1),
            Close(0),
            Close(4),
            Split(2, Axis::Vertical, 6),
            Close(5),
            Close(3),
            Close(6),
        ];

        let mut pane = TestPane::leaf(0);
        let mut model = vec![0u32];
        for op in script {
            match op {
                Split(target, axis, new) => {
                    split(&mut pane, target, axis, new);
                    let at = model.iter().position(|&v| v == target).unwrap();
                    model.insert(at + 1, new);
                }
                Close(target) => {
                    assert!(
                        matches!(pane.close_leaf_where(&is(target)), CloseOutcome::Collapsed),
                        "closing {target} should collapse a split"
                    );
                    model.retain(|&v| v != target);
                }
            }
            assert_well_formed(&pane);
            assert_eq!(pane.leaves(), model, "tree leaves diverged from the model");
        }
    }

    #[test]
    fn closing_down_to_the_last_pane_hits_remove_self_boundary() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        split(&mut pane, 0, Axis::Vertical, 3);

        while pane.leaves().len() > 1 {
            let target = pane.first_leaf().unwrap();
            assert!(matches!(
                pane.close_leaf_where(&is(target)),
                CloseOutcome::Collapsed
            ));
            assert_well_formed(&pane);
        }

        let last = pane.first_leaf().unwrap();
        assert!(matches!(
            pane.close_leaf_where(&is(last)),
            CloseOutcome::RemoveSelf
        ));
        assert!(
            matches!(pane, Pane::Leaf(_)),
            "last pane is dropped by the caller, not the tree"
        );
    }

    #[test]
    fn empty_placeholder_ignores_all_operations() {
        let mut pane: TestPane = Pane::Empty;
        assert!(pane.leaves().is_empty());
        assert_eq!(pane.first_leaf(), None);
        assert!(!pane.split_leaf_where(&is(0), Axis::Horizontal, false, 1));
        assert!(matches!(
            pane.close_leaf_where(&is(0)),
            CloseOutcome::NotFound
        ));
        assert!(matches!(pane, Pane::Empty));
    }

    fn rect_of(pane: &TestPane, id: u32) -> Rect {
        pane.leaf_rects()
            .into_iter()
            .find(|(v, _)| *v == id)
            .map(|(_, r)| r)
            .unwrap()
    }

    fn assert_rect(got: Rect, want: Rect) {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(
            close(got.x, want.x)
                && close(got.y, want.y)
                && close(got.w, want.w)
                && close(got.h, want.h),
            "rect {got:?} != {want:?}"
        );
    }

    #[test]
    fn leaf_rects_tile_the_unit_square_with_nested_ratios() {
        let pane = TestPane::split_node(
            Axis::Horizontal,
            0.25,
            Pane::Leaf(0),
            TestPane::split_node(Axis::Vertical, 0.6, Pane::Leaf(1), Pane::Leaf(2)),
        );
        assert_rect(
            rect_of(&pane, 0),
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.25,
                h: 1.0,
            },
        );
        assert_rect(
            rect_of(&pane, 1),
            Rect {
                x: 0.25,
                y: 0.0,
                w: 0.75,
                h: 0.6,
            },
        );
        assert_rect(
            rect_of(&pane, 2),
            Rect {
                x: 0.25,
                y: 0.6,
                w: 0.75,
                h: 0.4,
            },
        );
        assert_eq!(
            pane.leaf_rects()
                .iter()
                .map(|(v, _)| *v)
                .collect::<Vec<_>>(),
            pane.leaves()
        );
    }

    #[test]
    fn neighbor_in_direction_finds_the_adjacent_pane() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        assert_eq!(pane.neighbor_in_direction(idx(0), Dir::Right), Some(idx(1)));
        assert_eq!(pane.neighbor_in_direction(idx(1), Dir::Left), Some(idx(0)));
        assert_eq!(pane.neighbor_in_direction(idx(0), Dir::Up), None);
        assert_eq!(pane.neighbor_in_direction(idx(1), Dir::Right), None);
    }

    #[test]
    fn neighbor_in_direction_prefers_the_largest_overlap() {
        let pane = TestPane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::Leaf(0),
            TestPane::split_node(Axis::Vertical, 0.7, Pane::Leaf(1), Pane::Leaf(2)),
        );
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        assert_eq!(pane.neighbor_in_direction(idx(0), Dir::Right), Some(idx(1)));
    }

    /// The layout from #738: one full-height pane facing a stack of two.
    fn t_junction() -> TestPane {
        TestPane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::Leaf(0),
            TestPane::split_node(Axis::Vertical, 0.5, Pane::Leaf(4), Pane::Leaf(6)),
        )
    }

    #[test]
    fn reversing_a_move_at_a_t_junction_returns_to_where_it_started() {
        let pane = t_junction();
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        assert_eq!(
            pane.focus_target_in_direction(idx(6), Dir::Left, None),
            Some(idx(0))
        );
        // Geometry alone ties on overlap here and hands back the top pane.
        assert_eq!(pane.neighbor_in_direction(idx(0), Dir::Right), Some(idx(4)));
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(6))),
            Some(idx(6))
        );
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(4))),
            Some(idx(4))
        );
    }

    #[test]
    fn a_recorded_pane_the_layout_moved_on_from_falls_back_to_geometry() {
        let pane = t_junction();
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        // Gone entirely: the caller maps a missing pane to no index at all, and
        // an index the tree no longer has must not resolve to whoever took it.
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, None),
            Some(idx(4))
        );
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(99)),
            Some(idx(4))
        );
        // Still there, but no longer reachable that way: splitting the tall
        // pane leaves its top half facing only the top of the stack.
        let mut pane = t_junction();
        split(&mut pane, 0, Axis::Vertical, 1);
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        assert!(!pane.is_adjacent_in_direction(idx(0), idx(6), Dir::Right));
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(6))),
            Some(idx(4))
        );
        // And the direction still has to match: the pane below is never the
        // answer to a move right, however recently focus came from there.
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(1))),
            Some(idx(4))
        );
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(0))),
            Some(idx(4))
        );
    }

    /// Two steps out and two back is the same walk the reverse of a single move
    /// is, and it has to end where it started for the same reason. Replays the
    /// bookkeeping `focus_pane_dir` does — each move recorded against the pane
    /// it landed on — over the layout that breaks it: three columns whose last
    /// one is a stack, so the second move back is the one geometry cannot call.
    #[test]
    fn a_walk_of_two_steps_comes_back_to_the_pane_it_started_from() {
        // 0 | 1 | (2 over 3).
        let pane = TestPane::split_node(
            Axis::Horizontal,
            1.0 / 3.0,
            Pane::Leaf(0),
            TestPane::split_node(
                Axis::Horizontal,
                0.5,
                Pane::Leaf(1),
                TestPane::split_node(Axis::Vertical, 0.5, Pane::Leaf(2), Pane::Leaf(3)),
            ),
        );
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        // Geometry alone ties on overlap out of the middle column and answers
        // with the top of the stack, whichever member the walk set off from.
        assert_eq!(pane.neighbor_in_direction(idx(1), Dir::Right), Some(idx(2)));

        let mut origin: std::collections::HashMap<(usize, Dir), usize> =
            std::collections::HashMap::new();
        let mut at = idx(3);
        for dir in [Dir::Left, Dir::Left, Dir::Right, Dir::Right] {
            let back = origin.get(&(at, dir)).copied();
            let to = pane
                .focus_target_in_direction(at, dir, back)
                .expect("a neighbour that way");
            origin.insert((to, dir.opposite()), at);
            at = to;
        }
        assert_eq!(
            at,
            idx(3),
            "the second move back must return to the bottom of the stack too"
        );
    }

    #[test]
    fn a_remembered_pane_further_off_never_steps_over_the_one_between() {
        // Three equal full-height columns, 0 | 1 | 2.
        let pane = TestPane::split_node(
            Axis::Horizontal,
            1.0 / 3.0,
            Pane::Leaf(0),
            TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(1), Pane::Leaf(2)),
        );
        let idx = |id: u32| pane.leaves().iter().position(|v| *v == id).unwrap();
        // Focus reaches 1 by moving left off 2, then leaves for 0 by a click or
        // a cycle — neither of which records anything, so the origin still
        // names 2 when the move back to the right happens from 0.
        assert!(pane.is_adjacent_in_direction(idx(1), idx(2), Dir::Right));
        assert!(!pane.is_adjacent_in_direction(idx(0), idx(2), Dir::Right));
        // 2 does lie to the right of 0 with a full edge in common; only being
        // farther off than 1 disqualifies it.
        assert!(adjacency(rect_of(&pane, 0), rect_of(&pane, 2), Dir::Right).is_some());
        assert_eq!(
            pane.focus_target_in_direction(idx(0), Dir::Right, Some(idx(2))),
            Some(idx(1)),
            "a move right must land on the next column, not skip it"
        );
    }

    #[test]
    fn resize_grows_the_focused_pane_from_either_side() {
        let build = || TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(0), Pane::Leaf(1));
        let ratio = |p: &TestPane| match p {
            Pane::Split { ratio, .. } => ratio.get(),
            _ => unreachable!(),
        };
        let p = build();
        assert!(p.resize_focused(&is(0), Dir::Right, 0.05));
        assert!((ratio(&p) - 0.55).abs() < 1e-6);
        let p = build();
        assert!(p.resize_focused(&is(1), Dir::Right, 0.05));
        assert!((ratio(&p) - 0.45).abs() < 1e-6);
        let p = build();
        assert!(p.resize_focused(&is(0), Dir::Left, 0.05));
        assert!((ratio(&p) - 0.45).abs() < 1e-6);
    }

    #[test]
    fn resize_without_a_matching_axis_is_a_noop() {
        let pane = TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(0), Pane::Leaf(1));
        assert!(!pane.resize_focused(&is(0), Dir::Up, 0.05));
        assert!(!pane.resize_focused(&is(0), Dir::Down, 0.05));
        assert!(!pane.resize_focused(&is(99), Dir::Right, 0.05));
    }

    #[test]
    fn resize_targets_the_nearest_matching_axis_ancestor() {
        let pane = TestPane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::Leaf(0),
            TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(1), Pane::Leaf(2)),
        );
        assert!(pane.resize_focused(&is(1), Dir::Right, 0.05));
        match &pane {
            Pane::Split { ratio, b, .. } => {
                assert!(
                    (ratio.get() - 0.5).abs() < 1e-6,
                    "outer split must not move"
                );
                match &**b {
                    Pane::Split { ratio, .. } => {
                        assert!(
                            (ratio.get() - 0.55).abs() < 1e-6,
                            "inner split should grow 1"
                        );
                    }
                    _ => unreachable!(),
                }
            }
            _ => unreachable!(),
        }
    }

    fn grid() -> TestPane {
        // 0 1
        // 2 3
        TestPane::split_node(
            Axis::Vertical,
            0.5,
            TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(0), Pane::Leaf(1)),
            TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(2), Pane::Leaf(3)),
        )
    }

    fn moved(pane: &mut TestPane, src: u32, dst: u32, dir: Dir) -> bool {
        pane.move_leaf_where(&is(src), &is(dst), dir)
    }

    #[test]
    fn moving_a_pane_splits_the_destination_on_the_named_side() {
        let mut pane = grid();
        assert!(moved(&mut pane, 0, 3, Dir::Down));
        assert_eq!(pane.leaves(), vec![1, 2, 3, 0]);
        match &pane {
            Pane::Split { a, b, .. } => {
                assert!(matches!(**a, Pane::Leaf(1)), "1 was promoted by the lift");
                match &**b {
                    Pane::Split { a, b, .. } => {
                        assert!(matches!(**a, Pane::Leaf(2)));
                        match &**b {
                            Pane::Split { axis, a, b, .. } => {
                                assert!(matches!(axis, Axis::Vertical));
                                assert!(matches!(**a, Pane::Leaf(3)));
                                assert!(matches!(**b, Pane::Leaf(0)), "0 landed below 3");
                            }
                            _ => panic!("3 should have become a split"),
                        }
                    }
                    _ => panic!("the right column should have survived"),
                }
            }
            _ => panic!("the root should still be a split"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn moving_a_pane_before_the_destination_puts_it_first() {
        let mut pane = grid();
        assert!(moved(&mut pane, 3, 0, Dir::Left));
        assert_eq!(pane.leaves(), vec![3, 0, 1, 2]);
        assert_well_formed(&pane);
    }

    /// A row of two over a third pane, so there is always a run to join and a
    /// pane outside it to drag in.
    fn row_over() -> TestPane {
        TestPane::split_node(
            Axis::Vertical,
            0.5,
            TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(0), Pane::Leaf(1)),
            Pane::Leaf(2),
        )
    }

    fn widths(pane: &TestPane) -> Vec<f32> {
        pane.leaf_rects()
            .iter()
            .map(|(_, r)| (r.w * 1000.).round() / 1000.)
            .collect()
    }

    #[test]
    fn joining_a_row_takes_an_equal_share_of_it_instead_of_halving_a_neighbour() {
        let mut pane = row_over();
        assert!(moved(&mut pane, 2, 0, Dir::Right));
        assert_eq!(pane.leaves(), vec![0, 2, 1]);
        assert_eq!(
            widths(&pane),
            vec![0.333, 0.333, 0.333],
            "three columns, not one of them quartered"
        );
        assert_well_formed(&pane);
    }

    #[test]
    fn joining_a_row_takes_its_share_off_the_others_in_proportion() {
        let mut pane = TestPane::split_node(
            Axis::Vertical,
            0.5,
            TestPane::split_node(Axis::Horizontal, 0.75, Pane::Leaf(0), Pane::Leaf(1)),
            Pane::Leaf(2),
        );
        assert!(moved(&mut pane, 2, 1, Dir::Right));
        assert_eq!(pane.leaves(), vec![0, 1, 2]);
        assert_eq!(
            widths(&pane),
            vec![0.5, 0.167, 0.333],
            "the newcomer takes a third; the other two stay three to one"
        );
        assert_well_formed(&pane);
    }

    #[test]
    fn a_drop_across_the_run_still_halves_the_pane_it_landed_on() {
        let mut pane = row_over();
        assert!(moved(&mut pane, 2, 0, Dir::Down));
        assert_eq!(pane.leaves(), vec![0, 2, 1]);
        assert_eq!(
            widths(&pane),
            vec![0.5, 0.5, 0.5],
            "0 and 2 share 0's column, which keeps its width"
        );
        match &pane {
            Pane::Split { a, .. } => match &**a {
                Pane::Split { axis, ratio, .. } => {
                    assert!(matches!(axis, Axis::Vertical));
                    assert_eq!(ratio.get(), 0.5, "there is no row to share out here");
                }
                _ => panic!("0 should have become a column of two"),
            },
            _ => unreachable!(),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn a_move_that_would_redraw_the_same_layout_is_refused() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(
            !moved(&mut pane, 1, 0, Dir::Right),
            "1 is already right of 0"
        );
        assert!(!moved(&mut pane, 0, 1, Dir::Left), "0 is already left of 1");
        assert_eq!(pane.leaves(), vec![0, 1]);

        assert!(
            moved(&mut pane, 1, 0, Dir::Down),
            "the same neighbours on a new axis is a real move"
        );
        assert_eq!(pane.leaves(), vec![0, 1]);
        assert!(matches!(
            &pane,
            Pane::Split {
                axis: Axis::Vertical,
                ..
            }
        ));
        assert_well_formed(&pane);
    }

    #[test]
    fn a_move_onto_a_missing_or_only_pane_changes_nothing() {
        let mut pane = TestPane::leaf(0);
        assert!(!moved(&mut pane, 0, 0, Dir::Right), "nowhere else to go");
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(!moved(&mut pane, 99, 0, Dir::Right));
        assert!(!moved(&mut pane, 0, 99, Dir::Right));
        assert_eq!(pane.leaves(), vec![0, 1]);
        assert_well_formed(&pane);
    }

    #[test]
    fn moving_to_an_edge_makes_a_band_beside_everything_else() {
        let mut pane = grid();
        assert!(pane.move_leaf_to_edge_where(&is(1), Dir::Right));
        assert_eq!(pane.leaves(), vec![0, 2, 3, 1]);
        match &pane {
            Pane::Split { axis, a, b, .. } => {
                assert!(
                    matches!(axis, Axis::Horizontal),
                    "the band sits beside the rest, not above it"
                );
                assert!(matches!(**b, Pane::Leaf(1)), "1 is the whole right band");
                assert_eq!(a.leaves(), vec![0, 2, 3]);
            }
            _ => panic!("the root should be the new split"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn a_band_takes_one_share_of_the_bands_the_axis_ends_up_with() {
        // What the band ended up taking, read off the split the landing put it
        // in — the same number the drop lands, rather than one carried out of
        // the tree alongside it for the test's benefit.
        let share = |pane: &TestPane, id: u32, dir: Dir| {
            pane.edge_landing(&is(id), dir).map(|landed| match landed {
                Pane::Split { ratio, .. } => {
                    let taken = if dir.leads() {
                        ratio.get()
                    } else {
                        1. - ratio.get()
                    };
                    (taken * 1000.).round() / 1000.
                }
                _ => panic!("an edge landing is always a split"),
            })
        };

        // Two columns receive a third column, not a half.
        let mut two = TestPane::leaf(0);
        split(&mut two, 0, Axis::Horizontal, 1);
        split(&mut two, 1, Axis::Horizontal, 2);
        assert_eq!(share(&two, 2, Dir::Right), Some(0.333));

        // A 2×2 reads as two columns even though no one node cuts it in two,
        // and lifting a pane out of it leaves those two columns standing.
        assert_eq!(grid().slices_along(Axis::Horizontal), 2);
        assert_eq!(share(&grid(), 1, Dir::Right), Some(0.333));
        assert_eq!(share(&grid(), 1, Dir::Up), Some(0.333));

        // Two rows have one column between them, so a column is a half.
        let mut rows = TestPane::leaf(0);
        split(&mut rows, 0, Axis::Vertical, 1);
        assert_eq!(share(&rows, 1, Dir::Left), Some(0.5));

        assert_eq!(
            share(&TestPane::leaf(0), 0, Dir::Left),
            None,
            "the only pane has nowhere to go, so there is no share to draw"
        );
    }

    #[test]
    fn the_band_a_move_lands_is_the_share_it_advertised() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Horizontal, 2);
        assert!(pane.move_leaf_to_edge_where(&is(2), Dir::Right));
        match &pane {
            Pane::Split { ratio, b, .. } => {
                assert!(matches!(**b, Pane::Leaf(2)));
                assert!(
                    (ratio.get() - 2. / 3.).abs() < 1e-6,
                    "the rest keeps two thirds, the new column takes one"
                );
            }
            _ => unreachable!(),
        }

        let mut leading = TestPane::leaf(0);
        split(&mut leading, 0, Axis::Horizontal, 1);
        split(&mut leading, 1, Axis::Horizontal, 2);
        assert!(leading.move_leaf_to_edge_where(&is(2), Dir::Left));
        match &leading {
            Pane::Split { ratio, a, .. } => {
                assert!(matches!(**a, Pane::Leaf(2)));
                assert!((ratio.get() - 1. / 3.).abs() < 1e-6);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn an_edge_move_that_changes_nothing_is_refused() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        assert!(!pane.move_leaf_to_edge_where(&is(1), Dir::Right));
        assert!(!pane.move_leaf_to_edge_where(&is(0), Dir::Left));
        assert!(!TestPane::leaf(7).move_leaf_to_edge_where(&is(7), Dir::Up));
        assert!(pane.move_leaf_to_edge_where(&is(1), Dir::Up));
        assert_eq!(pane.leaves(), vec![1, 0]);
        assert_well_formed(&pane);
    }

    /// A drop zone is read off the rectangles and carried out against the
    /// leaves, so the two have to be the same panes in the same order.
    #[test]
    fn leaf_rects_come_back_in_the_order_the_leaves_do() {
        let pane = TestPane::split_node(
            Axis::Horizontal,
            0.25,
            TestPane::split_node(Axis::Vertical, 0.5, Pane::Leaf(0), Pane::Leaf(1)),
            TestPane::split_node(
                Axis::Horizontal,
                0.5,
                Pane::Leaf(2),
                TestPane::split_node(Axis::Vertical, 0.5, Pane::Leaf(3), Pane::Leaf(4)),
            ),
        );
        let ordered: Vec<u32> = pane.leaf_rects().into_iter().map(|(v, _)| v).collect();
        assert_eq!(ordered, pane.leaves());
    }

    #[test]
    fn swapping_two_leaves_trades_their_places_by_identity() {
        let mut pane = grid();
        assert!(pane.swap_leaves_where(&is(0), &is(3)));
        assert_eq!(pane.leaves(), vec![3, 1, 2, 0]);
        assert!(!pane.swap_leaves_where(&is(0), &is(99)));
        assert_well_formed(&pane);
    }

    /// The tab arriving from somewhere else: two panes, side by side.
    fn newcomer() -> TestPane {
        TestPane::split_node(Axis::Horizontal, 0.5, Pane::Leaf(8), Pane::Leaf(9))
    }

    #[test]
    fn a_grafted_tab_splits_the_pane_it_landed_on() {
        let mut pane = TestPane::leaf(0);
        assert!(pane.graft_beside(newcomer(), &0, Dir::Right).is_ok());
        assert_eq!(pane.leaves(), vec![0, 8, 9]);
        match &pane {
            Pane::Split { axis, a, b, .. } => {
                assert!(matches!(axis, Axis::Horizontal));
                assert!(matches!(**a, Pane::Leaf(0)));
                assert_eq!(b.leaves(), vec![8, 9], "the tab kept its own shape");
            }
            _ => panic!("the leaf should have become a split"),
        }
        assert_eq!(widths(&pane), vec![0.5, 0.25, 0.25]);
        assert_well_formed(&pane);
    }

    #[test]
    fn a_grafted_tab_joins_a_row_as_one_of_its_columns() {
        let mut pane = row_over();
        assert!(pane.graft_beside(newcomer(), &0, Dir::Right).is_ok());
        assert_eq!(pane.leaves(), vec![0, 8, 9, 1, 2]);
        assert_eq!(
            widths(&pane),
            vec![0.333, 0.167, 0.167, 0.333, 1.0],
            "the newcomer is one column of three, split between its own two"
        );
        assert_well_formed(&pane);
    }

    #[test]
    fn a_tab_grafted_at_an_edge_is_a_band_beside_everything() {
        let mut pane = grid();
        assert!(pane.graft_at_edge(newcomer(), Dir::Right).is_ok());
        assert_eq!(pane.leaves(), vec![0, 1, 2, 3, 8, 9]);
        match &pane {
            Pane::Split {
                axis, a, b, ratio, ..
            } => {
                assert!(matches!(axis, Axis::Horizontal));
                assert_eq!(a.leaves(), vec![0, 1, 2, 3]);
                assert_eq!(b.leaves(), vec![8, 9]);
                assert!(
                    (ratio.get() - 2. / 3.).abs() < 1e-6,
                    "two columns receive a third, not a half"
                );
            }
            _ => panic!("an edge graft is always a split at the root"),
        }
        assert_well_formed(&pane);
    }

    #[test]
    fn a_graft_with_nowhere_to_go_hands_the_panes_back() {
        let mut pane = TestPane::leaf(0);
        let refused = pane
            .graft_beside(newcomer(), &99, Dir::Right)
            .expect_err("there is no pane 99 to land beside");
        assert_eq!(refused.leaves(), vec![8, 9], "the tab came back intact");
        assert_eq!(pane.leaves(), vec![0]);

        let empty = pane
            .graft_beside(Pane::Empty, &0, Dir::Right)
            .expect_err("an empty tab has nothing to graft");
        assert!(matches!(empty, Pane::Empty));
        assert_eq!(pane.leaves(), vec![0]);
        assert_well_formed(&pane);
    }

    #[test]
    fn swap_leaf_indices_trades_payloads_in_place() {
        let mut pane = TestPane::leaf(0);
        split(&mut pane, 0, Axis::Horizontal, 1);
        split(&mut pane, 1, Axis::Vertical, 2);
        split(&mut pane, 0, Axis::Vertical, 3);
        assert_eq!(pane.leaves(), vec![0, 3, 1, 2]);
        assert!(pane.swap_leaf_indices(0, 2));
        assert_eq!(pane.leaves(), vec![1, 3, 0, 2]);
        assert_well_formed(&pane);
        assert!(!pane.swap_leaf_indices(1, 1));
        assert!(!pane.swap_leaf_indices(0, 99));
        assert_eq!(pane.leaves(), vec![1, 3, 0, 2]);
    }
}
