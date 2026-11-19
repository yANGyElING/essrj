//! The rail's "right width": fit the titles, then let the pointer detour.
//!
//! The sidebar's width was a number the user owned outright. This module gives
//! it a resting place derived from what the rail actually holds:
//!
//! 1. Measure every session title. Fit the 80th percentile, not the longest —
//!    one unusually long title should ellipsize, not widen the whole rail, and
//!    the handful of ordinary titles should all read in full.
//! 2. Never go below [`COMFY`] (the config's default width) when the titles
//!    are short; a rail that hugs two-word labels feels cramped, not smart.
//! 3. Cap the resting width at [`MAX_IDEAL`] and at [`VIEWPORT_SHARE`] of the
//!    window, so a laptop screen does not lose its editor to a chatty title.
//!
//! Around that resting width sits a magnetic field. A drag is 1:1 until it
//! comes within [`ATTRACT`] of the ideal, where it is pulled toward it with a
//! smoothstep that reaches full lock at [`LOCK`]; letting go within
//! [`RELEASE`] hands the width to the restoring spring. The rails
//! ([`MIN_PX`] and [`rail_max_px`]) are the same ones the layout applies, so
//! the gesture cannot promise a width the window will not paint.
//!
//! The restore itself is a closed-form damped oscillator: `gpui` renders at
//! whatever cadence the compositor gives it, so integrating frame by frame
//! (as the HTML reference did with `requestAnimationFrame`) would make the
//! same gesture settle differently on a 60Hz and a 144Hz display. Sampling the
//! analytic solution keeps the feel identical and the tests deterministic.
use std::time::{Duration, Instant};

/// The width a rail with short titles keeps. Matches
/// `config::default_sidebar_width`, so "auto" never feels narrower than the
/// width a fresh install used to ship with.
pub(super) const COMFY: f32 = 260.;
/// The widest the titles may push the resting width.
pub(super) const MAX_IDEAL: f32 = 420.;
/// No resting width takes more than this share of the window.
pub(super) const VIEWPORT_SHARE: f32 = 0.42;
/// The rail's hard floor, matching the divider's own minimum.
pub(super) const MIN_PX: f32 = 180.;
/// Air left after the fitted title, so the row's trailing mark never touches
/// the text it sits beside.
pub(super) const BREATH: f32 = 4.;

/// Inside this distance the drag is held exactly at the ideal.
pub(super) const LOCK: f32 = 26.;
/// Where the magnetic field starts pulling.
pub(super) const ATTRACT: f32 = 80.;
/// A release inside this distance is caught by the spring.
pub(super) const RELEASE: f32 = 86.;
/// The release snap: a little overshoot, the way a magnet lets go late.
pub(super) const SNAP_SPRING: (f32, f32) = (520., 38.);
/// The automatic follow: softer, and critically damped, so titles changing
/// under the user do not bounce the layout.
pub(super) const AUTO_SPRING: (f32, f32) = (280., 34.);

/// How long either spring is sampled before it is declared landed. Both
/// curves are below a tenth of a pixel well before this.
const SPRING_LEN: Duration = Duration::from_millis(520);

/// Pointer travel below this is a click, not a drag. Trackpad drift on a
/// button press must not count as a gesture: a "drag" would turn auto mode off
/// and save a width the user never asked for.
const DRAG_SLOP: f32 = 2.;

/// Gesture data survives repainting: every move redraws the sidebar.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WidthDrag {
    pub(crate) offset: f32,
    /// The width the grab started from, so the slop accumulates over the
    /// whole gesture rather than resetting on every event.
    start: f32,
    pub(crate) last: f32,
    pub(crate) at: Instant,
    pub(crate) speed: f32,
    pub(crate) moved: bool,
}

impl WidthDrag {
    pub(crate) fn new(pointer: f32, width: f32, now: Instant) -> Self {
        Self {
            offset: pointer - width,
            start: width,
            last: width,
            at: now,
            speed: 0.,
            moved: false,
        }
    }

    pub(crate) fn update(&mut self, pointer: f32, now: Instant) -> f32 {
        let raw = pointer - self.offset;
        let dt = now
            .saturating_duration_since(self.at)
            .as_secs_f32()
            .max(1. / 240.);
        self.speed = (raw - self.last) / dt;
        self.moved |= (raw - self.start).abs() > DRAG_SLOP;
        self.last = raw;
        self.at = now;
        raw
    }

    pub(crate) fn release_speed(&self, now: Instant) -> f32 {
        if now.saturating_duration_since(self.at) > Duration::from_millis(80) {
            0.
        } else {
            self.speed.clamp(-2400., 2400.) * 0.55
        }
    }
}

/// What an ideal-width measurement was taken over. The render caches the
/// result under this key: shaping a dozen labels is cheap but not free, and a
/// drag repaints on every pointer event.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FitKey {
    pub(crate) titles: Vec<String>,
    /// The face the titles are shaped in: a theme font switch changes every
    /// measured width without touching the labels.
    pub(crate) font: String,
    pub(crate) rem: u32,
    pub(crate) viewport: u32,
    pub(crate) layout_max: u32,
}

impl FitKey {
    pub(crate) fn new(
        titles: &[String],
        font: &str,
        rem: f32,
        viewport: f32,
        layout_max: f32,
    ) -> Self {
        Self {
            titles: titles.to_vec(),
            font: font.to_owned(),
            rem: rem.to_bits(),
            viewport: viewport.to_bits(),
            layout_max: layout_max.to_bits(),
        }
    }
}

/// The width that fits the rail's titles.
///
/// `widths` is every visible title's measured width, `chrome` what a row
/// spends on everything that is not text, `viewport` the window width and
/// `layout_max` the cap the surrounding columns already impose.
pub(super) fn ideal_px(widths: &mut [f32], chrome: f32, viewport: f32, layout_max: f32) -> f32 {
    let cap = rail_max_px(viewport, layout_max);
    let floor = COMFY.min(cap);
    if widths.is_empty() {
        return floor;
    }
    widths.sort_by(f32::total_cmp);
    let n = widths.len();
    // Widen for all but one title, at the 80th percentile: with five rows the
    // fourth-widest sets the width, so the longest row keeps its ellipsis.
    let idx = (n.saturating_sub(2)).min((n as f32 * 0.8).ceil() as usize - 1);
    let need = (widths[idx] + chrome + BREATH).ceil();
    need.max(floor).min(cap)
}

/// The widest the rail may be, whether the titles ask for it or the user
/// drags for it: the columns beside it and the window both get a say.
pub(super) fn rail_max_px(viewport: f32, layout_max: f32) -> f32 {
    layout_max
        .min(MAX_IDEAL)
        .min((viewport * VIEWPORT_SHARE).round())
        .max(MIN_PX)
}

/// Where a raw drag width lands once the magnet has had its say.
pub(super) fn magnetized(raw: f32, ideal: f32) -> f32 {
    let d = raw - ideal;
    let ad = d.abs();
    if ad <= LOCK {
        return ideal;
    }
    if ad < ATTRACT {
        // Full pull at `LOCK`, none at `ATTRACT`, meeting both ends without a
        // step: smoothstep rather than a linear ramp.
        let t = (ATTRACT - ad) / (ATTRACT - LOCK);
        let pull = LOCK * (t * t * (3. - 2. * t));
        return raw - d.signum() * pull;
    }
    raw
}

/// A width travelling on a damped spring, sampled at an arbitrary time.
///
/// The initial velocity is what makes a release feel continuous with the
/// gesture: the rail keeps the speed the pointer had and decelerates from it.
#[derive(Clone, Copy, Debug)]
pub(super) struct WidthSpring {
    from: f32,
    target: f32,
    velocity: f32,
    omega: f32,
    zeta: f32,
    started: Instant,
}

impl WidthSpring {
    /// Release `from` toward `target` with the pointer's `velocity` (px/s),
    /// on a spring of `stiffness` and `damping` in CSS units.
    pub(super) fn new(
        now: Instant,
        from: f32,
        target: f32,
        velocity: f32,
        (stiffness, damping): (f32, f32),
    ) -> Self {
        let omega = stiffness.max(1.).sqrt();
        Self {
            from,
            target,
            velocity,
            omega,
            zeta: damping / (2. * omega),
            started: now,
        }
    }

    pub(super) fn target(&self) -> f32 {
        self.target
    }

    /// Whether another frame is still needed.
    pub(super) fn running(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) < SPRING_LEN
    }

    /// Where the width is drawn at `now`.
    pub(super) fn value(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.started).as_secs_f32();
        if t >= SPRING_LEN.as_secs_f32() {
            return self.target;
        }
        let d = self.from - self.target;
        let v = self.velocity;
        let (w, z) = (self.omega, self.zeta);
        let displacement = if z < 1. - 1e-3 {
            // Underdamped: overshoots once, then settles.
            let wd = w * (1. - z * z).sqrt();
            let b = (v + z * w * d) / wd;
            (-z * w * t).exp() * (d * (wd * t).cos() + b * (wd * t).sin())
        } else if z <= 1. + 1e-3 {
            // Critically damped: the fastest approach that never crosses.
            (d + (v + w * d) * t) * (-w * t).exp()
        } else {
            // Overdamped: two real roots, no crossing.
            let root = w * (z * z - 1.).sqrt();
            let (r1, r2) = (-z * w + root, -z * w - root);
            let a = (v - r2 * d) / (r1 - r2);
            let b = d - a;
            a * (r1 * t).exp() + b * (r2 * t).exp()
        };
        self.target + displacement
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(offset: Duration) -> Instant {
        Instant::now() + offset
    }

    #[test]
    fn dragging_keeps_the_grab_offset_and_release_drops_stale_velocity() {
        let now = Instant::now();
        let mut drag = WidthDrag::new(303., 300., now);
        assert_eq!(drag.update(313., now + Duration::from_millis(10)), 310.);
        assert!(drag.moved);
        assert!((drag.release_speed(now + Duration::from_millis(20)) - 550.).abs() < 0.01);
        assert_eq!(drag.release_speed(now + Duration::from_millis(100)), 0.);
        // This is the same Copy stored in the app cell between rendered frames.
        let mut next_frame = drag;
        assert_eq!(
            next_frame.update(323., now + Duration::from_millis(30)),
            320.
        );
        assert!(next_frame.moved);
    }

    #[test]
    fn jitter_on_a_click_is_not_a_drag() {
        let now = Instant::now();
        let mut drag = WidthDrag::new(300., 300., now);
        // Sub-pixel drift either side of the press, over several events.
        for (step, pointer) in [(10, 300.4), (20, 299.6), (30, 300.8)] {
            drag.update(pointer, now + Duration::from_millis(step));
        }
        assert!(!drag.moved);
        // Once the gesture travels past the slop it is a drag and stays one,
        // even if the pointer comes back to where it started.
        drag.update(303., now + Duration::from_millis(40));
        assert!(drag.moved);
        drag.update(300., now + Duration::from_millis(50));
        assert!(drag.moved);
    }

    #[test]
    fn ordinary_titles_set_the_width_and_one_outlier_does_not() {
        let mut widths = vec![180., 188., 190., 196., 572.];
        let ideal = ideal_px(&mut widths, 85., 1400., 700.);
        // The 80th percentile of five is the fourth: 196 + 85 + 4 = 285.
        assert_eq!(ideal, 285.);
        assert!(
            ideal < 572. + 85.,
            "the outlier widened the whole rail instead of eliding"
        );
    }

    #[test]
    fn short_titles_still_keep_the_comfortable_floor() {
        let mut widths = vec![70., 78., 84.];
        assert_eq!(ideal_px(&mut widths, 85., 1400., 700.), COMFY);
    }

    #[test]
    fn no_titles_is_the_comfortable_floor() {
        assert_eq!(ideal_px(&mut [], 85., 1400., 700.), COMFY);
    }

    #[test]
    fn a_long_title_fits_when_it_is_the_only_one_that_matters() {
        // Two rows: the shorter one sets the width; the longer one elides.
        let mut widths = vec![250., 400.];
        assert_eq!(ideal_px(&mut widths, 85., 1400., 700.), 250. + 85. + 4.);
    }

    #[test]
    fn the_ideal_obeys_the_layout_cap_and_the_viewport_share() {
        let mut widths = vec![900.];
        let narrow = ideal_px(&mut widths, 85., 800., 700.);
        assert_eq!(narrow, (800. * VIEWPORT_SHARE).round());
        // A hand drag is held to the same ceiling, so "auto" and the pointer
        // cannot disagree about how wide the rail is allowed to be.
        assert_eq!(rail_max_px(800., 700.), narrow);
        // A window so narrow that the other columns leave less than the rail's
        // floor still hands the divider its minimum, not a negative budget.
        assert_eq!(rail_max_px(800., 120.), MIN_PX);
        let short = ideal_px(&mut widths, 85., 2000., 300.);
        assert_eq!(short, 300.);
        let capped = ideal_px(&mut widths, 85., 2000., 900.);
        assert_eq!(capped, MAX_IDEAL);
    }

    #[test]
    fn the_magnet_locks_attracts_and_lets_go() {
        let ideal = 300.;
        assert_eq!(magnetized(300. + LOCK - 1., ideal), ideal);
        assert_eq!(magnetized(300. - LOCK, ideal), ideal);
        // Halfway through the field the pull is half a lock.
        let mid = magnetized(300. + (LOCK + ATTRACT) / 2., ideal);
        assert!((mid - (300. + (LOCK + ATTRACT) / 2. - LOCK / 2.)).abs() < 0.01);
        // Outside the field the pointer owns the width.
        assert_eq!(magnetized(300. + ATTRACT, ideal), 380.);
        // Symmetric.
        assert_eq!(
            magnetized(200., ideal),
            2. * ideal - magnetized(400., ideal)
        );
    }

    #[test]
    fn the_field_is_continuous_at_both_edges() {
        let ideal = 300.;
        // Just inside the lock the pull is already the full lock, so the
        // width meets the held ideal; just outside the field the pull is
        // zero, so it meets the raw pointer.
        let just_in = magnetized(ideal + LOCK + 0.001, ideal);
        assert!((just_in - ideal).abs() < 0.01);
        let just_out = magnetized(ideal + ATTRACT - 0.001, ideal);
        assert!((just_out - (ideal + ATTRACT - 0.001)).abs() < 0.01);
    }

    #[test]
    fn a_spring_leaves_from_where_it_is_and_lands_on_target() {
        let now = at(Duration::ZERO);
        let spring = WidthSpring::new(now, 340., 302., 0., AUTO_SPRING);
        assert!((spring.value(now) - 340.).abs() < 0.001);
        assert!(spring.running(now));
        let landed = now + SPRING_LEN;
        assert_eq!(spring.value(landed), 302.);
        assert!(!spring.running(landed));
    }

    #[test]
    fn a_seeded_spring_keeps_the_pointer_speed() {
        let now = at(Duration::ZERO);
        let seeded = WidthSpring::new(now, 302., 302., 900., SNAP_SPRING);
        let still = WidthSpring::new(now, 302., 302., 0., SNAP_SPRING);
        assert!(seeded.value(now + Duration::from_millis(16)) > 302.5);
        assert!(still.value(now + Duration::from_millis(16)) < 302.5);
    }

    #[test]
    fn the_auto_spring_never_overshoots() {
        let now = at(Duration::ZERO);
        let spring = WidthSpring::new(now, 240., 302., 0., AUTO_SPRING);
        for step in 1..80 {
            let t = now + Duration::from_millis(step * 8);
            let v = spring.value(t);
            assert!(v <= 302. + 0.001, "overshot to {v} at {t:?}");
            assert!(v >= 240. - 0.001);
        }
    }
}
