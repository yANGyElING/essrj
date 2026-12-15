//! A focus handoff only animates the ink on the panes involved in it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::EntityId;
use tty7_core::core::machine::TabId;

use crate::ui::sidebar_motion::sticky;

const SETTLE: Duration = Duration::from_millis(180);
const BRIGHTEN: Duration = Duration::from_millis(120);
const FADE_OUT: Duration = Duration::from_millis(110);
const INSET_SCALE: f32 = 0.97;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FocusInk {
    pub opacity: f32,
    pub scale: f32,
    pub inactive: f32,
}

impl FocusInk {
    pub(super) fn settled(focused: bool) -> Self {
        if focused {
            Self {
                opacity: 1.,
                scale: 1.,
                inactive: 0.,
            }
        } else {
            Self {
                opacity: 0.,
                scale: INSET_SCALE,
                inactive: 1.,
            }
        }
    }
}

struct Handoff {
    from: FocusInk,
    to: FocusInk,
    at: Instant,
}

impl Handoff {
    fn sample(&self, now: Instant) -> FocusInk {
        let elapsed = now.saturating_duration_since(self.at);
        if elapsed >= crate::ui::motion::scale(SETTLE) {
            return self.to;
        }
        let progress = |duration: Duration| {
            (elapsed.as_secs_f32() / crate::ui::motion::scale(duration).as_secs_f32()).min(1.)
        };
        let lerp = |from: f32, to: f32, t: f32| from + (to - from) * t;
        let entering = self.to.opacity > 0.;
        let opacity_progress = progress(if entering { BRIGHTEN } else { FADE_OUT });
        FocusInk {
            opacity: lerp(
                self.from.opacity,
                self.to.opacity,
                1. - (1. - opacity_progress).powi(3),
            ),
            scale: lerp(self.from.scale, self.to.scale, sticky(progress(SETTLE))),
            inactive: lerp(
                self.from.inactive,
                self.to.inactive,
                sticky(progress(if entering { BRIGHTEN } else { SETTLE })),
            ),
        }
    }
}

pub(super) struct PaneFocusMotion {
    pub tab: TabId,
    current: EntityId,
    moving: HashMap<EntityId, Handoff>,
}

impl PaneFocusMotion {
    pub(super) fn new(tab: TabId, current: EntityId) -> Self {
        Self {
            tab,
            current,
            moving: HashMap::new(),
        }
    }

    pub(super) fn update(
        &mut self,
        current: EntityId,
        now: Instant,
        visible: impl Fn(EntityId) -> bool,
    ) -> bool {
        // Closing a pane or replacing a connecting placeholder isn't a
        // handoff between two visible panes. Keep the new focus marked.
        if !visible(self.current) {
            self.current = current;
            self.moving.clear();
            return false;
        }
        self.moving.retain(|&pane, motion| {
            visible(pane)
                && now.saturating_duration_since(motion.at) < crate::ui::motion::scale(SETTLE)
        });
        if current != self.current {
            for (pane, focused) in [(self.current, false), (current, true)] {
                let from = self.ink(pane, now);
                let to = FocusInk::settled(focused);
                if from != to {
                    self.moving.insert(pane, Handoff { from, to, at: now });
                } else {
                    self.moving.remove(&pane);
                }
            }
            self.current = current;
        }
        !self.moving.is_empty()
    }

    pub(super) fn ink(&self, pane: EntityId, now: Instant) -> FocusInk {
        self.moving.get(&pane).map_or_else(
            || FocusInk::settled(pane == self.current),
            |motion| motion.sample(now),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_outgoing_and_incoming_panes_animate() {
        let now = Instant::now();
        let [a, b, c] = [1, 2, 3].map(EntityId::from);
        let mut motion = PaneFocusMotion::new(TabId::new(), a);
        assert!(!motion.update(a, now, |_| true));
        assert!(motion.update(b, now, |_| true));
        let mid = now + Duration::from_millis(50);
        assert_eq!(motion.ink(c, mid), FocusInk::settled(false));
        let incoming = motion.ink(b, mid);
        assert!(incoming.opacity > 0. && incoming.opacity < 1.);
        assert!(incoming.scale > INSET_SCALE && incoming.scale < 1.);
        assert!(incoming.inactive > 0. && incoming.inactive < 1.);
        let early = now + BRIGHTEN;
        assert_eq!(motion.ink(a, early).opacity, 0.);
        assert_eq!(motion.ink(b, early).inactive, 0.);
        assert!(motion.ink(b, early).scale < 1.);
        let end = now + SETTLE;
        assert!(!motion.update(b, end, |_| true));
        assert_eq!(motion.ink(a, end), FocusInk::settled(false));
        assert_eq!(motion.ink(b, end), FocusInk::settled(true));
    }

    #[test]
    fn replacing_the_focused_leaf_does_not_temporarily_hide_focus() {
        let now = Instant::now();
        let [a, b, c] = [1, 2, 3].map(EntityId::from);
        let mut motion = PaneFocusMotion::new(TabId::new(), a);
        assert!(motion.update(b, now, |_| true));
        let next = now + Duration::from_millis(20);
        assert!(!motion.update(c, next, |pane| pane != b));
        assert_eq!(motion.ink(c, next), FocusInk::settled(true));
        assert_eq!(motion.ink(a, next), FocusInk::settled(false));
    }

    #[test]
    fn rapid_switches_retarget_from_the_displayed_ink() {
        let now = Instant::now();
        let [a, b, c] = [1, 2, 3].map(EntityId::from);
        let mut motion = PaneFocusMotion::new(TabId::new(), a);
        motion.update(b, now, |_| true);
        let reverse = now + Duration::from_millis(35);
        let before = [a, b, c].map(|pane| motion.ink(pane, reverse));
        motion.update(a, reverse, |_| true);
        assert_eq!([a, b, c].map(|pane| motion.ink(pane, reverse)), before);
        let next = reverse + Duration::from_millis(20);
        let b_fading = motion.ink(b, next);
        motion.update(c, next, |_| true);
        assert_eq!(motion.ink(b, next), b_fading);
        assert!(!motion.update(c, next + SETTLE, |_| true));
        assert_eq!(motion.ink(c, next + SETTLE), FocusInk::settled(true));
        assert_eq!(motion.ink(a, next + SETTLE), FocusInk::settled(false));
        assert_eq!(motion.ink(b, next + SETTLE), FocusInk::settled(false));
    }
}
