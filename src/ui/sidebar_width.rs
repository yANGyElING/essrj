//! The rail's magnetic centre: fit the titles, then let the pointer detour.
//!
//! The sidebar's width stays a number the user owns. This module computes the
//! point the divider snaps to from what the rail actually holds:
//!
//! 1. Measure every session title. Fit the 80th percentile, not the longest —
//!    one unusually long title should ellipsize, not widen the whole rail, and
//!    the handful of ordinary titles should all read in full.
//! 2. Never go below [`COMFY`] (the config's default width) when the titles
//!    are short; a rail that hugs two-word labels feels cramped, not smart.
//! 3. Cap the centre at [`MAX_IDEAL`] and at [`VIEWPORT_SHARE`] of the window,
//!    so a laptop screen does not lose its editor to a chatty title.
//!
//! Dynamic titles move that centre, never the width itself. Around the
//! centre sits a magnetic field: the pointer owns the width 1:1 until it comes
//! within [`ATTRACT`], then the travel it passes on is compressed by a
//! smoothstep that is strongest under the centre (only [`PASS_THROUGH`] of the
//! pointer's travel reaches the width there) and back to 1:1 at the edge of the field. Nothing latches and
//! nothing holds: the divider keeps following the hand through the field, it
//! only slows as it crosses the width the titles ask for, so a continuous drag
//! never sticks under the pointer. Letting go within [`SNAP_RADIUS`] hands the
//! width to the restoring spring.
//! Double-clicking
//! uses the same centre for a one-shot fit. The rails ([`MIN_PX`] and
//! [`rail_max_px`]) are the same ones the layout applies, so the gesture
//! cannot promise a width the window will not paint.
//!
//! The restore itself is a closed-form damped oscillator: `gpui` renders at
//! whatever cadence the compositor gives it, so integrating frame by frame
//! (as the HTML reference did with `requestAnimationFrame`) would make the
//! same gesture settle differently on a 60Hz and a 144Hz display. Sampling the
//! analytic solution keeps the feel identical and the tests deterministic.
use std::time::{Duration, Instant};

/// The width a rail with short titles keeps as its magnetic centre. Matches
/// `config::default_sidebar_width`, so a short list snaps to the width a
/// fresh install ships with.
pub(super) const COMFY: f32 = 260.;
/// The widest the titles may push the magnetic centre.
pub(super) const MAX_IDEAL: f32 = 420.;
/// No magnetic centre takes more than this share of the window.
pub(super) const VIEWPORT_SHARE: f32 = 0.42;
/// The rail's hard floor, matching the divider's own minimum.
pub(super) const MIN_PX: f32 = 180.;
/// Air left after the fitted title, so the row's trailing mark never touches
/// the text it sits beside.
pub(super) const BREATH: f32 = 4.;

/// The radius of the local field around the fitted title width. Outside it,
/// travel is 1:1.
pub(super) const ATTRACT: f32 = 44.;
/// The share of the pointer's travel that reaches the width at the very
/// centre of the field. The rest is dampened: strongest under the fitted
/// width, easing to nothing at [`ATTRACT`]. Named for what passes through,
/// not for the resistance, so the number reads the way the curve does.
const PASS_THROUGH: f32 = 0.32;
/// A release this close to the centre is still caught by the spring. Small on
/// purpose — the field slows the divider, it does not take the width away
/// from the hand that has already chosen one.
pub(super) const SNAP_RADIUS: f32 = 10.;

/// Stages share the actual rendered icon slot, not a separate pixel guess.
pub(super) fn icon_only(width: f32, icon: f32) -> bool {
    width < icon * 2.5
}

pub(super) fn icon_rest(icon: f32) -> f32 {
    icon * 1.5
}

pub(super) fn should_collapse(raw: f32, icon: f32) -> bool {
    raw < icon * 1.2
}
/// The restore spring: a little overshoot, the way a magnet lets go late.
pub(super) const SNAP_SPRING: (f32, f32) = (520., 38.);
/// One-shot fit on a double-click: softer, and critically damped, so the rail
/// never bounces when it is asked to take a new width.
pub(super) const FIT_SPRING: (f32, f32) = (280., 34.);

/// How long the release and fit springs are sampled before landing.
const SPRING_LEN: Duration = Duration::from_millis(520);

/// A critically damped follower for the width a drag is asking for. The
/// target is the pointer's (already magnetized) width; the drawn width lags
/// behind it and catches up. ω = 33 gives the fast drag a visible lag while
/// slow drags settle within a couple of pixels of the hand.
pub(super) const DRAG_FOLLOW_OMEGA: f32 = 33.;
/// The same critical response expressed for the release spring, so the rail
/// keeps chasing its last target after the pointer lets go.
pub(super) const FOLLOW_SPRING: (f32, f32) = (
    DRAG_FOLLOW_OMEGA * DRAG_FOLLOW_OMEGA,
    2. * DRAG_FOLLOW_OMEGA,
);
/// Below this residual gap and speed the follower declares itself landed.
pub(super) const FOLLOW_LAND: f32 = 0.15;

/// Hard cap on a single sampled step so a stalled compositor cannot make the
/// closed-form solution explode.
const FOLLOW_DT_CAP: f32 = 1. / 30.;

#[derive(Clone, Copy, Debug)]
pub(super) struct WidthFollower {
    width: f32,
    target: f32,
    velocity: f32,
    at: Instant,
}

impl WidthFollower {
    pub(super) fn new(now: Instant, width: f32, target: f32) -> Self {
        Self {
            width,
            target,
            velocity: 0.,
            at: now,
        }
    }

    /// Re-aim at the pointer's current width, carrying the drawn value and
    /// velocity across so a fast stream of moves never snaps.
    pub(super) fn retarget(&mut self, now: Instant, target: f32) {
        self.advance(now);
        self.target = target;
        self.at = now;
    }

    /// Sample-and-advance. The drag handler calls this once per pointer event
    /// and the render loop calls it once per animation frame; committing the
    /// sampled width and velocity is what makes a long run of frames continue
    /// the same chase instead of recomputing one capped step forever.
    pub(super) fn advance(&mut self, now: Instant) -> f32 {
        let dt = now.saturating_duration_since(self.at).as_secs_f32();
        if dt <= 0. {
            return self.width;
        }
        let dt = dt.min(FOLLOW_DT_CAP);
        let d = self.width - self.target;
        let w = DRAG_FOLLOW_OMEGA;
        let v = self.velocity;
        let decay = (-w * dt).exp();
        self.width = self.target + (d + (v + w * d) * dt) * decay;
        self.velocity = (v - w * (v + w * d) * dt) * decay;
        self.at = now;
        self.width
    }

    pub(super) fn value(&self, now: Instant) -> f32 {
        let dt = now
            .saturating_duration_since(self.at)
            .as_secs_f32()
            .min(FOLLOW_DT_CAP);
        let d = self.width - self.target;
        let w = DRAG_FOLLOW_OMEGA;
        let v = self.velocity;
        let decay = (-w * dt).exp();
        self.target + (d + (v + w * d) * dt) * decay
    }

    pub(super) fn velocity_at(&self, now: Instant) -> f32 {
        let dt = now
            .saturating_duration_since(self.at)
            .as_secs_f32()
            .min(FOLLOW_DT_CAP);
        let d = self.width - self.target;
        let w = DRAG_FOLLOW_OMEGA;
        let v = self.velocity;
        let decay = (-w * dt).exp();
        (v - w * (v + w * d) * dt) * decay
    }

    pub(super) fn target(&self) -> f32 {
        self.target
    }

    /// Landed means the gap and the speed are both negligible.
    pub(crate) fn landed(&self, now: Instant) -> bool {
        (self.value(now) - self.target).abs() < FOLLOW_LAND && self.velocity_at(now).abs() < 2.
    }
}

/// Pointer travel below this is a click, not a drag. Trackpad drift on a
/// button press must not count as a gesture: a "drag" would save a width the
/// user never asked for.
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

    /// The width this drag asks for, with the magnet's resistance applied.
    /// Pure and stateless: the same pointer position always names the same
    /// width, so the divider cannot drift away from the hand.
    pub(crate) fn magnet_target(&self, ideal: f32) -> f32 {
        magnetized(self.last, ideal)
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
///
/// Outside [`ATTRACT`] the pointer owns the width. Inside, only
/// [`PASS_THROUGH`] of its travel reaches the width at the centre, easing smoothly to all of it at
/// the edge of the field: the closer the divider comes to the fitted width,
/// the heavier it gets, and the field ends without a step or a latch. The
/// curve is symmetric and strictly increasing, so crossing the centre in
/// either direction only slows the divider down.
pub(super) fn magnetized(raw: f32, ideal: f32) -> f32 {
    let d = raw - ideal;
    let ad = d.abs();
    if ad >= ATTRACT {
        return raw;
    }
    let t = ad / ATTRACT;
    let ease = t * t * (3. - 2. * t);
    ideal + d * (PASS_THROUGH + (1. - PASS_THROUGH) * ease)
}

/// How strongly the magnet holds a width, from 0 at the edge of the field to
/// 1 at the centre. Drives the grip and the readout as the divider approaches.
pub(super) fn magnet_strength(width: f32, ideal: f32) -> f32 {
    let ad = (width - ideal).abs();
    (1. - ad / ATTRACT).clamp(0., 1.)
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

    /// Re-aim a spring that is already following a drag. The rail keeps the
    /// value it has at `now` and eases from there to the new target, so a
    /// pointer event never makes it jump; starting at zero velocity keeps a
    /// fast stream of pointer events from accumulating overshoot.
    pub(super) fn retarget(&mut self, now: Instant, target: f32) {
        self.from = self.value(now);
        self.target = target;
        self.velocity = 0.;
        self.started = now;
    }

    /// Whether another frame is still needed.
    pub(super) fn running(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) < crate::ui::motion::scale(SPRING_LEN)
    }

    /// Where the width is drawn at `now`.
    pub(super) fn value(&self, now: Instant) -> f32 {
        // The spring is authored in seconds against `SPRING_LEN`; under
        // "Snappy" its clock runs faster so it lands in the shortened window.
        let length = crate::ui::motion::scale(SPRING_LEN);
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= length {
            return self.target;
        }
        let t = elapsed.as_secs_f32() * SPRING_LEN.as_secs_f32() / length.as_secs_f32();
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
    fn a_follower_advances_across_frames_without_stalling() {
        let start = at(Duration::ZERO);
        let mut follower = WidthFollower::new(start, 260., 420.);
        let first = follower.advance(start + Duration::from_millis(16));
        let second = follower.advance(start + Duration::from_millis(32));
        let later = follower.advance(start + Duration::from_millis(160));
        assert!(first > 260. && first < 420.);
        assert!(second > first && second < 420.);
        assert!(later > second && later < 420.);
        assert!(!follower.landed(start + Duration::from_millis(160)));
        let settled = follower.advance(start + Duration::from_secs(1));
        assert!(settled < 420.);
        assert!(follower.value(start + Duration::from_secs(2)) < 420.);
    }

    #[test]
    fn a_follower_is_critically_damped_and_does_not_cross() {
        let start = at(Duration::ZERO);
        let mut follower = WidthFollower::new(start, 260., 420.);
        for step in 1..=120 {
            let value = follower.advance(start + Duration::from_millis(step * 16));
            assert!(
                value <= 420.001,
                "follower crossed target at {step}: {value}"
            );
        }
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
        // A hand drag is held to the same ceiling, so the magnet and the
        // pointer cannot disagree about how wide the rail is allowed to be.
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
    fn the_magnet_resists_most_under_the_centre() {
        let ideal = 300.;
        assert_eq!(magnetized(ideal, ideal), ideal);
        // Under the centre only PASS_THROUGH of the pointer's travel reaches
        // the width: the divider is heaviest exactly where the titles fitted.
        let one = magnetized(ideal + 1., ideal) - ideal;
        assert!(
            (one - PASS_THROUGH).abs() < 0.005,
            "centre travel was {one}"
        );
        // Resistance eases off with distance and is gone at the field's edge.
        let mut last = 0.;
        for step in 1..=ATTRACT as usize {
            let at = magnetized(ideal + step as f32, ideal) - ideal;
            assert!(
                at > last,
                "the field reversed at {step}px: {at} after {last}"
            );
            assert!(
                at <= step as f32 + 0.001,
                "the field pushed past the pointer at {step}px: {at}"
            );
            last = at;
        }
        // Outside the field the pointer owns the width again, to the pixel.
        assert_eq!(magnetized(ideal + ATTRACT, ideal), ideal + ATTRACT);
        assert_eq!(magnetized(ideal - ATTRACT, ideal), ideal - ATTRACT);
        // And the field is symmetric.
        assert!(
            (magnetized(ideal - 40., ideal) - (2. * ideal - magnetized(ideal + 40., ideal))).abs()
                < 0.01
        );
    }

    /// A continuous drag passes straight through the magnet: the width keeps
    /// moving with the hand, frame after frame, with no flat band where the
    /// divider sits still under a travelling pointer.
    #[test]
    fn a_continuous_drag_crosses_the_magnet_without_sticking() {
        let ideal = 300.;
        let now = Instant::now();
        let mut drag = WidthDrag::new(ideal - 30., ideal - 30., now);
        let mut drawn = drag.magnet_target(ideal);
        for pointer in (-29..=30).map(|px| ideal + px as f32) {
            drag.last = pointer;
            let next = drag.magnet_target(ideal);
            assert!(
                next > drawn - 0.001,
                "the divider stalled at {pointer}px: {next} after {drawn}"
            );
            // No step: a pixel of pointer travel never moves the width more
            // than the curve's steepest slope allows.
            assert!(
                next - drawn < 2.,
                "a jump at {pointer}px: {drawn} -> {next}"
            );
            drawn = next;
        }
        assert!(
            drawn < ideal + 30. && drawn > ideal + 20.,
            "the field should still be resisting at 30px: {drawn}"
        );
        // And leaving it is exact again.
        drag.last = ideal + ATTRACT;
        assert_eq!(drag.magnet_target(ideal), ideal + ATTRACT);
    }

    #[test]
    fn stages_use_the_rendered_icon_unit_and_strict_boundaries() {
        for icon in [24., 28., 36.] {
            assert!(!icon_only(icon * 2.5, icon));
            assert!(icon_only(icon * 2.5 - 0.01, icon));
            assert_eq!(icon_rest(icon), icon * 1.5);
            assert!(!should_collapse(icon * 1.2, icon));
            assert!(should_collapse(icon * 1.2 - 0.01, icon));
            assert!(icon_only(icon_rest(icon), icon));
            assert!(!should_collapse(icon_rest(icon), icon));
            // The icon stage has no field of its own above the entry point.
            assert_eq!(magnetized(icon * 2.5, COMFY), icon * 2.5);
        }
    }

    #[test]
    fn the_field_is_continuous_at_the_outer_edge() {
        let ideal = 300.;
        let just_in = magnetized(ideal + ATTRACT - 0.001, ideal);
        assert!((just_in - (ideal + ATTRACT - 0.001)).abs() < 0.01);
        assert!((magnetized(ideal + 0.001, ideal) - ideal).abs() < 0.01);
    }

    #[test]
    fn the_magnet_strength_drives_the_feedback() {
        let ideal = 300.;
        assert_eq!(magnet_strength(ideal, ideal), 1.);
        assert_eq!(magnet_strength(ideal + ATTRACT, ideal), 0.);
        assert_eq!(magnet_strength(ideal - ATTRACT - 1., ideal), 0.);
        assert!(magnet_strength(ideal + ATTRACT / 2., ideal) > 0.4);
        // The readout's "caught" rung sits well inside the field, not at its
        // edge: the whole point is that the edge is not a state change.
        assert!(magnet_strength(ideal + ATTRACT / 2., ideal) < 0.55);
    }

    #[test]
    fn a_spring_leaves_from_where_it_is_and_lands_on_target() {
        let now = at(Duration::ZERO);
        let spring = WidthSpring::new(now, 340., 302., 0., FIT_SPRING);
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
    fn a_drag_spring_retargets_from_where_it_is() {
        let now = at(Duration::ZERO);
        let mut spring = WidthSpring::new(now, 340., 302., 0., FIT_SPRING);
        let later = now + Duration::from_millis(40);
        let current = spring.value(later);
        spring.retarget(later, 320.);
        // Retargeting does not move the rail; it only changes where it is
        // heading, which is what makes a stream of pointer events smooth.
        assert!((spring.value(later) - current).abs() < 0.001);
        assert_eq!(spring.target(), 320.);
        assert_eq!(spring.value(later + SPRING_LEN), 320.);
    }

    #[test]
    fn the_fit_spring_never_overshoots() {
        let now = at(Duration::ZERO);
        let spring = WidthSpring::new(now, 240., 302., 0., FIT_SPRING);
        for step in 1..80 {
            let t = now + Duration::from_millis(step * 8);
            let v = spring.value(t);
            assert!(v <= 302. + 0.001, "overshot to {v} at {t:?}");
            assert!(v >= 240. - 0.001);
        }
    }
}
