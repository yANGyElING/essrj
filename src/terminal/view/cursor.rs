//! The GPUI half of the caret trajectory: a clock, the identity of the surface
//! the trajectory was measured on, and the frame demand that keeps a slide
//! running. The path itself lives in [`crate::terminal::cursor_motion`], which
//! has no idea GPUI exists.
//!
//! A pane paints on its own schedule: output, a keystroke, a blink. None of
//! those keep arriving while the caret is mid-slide, so the slide asks for the
//! frames it still needs and stops asking the moment it settles.

use std::time::{Duration, Instant};

use super::*;
use crate::core::config::CursorMotion as MotionSetting;
use crate::terminal::cursor_motion::{CursorMotion, Position};

/// A program that repaints its line — PSReadLine in a PowerShell prompt is the
/// one that matters here — hides the host caret for the frame or two it spends
/// redrawing, then brings it back. Holding the trajectory across that gap is
/// what keeps those panes smooth; a hide that lasts longer than this is the
/// program genuinely having no caret, and the trajectory is dropped.
const REPAINT_HIDE_GRACE: Duration = Duration::from_millis(250);

/// Everything that decides whether a trajectory still describes what is on
/// screen. Any change here means the cells have moved under the caret: the
/// slide is dropped and the caret snaps to where the grid now says it is.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::terminal) struct CursorGeometry {
    pub grid: (usize, usize),
    pub metrics: (f32, f32, f32),
    pub offset: i32,
    pub frac: f32,
    pub input_shift: usize,
    pub alternate: bool,
}

/// Where to draw the caret this frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::terminal) enum CursorPaint {
    /// The caret is on the cell the grid names: paint it the ordinary way.
    Settled,
    /// Draw the caret here instead and leave that cell alone.
    Moving(Position),
}

/// One frame's caret, and whether the frame after it has work to do.
#[derive(Clone, Copy, PartialEq, Debug)]
struct CaretFrame {
    paint: CursorPaint,
    /// A slide still has somewhere to go, or a held retreat is still being
    /// confirmed. Nothing else ever asks for a frame.
    more_frames: bool,
}

pub(in crate::terminal) struct CursorAnimation {
    /// Zero-relative, monotonic, and owned by the view: the same clock a slide
    /// started on is the one that ends it.
    clock: Instant,
    motion: CursorMotion,
    geometry: Option<CursorGeometry>,
    hidden_since: Option<Duration>,
    frame_pending: bool,
}

impl Default for CursorAnimation {
    fn default() -> Self {
        Self {
            clock: Instant::now(),
            motion: CursorMotion::default(),
            geometry: None,
            hidden_since: None,
            frame_pending: false,
        }
    }
}

impl CursorAnimation {
    /// Drop the trajectory: the next update snaps.
    pub(in crate::terminal) fn reset(&mut self) {
        self.motion.reset();
        self.geometry = None;
        self.hidden_since = None;
    }

    /// Classify a keystroke's bytes for their editing intent (see
    /// [`CursorMotion::note_input`]).
    pub(in crate::terminal) fn note_input(&mut self, bytes: &[u8]) {
        self.motion.note_input(bytes, self.clock.elapsed());
    }

    /// Resolve one frame against the clock reading `now`.
    ///
    /// `enabled` is every gate the view owns — the setting, whether the pane
    /// is on screen, the viewport being at the bottom, the prompt editor, and
    /// an IME preedit. A frame with it off only ever snaps. The clock reading
    /// is a parameter rather than a call to [`Instant::now`], which is what
    /// lets a slide be driven a frame at a time without waiting 90 ms.
    fn frame(
        &mut self,
        cursor: Option<(usize, usize)>,
        geometry: CursorGeometry,
        enabled: bool,
        now: Duration,
    ) -> CaretFrame {
        let settled = CaretFrame {
            paint: CursorPaint::Settled,
            more_frames: false,
        };
        let Some((row, col)) = cursor else {
            // A hidden caret is not a target: it must not start a slide, and
            // it must not authorize a retreat either. Only the trajectory is
            // held, and only across a repaint's-worth of hiding.
            if enabled && self.geometry == Some(geometry) {
                let since = *self.hidden_since.get_or_insert(now);
                if now.saturating_sub(since) >= REPAINT_HIDE_GRACE {
                    self.reset();
                }
            } else {
                self.reset();
            }
            return settled;
        };
        let hidden_too_long = self
            .hidden_since
            .take()
            .is_some_and(|since| now.saturating_sub(since) >= REPAINT_HIDE_GRACE);
        if hidden_too_long || self.geometry != Some(geometry) {
            self.reset();
            self.geometry = Some(geometry);
        }
        let position = self.motion.update(
            Position::new(col as f64, row as f64),
            now,
            enabled,
            !geometry.alternate,
            geometry.grid.0,
        );
        let on_cell = position.col == col as f64 && position.row == row as f64;
        CaretFrame {
            paint: if !enabled || on_cell {
                CursorPaint::Settled
            } else {
                CursorPaint::Moving(position)
            },
            more_frames: enabled && self.motion.active(),
        }
    }
}

impl TerminalView {
    /// Where to draw the caret for `cursor`, given the layout this frame is
    /// painted with.
    ///
    /// `cursor` is the cell the grid names, or `None` when the program has the
    /// caret hidden. `input_bar` is the prompt editor being up: its caret is
    /// the one the user is watching, and the grid's cursor underneath it is
    /// not visible at all. `focused` is the window's focus: an unfocused pane
    /// draws an outline caret nobody is following, and has no reason to pay
    /// for frames.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::terminal) fn visual_cursor(
        &mut self,
        cursor: Option<(usize, usize)>,
        geometry: CursorGeometry,
        at_bottom: bool,
        input_bar: bool,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CursorPaint {
        let now = self.cursor_animation.clock.elapsed();
        let enabled = cx
            .try_global::<Config>()
            .is_some_and(|config| config.cursor_motion == MotionSetting::Smooth)
            && focused
            && self.displayed.load(std::sync::atomic::Ordering::Relaxed)
            && at_bottom
            && !input_bar
            && self.marked_text.is_empty();
        let frame = self.cursor_animation.frame(cursor, geometry, enabled, now);
        // Frame demand: a slide needs the next frame to move in, and a held
        // retreat needs frames to be confirmed by. Nothing is asked for once
        // the caret has arrived, so an idle pane pays nothing.
        if frame.more_frames && !self.cursor_animation.frame_pending {
            self.cursor_animation.frame_pending = true;
            // The callback belongs to this view: no timer, no global
            // animation, and nothing left running once the slide settles.
            cx.on_next_frame(window, |view, _, cx| {
                view.cursor_animation.frame_pending = false;
                if view.displayed.load(std::sync::atomic::Ordering::Relaxed)
                    && view.cursor_animation.hidden_since.is_none()
                    && view.cursor_animation.motion.active()
                {
                    cx.notify();
                }
            });
        }
        frame.paint
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn geometry(grid: (usize, usize)) -> CursorGeometry {
        CursorGeometry {
            grid,
            metrics: (8., 17., 1.),
            offset: 0,
            frac: 0.,
            input_shift: 0,
            alternate: false,
        }
    }

    fn caret(col: usize, row: usize) -> Option<(usize, usize)> {
        Some((row, col))
    }

    #[test]
    fn a_moving_caret_slides_and_asks_for_the_frames_it_needs() {
        let mut animation = CursorAnimation::default();
        let layout = geometry((80, 24));
        // The first frame places the caret, and a settled caret wants no
        // further frames at all.
        let first = animation.frame(caret(0, 0), layout, true, at(0));
        assert_eq!(first.paint, CursorPaint::Settled);
        assert!(!first.more_frames, "an idle pane must not ask for frames");

        // Four cells on, the caret is drawn where it was — the cell it is
        // heading for is not the cell it is on.
        let start = animation.frame(caret(4, 0), layout, true, at(0));
        assert_eq!(start.paint, CursorPaint::Moving(Position::new(0.0, 0.0)));
        assert!(start.more_frames);

        // Half of the 90 ms in, it is between the two cells.
        let halfway = animation.frame(caret(4, 0), layout, true, at(45));
        match halfway.paint {
            CursorPaint::Moving(position) => {
                assert!(position.col > 3.0 && position.col < 4.0, "{position:?}");
            }
            other => panic!("expected a caret in flight, got {other:?}"),
        }
        assert!(halfway.more_frames);

        // And it arrives on the cell with nothing left to do.
        let landed = animation.frame(caret(4, 0), layout, true, at(90));
        assert_eq!(landed.paint, CursorPaint::Settled);
        assert!(!landed.more_frames);
    }

    #[test]
    fn with_the_setting_off_the_caret_snaps_and_asks_for_nothing() {
        let mut animation = CursorAnimation::default();
        let layout = geometry((80, 24));
        animation.frame(caret(0, 0), layout, true, at(0));
        animation.frame(caret(4, 0), layout, true, at(0));
        let off = animation.frame(caret(4, 0), layout, false, at(10));
        assert_eq!(off.paint, CursorPaint::Settled);
        assert!(!off.more_frames);
        // Turning it back on starts from where the caret actually is, not
        // from a stale position held while it was off.
        let on = animation.frame(caret(8, 0), layout, true, at(10));
        assert_eq!(on.paint, CursorPaint::Moving(Position::new(4.0, 0.0)));
    }

    #[test]
    fn a_changed_layout_drops_the_slide() {
        let mut animation = CursorAnimation::default();
        animation.frame(caret(0, 0), geometry((80, 24)), true, at(0));
        animation.frame(caret(4, 0), geometry((80, 24)), true, at(0));
        // A resize moves the cells under the caret: the slide describes a
        // surface that is gone, so the caret is taken at the grid's word.
        let resized = animation.frame(caret(4, 0), geometry((81, 24)), true, at(10));
        assert_eq!(resized.paint, CursorPaint::Settled);
        assert!(
            !resized.more_frames,
            "the dropped slide keeps asking for nothing"
        );
        // The next move slides from the cell the caret snapped to.
        let next = animation.frame(caret(8, 0), geometry((81, 24)), true, at(10));
        assert_eq!(next.paint, CursorPaint::Moving(Position::new(4.0, 0.0)));
    }

    #[test]
    fn a_repaint_hide_holds_the_trajectory_but_a_long_one_drops_it() {
        let mut animation = CursorAnimation::default();
        let layout = geometry((80, 24));
        animation.frame(caret(0, 0), layout, true, at(0));
        animation.frame(caret(4, 0), layout, true, at(0));
        // Mid-slide, a program hides the caret for the frame or two it spends
        // repainting its line. Nothing is drawn, and the slide is kept.
        let hidden = animation.frame(None, layout, true, at(20));
        assert_eq!(hidden.paint, CursorPaint::Settled);
        assert!(!hidden.more_frames, "nothing is drawn while it is hidden");
        match animation.frame(caret(4, 0), layout, true, at(45)).paint {
            CursorPaint::Moving(position) => {
                assert!(
                    position.col > 2.0,
                    "the slide resumed from the start: {position:?}"
                );
            }
            other => panic!("the slide should have survived the repaint, got {other:?}"),
        }

        // A hide that lasts is a program with no caret. The trajectory goes
        // with it, and the next position is taken as it is rather than slid
        // into from a position that was true a long time ago.
        animation.frame(caret(8, 0), layout, true, at(200));
        animation.frame(None, layout, true, at(210));
        animation.frame(None, layout, true, at(500));
        assert_eq!(
            animation.frame(caret(12, 0), layout, true, at(500)).paint,
            CursorPaint::Settled,
            "a long hide must not leave a slide behind it"
        );
    }
}
