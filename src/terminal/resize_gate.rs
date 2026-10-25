//! Trailing-edge coalescing of grid-size demands during width drags.
//!
//! A width drag storms [`TerminalView::set_grid_size`] with every intermediate
//! column count. Each one that reaches the terminal costs a full-grid reflow
//! (O(all history cells)), a non-incremental republication of every row, and a
//! ConPTY/shell repaint whose output re-enters the stream — dozens of
//! full-history passes per drag on a long session. The gate keeps the
//! foreground honest instead: the first width change commits live, later ones
//! are held, and only the newest held demand is ever released, when either
//!
//! * the width has been quiet for [`RESIZE_COMMIT_QUIET`] — the drag ended or
//!   paused, the ideal moment to converge — or
//! * the commit cadence allows another ([`RESIZE_COMMIT_MIN_INTERVAL`]), so a
//!   continuous drag still updates a few times a second instead of freezing.
//!
//! Nothing is ever dropped: a held demand survives until a newer demand
//! supersedes it or a commit path releases it, and the release always carries
//! the latest width, never one the user has already dragged past. Rows-only
//! changes reflow nothing and stay live, and small panes (history under
//! [`RESIZE_GATE_HISTORY_ROWS`]) keep today's per-width live behavior — their
//! reflow is single-digit milliseconds and live rewrap reads better there.

use std::time::{Duration, Instant};

use gpui::Pixels;

/// How long the width must stop changing before a held demand is committed by
/// the quiet timer. Short enough that the post-drag layout lands unnoticed;
/// long enough that a continuous drag never lets it fire.
pub(super) const RESIZE_COMMIT_QUIET: Duration = Duration::from_millis(150);

/// Minimum spacing between width commits. Caps the full-history passes a
/// continuous drag can demand; between escapes the quiet timer owns
/// convergence whenever the pointer stops.
pub(super) const RESIZE_COMMIT_MIN_INTERVAL: Duration = Duration::from_millis(250);

/// History rows at which holding kicks in. Below this a full reflow is cheap
/// enough to run per width change, and live rewrap is the better experience.
pub(super) const RESIZE_GATE_HISTORY_ROWS: usize = 2_000;

/// One grid-size demand as the element laid it out, with the cell metrics it
/// was measured against. Held demands carry their own metrics so a release
/// commits exactly what was demanded, not what a later frame happened to pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GridDemand {
    pub cols: usize,
    pub rows: usize,
    pub cell_w: Pixels,
    pub line_h: Pixels,
    pub scale: f32,
}

/// State of the width-commit gate. Pure decision logic — the view supplies
/// `Instant::now()` and owns the quiet timer, so every rule here is testable
/// against a synthetic clock.
pub(super) struct ResizeGate {
    /// The newest held demand. `None` between drags; cleared by every commit.
    pending: Option<GridDemand>,
    /// When the last demand was actually committed to the terminal. `None`
    /// until the first width change of the pane's life.
    last_commit: Option<Instant>,
    /// Bumped by every hold. Only the timer armed by the newest hold may
    /// commit on quiet — an earlier one firing mid-storm means nothing is
    /// quiet yet.
    epoch: u64,
}

impl Default for ResizeGate {
    fn default() -> Self {
        Self {
            pending: None,
            last_commit: None,
            epoch: 0,
        }
    }
}

impl ResizeGate {
    /// Whether `demand` should be held rather than committed now.
    ///
    /// `committed_cols` is the width the terminal already holds; rows-only
    /// changes and no-ops pass through. `history_rows` decides whether the
    /// pane is big enough for holding to pay for itself.
    pub(super) fn should_hold(
        &self,
        demand: GridDemand,
        committed_cols: usize,
        history_rows: usize,
        history_threshold: usize,
        now: Instant,
    ) -> bool {
        if demand.cols == committed_cols {
            return false;
        }
        if history_rows < history_threshold {
            return false;
        }
        match self.last_commit {
            // The first width change commits: there is no storm yet, and the
            // pane deserves an immediate answer to its first layout.
            None => false,
            Some(at) => now.duration_since(at) < RESIZE_COMMIT_MIN_INTERVAL,
        }
    }

    /// Hold `demand` as the newest pending width. Returns the epoch that owns
    /// the quiet timer for this hold; a later hold invalidates it.
    pub(super) fn hold(&mut self, demand: GridDemand) -> u64 {
        self.pending = Some(demand);
        self.epoch += 1;
        self.epoch
    }

    /// The held demand, if holding it any longer would break the commit
    /// cadence. The frame tick's escape for continuous drags, where the quiet
    /// timer keeps being re-armed out of existence.
    pub(super) fn release_due(&mut self, now: Instant) -> Option<GridDemand> {
        let pending = self.pending?;
        let due = self
            .last_commit
            .is_none_or(|at| now.duration_since(at) >= RESIZE_COMMIT_MIN_INTERVAL);
        if due {
            self.pending = None;
            Some(pending)
        } else {
            None
        }
    }

    /// The held demand, but only for the timer armed by the newest hold.
    /// Mid-storm timers from superseded holds are told there is nothing to do.
    pub(super) fn release_quiet(&mut self, epoch: u64) -> Option<GridDemand> {
        if self.epoch != epoch {
            return None;
        }
        self.pending.take()
    }

    /// Record a width commit. The view marks only commits that changed the
    /// column count — rows-only and no-op calls must not refresh the clock,
    /// or a drag's between-widths frames would let every width change
    /// through. A commit supersedes any held demand.
    pub(super) fn committed(&mut self, now: Instant) {
        self.last_commit = Some(now);
        self.pending = None;
    }

    /// Drop any held demand without spending the cadence. The newest demand
    /// was just committed live at the committed width — a rows-only or no-op
    /// call, possibly the user dragging back — so nothing older may land
    /// after it.
    pub(super) fn superseded(&mut self) {
        self.pending = None;
    }

    /// Take the held demand unconditionally. Test-only: the quiet timer and
    /// the cadence escape are the production release paths.
    #[cfg(test)]
    pub(super) fn release_for_test(&mut self) -> Option<GridDemand> {
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    fn demand(cols: usize) -> GridDemand {
        GridDemand {
            cols,
            rows: 24,
            cell_w: px(8.),
            line_h: px(17.),
            scale: 1.,
        }
    }

    /// Instants are relative to one arbitrary origin; `duration_since` is all
    /// the gate ever asks of them.
    fn at(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn the_first_width_change_commits_immediately() {
        let gate = ResizeGate::default();
        assert!(!gate.should_hold(demand(120), 100, 10_000, 2_000, at(0)));
    }

    #[test]
    fn a_second_width_within_the_interval_is_held() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        assert!(gate.should_hold(demand(120), 100, 10_000, 2_000, at(50)));
        let epoch = gate.hold(demand(120));
        assert_eq!(epoch, 1);
    }

    #[test]
    fn rows_only_and_small_panes_stay_live() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        // Rows changed, width did not: no reflow, no reason to wait.
        assert!(!gate.should_hold(demand(100), 100, 10_000, 2_000, at(50)));
        // A pane with almost no history reflows in single-digit milliseconds.
        assert!(!gate.should_hold(demand(120), 100, 50, 2_000, at(50)));
    }

    #[test]
    fn the_quiet_release_belongs_to_the_newest_hold_only() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        gate.hold(demand(120));
        let newest = gate.hold(demand(132));
        assert_eq!(
            gate.release_quiet(newest - 1),
            None,
            "a timer superseded by a later hold fires on a width that is no longer quiet"
        );
        assert_eq!(gate.release_quiet(newest), Some(demand(132)));
        assert_eq!(gate.release_quiet(newest), None, "a release never repeats");
    }

    #[test]
    fn the_cadence_escape_releases_only_once_the_interval_passes() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        gate.hold(demand(132));
        assert_eq!(gate.release_due(at(100)), None);
        assert_eq!(gate.release_due(at(250)), Some(demand(132)));
        assert_eq!(gate.release_due(at(251)), None);
    }

    #[test]
    fn only_the_newest_demand_is_ever_released() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        gate.hold(demand(120));
        let newest = gate.hold(demand(132));
        assert_eq!(gate.release_quiet(newest), Some(demand(132)));
        // And a commit clears the hold: the released width lands exactly once.
        gate.committed(at(160));
        assert_eq!(gate.release_quiet(newest), None);
    }

    #[test]
    fn a_live_commit_at_the_committed_width_supersedes_the_hold() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        gate.hold(demand(132));
        // The user dragged back: the newest demand went through live.
        gate.superseded();
        assert_eq!(
            gate.release_for_test(),
            None,
            "a superseded hold never lands"
        );
    }

    #[test]
    fn rows_only_commits_do_not_refresh_the_cadence_clock() {
        let mut gate = ResizeGate::default();
        gate.committed(at(0));
        gate.superseded();
        // Without this, a drag's between-widths frames would make every
        // width change look cadence-legal and the gate would hold nothing.
        assert!(gate.should_hold(demand(120), 100, 10_000, 2_000, at(150)));
    }
}
