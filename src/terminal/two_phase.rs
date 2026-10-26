//! Two-phase width reflow: the screen first, history in bounded steps.
//!
//! A width change used to reflow the entire retained grid under the
//! terminal lock — O(all history cells) between the input stream and every
//! keystroke, on every committed width of a drag. Phase one now reflows
//! only the visible screen ([`alacritty_terminal::term::Term::resize_screen`]
//! via [`super::prompt_reflow`]), so the new-width viewport, cursor and
//! prompt are real and immediate. History rows keep the old width until
//! [`RemoteTerminal::pump_history_rewrap`] walks them, one whole logical
//! group re-split per step, newest first, each step a publication job that
//! yields to parser and command traffic between steps.
//!
//! Convergence is resumable, never restarted: newer output landing
//! mid-convergence leaves already-visited groups alone, and groups already
//! shaped for the current width are recognized and skipped without a
//! write. A group whose bottom row still wraps extends over its
//! continuation rows — finalized or fresh — so a logical line is never
//! re-split as a partial line. A group larger than the step budget (a
//! minified dump) is re-split atomically in one step, deliberately
//! overrunning the budget: a sliced, resumable variant was tried and
//! rolled back — its cross-step cursor state broke under the interleaved
//! output the pump serves, and content integrity outranks lock-hold time
//! on that rare path. The accepted divergence from a one-shot reflow is
//! the wrap boundary of the logical line straddling the history/screen
//! seam, which is not joined.
//!
//! Transitional states during the convergence window (all bounded, all
//! self-correcting):
//! * history rows narrower than the grid render with a blank right margin
//!   until their group's step rewrites them;
//! * after widening, the screen bottom may hold blank rows until the
//!   program repaints (screen-only reflow cannot pull history down the way
//!   a one-shot does);
//! * image anchors are history-relative (`anchor_row`), so a step that
//!   changes history row counts below the scrollback cap shifts images
//!   above it by that delta — the same drift a one-shot reflow inflicts on
//!   everything above the screen, spread across the window instead of
//!   landing at once.

use std::time::Duration;

/// How long after a width commit the history convergence starts. Long
/// enough that a continuous drag does not pay for widths it abandons,
/// short enough that the settled layout lands unnoticed.
pub(super) const HISTORY_REWRAP_SETTLE: Duration = Duration::from_millis(350);

/// History rows per convergence step, as a *work budget* for ordinary
/// groups. A single group larger than the budget is re-split atomically in
/// one step — the lock hold is then proportional to that group (rare: one
/// logical line of tens of thousands of rows), which the resumable slicing
/// that used to bound it was rolled back for. Publishes between steps.
pub(super) const HISTORY_REWRAP_STEP_ROWS: usize = 8192;

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions as _;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Handler as _;

    use super::super::size::TermSize;

    /// History of `pairs` logical lines, each 16 cells: a full 10-wide row
    /// wrapped into a 6-wide continuation, so reflow has real joins and
    /// splits to do. The cursor parks at the bottom first — a linefeed only
    /// scrolls there — and the fill ends on the newest continuation with no
    /// trailing linefeed, so the screen is exactly four content rows and no
    /// logical line straddles the history/screen seam.
    fn fill_wrapped_history(term: &mut Term<VoidListener>, pairs: usize) {
        term.grid_mut().cursor.point.line = Line(3);
        for p in 0..pairs {
            let base = b'a' + (p % 26) as u8;
            if p > 0 {
                term.newline();
            }
            {
                let grid = term.grid_mut();
                for c in 0..10 {
                    grid[Line(3)][Column(c)].c = base as char;
                }
                grid[Line(3)][Column(9)].flags.insert(Flags::WRAPLINE);
            }
            term.newline();
            let grid = term.grid_mut();
            for c in 0..6 {
                grid[Line(3)][Column(c)].c = base as char;
            }
        }
    }

    fn history_term(pairs: usize) -> Term<VoidListener> {
        let mut term = Term::new(
            Config {
                scrolling_history: 100,
                ..Config::default()
            },
            &TermSize::new(10, 4),
            VoidListener,
        );
        fill_wrapped_history(&mut term, pairs);
        term
    }

    /// The non-blank content rows (trailing blanks trimmed, blank rows
    /// dropped). Row-level equivalence only holds for quiescent grids — see
    /// [`content_stream`] for the interleaved contract.
    fn rows_text(term: &Term<VoidListener>) -> Vec<String> {
        let grid = term.grid();
        let mut rows = Vec::new();
        for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            let text = grid[Line(line)][..]
                .iter()
                .map(|cell| cell.c)
                .collect::<String>()
                .trim_end()
                .to_string();
            if !text.is_empty() {
                rows.push(text);
            }
        }
        rows
    }

    /// The content character stream: every non-blank row's text concatenated.
    /// The equivalence contract for output-interleaved scenarios. Row
    /// boundaries legitimately differ there — the history/screen seam's
    /// overflow rows join the group re-split at a different point than a
    /// one-shot's, and mixed-width padding shifts blank-row counts — but a
    /// lost, duplicated, or reordered character never does.
    fn content_stream(term: &Term<VoidListener>) -> String {
        rows_text(term).concat()
    }

    #[test]
    fn screen_reflow_lands_the_new_width_and_leaves_history_old() {
        let mut term = history_term(4);
        term.resize_screen(TermSize::new(5, 4));
        assert_eq!(term.columns(), 5, "the screen is the real new width");
        let grid = term.grid();
        for line in 0..grid.screen_lines() as i32 {
            assert_eq!(grid[Line(line)].len(), 5, "screen row {line} reflowed");
        }
        // The oldest history keeps the old width — the rows the screen
        // reflow overflowed into history just above the screen are already
        // new-width, by design.
        let oldest = Line(-(grid.history_size() as i32));
        assert_eq!(
            grid[oldest].len(),
            10,
            "history beyond the overflow keeps the old width until convergence"
        );
    }

    #[test]
    fn two_phase_reflow_matches_a_one_shot_reflow() {
        let mut one_shot = history_term(4);
        one_shot.resize(TermSize::new(5, 4));
        let mut phased = history_term(4);
        phased.resize_screen(TermSize::new(5, 4));
        // Small budget: convergence must survive arbitrary step boundaries.
        while !phased.rewrap_history_step(3) {}
        assert_eq!(
            one_shot.grid().history_size(),
            phased.grid().history_size(),
            "same wrap count at the new width"
        );
        assert_eq!(rows_text(&one_shot), rows_text(&phased));
    }

    #[test]
    fn two_phase_reflow_grows_width_too() {
        let mut one_shot = history_term(4);
        // Narrow first so the grow has real joins to re-form.
        one_shot.resize(TermSize::new(5, 4));
        one_shot.resize(TermSize::new(12, 4));

        let mut phased = history_term(4);
        phased.resize_screen(TermSize::new(5, 4));
        while !phased.rewrap_history_step(3) {}
        phased.resize_screen(TermSize::new(12, 4));
        while !phased.rewrap_history_step(3) {}

        // Screen-only grow cannot pull history into the rows a join frees
        // the way a one-shot does; it pads blanks at the screen bottom until
        // the program repaints. Content and order are what must match.
        let trim_blanks = |mut rows: Vec<String>| {
            while rows.last().is_some_and(|row| row.is_empty()) {
                rows.pop();
            }
            rows
        };
        assert_eq!(
            trim_blanks(rows_text(&one_shot)),
            trim_blanks(rows_text(&phased))
        );
    }

    /// The text of the viewport's top row (Line(-offset)), trimmed.
    fn viewport_top_text(term: &Term<VoidListener>) -> String {
        let grid = term.grid();
        let line = Line(-(grid.display_offset() as i32));
        grid[line][..]
            .iter()
            .map(|cell| cell.c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn convergence_keeps_the_viewport_on_its_content() {
        let mut term = history_term(4);
        term.resize_screen(TermSize::new(5, 4));
        // Phase one may shift the offset (screen reflow overflow belongs in
        // history, and the offset rides along). Convergence may move the
        // offset further — a group inside the viewport's coverage changing
        // row count is exactly what the compensation exists for — and a
        // group's internal row boundaries change by design (one-shot reflow
        // shifts within a group the same way). What must never happen is
        // the viewport leaving its logical neighborhood: the top row stays
        // a row of the same logical line.
        let is_c_row = |text: &str| !text.is_empty() && text.chars().all(|ch| ch == 'c');
        let top = viewport_top_text(&term);
        assert!(is_c_row(&top), "fixture: viewport tops on a 'c' row");
        while !term.rewrap_history_step(3) {}
        let top = viewport_top_text(&term);
        assert!(
            is_c_row(&top),
            "narrowing convergence must not drag the viewport through history (top = {top:?})"
        );
        // Widening convergence too.
        term.resize_screen(TermSize::new(12, 4));
        let top = viewport_top_text(&term);
        assert!(is_c_row(&top), "fixture: viewport tops on a 'c' row");
        while !term.rewrap_history_step(3) {}
        let top = viewport_top_text(&term);
        assert!(
            is_c_row(&top),
            "widening convergence must not drag the viewport through history (top = {top:?})"
        );
    }

    #[test]
    fn an_oversized_group_slices_to_the_one_shot_shape() {
        // One logical line of 10k full-width rows: a minified dump. Its
        // single wrap group dwarfs any step budget, so convergence must
        // slice it — and land on exactly the one-shot reflow's shape.
        let build = || -> Term<VoidListener> {
            let mut term = Term::new(
                Config {
                    scrolling_history: 100_000,
                    ..Config::default()
                },
                &TermSize::new(10, 4),
                VoidListener,
            );
            term.grid_mut().cursor.point.line = Line(3);
            for i in 0..10_000 {
                {
                    let grid = term.grid_mut();
                    let base = b'a' + (i % 26) as u8;
                    for c in 0..10 {
                        grid[Line(3)][Column(c)].c = base as char;
                    }
                }
                term.newline();
            }
            term
        };
        let mut one_shot = build();
        one_shot.resize(TermSize::new(5, 4));

        let mut phased = build();
        phased.resize_screen(TermSize::new(5, 4));
        let mut steps = 0;
        while !phased.rewrap_history_step(8192) {
            steps += 1;
            assert!(steps < 50, "sliced convergence must terminate");
        }
        assert_eq!(
            one_shot.grid().history_size(),
            phased.grid().history_size(),
            "same wrap count at the new width"
        );
        assert_eq!(rows_text(&one_shot), rows_text(&phased));
    }

    #[test]
    fn sliced_groups_keep_trailing_blank_semantics() {
        // A logical line of content followed by a long blank tail: the
        // one-shot reflow trims the tail into nothing (4 rows from 16
        // cells at width 5). Sliced consumption must not let the slices'
        // boundaries turn those blanks into rows, nor shift the content.
        let build = || -> Term<VoidListener> {
            let mut term = Term::new(
                Config {
                    scrolling_history: 100_000,
                    ..Config::default()
                },
                &TermSize::new(10, 4),
                VoidListener,
            );
            term.grid_mut().cursor.point.line = Line(3);
            // 10 physical rows of 10 cells: 16 'x' then 84 blanks, all one
            // wrap group.
            for row in 0..10 {
                {
                    let grid = term.grid_mut();
                    for c in 0..10 {
                        let flat = row * 10 + c;
                        grid[Line(3)][Column(c)].c =
                            if flat < 16 { 'x' } else { ' ' };
                    }
                    if row < 9 {
                        grid[Line(3)][Column(9)].flags.insert(Flags::WRAPLINE);
                    }
                }
                if row < 9 {
                    term.newline();
                }
            }
            term
        };
        let mut one_shot = build();
        one_shot.resize(TermSize::new(5, 4));

        let mut phased = build();
        phased.resize_screen(TermSize::new(5, 4));
        while !phased.rewrap_history_step(3) {}
        assert_eq!(
            one_shot.grid().history_size(),
            phased.grid().history_size()
        );
        assert_eq!(rows_text(&one_shot), rows_text(&phased));
    }

    /// One giant logical line of `rows` full-width rows (a minified dump):
    /// every row wraps into the next, so the whole history is a single wrap
    /// group that no realistic budget can hold.
    fn dump_term(rows: usize) -> Term<VoidListener> {
        let mut term = Term::new(
            Config {
                scrolling_history: 100_000,
                ..Config::default()
            },
            &TermSize::new(10, 4),
            VoidListener,
        );
        term.grid_mut().cursor.point.line = Line(3);
        for i in 0..rows {
            {
                let grid = term.grid_mut();
                let base = b'a' + (i % 26) as u8;
                for c in 0..10 {
                    grid[Line(3)][Column(c)].c = base as char;
                }
                grid[Line(3)][Column(9)].flags.insert(Flags::WRAPLINE);
            }
            term.newline();
        }
        term
    }

    /// `fresh` ordinary output rows scrolled into history at the newest end —
    /// exactly what a printing program lands between convergence steps.
    /// Four content cells so the same rows fit both the 10-wide pre-commit
    /// and the 5-wide post-commit screen; `start` keeps the character
    /// sequence continuous across calls.
    fn feed_fresh_rows(term: &mut Term<VoidListener>, fresh: usize, start: usize) {
        for i in 0..fresh {
            {
                let grid = term.grid_mut();
                let base = b'A' + ((start + i) % 26) as u8;
                for c in 0..4 {
                    grid[Line(3)][Column(c)].c = base as char;
                }
            }
            term.newline();
        }
    }

    #[test]
    fn slices_survive_output_landing_between_steps() {
        // A 3000-row dump sliced at 1000 rows/step, with output streaming in
        // between steps — the exact interleaving that corrupted the sliced
        // resume before the index translation existed. Final shape must
        // equal a one-shot reflow of the same output stream.
        let build_with_output = |fresh: usize| -> Term<VoidListener> {
            let mut term = dump_term(3000);
            feed_fresh_rows(&mut term, fresh, 0);
            term
        };
        let mut one_shot = build_with_output(60);
        one_shot.resize(TermSize::new(5, 4));

        let mut phased = dump_term(3000);
        phased.resize_screen(TermSize::new(5, 4));
        let mut steps = 0;
        loop {
            if phased.rewrap_history_step(1000) {
                break;
            }
            steps += 1;
            assert!(steps < 50, "sliced convergence must terminate");
            // Output lands between the first steps, as a printing program
            // would (60 rows total, matching the one-shot's feed); then the
            // stream stops and pure convergence finishes.
            if steps <= 3 {
                feed_fresh_rows(&mut phased, 20, (steps - 1) * 20);
            }
        }
        // Row boundaries legitimately differ (the seam's overflow rows join
        // the re-split at a different point than a one-shot's); the content
        // stream is the contract.
        assert_eq!(
            content_stream(&one_shot),
            content_stream(&phased),
            "no content lost or reordered by the interleaved convergence"
        );
    }

    #[test]
    fn slices_survive_height_changes_between_steps() {
        // A height drag between slices: growing pulls history rows onto the
        // screen (non-ConPTY — untranslatable, forces a group restart),
        // shrinking rotates rows into history (translatable shift). Either
        // way the content stream survives.
        let mut one_shot = dump_term(3000);
        one_shot.resize(TermSize::new(5, 4));
        one_shot.resize(TermSize::new(5, 8));
        one_shot.resize(TermSize::new(5, 6));

        let mut phased = dump_term(3000);
        phased.resize_screen(TermSize::new(5, 4));
        let mut steps = 0;
        let mut heights = [8usize, 6usize];
        let mut height_ix = 0;
        loop {
            if phased.rewrap_history_step(1000) {
                break;
            }
            steps += 1;
            assert!(steps < 50, "sliced convergence must terminate");
            if height_ix < heights.len() {
                phased.resize_screen(TermSize::new(5, heights[height_ix]));
                height_ix += 1;
            }
        }
        assert_eq!(
            content_stream(&one_shot),
            content_stream(&phased),
            "height changes between steps lose no content"
        );
    }

    #[test]
    fn a_width_commit_between_slices_preserves_the_tail() {
        // A width commit while convergence is in flight must not lose the
        // tail cells (the unconsumed remainder of the logical line) — they
        // are spliced back, and the new width's convergence rebuilds the
        // same content stream a one-shot reflow at the new width would.
        let mut one_shot = dump_term(60);
        one_shot.resize(TermSize::new(6, 4));

        let mut phased = dump_term(60);
        phased.resize_screen(TermSize::new(5, 4));
        if !phased.rewrap_history_step(20) {
            // Mid-convergence: commit a new width, as the gate's cadence
            // would.
            phased.resize_screen(TermSize::new(6, 4));
        }
        let mut steps = 0;
        while !phased.rewrap_history_step(20) {
            steps += 1;
            assert!(steps < 50, "sliced convergence must terminate");
        }
        assert_eq!(
            content_stream(&one_shot),
            content_stream(&phased),
            "no tail cells lost to the width reset"
        );
    }

    #[test]
    fn a_convergence_step_clears_a_selection_it_rewrites_but_keeps_an_unaffected_one() {
        use alacritty_terminal::selection::{Selection, SelectionType};
        // Selection spanning history that the step rewrites: anchors cannot
        // survive a row-count change, and a highlight covering different
        // text is worse than no highlight — the step clears it. A selection
        // on the screen (which convergence never touches) survives.
        let mut term = history_term(4);
        term.resize_screen(TermSize::new(5, 4));
        let mut history_selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(-4), Column(0)),
            Side::Left,
        );
        history_selection.update(Point::new(Line(-2), Column(3)), Side::Right);
        term.selection = Some(history_selection);
        term.rewrap_history_step(1000);
        assert!(
            term.selection.is_none(),
            "a rewritten selection is cleared, not left covering different text"
        );

        let mut term = history_term(4);
        term.resize_screen(TermSize::new(5, 4));
        let mut screen_selection = Selection::new(
            SelectionType::Simple,
            Point::new(Line(1), Column(0)),
            Side::Left,
        );
        screen_selection.update(Point::new(Line(2), Column(3)), Side::Right);
        term.selection = Some(screen_selection);
        term.rewrap_history_step(1000);
        assert!(
            term.selection.is_some(),
            "a screen selection is untouched by history convergence"
        );
    }

    /// PROBE: drag the pane narrower one column at a time (each commit a
    /// phase-one reflow, convergence pumped between commits as the gate's
    /// settle allows) down to the 1-column floor. The viewport must always
    /// hold content.
    #[test]
    fn probe_narrowing_drag_keeps_the_viewport_nonempty() {
        let mut term = history_term(4);
        for cols in (1..=9).rev() {
            term.resize_screen(TermSize::new(cols, 4));
            while !term.rewrap_history_step(64) {}
            let screen: Vec<String> = (0..term.grid().screen_lines() as i32)
                .map(|line| {
                    term.grid()[Line(line)][..]
                        .iter()
                        .map(|cell| cell.c)
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect();
            assert!(
                screen.iter().any(|row| !row.is_empty()),
                "width {cols}: the viewport went blank ({screen:?})"
            );
        }
    }

    /// PROBE: a fast drag lands several phase-one reflows before any
    /// convergence step runs (settle window), then the pump finishes. The
    /// viewport must hold content at the final width.
    #[test]
    fn probe_fast_drag_then_converge_keeps_the_viewport_nonempty() {
        let mut term = history_term(4);
        for cols in [9usize, 8, 7, 6, 5, 4, 3, 2, 1] {
            term.resize_screen(TermSize::new(cols, 4));
        }
        while !term.rewrap_history_step(64) {}
        let screen: Vec<String> = (0..term.grid().screen_lines() as i32)
            .map(|line| {
                term.grid()[Line(line)][..]
                    .iter()
                    .map(|cell| cell.c)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        assert!(
            screen.iter().any(|row| !row.is_empty()),
            "the viewport went blank after a fast drag ({screen:?})"
        );
    }

    #[test]
    fn rewrap_history_step_is_idempotent_once_converged() {
        let mut term = history_term(4);
        term.resize_screen(TermSize::new(5, 4));
        while !term.rewrap_history_step(1000) {}
        let converged = rows_text(&term);
        assert!(term.rewrap_history_step(1000), "converged stays converged");
        assert_eq!(rows_text(&term), converged);
    }

    #[test]
    fn rewrap_never_splits_a_wide_character() {
        let mut term = history_term(2);
        // One logical line whose 4th cell is wide: char + spacer at columns
        // 3-4, so a width-4 split boundary lands between them.
        {
            let grid = term.grid_mut();
            for c in 0..10 {
                grid[Line(3)][Column(c)].c = 'x';
            }
            grid[Line(3)][Column(3)].c = '今';
            grid[Line(3)][Column(3)].flags.insert(Flags::WIDE_CHAR);
            grid[Line(3)][Column(4)].c = ' ';
            grid[Line(3)][Column(4)]
                .flags
                .insert(Flags::LEADING_WIDE_CHAR_SPACER);
            grid[Line(3)][Column(9)].flags.insert(Flags::WRAPLINE);
        }
        term.newline();
        {
            let grid = term.grid_mut();
            for c in 0..3 {
                grid[Line(3)][Column(c)].c = 'y';
            }
        }
        term.newline();

        term.resize_screen(TermSize::new(4, 4));
        while !term.rewrap_history_step(1000) {}
        let grid = term.grid();
        let mut wide_survived = false;
        for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            let cells: Vec<_> = grid[Line(line)][..].iter().collect();
            for (index, cell) in cells.iter().enumerate() {
                if cell.flags.contains(Flags::WIDE_CHAR) {
                    wide_survived = true;
                    assert!(
                        index + 1 < cells.len(),
                        "a wide character lost its spacer row-wise"
                    );
                    assert_eq!(cells[index + 1].c, ' ');
                }
            }
        }
        assert!(wide_survived, "content is never dropped");
    }
}
