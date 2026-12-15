//! One presentation clock for every animation in the app.
//!
//! The persisted `animation_style` is mirrored into a process-wide cell here,
//! because most samplers run without an `App` to read `Config` from. `Config`
//! stays the only source of truth: [`sync`] is called when settings are
//! written, when the file is reloaded, and at launch.
//!
//! Two questions are answered here, and they are deliberately separate:
//!
//! * [`enabled`] — may a decorative transition run at all?
//! * [`scale`] — how long does a duration last under the current style?
//!
//! Keeping them apart is what lets a caller time a spring with `scale` while
//! its own start site decides whether to start it.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

const NATURAL: u8 = 0;
const SNAPPY: u8 = 1;
const OFF: u8 = 2;

/// How much shorter "Snappy" plays the authored durations, in tenths.
const SNAPPY_TENTHS: u128 = 6;

/// A duration a GPUI animation can be given when motion is off. Not zero: the
/// framework divides by the length to find progress, and a zero length would
/// make every frame a NaN instead of the last one.
const INSTANT: Duration = Duration::from_nanos(1);

static STYLE: AtomicU8 = AtomicU8::new(NATURAL);

fn style() -> u8 {
    STYLE.load(Ordering::Relaxed)
}

pub(crate) fn sync(cx: &gpui::App) {
    // The cell is process-wide and the tests in this binary run in parallel,
    // so one test's config must not retime another test's samplers. Production
    // has a single config, and this is the write that publishes it.
    if cfg!(test) {
        return;
    }
    use crate::core::config::{AnimationStyle, Config};
    let style = match cx.global::<Config>().animation_style {
        AnimationStyle::Natural => NATURAL,
        AnimationStyle::Snappy => SNAPPY,
        AnimationStyle::Off => OFF,
    };
    STYLE.store(style, Ordering::Relaxed);
}

/// Whether any decorative transition may run. OS Reduce Motion still wins:
/// "Natural" follows the OS, "Off" always settles immediately.
pub(crate) fn enabled() -> bool {
    enabled_for(style(), crate::ui::tab_strip::os_motion_enabled())
}

/// The terminal's own motion — the caret glide and smooth scrolling — is the
/// user's explicit per-feature choice (`cursor_motion`, `smooth_scroll`), so
/// only the app-wide "Off" overrides it. OS Reduce Motion governs decorative
/// transitions, not how the grid scrolls under the reader.
pub(crate) fn grid_motion_enabled() -> bool {
    style() != OFF
}

/// How long `length` lasts under the current style. A pure function of the
/// style, so a sampler reads the same clock in tests as in the app.
pub(crate) fn scale(length: Duration) -> Duration {
    scale_for(style(), length)
}

/// The same question asked in milliseconds, for the timers that clean up after
/// an animation.
pub(crate) fn duration(ms: u64) -> Duration {
    scale(Duration::from_millis(ms))
}

/// Elapsed real time as the animation clock sees it: a frame-step sampler
/// handed a stretched `dt` covers more ground per frame under "Snappy".
pub(crate) fn elapsed(dt: Duration) -> Duration {
    elapsed_for(style(), dt)
}

pub(crate) fn animation(length: Duration) -> gpui::Animation {
    gpui::Animation::new(scale(length))
}

fn elapsed_for(style: u8, dt: Duration) -> Duration {
    match style {
        SNAPPY => dt.div_f32(SNAPPY_TENTHS as f32 / 10.),
        _ => dt,
    }
}

fn scale_for(style: u8, length: Duration) -> Duration {
    if length.is_zero() {
        return length;
    }
    match style {
        OFF => INSTANT,
        // Integer arithmetic, so 300ms comes back as exactly 180ms and a
        // duration is never a nanosecond off the number the row shows.
        SNAPPY => {
            Duration::from_nanos((length.as_nanos() * SNAPPY_TENTHS / 10) as u64).max(INSTANT)
        }
        _ => length,
    }
}

fn enabled_for(style: u8, os_allows: bool) -> bool {
    style != OFF && os_allows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snappy_shortens_and_off_disables_without_touching_natural() {
        let length = Duration::from_millis(300);
        assert_eq!(scale_for(NATURAL, length), length);
        assert_eq!(scale_for(SNAPPY, length), Duration::from_millis(180));
        assert_eq!(scale_for(OFF, length), INSTANT);
        // A length already at zero is not a length to divide by.
        assert_eq!(scale_for(OFF, Duration::ZERO), Duration::ZERO);
        assert!(enabled_for(NATURAL, true));
        assert!(enabled_for(SNAPPY, true));
        assert!(!enabled_for(OFF, true));
        assert!(!enabled_for(NATURAL, false));
    }

    #[test]
    fn snappy_stretches_the_frame_clock_and_off_leaves_it_alone() {
        let frame = Duration::from_millis(16);
        assert_eq!(elapsed_for(NATURAL, frame), frame);
        assert_eq!(elapsed_for(OFF, frame), frame);
        assert!(elapsed_for(SNAPPY, frame) > frame);
    }

    #[test]
    fn the_clock_starts_natural_and_snappy_is_a_fixed_ratio() {
        // Nothing in a test process writes the cell, so it stays at the
        // shipped preference.
        assert_eq!(style(), NATURAL);
        assert_eq!(
            scale_for(SNAPPY, Duration::from_millis(150)),
            Duration::from_millis(90)
        );
    }
}
