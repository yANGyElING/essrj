//! Presentation-only caret trajectory: where to draw the cursor, never where
//! it is.
//!
//! The grid, the selection, the IME and every byte written to the PTY keep
//! reading the authoritative cursor. This module only answers "between the
//! cell it came from and the cell the grid now names, where is the caret
//! drawn this frame", so a caret that would jump a column can be drawn sliding
//! into it over [`DURATION`].
//!
//! Two guards keep a slide honest:
//!
//! * A *retreat* — a target earlier in the buffer than the last one — is
//!   usually not the user moving left. A shell repaints its prompt by moving
//!   the caret back to the line's start on every keystroke, and sliding that
//!   reads as a flicker, not as motion. A retreat is therefore held until it
//!   is confirmed by repetition, or authorized by a key that really moves the
//!   caret backwards.
//! * The layout belongs to the caller (see `CursorGeometry`): a different
//!   grid, metric or scroll offset means the old trajectory describes a
//!   surface that is no longer on screen, and the caret must snap rather than
//!   slide across the change.
//!
//! The behaviour follows the design published for the same feature in
//! Kuddev/pebrel (GPL-3.0, PR #307) — studied as a reference and implemented
//! here independently, since this project is Apache-2.0.

use std::collections::VecDeque;
use std::time::Duration;

/// How long a slide takes. Long enough to read as motion, short enough that a
/// keypress still feels answered on the frame it lands.
pub(super) const DURATION: Duration = Duration::from_millis(100);

/// How long a retreat must be held before it is believed — long enough for a
/// prompt repaint to finish, short enough that a held arrow key is not visibly
/// ignored. Independent of how long a slide takes: waiting out a redraw has
/// nothing to do with how far the caret then travels.
const RETREAT_HOLD: Duration = Duration::from_millis(90);

/// A slide farther than this is not motion to follow, it is a new position:
/// a jump above eight cells is snapped so the caret is never seen crossing
/// half the screen. Screen-row changes are snapped too: row 79, column 0 is
/// only one cell ahead in reading order but a full line away on screen, and
/// the caret must never glide diagonally across the terminal to reach it.
const SNAP_DISTANCE: f64 = 8.0;

/// How long an editing key's authorization lasts. A keypress and the redraw it
/// causes arrive in the same burst; anything still using the permit after this
/// is not that burst.
const INPUT_LIFETIME: Duration = Duration::from_millis(250);

/// Permits kept at once. A burst of backspaces is a handful of keys; keeping
/// every one of them would let an hours-old permit authorize a retreat.
const PERMIT_LIMIT: usize = 8;

/// Frames a retreat must repeat for before it is believed. A prompt repaint
/// shows a retreat for the frame or two the shell spends redrawing the line;
/// the user holding an arrow key produces the same target for as long as the
/// key is down.
const RETREAT_CONFIRM_FRAMES: u32 = 4;

/// A point on the grid, in cells. Fractional between cells while sliding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Position {
    pub col: f64,
    pub row: f64,
}

impl Position {
    pub(super) fn new(col: f64, row: f64) -> Self {
        Self { col, row }
    }
}

/// A right to move the caret backwards, granted by an editing key.
struct Permit {
    /// How far back the key can move the caret, in cells; `None` for a key
    /// that jumps anywhere (`Home`, `Ctrl-A`).
    cells: Option<f64>,
    expires: Duration,
}

/// A retreat waiting to be confirmed.
struct RetreatHold {
    target: Position,
    since: Duration,
    frames: u32,
}

/// A slide in flight.
struct Slide {
    from: Position,
    target: Position,
    started: Duration,
}

#[derive(Default)]
pub(super) struct CursorMotion {
    /// Where the caret is drawn this frame.
    visual: Position,
    /// The last accepted grid position; `None` until the first update.
    target: Option<Position>,
    slide: Option<Slide>,
    /// The newest time seen. Updates clamp to it so a caller sampling a
    /// coarser clock than its frames cannot run a slide backwards.
    now: Duration,
    /// A key that moves the caret forward has been typed: the echo it draws is
    /// about to be repainted, so a retreat is not believable until this
    /// expires.
    forward_until: Duration,
    permits: VecDeque<Permit>,
    retreat: Option<RetreatHold>,
}

impl CursorMotion {
    /// Forget everything: the next update snaps.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether a slide or a held retreat is still pending — the caller uses
    /// this to ask for the next frame.
    pub(super) fn active(&self) -> bool {
        self.slide.is_some() || self.retreat.is_some()
    }

    /// Note the bytes a keystroke sent, for their editing intent only.
    ///
    /// These never predict a position: they classify what the user asked for,
    /// so a retreat can be told from a prompt redraw. The bytes are the ones
    /// the terminal adapter produced; a caller with an extended (kitty)
    /// encoding should pass the legacy form of the same keystroke, which is
    /// what the tables below speak.
    pub(super) fn note_input(&mut self, bytes: &[u8], now: Duration) {
        // Backspace and the left arrow move the caret back within the echoed
        // line; a budget is all the authorization they need.
        let permitted = match bytes {
            b"\x08" | b"\x7f" | b"\x02" | b"\x1b[D" | b"\x1bOD" => Some(Some(2.0)),
            // Home, `Ctrl-A`, `Ctrl-U`, `Ctrl-W`, `Alt-B`, the row keys and
            // `Ctrl-Left` can land anywhere behind the caret: no budget, but
            // they still need the retreat confirmed first.
            b"\x01" | b"\x15" | b"\x17" | b"\x1bb" | b"\x1b[H" | b"\x1bOH" | b"\x1b[1~"
            | b"\x1b[7~" | b"\x1b[A" | b"\x1b[B" | b"\x1bOA" | b"\x1bOB" | b"\x1b[1;5D" => {
                Some(None)
            }
            _ => None,
        };
        self.permits.retain(|permit| now < permit.expires);
        if let Some(cells) = permitted {
            if self.permits.len() < PERMIT_LIMIT {
                self.permits.push_back(Permit {
                    cells,
                    expires: now + INPUT_LIFETIME,
                });
            }
            return;
        }
        // Forward editing: text typed at the caret, or a key that moves it
        // right (or erases to the right). The echo for these rewrites the line
        // and parks the caret at the start while it does, which is exactly the
        // retreat that must not be animated.
        let forward = bytes
            .first()
            .is_some_and(|byte| *byte >= 0x20 && *byte != 0x7f)
            || matches!(
                bytes,
                b"\x05"
                    | b"\x1b[C"
                    | b"\x1bOC"
                    | b"\x1b[F"
                    | b"\x1b[OF"
                    | b"\x1b[4~"
                    | b"\x1b[8~"
                    | b"\x1b[3~"
            );
        if forward {
            self.forward_until = now + INPUT_LIFETIME;
        }
    }

    /// Move the caret toward `target`, returning where to draw it.
    ///
    /// `enabled` is the user's setting (and its gates): with it off every call
    /// snaps. `prompt_guard` is whether a shell owns the screen — it is off on
    /// the alternate screen, where an application places the caret wherever it
    /// likes and every move is meant literally.
    pub(super) fn update(
        &mut self,
        target: Position,
        now: Duration,
        enabled: bool,
        prompt_guard: bool,
        cols: usize,
    ) -> Position {
        let now = now.max(self.now);
        self.now = now;
        self.advance(now);
        self.permits.retain(|permit| now < permit.expires);
        let Some(previous) = self.target.filter(|_| enabled) else {
            self.snap(target);
            return self.visual;
        };
        if target == previous {
            self.retreat = None;
            return self.visual;
        }
        // A row transition is a layout change on screen even when the reading
        // order says it is one cell. Take it immediately; otherwise a move
        // from the end of one row to the start of the next would glide across
        // the whole terminal.
        if previous.row != target.row {
            self.snap(target);
            return self.visual;
        }
        let retreat = Self::retreat_distance(previous, target, cols);
        if prompt_guard && retreat > 0.0 {
            // Explicit unbounded editing keys (Home, Ctrl-A, Ctrl-U, …) are
            // already proof that this retreat is user-directed. They must not
            // wait behind the forward echo guard from the character before it.
            if self.take_unbounded() {
                self.retreat = None;
                if retreat.abs() > SNAP_DISTANCE {
                    self.snap(target);
                } else {
                    self.start_slide(target, now);
                }
                return self.visual;
            }
            // Bundle permits typed before this paint. A burst of fast
            // backspaces can be reported as one three-cell retreat, and each
            // key has already authorized its own cell of that travel.
            if self.bounded_budget() >= retreat {
                self.consume_bounded(retreat);
            } else {
                let hold = self.retreat.get_or_insert(RetreatHold {
                    target,
                    since: now,
                    frames: 0,
                });
                if hold.target != target {
                    // Preserve the elapsed confirmation window while following
                    // the newest target, so a continuously moving program does
                    // not keep the caret frozen forever.
                    hold.target = target;
                }
                hold.frames += 1;
                let confirmed = hold.frames >= RETREAT_CONFIRM_FRAMES
                    && now.saturating_sub(hold.since) >= RETREAT_HOLD
                    && (self.has_unbounded_permit() || now >= self.forward_until);
                if !confirmed {
                    return self.visual;
                }
                if !self.take_permitted(retreat) {
                    // Nothing behind this retreat but the shell's own redraw:
                    // it is the caret's real position now, so take it at once.
                    self.snap(target);
                    return self.visual;
                }
            }
        } else if retreat < 0.0 {
            // Moving forward ends the window in which a forward key's echo
            // could still be in flight.
            self.forward_until = Duration::ZERO;
        }
        self.retreat = None;
        if retreat.abs() > SNAP_DISTANCE {
            self.snap(target);
        } else {
            self.start_slide(target, now);
        }
        self.visual
    }

    fn start_slide(&mut self, target: Position, now: Duration) {
        self.target = Some(target);
        self.slide = Some(Slide {
            from: self.visual,
            target,
            started: now,
        });
    }

    /// How far back `target` is from `previous`, in cells along the buffer's
    /// reading order: a row of columns counts as farther than one column, so a
    /// prompt that redraws on the next line is a retreat too. Negative is
    /// forward.
    fn retreat_distance(previous: Position, target: Position, cols: usize) -> f64 {
        (previous.row - target.row) * cols as f64 + previous.col - target.col
    }

    /// How much backward travel the live bounded permits authorize together.
    /// Each editing key carries one cell of budget, but a paint can report the
    /// travel of several keys at once.
    fn bounded_budget(&self) -> f64 {
        self.permits.iter().filter_map(|permit| permit.cells).sum()
    }

    /// Spend enough bounded permits to cover `retreat`, oldest first.
    fn consume_bounded(&mut self, retreat: f64) {
        let mut remaining = retreat;
        while remaining > 0.0 {
            let Some(index) = self
                .permits
                .iter()
                .position(|permit| permit.cells.is_some_and(|cells| cells > 0.0))
            else {
                break;
            };
            let cells = self.permits[index].cells.expect("bounded permit");
            if cells <= remaining {
                remaining -= cells;
                self.permits.remove(index);
            } else {
                let permit = &mut self.permits[index];
                permit.cells = Some(cells - remaining);
                remaining = 0.0;
            }
        }
    }

    fn has_unbounded_permit(&self) -> bool {
        self.permits.iter().any(|permit| permit.cells.is_none())
    }

    fn take_unbounded(&mut self) -> bool {
        match self
            .permits
            .iter()
            .position(|permit| permit.cells.is_none())
        {
            Some(index) => {
                self.permits.remove(index);
                true
            }
            None => false,
        }
    }

    fn take_permitted(&mut self, retreat: f64) -> bool {
        match self
            .permits
            .iter()
            .position(|permit| permit.cells.is_none_or(|cells| retreat <= cells))
        {
            Some(index) => {
                self.permits.remove(index);
                true
            }
            None => false,
        }
    }

    fn snap(&mut self, target: Position) {
        self.visual = target;
        self.target = Some(target);
        self.slide = None;
        self.retreat = None;
    }

    fn advance(&mut self, now: Duration) {
        let Some(slide) = self.slide.take() else {
            return;
        };
        let progress = now.saturating_sub(slide.started).as_secs_f64()
            / crate::ui::motion::scale(DURATION).as_secs_f64();
        if progress >= 1.0 {
            self.visual = slide.target;
            return;
        }
        let eased = ease_out_cubic(progress);
        self.visual = Position::new(
            slide.from.col + (slide.target.col - slide.from.col) * eased,
            slide.from.row + (slide.target.row - slide.from.row) * eased,
        );
        self.slide = Some(slide);
    }
}

/// Flutter's `Curves.easeOutCubic`: the cubic Bézier (0.215, 0.61, 0.355, 1)
/// solved for x. The caret responds immediately, then settles without a bounce.
/// Using the same curve in both directions avoids the slow start and mid-slide
/// acceleration that made short retreats feel like a delayed dart.
fn ease_out_cubic(t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    // The curve's x is monotonic in its parameter, so bisecting on x finds the
    // parameter whose height is the answer. `1e-3` is the tolerance Flutter's
    // own solver stops at.
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    loop {
        let s = 0.5 * (low + high);
        let x = bezier(0.215, 0.355, s);
        if (x - t).abs() < 0.001 {
            return bezier(0.61, 1.0, s);
        }
        if x < t {
            low = s;
        } else {
            high = s;
        }
    }
}

/// One axis of a cubic Bézier from 0 to 1 with both intermediate controls at
/// `a` and `b`, at parameter `s`.
fn bezier(a: f64, b: f64, s: f64) -> f64 {
    let u = 1.0 - s;
    3.0 * a * u * u * s + 3.0 * b * u * s * s + s * s * s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn column(col: f64) -> Position {
        Position::new(col, 0.0)
    }

    /// One update as the paint loop would make it: enabled, a shell prompt on
    /// screen, eighty columns.
    fn step(motion: &mut CursorMotion, col: f64, ms: u64) -> Position {
        motion.update(column(col), at(ms), true, true, 80)
    }

    #[test]
    fn the_curve_is_flutters_ease_out_cubic_not_the_polynomial() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        // Flutter's own reference samples, half way and a sixth of the way in.
        assert!((ease_out_cubic(0.5) - 0.875_116_348).abs() < 1e-9);
        assert!((ease_out_cubic(1.0 / 6.0) - 0.436_340_294).abs() < 1e-9);
        // The polynomial this curve is named after would say 0.421 296 296.
        assert!((ease_out_cubic(1.0 / 6.0) - (1.0 - (5.0_f64 / 6.0).powi(3))).abs() > 1e-2);
        assert!(ease_out_cubic(0.999) < 1.0);
        let mut previous = 0.0;
        for step in 0..=100 {
            let value = ease_out_cubic(step as f64 / 100.0);
            assert!(value >= previous, "the curve never moves back");
            previous = value;
        }
    }

    #[test]
    fn a_slide_arrives_over_its_duration_and_then_stops() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 0.0, 0);
        step(&mut motion, 4.0, 0);
        let halfway = step(&mut motion, 4.0, 50);
        assert!(
            halfway.col > 3.0 && halfway.col < 4.0,
            "in flight at {halfway:?}"
        );
        assert!(motion.active());
        assert_eq!(step(&mut motion, 4.0, 100), column(4.0));
        assert!(!motion.active());
    }

    #[test]
    fn a_target_that_keeps_moving_does_not_pull_the_caret_back() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 0.0, 0);
        step(&mut motion, 4.0, 0);
        let halfway = step(&mut motion, 4.0, 50);
        // The same or a later target on the same clock reading leaves the
        // caret where it is; there is no new information.
        assert_eq!(step(&mut motion, 6.0, 50), halfway);
        assert_eq!(step(&mut motion, 6.0, 20), halfway);
        // And a target further on keeps it moving forward from there.
        assert!(step(&mut motion, 6.0, 60).col > halfway.col);
        assert_eq!(step(&mut motion, 6.0, 150), column(6.0));
    }

    #[test]
    fn eight_cells_slide_but_farther_snaps() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 0.0, 0);
        assert_eq!(step(&mut motion, 8.0, 0), column(0.0));
        assert!(motion.active());
        step(&mut motion, 8.0, 100);
        assert_eq!(step(&mut motion, 16.01, 100), column(16.01));
        assert!(!motion.active());
        // A jump counts rows too: one row down on an eighty-column grid is
        // more than eight cells away.
        assert_eq!(
            motion.update(Position::new(22.01, 6.0), at(100), true, true, 80),
            Position::new(22.01, 6.0)
        );
        assert!(!motion.active());
    }

    #[test]
    fn reaching_the_next_row_snaps_rather_than_gliding_back_across_the_line() {
        // What a shell's redraw does: the caret is at the end of one row and
        // the next thing the grid says is the start of the row below. The two
        // cells are five apart on screen and seventy-five apart in the buffer,
        // and the caret must be taken there, not drawn travelling backwards.
        let mut motion = CursorMotion::default();
        motion.update(Position::new(5.0, 0.0), at(0), true, true, 80);
        assert_eq!(
            motion.update(Position::new(0.0, 1.0), at(1), true, true, 80),
            Position::new(0.0, 1.0),
            "the caret was left behind to slide after the grid had moved on"
        );
        assert!(!motion.active(), "a line change is not a slide");
        // And it stays where it was put, with nothing left running.
        assert_eq!(
            motion.update(Position::new(0.0, 1.0), at(2), true, true, 80),
            Position::new(0.0, 1.0)
        );
        assert!(!motion.active());
    }

    #[test]
    fn a_row_change_snaps_even_when_reading_order_says_it_is_one_cell() {
        let mut motion = CursorMotion::default();
        motion.update(Position::new(79.0, 0.0), at(0), true, true, 80);
        assert_eq!(
            motion.update(Position::new(0.0, 1.0), at(1), true, false, 80),
            Position::new(0.0, 1.0),
            "a row change is a new position, not a diagonal slide across the grid"
        );
        assert!(!motion.active());
    }

    #[test]
    fn an_authorized_retreat_within_the_threshold_slides_backwards() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 4.0, 0);
        // Backspaces delete two cells of a line the user is editing: a retreat
        // the caret should be seen travelling, not blinking.
        motion.note_input(b"\x7f", at(1));
        assert_eq!(
            motion.update(column(2.0), at(2), true, true, 80),
            column(4.0)
        );
        assert!(motion.active());
        let halfway = motion.update(column(2.0), at(52), true, true, 80);
        assert!(halfway.col < 2.5 && halfway.col > 2.0, "{halfway:?}");
        assert_eq!(
            motion.update(column(2.0), at(102), true, true, 80),
            column(2.0)
        );
        assert!(!motion.active());
    }

    #[test]
    fn several_keys_in_one_paint_bundle_their_retreat_budget() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 8.0, 0);
        for ms in [1, 2, 3] {
            motion.note_input(b"\x1b[D", at(ms));
        }
        assert_eq!(step(&mut motion, 5.0, 4), column(8.0));
        assert!(motion.active(), "the three-cell retreat has three permits");
        let halfway = step(&mut motion, 5.0, 54);
        assert!(halfway.col < 6.0 && halfway.col > 5.0, "{halfway:?}");
        assert_eq!(step(&mut motion, 5.0, 104), column(5.0));
    }

    #[test]
    fn a_unbounded_editing_key_is_not_delayed_by_an_earlier_forward_key() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 8.0, 0);
        motion.note_input(b"x", at(1));
        motion.note_input(b"\x01", at(2));
        assert_eq!(
            motion.update(column(0.0), at(3), true, true, 80),
            column(8.0)
        );
        let early = motion.update(column(0.0), at(20), true, true, 80);
        assert!(early.col < 8.0 && early.col > 0.0, "{early:?}");
        assert_eq!(
            motion.update(column(0.0), at(103), true, true, 80),
            column(0.0),
            "Ctrl-A starts immediately instead of waiting for the earlier character echo"
        );
    }

    #[test]
    fn repeated_retreats_continue_from_the_visible_position() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 4.0, 0);
        motion.note_input(b"\x1b[D", at(1));
        assert_eq!(step(&mut motion, 3.0, 2), column(4.0));
        let first = step(&mut motion, 3.0, 18);
        assert!(
            first.col < 3.65 && first.col > 3.0,
            "the retreat responds on its first frame"
        );

        motion.note_input(b"\x1b[D", at(18));
        let first = step(&mut motion, 3.0, 20);
        assert_eq!(
            step(&mut motion, 2.0, 20),
            first,
            "a new destination never teleports the caret"
        );
        let second = step(&mut motion, 2.0, 36);
        assert!(second.col < first.col && second.col > 2.0, "{second:?}");

        motion.note_input(b"\x1b[D", at(36));
        let second = step(&mut motion, 2.0, 38);
        assert_eq!(step(&mut motion, 1.0, 38), second);
        assert!(step(&mut motion, 1.0, 54).col < second.col);
        assert_eq!(step(&mut motion, 1.0, 138), column(1.0));
        assert!(!motion.active());
    }

    #[test]
    fn reversing_a_forward_slide_does_not_jump_or_overshoot() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 0.0, 0);
        step(&mut motion, 4.0, 0);
        let visible = step(&mut motion, 4.0, 40);
        assert!(visible.col > 0.0 && visible.col < 4.0);

        motion.note_input(b"\x7f", at(41));
        let visible = step(&mut motion, 4.0, 42);
        assert_eq!(step(&mut motion, 2.0, 42), visible);
        let returning = step(&mut motion, 2.0, 58);
        assert!(returning.col < visible.col && returning.col > 2.0);
        assert_eq!(step(&mut motion, 2.0, 142), column(2.0));
        assert!(!motion.active());
    }

    #[test]
    fn disabling_resetting_and_separate_panes_all_snap() {
        let mut a = CursorMotion::default();
        let mut b = CursorMotion::default();
        step(&mut a, 0.0, 0);
        step(&mut b, 10.0, 0);
        step(&mut a, 4.0, 0);
        assert_eq!(step(&mut b, 10.0, 45), column(10.0));
        assert_eq!(a.update(column(4.0), at(45), false, true, 80), column(4.0));
        assert!(!a.active());
        a.reset();
        assert_eq!(step(&mut a, 5.0, 46), column(5.0));
    }

    #[test]
    fn a_prompt_redraw_is_held_and_then_taken_after_confirmation() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 7.0, 0);
        // Typing at the prompt parks the caret at the line's start while the
        // shell redraws it; that retreat is not the user moving left.
        motion.note_input(b"x", at(1));
        assert_eq!(
            motion.update(column(0.0), at(2), true, true, 80),
            column(7.0)
        );
        assert_eq!(
            motion.update(column(0.0), at(30), true, true, 80),
            column(7.0)
        );
        // Held four frames in a row, but for less than a slide: still not
        // believable.
        assert_eq!(
            motion.update(column(0.0), at(60), true, true, 80),
            column(7.0)
        );
        assert_eq!(
            motion.update(column(0.0), at(90), true, true, 80),
            column(7.0)
        );
        assert_eq!(
            motion.update(column(0.0), at(200), true, true, 80),
            column(7.0)
        );
        // Past both the frames and the time, with the forward key's echo long
        // gone, it is the caret's real position: taken in one step.
        assert_eq!(
            motion.update(column(0.0), at(251), true, true, 80),
            column(0.0)
        );
        assert!(!motion.active());
    }

    #[test]
    fn a_left_arrow_authorizes_a_one_cell_retreat_once() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 8.0, 0);
        motion.note_input(b"\x1b[D", at(1));
        // Within the left arrow's two-cell budget, so no confirmation waits.
        assert_eq!(
            motion.update(column(7.0), at(2), true, true, 80),
            column(8.0)
        );
        assert!(motion.active(), "the caret slides the one cell");
        assert_eq!(
            motion.update(column(7.0), at(102), true, true, 80),
            column(7.0)
        );
        // A second retreat has no permit behind it and waits like any other.
        assert_eq!(
            motion.update(column(6.0), at(103), true, true, 80),
            column(7.0)
        );
    }

    #[test]
    fn changing_the_destination_keeps_the_confirmation_window() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 8.0, 0);
        for ms in [1, 30, 60] {
            motion.update(column(0.0), at(ms), true, true, 80);
        }
        // A changing target follows the newest destination without resetting
        // the confirmation clock forever.
        assert_eq!(
            motion.update(column(1.0), at(91), true, true, 80),
            column(1.0),
            "the latest destination is accepted when the confirmation window expires"
        );
        assert_eq!(
            motion.update(column(1.0), at(100), true, true, 80),
            column(1.0)
        );
        assert!(!motion.active());
    }

    #[test]
    fn an_expired_permit_and_the_alternate_screen_both_let_a_retreat_through() {
        let mut motion = CursorMotion::default();
        step(&mut motion, 8.0, 0);
        motion.note_input(b"\x7f", at(1));
        // The permit expired long before the retreat arrived.
        assert_eq!(
            motion.update(column(7.0), at(300), true, true, 80),
            column(8.0)
        );
        // An application on the alternate screen means every move literally:
        // the retreat is not even held, and slides.
        assert_eq!(
            motion.update(column(6.0), at(301), true, false, 80),
            column(8.0)
        );
        assert_eq!(
            motion.update(column(6.0), at(401), true, false, 80),
            column(6.0)
        );
    }

    #[test]
    fn forward_editing_holds_a_prompt_redraw_until_the_guard_expires() {
        for input in [&b"x"[..], b"\x1b[C", b"\x1b[F", b"\x1b[3~"] {
            let mut motion = CursorMotion::default();
            step(&mut motion, 8.0, 0);
            motion.note_input(input, at(1));
            for ms in [2, 35, 70, 100, 200, 250] {
                assert_eq!(
                    motion.update(column(0.0), at(ms), true, true, 80),
                    column(8.0),
                    "{input:?} let a retreat through at {ms} ms"
                );
            }
            assert_eq!(
                motion.update(column(0.0), at(251), true, true, 80),
                column(0.0)
            );
            assert!(!motion.active());
        }
    }

    #[test]
    fn a_row_of_columns_counts_as_farther_back_than_one_column() {
        // A prompt redraw moves to the line's start: seventy-nine columns back
        // on an eighty-column grid, past a backspace's two-cell budget.
        let mut wide = CursorMotion::default();
        wide.update(Position::new(79.0, 0.0), at(0), true, true, 80);
        wide.note_input(b"\x7f", at(1));
        assert_eq!(
            wide.update(Position::new(0.0, 0.0), at(2), true, true, 80),
            Position::new(79.0, 0.0)
        );
        // Recalling history moves the caret up a row. Row changes snap even
        // though the old reading-order distance made them look close.
        let mut rows = CursorMotion::default();
        rows.update(Position::new(0.0, 1.0), at(0), true, true, 80);
        rows.note_input(b"\x1b[A", at(1));
        assert_eq!(
            rows.update(Position::new(0.0, 0.0), at(2), true, true, 80),
            Position::new(0.0, 0.0)
        );
    }
}
