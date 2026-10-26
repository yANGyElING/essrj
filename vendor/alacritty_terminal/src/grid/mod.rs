//! A specialized 2D grid implementation optimized for use in a terminal.

use std::cmp::{max, min};
use std::ops::{Bound, Deref, Index, IndexMut, Range, RangeBounds};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::index::{Column, Line, Point};
use crate::term::cell::{Flags, ResetDiscriminant};
use crate::vte::ansi::{CharsetIndex, StandardCharset};

#[cfg(test)]
mod cow_tests;
mod identity;
#[cfg(test)]
mod publication_tests;
pub mod resize;
mod row;
mod storage;
#[cfg(test)]
mod tests;

use self::identity::Identity;
pub use self::row::Row;
use self::storage::Storage;

pub trait GridCell: Sized {
    /// Check if the cell contains any content.
    fn is_empty(&self) -> bool;

    /// Whether the cell carries content beyond what `is_empty` sees —
    /// rarely-set extras like hyperlinks, underline colors or zerowidth
    /// characters on an otherwise blank cell. Trims must treat such cells
    /// as occupied or they silently drop link/underline targets.
    fn has_extras(&self) -> bool {
        false
    }

    /// Perform an opinionated cell reset based on a template cell.
    fn reset(&mut self, template: &Self);

    fn flags(&self) -> &Flags;
    fn flags_mut(&mut self) -> &mut Flags;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Cursor<T> {
    /// The location of this cursor.
    pub point: Point,

    /// Template cell when using this cursor.
    pub template: T,

    /// Currently configured graphic character sets.
    pub charsets: Charsets,

    /// Tracks if the next call to input will need to first handle wrapping.
    ///
    /// This is true after the last column is set with the input function. Any function that
    /// implicitly sets the line or column needs to set this to false to avoid wrapping twice.
    ///
    /// Tracking `input_needs_wrap` makes it possible to not store a cursor position that exceeds
    /// the number of columns, which would lead to index out of bounds when interacting with arrays
    /// without sanitization.
    pub input_needs_wrap: bool,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct Charsets([StandardCharset; 4]);

impl Index<CharsetIndex> for Charsets {
    type Output = StandardCharset;

    fn index(&self, index: CharsetIndex) -> &StandardCharset {
        &self.0[index as usize]
    }
}

impl IndexMut<CharsetIndex> for Charsets {
    fn index_mut(&mut self, index: CharsetIndex) -> &mut StandardCharset {
        &mut self.0[index as usize]
    }
}

#[derive(Debug, Copy, Clone)]
pub enum Scroll {
    Delta(i32),
    PageUp,
    PageDown,
    Top,
    Bottom,
}

/// Runtime-only metadata for publishing an immutable grid incrementally.
///
/// If `grid_id`, `topology_epoch`, or `history_revision` changes, rebuild history.
/// Otherwise the difference in `history_scrolls` describes rows appended at its
/// bottom (including rows subsequently evicted). Read this stamp and rows under
/// the same exclusive terminal guard. Visible rows still need identity/revision
/// checks on each publication; this stamp is not a visible-content revision.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct GridPublicationStamp {
    /// Live screen identity, preserved by main/alternate screen swaps.
    pub grid_id: u64,
    /// Geometry/history changes not representable as append plus oldest eviction.
    pub topology_epoch: u64,
    /// Cumulative top-origin upward scroll positions, even when history is full.
    pub history_scrolls: u64,
    /// Conservative invalidation of existing history content or ordering.
    pub history_revision: u64,
}

/// Grid based terminal content storage.
///
/// ```notrust
/// ┌─────────────────────────┐  <-- max_scroll_limit + lines
/// │                         │
/// │      UNINITIALIZED      │
/// │                         │
/// ├─────────────────────────┤  <-- self.raw.inner.len()
/// │                         │
/// │      RESIZE BUFFER      │
/// │                         │
/// ├─────────────────────────┤  <-- self.history_size() + lines
/// │                         │
/// │     SCROLLUP REGION     │
/// │                         │
/// ├─────────────────────────┤v lines
/// │                         │|
/// │     VISIBLE  REGION     │|
/// │                         │|
/// ├─────────────────────────┤^ <-- display_offset
/// │                         │
/// │    SCROLLDOWN REGION    │
/// │                         │
/// └─────────────────────────┘  <-- zero
///                           ^
///                        columns
/// ```
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Grid<T> {
    /// Current cursor for writing data.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub cursor: Cursor<T>,

    /// Last saved cursor.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub saved_cursor: Cursor<T>,

    /// Lines in the grid. Each row holds a list of cells corresponding to the
    /// columns in that row.
    raw: Storage<T>,

    /// Number of columns.
    columns: usize,

    /// Number of visible lines.
    lines: usize,

    /// Offset of displayed area.
    ///
    /// If the displayed region isn't at the bottom of the screen, it stays
    /// stationary while more text is emitted. The scrolling implementation
    /// updates this offset accordingly.
    display_offset: usize,

    /// Maximum number of lines in history.
    max_scroll_limit: usize,

    #[cfg_attr(feature = "serde", serde(skip))]
    identity: Identity,
    #[cfg_attr(feature = "serde", serde(skip))]
    topology_epoch: u64,
    #[cfg_attr(feature = "serde", serde(skip))]
    history_scroll_count: u64,
    #[cfg_attr(feature = "serde", serde(skip))]
    dirty_history_revision: u64,
    /// Width the two-phase reflow is converging history to, with the number
    /// of history rows (counted from the newest) already visited. `None`
    /// means history is at [`Self::columns`] — there is nothing to converge.
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_columns: Option<usize>,
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_progress: usize,
    /// VESTIGIAL slice-state fields from a resumable oversized-group
    /// variant that was rolled back (its cross-step cursor state broke
    /// under interleaved output; see `resize.rs` `rewrap_history_step`).
    /// The whole-group path never sets `rewrap_cursor`/`rewrap_group_bottom`
    /// and never leaves a `rewrap_tail`, so `reinsert_rewrap_tail` below is
    /// a defensive no-op today. They are kept (and reset everywhere) so a
    /// future slicing redesign starts from reset semantics that are already
    /// exercised; delete them together with that redesign's decision.
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_cursor: Option<usize>,
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_group_bottom: Option<usize>,
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_tail: Vec<T>,
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_scroll_count: u64,
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_lines: usize,
    /// Envelope (inner indices, oldest..=newest) of the row ranges the last
    /// convergence step actually re-split. `Term` reads it to clear a live
    /// selection whose content the step moved — row counts change, so
    /// anchors cannot be rebased, and a highlight covering different text
    /// is worse than no highlight.
    #[cfg_attr(feature = "serde", serde(skip))]
    rewrap_last_span: Option<(usize, usize)>,
}

impl<T: Clone> Clone for Grid<T> {
    fn clone(&self) -> Self {
        Self {
            cursor: self.cursor.clone(),
            saved_cursor: self.saved_cursor.clone(),
            raw: self.raw.clone(),
            columns: self.columns,
            lines: self.lines,
            display_offset: self.display_offset,
            max_scroll_limit: self.max_scroll_limit,
            identity: Identity::default(),
            topology_epoch: self.topology_epoch,
            history_scroll_count: self.history_scroll_count,
            dirty_history_revision: self.dirty_history_revision,
            rewrap_columns: None,
            rewrap_progress: 0,
            rewrap_cursor: None,
            rewrap_group_bottom: None,
            rewrap_tail: Vec::new(),
            rewrap_scroll_count: 0,
            rewrap_lines: 0,
            rewrap_last_span: None,
        }
    }
}

impl<T: GridCell + Default + PartialEq> Grid<T> {
    /// Construct search storage from shared rows in logical top-to-bottom order.
    /// No blank history or cell vectors are allocated before installing these rows.
    pub fn from_shared_rows(
        lines: usize,
        columns: usize,
        rows: impl IntoIterator<Item = std::sync::Arc<Vec<T>>>,
    ) -> Self {
        assert!(columns > 0);
        let raw = Storage::from_rows(
            lines,
            rows.into_iter().map(|cells| {
                assert_eq!(cells.len(), columns);
                Row::from_shared_cells(cells)
            }),
        );
        let max_scroll_limit = raw.len() - lines;
        Self {
            raw,
            columns,
            lines,
            max_scroll_limit,
            display_offset: 0,
            saved_cursor: Cursor::default(),
            cursor: Cursor::default(),
            identity: Identity::default(),
            topology_epoch: 0,
            history_scroll_count: 0,
            dirty_history_revision: 0,
            rewrap_columns: None,
            rewrap_progress: 0,
            rewrap_cursor: None,
            rewrap_group_bottom: None,
            rewrap_tail: Vec::new(),
            rewrap_scroll_count: 0,
            rewrap_lines: 0,
            rewrap_last_span: None,
        }
    }

    pub fn new(lines: usize, columns: usize, max_scroll_limit: usize) -> Grid<T> {
        Grid {
            raw: Storage::with_capacity(lines, columns),
            max_scroll_limit,
            display_offset: 0,
            saved_cursor: Cursor::default(),
            cursor: Cursor::default(),
            lines,
            columns,
            identity: Identity::default(),
            topology_epoch: 0,
            history_scroll_count: 0,
            dirty_history_revision: 0,
            rewrap_columns: None,
            rewrap_progress: 0,
            rewrap_cursor: None,
            rewrap_group_bottom: None,
            rewrap_tail: Vec::new(),
            rewrap_scroll_count: 0,
            rewrap_lines: 0,
            rewrap_last_span: None,
        }
    }

    /// Flag history content as rewritten in place, so publication rescans it
    /// without disturbing screen anchors.
    pub fn mark_history_dirty(&mut self) {
        self.dirty_history_revision += 1;
    }

    /// Envelope (inner indices, oldest..=newest) of the row ranges the last
    /// convergence step re-split; `None` when the step rewrote nothing. See
    /// the field docs for what `Term` does with it.
    pub fn last_step_span(&self) -> Option<(usize, usize)> {
        self.rewrap_last_span
    }

    /// Update the size of the scrollback history.
    pub fn update_history(&mut self, history_size: usize) {
        // A shrink can land inside a sliced group's remaining rows, where
        // the stored slice indices would dangle; re-materialize any tail
        // first, then drop the convergence state entirely — the next width
        // commit restarts it.
        self.reinsert_rewrap_tail();
        self.rewrap_cursor = None;
        self.rewrap_group_bottom = None;
        self.rewrap_progress = 0;
        self.rewrap_columns = None;
        self.rewrap_tail = Vec::new();
        self.rewrap_scroll_count = 0;
        self.rewrap_lines = 0;
        let current_history_size = self.history_size();
        if current_history_size > history_size {
            self.invalidate_topology();
            self.raw.shrink_lines(current_history_size - history_size);
        }
        self.display_offset = min(self.display_offset, history_size);
        self.max_scroll_limit = history_size;
    }

    /// Splice a non-empty convergence tail back into history before a state
    /// reset would discard it. The tail is the not-yet-final remainder of a
    /// logical line whose earlier rows are already finalized in history; it
    /// belongs directly above the unconsumed remainder (`rewrap_cursor`) and
    /// below the finalized rows. While the group still has unconsumed rows
    /// the spliced row keeps the line's continuation flag. Content is never
    /// lost to a reset.
    ///
    /// VESTIGIAL under the whole-group path (no tail is ever left); kept as
    /// a defensive no-op alongside the other slice-state fields — see their
    /// doc above.
    fn reinsert_rewrap_tail(&mut self) {
        if self.rewrap_tail.is_empty() {
            return;
        }
        let mut cells = std::mem::take(&mut self.rewrap_tail);
        let occupied = cells
            .iter()
            .rposition(|cell| !cell.is_empty())
            .map_or(0, |index| index + 1);
        if occupied == 0 {
            // A blank tail carries no content; the ordinary reflow's trim
            // drops it anyway.
            return;
        }
        cells.truncate(occupied);
        let more = self.rewrap_cursor.is_some();
        if more {
            if let Some(cell) = cells.last_mut() {
                cell.flags_mut().insert(Flags::WRAPLINE);
            }
        }
        let row = Row::from_vec(cells, occupied);
        // The tail leads the remaining stream: finalized rows above it, the
        // unconsumed remainder below. `rewrap_cursor` is the remainder's
        // oldest row, so the tail row takes the slot just above it —
        // inserting AT the cursor would transpose the tail with the oldest
        // unconsumed row.
        let at = self
            .rewrap_cursor
            .map_or_else(
                || self.rewrap_progress.max(self.lines),
                |cursor| cursor + 1,
            )
            .min(self.raw.len());
        let mut rows = self.raw.take_all();
        rows.insert(at, row);
        self.rewrap_progress += 1;
        if let Some(cur) = self.rewrap_cursor {
            self.rewrap_cursor = Some(cur + 1);
        }
        if let Some(gb) = self.rewrap_group_bottom {
            self.rewrap_group_bottom = Some(gb + 1);
        }
        self.raw.replace_inner(rows);
        self.mark_history_dirty();
    }

    pub fn scroll_display(&mut self, scroll: Scroll) {
        self.display_offset = match scroll {
            Scroll::Delta(count) => min(
                max((self.display_offset as i32) + count, 0) as usize,
                self.history_size(),
            ),
            Scroll::PageUp => min(self.display_offset + self.lines, self.history_size()),
            Scroll::PageDown => self.display_offset.saturating_sub(self.lines),
            Scroll::Top => self.history_size(),
            Scroll::Bottom => 0,
        };
    }

    fn increase_scroll_limit(&mut self, count: usize) {
        let count = min(count, self.max_scroll_limit - self.history_size());
        if count != 0 {
            self.raw.initialize(count, self.columns);
        }
    }

    fn decrease_scroll_limit(&mut self, count: usize) {
        let count = min(count, self.history_size());
        if count != 0 {
            self.raw.shrink_lines(min(count, self.history_size()));
            self.display_offset = min(self.display_offset, self.history_size());
        }
    }

    #[inline]
    pub fn scroll_down<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D> + Clone,
        D: PartialEq,
    {
        if region.start < 0 {
            self.invalidate_history();
        }
        // When rotating the entire region, just reset everything.
        if region.end - region.start <= positions {
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        // Which implementation we can use depends on the existence of a scrollback history.
        //
        // Since a scrollback history prevents us from rotating the entire buffer downwards, we
        // instead have to rely on a slower, swap-based implementation.
        if self.max_scroll_limit == 0 {
            // Swap the lines fixed at the bottom to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the top, to make sure the fixed lines aren't swapped with each
            // other.
            let screen_lines = self.screen_lines() as i32;
            for i in (region.end.0..screen_lines).map(Line::from) {
                self.raw.swap(i, i - positions as i32);
            }

            // Rotate the entire line buffer downward.
            self.raw.rotate_down(positions);

            // Ensure all new lines are fully cleared.
            for i in (0..positions).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            // Swap the fixed lines at the top back into position.
            for i in (0..region.start.0).map(Line::from) {
                self.raw.swap(i, i + positions);
            }
        } else {
            // Subregion rotation.
            let range = (region.start + positions).0..region.end.0;
            for line in range.rev().map(Line::from) {
                self.raw.swap(line, line - positions);
            }

            let range = region.start.0..(region.start + positions).0;
            for line in range.rev().map(Line::from) {
                self.raw[line].reset(&self.cursor.template);
            }
        }
    }

    /// Move lines at the bottom toward the top.
    ///
    /// This is the performance-sensitive part of scrolling.
    pub fn scroll_up<D>(&mut self, region: &Range<Line>, positions: usize)
    where
        T: ResetDiscriminant<D> + Clone,
        D: PartialEq,
    {
        if region.start < 0 || positions > region.end.0 as usize {
            self.invalidate_history();
        }
        // When rotating the entire region with fixed lines at the top, just reset everything.
        if region.end - region.start <= positions && region.start != 0 {
            for i in (region.start.0..region.end.0).map(Line::from) {
                self.raw[i].reset(&self.cursor.template);
            }

            return;
        }

        // Update display offset when not pinned to active area.
        if self.display_offset != 0 {
            self.display_offset = min(self.display_offset + positions, self.max_scroll_limit);
        }

        // Only rotate the entire history if the active region starts at the top.
        if region.start == 0 {
            self.history_scroll_count = self
                .history_scroll_count
                .checked_add(positions as u64)
                .expect("history scroll count exhausted");
            // Create scrollback for the new lines.
            self.increase_scroll_limit(positions);

            // Swap the lines fixed at the top to their target positions after rotation.
            //
            // Since we've made sure that the rotation will never rotate away the entire region, we
            // know that the position of the fixed lines before the rotation must already be
            // visible.
            //
            // We need to start from the bottom, to make sure the fixed lines aren't swapped with
            // each other.
            for i in (0..region.start.0).rev().map(Line::from) {
                self.raw.swap(i, i + positions);
            }

            // Rotate the entire line buffer upward.
            self.raw.rotate(-(positions as isize));

            // Swap the fixed lines at the bottom back into position.
            let screen_lines = self.screen_lines() as i32;
            for i in (region.end.0..screen_lines).rev().map(Line::from) {
                self.raw.swap(i, i - positions);
            }
        } else {
            // Rotate lines without moving anything into history.
            for i in (region.start.0..region.end.0 - positions as i32).map(Line::from) {
                self.raw.swap(i, i + positions);
            }
        }

        // Ensure all new lines are fully cleared.
        for i in (region.end.0 - positions as i32..region.end.0).map(Line::from) {
            self.raw[i].reset(&self.cursor.template);
        }
    }

    pub fn clear_viewport<D>(&mut self)
    where
        T: ResetDiscriminant<D> + Clone,
        D: PartialEq,
    {
        // Determine how many lines to scroll up by.
        let end = Point::new(Line(self.lines as i32 - 1), Column(self.columns()));
        let mut iter = self.iter_from(end);
        while let Some(cell) = iter.prev() {
            if !cell.is_empty() || cell.point.line < 0 {
                break;
            }
        }
        debug_assert!(iter.point.line >= -1);
        let positions = (iter.point.line.0 + 1) as usize;
        let region = Line(0)..Line(self.lines as i32);

        // Clear the viewport.
        self.scroll_up(&region, positions);

        // Reset rotated lines.
        for line in (0..(self.lines - positions)).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    /// Completely reset the grid state.
    pub fn reset<D>(&mut self)
    where
        T: ResetDiscriminant<D> + Clone,
        D: PartialEq,
    {
        self.clear_history();

        self.saved_cursor = Cursor::default();
        self.cursor = Cursor::default();
        self.display_offset = 0;

        // Reset all visible lines.
        let range = self.topmost_line().0..(self.screen_lines() as i32);
        for line in range.map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }
}

impl<T> Grid<T> {
    /// Capture the metadata needed for incremental history publication.
    #[inline]
    pub fn publication_stamp(&self) -> GridPublicationStamp {
        GridPublicationStamp {
            grid_id: self.identity(),
            topology_epoch: self.topology_epoch,
            history_scrolls: self.history_scroll_count,
            history_revision: self.dirty_history_revision,
        }
    }

    /// Identity of this grid, preserved by screen swaps but distinct on clone/deserialization.
    #[inline]
    pub fn identity(&self) -> u64 {
        self.identity.get()
    }

    /// Epoch for changes to history ordering/geometry that cannot be expressed as append/evict.
    #[inline]
    pub fn topology_epoch(&self) -> u64 {
        self.topology_epoch
    }

    /// Total rows scrolled out at the top, including rows later evicted by the history limit.
    #[inline]
    pub fn history_scroll_count(&self) -> u64 {
        self.history_scroll_count
    }

    /// Revision for mutable exposure or reset of an existing history row.
    #[inline]
    pub fn dirty_history_revision(&self) -> u64 {
        self.dirty_history_revision
    }

    #[inline]
    fn invalidate_topology(&mut self) {
        self.topology_epoch = self
            .topology_epoch
            .checked_add(1)
            .expect("grid topology epoch exhausted");
    }

    #[inline]
    fn invalidate_history(&mut self) {
        self.dirty_history_revision = self
            .dirty_history_revision
            .checked_add(1)
            .expect("dirty history revision exhausted");
    }

    /// Reset a visible region within the grid.
    pub fn reset_region<D, R: RangeBounds<Line>>(&mut self, bounds: R)
    where
        T: ResetDiscriminant<D> + GridCell + Default + Clone,
        D: PartialEq,
    {
        let start = match bounds.start_bound() {
            Bound::Included(line) => *line,
            Bound::Excluded(line) => *line + 1,
            Bound::Unbounded => Line(0),
        };

        let end = match bounds.end_bound() {
            Bound::Included(line) => *line + 1,
            Bound::Excluded(line) => *line,
            Bound::Unbounded => Line(self.screen_lines() as i32),
        };

        debug_assert!(start < self.screen_lines() as i32);
        debug_assert!(end <= self.screen_lines() as i32);

        if start < 0 {
            self.invalidate_history();
        }
        for line in (start.0..end.0).map(Line::from) {
            self.raw[line].reset(&self.cursor.template);
        }
    }

    #[inline]
    pub fn clear_history(&mut self) {
        self.invalidate_topology();
        // Explicitly purge all lines from history.
        self.raw.shrink_lines(self.history_size());

        // Reset display offset.
        self.display_offset = 0;
    }

    /// This is used only for initializing after loading ref-tests.
    #[inline]
    pub fn initialize_all(&mut self)
    where
        T: GridCell + Default,
    {
        self.invalidate_topology();
        // Remove all cached lines to clear them of any content.
        self.truncate();

        // Initialize everything with empty new lines.
        self.raw
            .initialize(self.max_scroll_limit - self.history_size(), self.columns);
    }

    /// This is used only for truncating before saving ref-tests.
    #[inline]
    pub fn truncate(&mut self) {
        self.raw.truncate();
    }

    /// Iterate over all cells in the grid starting at a specific point.
    #[inline]
    pub fn iter_from(&self, point: Point) -> GridIterator<'_, T> {
        let end = Point::new(self.bottommost_line(), self.last_column());
        GridIterator {
            grid: self,
            point,
            end,
        }
    }

    /// Iterate over all visible cells.
    ///
    /// This is slightly more optimized than calling `Grid::iter_from` in combination with
    /// `Iterator::take_while`.
    #[inline]
    pub fn display_iter(&self) -> GridIterator<'_, T> {
        let last_column = self.last_column();
        let start = Point::new(Line(-(self.display_offset() as i32) - 1), last_column);
        let end_line = min(start.line + self.screen_lines(), self.bottommost_line());
        let end = Point::new(end_line, last_column);

        GridIterator {
            grid: self,
            point: start,
            end,
        }
    }

    #[inline]
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    #[inline]
    pub fn cursor_cell(&mut self) -> &mut T
    where
        T: Clone,
    {
        let point = self.cursor.point;
        &mut self[point.line][point.column]
    }
}

impl<T: PartialEq> PartialEq for Grid<T> {
    fn eq(&self, other: &Self) -> bool {
        // Compare struct fields and check result of grid comparison.
        self.raw.eq(&other.raw)
            && self.columns.eq(&other.columns)
            && self.lines.eq(&other.lines)
            && self.display_offset.eq(&other.display_offset)
    }
}

impl<T> Index<Line> for Grid<T> {
    type Output = Row<T>;

    #[inline]
    fn index(&self, index: Line) -> &Row<T> {
        &self.raw[index]
    }
}

impl<T> IndexMut<Line> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, index: Line) -> &mut Row<T> {
        if index < 0 {
            self.invalidate_history();
        }
        &mut self.raw[index]
    }
}

impl<T> Index<Point> for Grid<T> {
    type Output = T;

    #[inline]
    fn index(&self, point: Point) -> &T {
        &self[point.line][point.column]
    }
}

impl<T: Clone> IndexMut<Point> for Grid<T> {
    #[inline]
    fn index_mut(&mut self, point: Point) -> &mut T {
        &mut self[point.line][point.column]
    }
}

/// Grid dimensions.
pub trait Dimensions {
    /// Total number of lines in the buffer, this includes scrollback and visible lines.
    fn total_lines(&self) -> usize;

    /// Height of the viewport in lines.
    fn screen_lines(&self) -> usize;

    /// Width of the terminal in columns.
    fn columns(&self) -> usize;

    /// Index for the last column.
    #[inline]
    fn last_column(&self) -> Column {
        Column(self.columns() - 1)
    }

    /// Line farthest up in the grid history.
    #[inline]
    fn topmost_line(&self) -> Line {
        Line(-(self.history_size() as i32))
    }

    /// Line farthest down in the grid history.
    #[inline]
    fn bottommost_line(&self) -> Line {
        Line(self.screen_lines() as i32 - 1)
    }

    /// Number of invisible lines part of the scrollback history.
    #[inline]
    fn history_size(&self) -> usize {
        self.total_lines().saturating_sub(self.screen_lines())
    }
}

impl<G> Dimensions for Grid<G> {
    #[inline]
    fn total_lines(&self) -> usize {
        self.raw.len()
    }

    #[inline]
    fn screen_lines(&self) -> usize {
        self.lines
    }

    #[inline]
    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
impl Dimensions for (usize, usize) {
    fn total_lines(&self) -> usize {
        self.0
    }

    fn screen_lines(&self) -> usize {
        self.0
    }

    fn columns(&self) -> usize {
        self.1
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Indexed<T> {
    pub point: Point,
    pub cell: T,
}

impl<T> Deref for Indexed<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        &self.cell
    }
}

/// Grid cell iterator.
pub struct GridIterator<'a, T> {
    /// Immutable grid reference.
    grid: &'a Grid<T>,

    /// Current position of the iterator within the grid.
    point: Point,

    /// Last cell included in the iterator.
    end: Point,
}

impl<'a, T> GridIterator<'a, T> {
    /// Current iterator position.
    pub fn point(&self) -> Point {
        self.point
    }

    /// Cell at the current iterator position.
    pub fn cell(&self) -> &'a T {
        &self.grid[self.point]
    }
}

impl<'a, T> Iterator for GridIterator<'a, T> {
    type Item = Indexed<&'a T>;

    fn next(&mut self) -> Option<Self::Item> {
        // Stop once we've reached the end of the grid.
        if self.point >= self.end {
            return None;
        }

        match self.point {
            Point { column, .. } if column >= self.grid.last_column() => {
                self.point.column = Column(0);
                self.point.line += 1;
            }
            _ => self.point.column += Column(1),
        }

        Some(Indexed {
            cell: &self.grid[self.point],
            point: self.point,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.point >= self.end {
            return (0, Some(0));
        }

        let size = if self.point.line == self.end.line {
            (self.end.column - self.point.column).0
        } else {
            let cols_on_first_line = self.grid.columns.saturating_sub(self.point.column.0 + 1);
            let middle_lines = (self.end.line - self.point.line).0 as usize - 1;
            let cols_on_last_line = self.end.column + 1;

            cols_on_first_line + middle_lines * self.grid.columns + cols_on_last_line.0
        };

        (size, Some(size))
    }
}

/// Bidirectional iterator.
pub trait BidirectionalIterator: Iterator {
    fn prev(&mut self) -> Option<Self::Item>;
}

impl<T> BidirectionalIterator for GridIterator<'_, T> {
    fn prev(&mut self) -> Option<Self::Item> {
        let topmost_line = self.grid.topmost_line();
        let last_column = self.grid.last_column();

        // Stop once we've reached the end of the grid.
        if self.point <= Point::new(topmost_line, Column(0)) {
            return None;
        }

        match self.point {
            Point {
                column: Column(0), ..
            } => {
                self.point.column = last_column;
                self.point.line -= 1;
            }
            _ => self.point.column -= Column(1),
        }

        Some(Indexed {
            cell: &self.grid[self.point],
            point: self.point,
        })
    }
}
