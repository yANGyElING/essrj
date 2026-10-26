//! Grid resize and reflow.

use std::cmp::{Ordering, max, min};
use std::mem;

use crate::index::{Boundary, Column, Line};
use crate::term::cell::{Flags, ResetDiscriminant};

use crate::grid::row::Row;
use crate::grid::{Dimensions, Grid, GridCell};

impl<T: GridCell + Default + PartialEq + Clone> Grid<T> {
    /// Resize the grid's width and/or height.
    pub fn resize<D>(&mut self, reflow: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.resize_impl(reflow, false, lines, columns);
    }

    /// Resize the grid with ConPTY's row semantics.
    ///
    /// Windows ConPTY emits no repaint after a resize; conhost silently
    /// re-anchors its viewport and keeps painting with absolute cursor
    /// addresses computed against that layout. A grid that resizes any other
    /// way ends up with its rows offset from every subsequent paint. Conhost's
    /// model, measured against a live ConPTY:
    ///
    /// - Growing the screen adds blank rows at the bottom; nothing is
    ///   restored from scrollback and the cursor row does not move.
    /// - Shrinking scrolls the *last written* row (not just the cursor row —
    ///   e.g. PSReadLine keeps a continuation hint on the row below the
    ///   prompt) to the new bottom, pushing the rows above out into history.
    pub fn resize_conpty<D>(&mut self, reflow: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        self.resize_impl(reflow, true, lines, columns);
    }

    fn resize_impl<D>(&mut self, reflow: bool, conpty: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        if self.lines != lines || self.columns != columns {
            self.invalidate_topology();
        }
        // A full resize reflows everything itself; any half-converged
        // two-phase state from [`Self::resize_screen`] is obsolete.
        if self.columns != columns {
            // A non-empty tail is real content of a sliced logical line;
            // splice it back before the reflow, which re-joins it.
            self.reinsert_rewrap_tail();
            self.rewrap_columns = None;
            self.rewrap_progress = 0;
            self.rewrap_cursor = None;
            self.rewrap_group_bottom = None;
            self.rewrap_tail = Vec::new();
            self.rewrap_scroll_count = 0;
            self.rewrap_lines = 0;
        }
        // Use empty template cell for resetting cells due to resize.
        let template = mem::take(&mut self.cursor.template);

        match self.lines.cmp(&lines) {
            Ordering::Less => self.grow_lines(conpty, lines),
            Ordering::Greater => self.shrink_lines(conpty, lines),
            Ordering::Equal => (),
        }

        match self.columns.cmp(&columns) {
            Ordering::Less => self.grow_columns(reflow, columns),
            Ordering::Greater => self.shrink_columns(reflow, columns),
            Ordering::Equal => (),
        }

        // Restore template cell.
        self.cursor.template = template;
    }

    /// Resize the grid, reflowing only the visible screen.
    ///
    /// Phase one of a two-phase width change: the screen, its cursor and any
    /// prompt land at the new width immediately — the viewport is the real
    /// new layout, not a projected old frame — while history rows keep the
    /// old width until [`Grid::rewrap_history_step`] converges them in
    /// bounded steps. Overflow the screen reflow produces is spliced into
    /// history directly above the screen, so no content is lost and order is
    /// preserved. The one accepted divergence from a one-shot reflow is the
    /// wrap boundary of the logical line straddling the history/screen seam:
    /// the screen's top row is not joined with history cells above it.
    pub fn resize_screen<D>(&mut self, conpty: bool, lines: usize, columns: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        if self.lines != lines || self.columns != columns {
            self.invalidate_topology();
        }
        // A width change restarts history convergence from the newest group.
        if self.columns != columns {
            // Same tail rule as the full reflow: content first, then reset.
            // The spliced row rides the history stash below.
            self.reinsert_rewrap_tail();
            self.rewrap_columns = Some(columns);
            self.rewrap_progress = 0;
            self.rewrap_cursor = None;
            self.rewrap_group_bottom = None;
            self.rewrap_tail = Vec::new();
            self.rewrap_scroll_count = 0;
            self.rewrap_lines = 0;
        }

        // Use empty template cell for resetting cells due to resize.
        let template = mem::take(&mut self.cursor.template);

        match self.lines.cmp(&lines) {
            Ordering::Less => self.grow_lines(conpty, lines),
            Ordering::Greater => self.shrink_lines(conpty, lines),
            Ordering::Equal => (),
        }

        if self.columns != columns {
            // Stash the history and run the proven screen algorithm alone:
            // over an empty history `grow_columns`/`shrink_columns` reflow
            // exactly the visible region, cursor tracking included. Storage
            // vectors are bottom-up (index 0 is the newest row) once
            // `take_all` has normalized the ring.
            let saved_display_offset = self.display_offset;
            let mut rows = self.raw.take_all();
            let screen: Vec<Row<T>> = rows.drain(..self.lines).collect();
            self.raw.replace_inner(screen);

            match self.columns.cmp(&columns) {
                Ordering::Less => self.grow_columns(true, columns),
                Ordering::Greater => self.shrink_columns(true, columns),
                Ordering::Equal => (),
            }

            // The screen region is the newest `lines` rows; anything older
            // that the reflow produced is screen overflow that belongs in
            // history, in order, directly above the screen.
            let mut all = self.raw.take_all();
            let viewport: Vec<Row<T>> = all.drain(..self.lines).collect();
            let overflow = all.len();

            // Reassemble bottom-up: viewport, then the overflow just above
            // it, then the stashed history.
            let mut assembled = viewport;
            assembled.extend(all);
            assembled.extend(rows);

            // Eviction beyond the configured limit drops the oldest rows.
            let cap = self.max_scroll_limit.saturating_add(self.lines);
            assembled.truncate(cap);

            self.raw.replace_inner(assembled);
            // The viewport keeps showing the content it was showing, one
            // overflow-worth deeper into history.
            self.display_offset = (saved_display_offset + overflow).min(self.history_size());
        }

        // Restore template cell.
        self.cursor.template = template;
    }

    /// Converge history wrapping to the current width, one bounded batch of
    /// logical lines at a time, newest first. Returns `true` once nothing is
    /// pending — including when this width never deferred anything.
    ///
    /// Phase two of [`Grid::resize_screen`]. Groups of rows joined by wrap
    /// flags are re-split at the current width without touching the screen.
    /// A group already shaped for this width (every row exactly `columns`
    /// wide) is recognized and skipped without a single write, so repeated
    /// steps — and steps landing after newer output pushed new, already-wide
    /// rows into history — stay cheap.
    pub fn rewrap_history_step(&mut self, budget: usize) -> bool {
        if self.rewrap_columns.is_none() {
            return true;
        }
        let columns = self.columns;
        // Envelope of this step's re-splits, for the Term to clear a
        // selection whose content the step moved.
        self.rewrap_last_span = None;
        let rewrote_span = |grid: &mut Self, bottom: usize, new_len: usize| {
            let span = (bottom, bottom + new_len.saturating_sub(1));
            grid.rewrap_last_span = Some(match grid.rewrap_last_span {
                Some((a, b)) => (a.min(span.0), b.max(span.1)),
                None => span,
            });
        };
        let mut rows = self.raw.take_all();
        // Storage vectors are bottom-up: [..lines) is the screen, newest
        // first, and history continues above. `frontier` is the absolute
        // index of the oldest not-yet-visited history row. Ordinary output
        // between steps shifts every history row's absolute index (scroll
        // rotation, rows-only line growth), so the stored index can point
        // below its referent — that is tolerated, not impossible: a stale
        // frontier lands inside already-converged or fresh-output territory,
        // whose rows are all padded to the current width, so the walk
        // re-processes them as an identity transform (at most K rows of the
        // budget) and self-corrects at the next real group boundary. No row
        // is duplicated or dropped; convergence still terminates because the
        // frontier strictly advances.
        let mut frontier = self.rewrap_progress.max(self.lines);
        let mut work = 0usize;
        let mut rewrote = false;

        while work < budget {
            if frontier >= rows.len() {
                break;
            }
            // The group whose bottom row is `frontier`: walk older rows
            // whose last cell says the logical line continues below them.
            let mut top = frontier;
            while top + 1 < rows.len()
                && rows[top + 1]
                    .last()
                    .is_some_and(|cell| cell.flags().contains(Flags::WRAPLINE))
            {
                top += 1;
            }
            // Extend the group's bottom over rows that continue the same
            // logical line below it — rows finalized by an earlier step, or
            // fresh output that kept the line going after the commit. The
            // group's bottom row carrying WRAPLINE is what says it continues
            // downward; joining the continuation re-splits its content
            // identically, while skipping it would re-split a partial line
            // as if it ended here, permanently breaking it.
            let mut bottom = frontier;
            while bottom > self.lines
                && rows[bottom]
                    .last()
                    .is_some_and(|cell| cell.flags().contains(Flags::WRAPLINE))
            {
                bottom -= 1;
            }
            let old_len = top - bottom + 1;
            let converged = rows[bottom..=top].iter().all(|row| row.len() == columns);
            let new_len;
            if converged {
                new_len = old_len;
            } else {
                // One group, one atomic re-split. A budget-exceeding group
                // (a minified dump's single logical line) deliberately
                // overruns the budget here: a sliced, resumable variant of
                // this loop was attempted and rolled back — its cross-step
                // cursor state broke under the very interleaved output the
                // pump serves (steps translate newest-relative indices, but
                // mixed-width joins along the slice boundary still permuted
                // cells), and content integrity outranks lock-hold time on
                // this rare path. Redo it with interleaving tests before
                // reintroducing slices.
                //
                // `rewrap_group` speaks display order, top-down; the storage
                // slice is bottom-up, so feed it reversed.
                let rewrapped = rewrap_group(rows[bottom..=top].iter().rev(), columns);
                new_len = rewrapped.len();
                // A re-split that changes the row count is a topology change:
                // rows above the re-spliced group shift, which neither the
                // scroll count (real output scrolling out at the top) nor a
                // history revision (row mutation in place) can express. The
                // publication's incremental capture derives its oldest ordinal
                // as `screen_start - history_size` under one topology epoch —
                // a grown history with an unchanged scroll count used to
                // underflow that subtraction and kill the publication worker
                // (the white/frozen pane after a narrow drag). A same-length
                // re-split stays incremental.
                if new_len != old_len {
                    self.invalidate_topology();
                }
                // Viewport anchoring, matching the one-shot reflow's rule:
                // a row-count change compensates the display offset only
                // when it lands inside the viewport's coverage (the newest
                // `lines + display_offset` rows). A group entirely above
                // that — older than everything on screen — changes no
                // distance between the viewport's content and the newest
                // row; at offset 0 nothing may shift at all, since the
                // screen is the viewport and phase two never touches it.
                // Re-read per group: the offset moves within this loop.
                let viewport_coverage = self.lines + self.display_offset;
                if bottom < viewport_coverage {
                    self.display_offset =
                        (self.display_offset + new_len).saturating_sub(old_len);
                }
                rows.splice(bottom..=top, rewrapped.into_iter().rev());
                rewrote = true;
                rewrote_span(self, bottom, new_len);
            }
            work += old_len;
            frontier = bottom + new_len;
        }

        // Narrowing grows history; keep the configured cap by dropping the
        // oldest rows.
        let cap = self.max_scroll_limit.saturating_add(self.lines);
        rows.truncate(cap);

        self.raw.replace_inner(rows);
        self.display_offset = self.display_offset.min(self.history_size());
        self.rewrap_progress = frontier;
        self.rewrap_cursor = None;
        self.rewrap_group_bottom = None;
        self.rewrap_scroll_count = 0;
        self.rewrap_lines = 0;
        self.rewrap_tail = Vec::new();
        let done = frontier >= self.raw.len();
        if done {
            self.rewrap_columns = None;
        }
        if rewrote {
            self.mark_history_dirty();
        }
        done
    }

    /// Add lines to the visible area.
    ///
    /// Alacritty keeps the cursor at the bottom of the terminal as long as there
    /// is scrollback available. Once scrollback is exhausted, new lines are
    /// simply added to the bottom of the screen.
    ///
    /// With `conpty` set nothing is ever pulled from scrollback: conhost keeps
    /// content and cursor where they are and opens blank rows below, so the
    /// grid must too (see [`Self::resize_conpty`]).
    fn grow_lines<D>(&mut self, conpty: bool, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let lines_added = target - self.lines;

        // Need to resize before updating buffer.
        self.raw.grow_visible_lines(target);
        self.lines = target;

        let history_size = self.history_size();
        let from_history = if conpty {
            0
        } else {
            min(history_size, lines_added)
        };

        // Move existing lines up for every line that couldn't be pulled from history.
        if from_history != lines_added {
            let delta = lines_added - from_history;
            self.scroll_up(&(Line(0)..Line(target as i32)), delta);
        }

        // Move cursor down for every line pulled from history.
        self.saved_cursor.point.line += from_history;
        self.cursor.point.line += from_history;

        self.display_offset = self.display_offset.saturating_sub(lines_added);
        self.decrease_scroll_limit(lines_added);
    }

    /// Remove lines from the visible area.
    ///
    /// The behavior in Terminal.app and iTerm.app is to keep the cursor at the
    /// bottom of the screen. This is achieved by pushing history "out the top"
    /// of the terminal window.
    ///
    /// Alacritty takes the same approach.
    ///
    /// With `conpty` set the scroll is anchored to the last *written* row
    /// instead of the cursor row: conhost keeps rows below the cursor (a
    /// PSReadLine continuation hint, a status line) visible when the window
    /// shrinks, so their paints keep landing where conhost aims them. The
    /// cursor is still never scrolled out of the viewport.
    fn shrink_lines<D>(&mut self, conpty: bool, target: usize)
    where
        T: ResetDiscriminant<D>,
        D: PartialEq,
    {
        let cursor_line = self.cursor.point.line.0 as usize;

        // Scroll up to keep content inside the window.
        let mut required_scrolling = (cursor_line + 1).saturating_sub(target);
        if conpty {
            let last_written = max(cursor_line, self.bottommost_occupied_line());
            let by_content = (last_written + 1).saturating_sub(target);
            required_scrolling = max(required_scrolling, min(by_content, cursor_line));
        }
        if required_scrolling > 0 {
            self.scroll_up(&(Line(0)..Line(self.lines as i32)), required_scrolling);

            // Move the cursor up with the content it sits on, clamped to the
            // new viewport size.
            self.cursor.point.line = min(
                Line((cursor_line - min(required_scrolling, cursor_line)) as i32),
                Line(target as i32 - 1),
            );
        }

        // Clamp saved cursor, since only primary cursor is scrolled into viewport.
        self.saved_cursor.point.line = min(self.saved_cursor.point.line, Line(target as i32 - 1));

        self.raw.rotate((self.lines - target) as isize);
        self.raw.shrink_visible_lines(target);
        self.lines = target;
    }

    /// Bottommost viewport row holding any written cell, in viewport
    /// coordinates; `0` when the whole screen is blank.
    fn bottommost_occupied_line(&self) -> usize {
        (0..self.lines)
            .rev()
            .find(|&line| !self.raw[Line(line as i32)].is_clear())
            .unwrap_or(0)
    }

    /// Grow number of columns in each row, reflowing if necessary.
    fn grow_columns(&mut self, reflow: bool, columns: usize) {
        // Check if a row needs to be wrapped.
        let should_reflow = |row: &Row<T>| -> bool {
            let len = Column(row.len());
            reflow && len.0 > 0 && len < columns && row[len - 1].flags().contains(Flags::WRAPLINE)
        };

        self.columns = columns;

        let mut reversed: Vec<Row<T>> = Vec::with_capacity(self.raw.len());
        let mut cursor_line_delta = 0;

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        let mut rows = self.raw.take_all();

        for (i, mut row) in rows.drain(..).enumerate().rev() {
            // Check if reflowing should be performed.
            let last_row = match reversed.last_mut() {
                Some(last_row) if should_reflow(last_row) => last_row,
                _ => {
                    reversed.push(row);
                    continue;
                }
            };

            // Remove wrap flag before appending additional cells.
            if let Some(cell) = last_row.last_mut() {
                cell.flags_mut().remove(Flags::WRAPLINE);
            }

            // Remove leading spacers when reflowing wide char to the previous line.
            let mut last_len = last_row.len();
            if last_len >= 1
                && last_row[Column(last_len - 1)]
                    .flags()
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            {
                last_row.shrink(last_len - 1);
                last_len -= 1;
            }

            // Don't try to pull more cells from the next line than available.
            let mut num_wrapped = columns - last_len;
            let len = min(row.len(), num_wrapped);

            // Insert leading spacer when there's not enough room for reflowing wide char.
            let mut cells = if row[Column(len - 1)].flags().contains(Flags::WIDE_CHAR) {
                num_wrapped -= 1;

                let mut cells = row.front_split_off(len - 1);

                let mut spacer = T::default();
                spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);
                cells.push(spacer);

                cells
            } else {
                row.front_split_off(len)
            };

            // Add removed cells to previous row and reflow content.
            last_row.append(&mut cells);

            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;

            if i == cursor_buffer_line && reflow {
                // Resize cursor's line and reflow the cursor if necessary.
                let mut target = self.cursor.point.sub(self, Boundary::Cursor, num_wrapped);

                // Clamp to the last column, if no content was reflown with the cursor.
                if target.column.0 == 0 && row.is_clear() {
                    self.cursor.input_needs_wrap = true;
                    target = target.sub(self, Boundary::Cursor, 1);
                }
                self.cursor.point.column = target.column;

                // Get required cursor line changes. Since `num_wrapped` is smaller than `columns`
                // this will always be either `0` or `1`.
                let line_delta = self.cursor.point.line - target.line;

                if line_delta != 0 && row.is_clear() {
                    continue;
                }

                cursor_line_delta += line_delta.0 as usize;
            } else if row.is_clear() {
                if i < self.display_offset {
                    // Since we removed a line, rotate down the viewport.
                    self.display_offset = self.display_offset.saturating_sub(1);
                }

                // Rotate cursor down if content below them was pulled from history.
                if i < cursor_buffer_line {
                    self.cursor.point.line += 1;
                }

                // Don't push line into the new buffer.
                continue;
            }

            if let Some(cell) = last_row.last_mut() {
                // Set wrap flag if next line still has cells.
                cell.flags_mut().insert(Flags::WRAPLINE);
            }

            reversed.push(row);
        }

        // Make sure we have at least the viewport filled.
        if reversed.len() < self.lines {
            let delta = (self.lines - reversed.len()) as i32;
            self.cursor.point.line = max(self.cursor.point.line - delta, Line(0));
            reversed.resize_with(self.lines, || Row::new(columns));
        }

        // Pull content down to put cursor in correct position, or move cursor up if there's no
        // more lines to delete below the cursor.
        if cursor_line_delta != 0 {
            let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
            let available = min(cursor_buffer_line, reversed.len() - self.lines);
            let overflow = cursor_line_delta.saturating_sub(available);
            reversed.truncate(reversed.len() + overflow - cursor_line_delta);
            self.cursor.point.line = max(self.cursor.point.line - overflow, Line(0));
        }

        // Reverse iterator and fill all rows that are still too short.
        let mut new_raw = Vec::with_capacity(reversed.len());
        for mut row in reversed.drain(..).rev() {
            if row.len() < columns {
                row.grow(columns);
            }
            new_raw.push(row);
        }

        self.raw.replace_inner(new_raw);

        // Clamp display offset in case lines above it got merged.
        self.display_offset = min(self.display_offset, self.history_size());
    }

    /// Shrink number of columns in each row, reflowing if necessary.
    fn shrink_columns(&mut self, reflow: bool, columns: usize) {
        self.columns = columns;

        // Remove the linewrap special case, by moving the cursor outside of the grid.
        if self.cursor.input_needs_wrap && reflow {
            self.cursor.input_needs_wrap = false;
            self.cursor.point.column += 1;
        }

        let mut new_raw = Vec::with_capacity(self.raw.len());
        let mut buffered: Option<Vec<T>> = None;

        let mut rows = self.raw.take_all();
        for (i, mut row) in rows.drain(..).enumerate().rev() {
            // Append lines left over from the previous row.
            if let Some(buffered) = buffered.take() {
                // Add a column for every cell added before the cursor, if it goes beyond the new
                // width it is then later reflown.
                let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                if i == cursor_buffer_line {
                    self.cursor.point.column += buffered.len();
                }

                row.append_front(buffered);
            }

            loop {
                // Remove all cells which require reflowing.
                let mut wrapped = match row.shrink(columns) {
                    Some(wrapped) if reflow => wrapped,
                    _ => {
                        let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                        if reflow && i == cursor_buffer_line && self.cursor.point.column > columns {
                            // If there are empty cells before the cursor, we assume it is explicit
                            // whitespace and need to wrap it like normal content.
                            Vec::new()
                        } else {
                            // Since it fits, just push the existing line without any reflow.
                            new_raw.push(row);
                            break;
                        }
                    }
                };

                // Insert spacer if a wide char would be wrapped into the last column.
                if row.len() >= columns
                    && row[Column(columns - 1)].flags().contains(Flags::WIDE_CHAR)
                {
                    let mut spacer = T::default();
                    spacer.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);

                    let wide_char = mem::replace(&mut row[Column(columns - 1)], spacer);
                    wrapped.insert(0, wide_char);
                }

                // Remove wide char spacer before shrinking.
                let len = wrapped.len();
                if len > 0
                    && wrapped[len - 1]
                        .flags()
                        .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    if len == 1 {
                        row[Column(columns - 1)].flags_mut().insert(Flags::WRAPLINE);
                        new_raw.push(row);
                        break;
                    } else {
                        // Remove the leading spacer from the end of the wrapped row.
                        wrapped[len - 2].flags_mut().insert(Flags::WRAPLINE);
                        wrapped.truncate(len - 1);
                    }
                }

                new_raw.push(row);

                // Set line as wrapped if cells got removed.
                if let Some(cell) = new_raw.last_mut().and_then(|r| r.last_mut()) {
                    cell.flags_mut().insert(Flags::WRAPLINE);
                }

                if wrapped
                    .last()
                    .map(|c| c.flags().contains(Flags::WRAPLINE) && i >= 1)
                    .unwrap_or(false)
                    && wrapped.len() < columns
                {
                    // Make sure previous wrap flag doesn't linger around.
                    if let Some(cell) = wrapped.last_mut() {
                        cell.flags_mut().remove(Flags::WRAPLINE);
                    }

                    // Add removed cells to start of next row.
                    buffered = Some(wrapped);
                    break;
                } else {
                    // Reflow cursor if a line below it is deleted.
                    let cursor_buffer_line = self.lines - self.cursor.point.line.0 as usize - 1;
                    if (i == cursor_buffer_line && self.cursor.point.column < columns)
                        || i < cursor_buffer_line
                    {
                        self.cursor.point.line = max(self.cursor.point.line - 1, Line(0));
                    }

                    // Reflow the cursor if it is on this line beyond the width.
                    if i == cursor_buffer_line && self.cursor.point.column >= columns {
                        // Since only a single new line is created, we subtract only `columns`
                        // from the cursor instead of reflowing it completely.
                        self.cursor.point.column -= columns;
                    }

                    // Make sure new row is at least as long as new width.
                    let occ = wrapped.len();
                    if occ < columns {
                        wrapped.resize_with(columns, T::default);
                    }
                    row = Row::from_vec(wrapped, occ);

                    if i < self.display_offset {
                        // Since we added a new line, rotate up the viewport.
                        self.display_offset += 1;
                    }
                }
            }
        }

        // Reverse iterator and use it as the new grid storage.
        let mut reversed: Vec<Row<T>> = new_raw.drain(..).rev().collect();
        reversed.truncate(self.max_scroll_limit + self.lines);
        self.raw.replace_inner(reversed);

        // Clamp display offset in case some lines went off.
        self.display_offset = min(self.display_offset, self.history_size());

        // Reflow the primary cursor, or clamp it if reflow is disabled.
        if !reflow {
            self.cursor.point.column = min(self.cursor.point.column, Column(columns - 1));
        } else if self.cursor.point.column == columns
            && !self[self.cursor.point.line][Column(columns - 1)]
                .flags()
                .contains(Flags::WRAPLINE)
        {
            self.cursor.input_needs_wrap = true;
            self.cursor.point.column -= 1;
        } else {
            self.cursor.point = self.cursor.point.grid_clamp(self, Boundary::Cursor);
        }

        // Clamp the saved cursor to the grid.
        self.saved_cursor.point.column = min(self.saved_cursor.point.column, Column(columns - 1));
    }
}

/// Join one wrap-flag group's cells (given in display order, top-down) and
/// greedily re-split them at `columns`, wide-character spacers intact,
/// marking every row but the last as wrapped. Rows come back full-width
/// padded, matching the ordinary reflow's output shape.
fn rewrap_group<'a, T: GridCell + Default + Clone + 'a>(
    group: impl ExactSizeIterator<Item = &'a Row<T>>,
    columns: usize,
) -> Vec<Row<T>> {
    let mut cells: Vec<T> = Vec::with_capacity(group.len() * columns);
    for row in group {
        cells.extend_from_slice(&row[..]);
    }
    split_cells(cells, columns, true).0
}

/// Greedily re-split a logical line's cell stream at `columns`.
///
/// Returns the finalized rows and the not-yet-final trailing cells. With
/// `ends_logical_line` the stream is the whole line: trailing blank cells
/// are trimmed (the ordinary reflow's shape) and every row is final. With
/// `!ends_logical_line` the stream continues beyond this slice: trailing
/// blank rows and a non-full remainder are NOT final (a later slice may
/// join more content onto them) and come back as `tail` cells instead —
/// the caller keeps them across slices, and every finalized row is marked
/// `WRAPLINE` because the line demonstrably continues.
///
/// The `!ends_logical_line` branch is VESTIGIAL: the only caller passes
/// `true` since resumable slicing was rolled back (see
/// `rewrap_history_step`). Kept so the slicing redesign starts from tested
/// split semantics.
///
/// The finalization rule is what makes sliced re-splitting identical to a
/// one-shot re-split of the whole line: greedy splitting is a prefix
/// computation, so every full non-blank row this slice produces is exactly
/// the row a whole-line split would produce at the same stream offset.
/// Only cells after the last non-blank full row — a remainder plus any
/// blank-row run, which can only be the line's tail — wait for more input.
fn split_cells<T: GridCell + Default + Clone>(
    mut cells: Vec<T>,
    columns: usize,
    ends_logical_line: bool,
) -> (Vec<Row<T>>, Vec<T>) {
    if ends_logical_line {
        // The ordinary reflow keeps only occupied cells — a group's trailing
        // padding must not become extra blank rows here either. A blank
        // carrying `extra` (a hyperlink, an underline color, zerowidth
        // chars) is content: the one-shot reflow keeps in-width extras, so
        // the trim must too, or a link's trailing blanks lose their target.
        let occupied = cells
            .iter()
            .rposition(|cell| !cell.is_empty() || cell.has_extras())
            .map_or(0, |index| index + 1);
        cells.truncate(occupied);
    }
    if cells.is_empty() {
        return (vec![Row::new(columns)], Vec::new());
    }
    let mut rows = Vec::new();
    // Chunks in stream order, kept alongside the rows so the tail slice can
    // be handed back as cells without any padding cells leaking in.
    let mut chunks: Vec<Vec<T>> = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let remaining = cells.len() - start;
        let mut take = remaining.min(columns);
        // Never split a wide character from the spacer cell that completes
        // it: the character wraps whole, and a spacer pads the row's end.
        let split_pair =
            take < remaining && cells[start + take - 1].flags().contains(Flags::WIDE_CHAR);
        if split_pair {
            take -= 1;
        }
        take = take.max(1);
        let chunk = cells[start..start + take].to_vec();
        chunks.push(chunk);
        start += take;
    }
    // Non-final tail: everything from after the last non-blank full chunk.
    // (With `ends_logical_line` nothing is peeled — see above.)
    let mut final_chunks = chunks.len();
    if !ends_logical_line {
        while final_chunks > 0 {
            let chunk = &chunks[final_chunks - 1];
            let blank_run = chunk.iter().all(|cell| cell.is_empty());
            if chunk.len() == columns && !blank_run {
                break;
            }
            final_chunks -= 1;
        }
    }
    for (index, chunk) in chunks[..final_chunks].iter().enumerate() {
        let is_last_final = index + 1 == final_chunks;
        let occ = chunk
            .iter()
            .rposition(|cell| !cell.is_empty())
            .map_or(0, |index| index + 1);
        // A wide character split away from its trailing spacer: the chunk
        // ends on the character and the next chunk holds its spacer cell.
        let split_pair = index + 1 < chunks.len()
            && chunk
                .last()
                .is_some_and(|cell| cell.flags().contains(Flags::WIDE_CHAR));
        let mut padded = chunk.clone();
        padded.resize(columns, T::default());
        if split_pair && padded.len() == chunk.len() + 1 {
            // The half-width tail of the kept row is an explicit spacer.
            if let Some(cell) = padded.last_mut() {
                cell.flags_mut().insert(Flags::LEADING_WIDE_CHAR_SPACER);
            }
        }
        let wrapped = !ends_logical_line || !is_last_final;
        let mut row = Row::from_vec(padded, occ);
        if wrapped {
            if let Some(cell) = row.last_mut() {
                cell.flags_mut().insert(Flags::WRAPLINE);
            }
        }
        rows.push(row);
    }
    let tail: Vec<T> = chunks[final_chunks..].concat();
    if rows.is_empty() && tail.is_empty() {
        rows.push(Row::new(columns));
    }
    (rows, tail)
}
