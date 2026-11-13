//! Opt-in record of the pointer decisions that can make a pane look dead.
//!
//! `TTY7_INPUT_LOG=1` switches it on. Every line is a flat `key=value` record
//! on the regular log (`TTY7_LOG` level `info`, default), so a reproduction can
//! be read back with `findstr input:` / `grep input:` and answers three
//! questions that otherwise need a debugger:
//!
//! 1. Did the window receive the event at all? (`input: window ...`)
//! 2. Did the pane's hitbox answer `hovered`? (`input: pane=N press|drag|release`)
//! 3. Which route did the wheel or the press take — local, reported to the
//!    program, or refused — and was the model pipeline able to run it?
//!    (`input: pane=N wheel|pointer|select ...`)
//!
//! A pane that logs no `press` at all while the window logs one is being kept
//! from the pointer by something above it (an overlay, a stale frame); a pane
//! that logs `hovered=true` and then `guard=false` handed the gesture to its
//! program; a pane whose lines show `input_pending=true` for long is waiting on
//! a delivery that never arrives.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use gpui::{
    DispatchPhase, IntoElement, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent,
    Styled as _, canvas,
};

/// Whether `TTY7_INPUT_LOG` switched the input log on for this process.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::core::rate_meter::flag_enables(
            std::env::var("TTY7_INPUT_LOG").ok().as_deref(),
        );
        if on {
            log::info!(
                "input: log on (TTY7_INPUT_LOG); every press, drag, release and wheel is \
                 recorded with its pane, hit-test answer and route"
            );
        }
        on
    })
}

/// At most one line per `key` per [`EVERY`].
///
/// Drag motion repeats at pointer rate and would bury the press and the
/// release it sits between; window-level motion is used as a heartbeat only.
pub(crate) fn due(key: u64) -> bool {
    const EVERY: Duration = Duration::from_millis(100);
    static LAST: OnceLock<Mutex<HashMap<u64, Instant>>> = OnceLock::new();
    let now = Instant::now();
    let mut last = LAST
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match last.get(&key) {
        Some(at) if now.duration_since(*at) < EVERY => false,
        _ => {
            last.insert(key, now);
            true
        }
    }
}

/// The terminal modes that decide who owns the mouse, as one compact field.
pub(crate) fn modes(mode: TermMode) -> String {
    let mut names = Vec::new();
    for (flag, name) in [
        (TermMode::MOUSE_MODE, "mouse"),
        (TermMode::MOUSE_MOTION, "motion"),
        (TermMode::MOUSE_DRAG, "drag"),
        (TermMode::SGR_MOUSE, "sgr"),
        (TermMode::ALT_SCREEN, "alt"),
        (TermMode::ALTERNATE_SCROLL, "altscroll"),
        (TermMode::APP_CURSOR, "appcursor"),
    ] {
        if mode.intersects(flag) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "-".to_string()
    } else {
        names.join(",")
    }
}

/// A painting-only layer that records what the window itself received.
///
/// It has no hitbox, so it never changes what the pointer can reach; only the
/// window-level listener list knows about it. Its lines are the baseline the
/// per-pane lines are read against: a press the window saw but no pane
/// answered was swallowed above the panes.
pub(crate) fn window_probe() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|ev: &MouseDownEvent, phase, _, _| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                log::info!(
                    "input: window press {:?} at ({:.0},{:.0}) mods={:?} click={}",
                    ev.button,
                    ev.position.x.as_f32(),
                    ev.position.y.as_f32(),
                    ev.modifiers,
                    ev.click_count
                );
            });
            window.on_mouse_event(|ev: &MouseUpEvent, phase, _, _| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                log::info!(
                    "input: window release {:?} at ({:.0},{:.0}) mods={:?}",
                    ev.button,
                    ev.position.x.as_f32(),
                    ev.position.y.as_f32(),
                    ev.modifiers
                );
            });
            window.on_mouse_event(|ev: &ScrollWheelEvent, phase, _, _| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                log::info!(
                    "input: window wheel at ({:.0},{:.0}) delta={:?} mods={:?}",
                    ev.position.x.as_f32(),
                    ev.position.y.as_f32(),
                    ev.delta,
                    ev.modifiers
                );
            });
            window.on_mouse_event(|ev: &MouseMoveEvent, phase, _, _| {
                if phase != DispatchPhase::Capture || ev.pressed_button.is_none() || !due(0) {
                    return;
                }
                log::info!(
                    "input: window drag {:?} at ({:.0},{:.0})",
                    ev.pressed_button,
                    ev.position.x.as_f32(),
                    ev.position.y.as_f32()
                );
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_name_the_flags_that_own_the_mouse() {
        assert_eq!(modes(TermMode::empty()), "-");
        assert_eq!(modes(TermMode::MOUSE_REPORT_CLICK), "mouse");
        assert_eq!(
            modes(TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE),
            "mouse,sgr"
        );
        assert_eq!(
            modes(TermMode::ALT_SCREEN | TermMode::MOUSE_REPORT_CLICK),
            "mouse,alt"
        );
    }

    #[test]
    fn due_throttles_a_key_without_throttling_its_neighbours() {
        // A key no pane or window probe uses, so another test cannot move its
        // clock under this one.
        let key = u64::MAX - 3;
        assert!(due(key));
        assert!(!due(key), "a second line within the window is suppressed");
        assert!(due(key - 1), "a different key has its own clock");
    }
}
