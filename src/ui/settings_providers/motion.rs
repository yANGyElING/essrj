use std::time::{Duration, Instant};

pub(super) const DURATION: Duration = Duration::from_millis(240);

#[derive(Clone, Copy, Debug)]
pub(super) struct Surface {
    from: (f32, f32),
    to: (f32, f32),
    started: Instant,
    pub generation: u64,
}

impl Surface {
    pub fn hidden() -> Self {
        Self {
            from: (0., 24.),
            to: (0., 24.),
            started: Instant::now() - DURATION,
            generation: 0,
        }
    }

    pub fn sample(&self, now: Instant) -> (f32, f32) {
        let progress = ease(
            (now.saturating_duration_since(self.started).as_secs_f32()
                / crate::ui::motion::scale(DURATION).as_secs_f32())
            .clamp(0., 1.),
        );
        (
            self.from.0 + (self.to.0 - self.from.0) * progress,
            self.from.1 + (self.to.1 - self.from.1) * progress,
        )
    }

    pub fn running(&self, now: Instant) -> bool {
        self.from != self.to
            && now.saturating_duration_since(self.started) < crate::ui::motion::scale(DURATION)
    }

    pub fn retarget(&mut self, open: bool, switching: bool, reduced: bool, now: Instant) {
        let current = self.sample(now);
        let running = self.running(now);
        self.from = if switching && !running {
            (0., 6.)
        } else {
            current
        };
        self.to = if open { (1., 0.) } else { (0., 24.) };
        if reduced {
            self.from = self.to;
        }
        self.started = now;
        self.generation += 1;
    }

    pub fn enter_popover(&mut self, reduced: bool, now: Instant) {
        self.from = if reduced { (1., 0.) } else { (0., 8.) };
        self.to = (1., 0.);
        self.started = now;
        self.generation += 1;
    }

    pub fn reset(&mut self) {
        let generation = self.generation + 1;
        *self = Self::hidden();
        self.generation = generation;
    }
}

pub(super) fn ease(x: f32) -> f32 {
    let mut low = 0.;
    let mut high = 1.;
    for _ in 0..18 {
        let t = (low + high) / 2.;
        let curve_x =
            3. * (1. - t) * (1. - t) * t * 0.22 + 3. * (1. - t) * t * t * 0.36 + t * t * t;
        if curve_x < x {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) / 2.;
    1. - (1. - t).powi(3)
}

pub(super) struct Toggle {
    from: f32,
    to: f32,
    started: Instant,
}
impl Toggle {
    pub fn settled(on: bool) -> Self {
        let value = if on { 1. } else { 0. };
        Self {
            from: value,
            to: value,
            started: Instant::now(),
        }
    }
    pub fn sample(&self, now: Instant) -> f32 {
        let delta = ease(
            (now.saturating_duration_since(self.started).as_secs_f32()
                / crate::ui::motion::scale(DURATION).as_secs_f32())
            .clamp(0., 1.),
        );
        self.from + (self.to - self.from) * delta
    }
    pub fn retarget(&mut self, on: bool, reduced: bool, now: Instant) {
        let target = if on { 1. } else { 0. };
        if self.to == target {
            return;
        }
        self.from = if reduced { target } else { self.sample(now) };
        self.to = target;
        self.started = now;
    }
    pub fn running(&self, now: Instant) -> bool {
        self.from != self.to
            && now.saturating_duration_since(self.started) < crate::ui::motion::scale(DURATION)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SegmentPose {
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

pub(super) struct Segment {
    from: SegmentPose,
    to: SegmentPose,
    started: Instant,
}

impl Segment {
    pub fn settled(pose: SegmentPose) -> Self {
        Self {
            from: pose,
            to: pose,
            started: Instant::now(),
        }
    }
    pub fn sample(&self, now: Instant) -> SegmentPose {
        let delta = ease(
            (now.saturating_duration_since(self.started).as_secs_f32()
                / crate::ui::motion::scale(DURATION).as_secs_f32())
            .clamp(0., 1.),
        );
        SegmentPose {
            x: self.from.x + (self.to.x - self.from.x) * delta,
            y: self.from.y + (self.to.y - self.from.y) * delta,
            width: self.from.width + (self.to.width - self.from.width) * delta,
        }
    }
    pub fn retarget(&mut self, pose: SegmentPose, reduced: bool, now: Instant) {
        self.from = if reduced { pose } else { self.sample(now) };
        self.to = pose;
        self.started = now;
    }
    pub fn target(&self) -> SegmentPose {
        self.to
    }
    pub fn running(&self, now: Instant) -> bool {
        self.from != self.to
            && now.saturating_duration_since(self.started) < crate::ui::motion::scale(DURATION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversal_samples_visible_progress_and_rejects_old_generation() {
        let mut motion = Surface::hidden();
        let start = Instant::now();
        motion.retarget(true, false, false, start);
        let halfway = start + Duration::from_millis(65);
        let before = motion.sample(halfway);
        let old = motion.generation;
        motion.retarget(false, false, false, halfway);
        let after = motion.sample(halfway);
        assert!((before.0 - after.0).abs() < 0.001);
        assert!((before.1 - after.1).abs() < 0.001);
        assert_ne!(motion.generation, old);
        let finish = halfway + DURATION;
        assert!(!motion.running(finish));
        assert!(motion.sample(finish).0 < 0.001);
        motion.retarget(true, false, true, finish);
        assert_eq!(motion.sample(finish), (1., 0.));
        assert!(!motion.running(finish));
    }
    #[test]
    fn toggle_reversal_is_continuous_and_same_target_is_noop() {
        let start = Instant::now();
        let mut motion = Toggle::settled(false);
        motion.retarget(true, false, start);
        let now = start + Duration::from_millis(50);
        let before = motion.sample(now);
        motion.retarget(true, false, now);
        assert!((motion.sample(now) - before).abs() < 0.001);
        motion.retarget(false, false, now);
        assert!((motion.sample(now) - before).abs() < 0.001);
        motion.retarget(true, true, now);
        assert_eq!(motion.sample(now), 1.);
        assert!(!motion.running(now));
    }

    #[test]
    fn popovers_replay_eight_pixel_entry_after_every_close() {
        let mut motion = Surface::hidden();
        let start = Instant::now();
        for round in 0..2 {
            let now = start + DURATION * round;
            motion.enter_popover(false, now);
            let pose = motion.sample(now);
            assert!(pose.0 < 0.001);
            assert!((pose.1 - 8.).abs() < 0.001);
            assert!((motion.sample(now + DURATION).0 - 1.).abs() < 0.001);
        }
        motion.enter_popover(true, start + DURATION * 3);
        assert!(!motion.running(start + DURATION * 3));
    }

    #[test]
    fn segment_reversal_is_continuous() {
        let start = Instant::now();
        let first = SegmentPose {
            x: 3.,
            y: 3.,
            width: 58.,
        };
        let second = SegmentPose {
            x: 63.,
            y: 3.,
            width: 80.,
        };
        let mut motion = Segment::settled(first);
        motion.retarget(second, false, start);
        let now = start + Duration::from_millis(40);
        let before = motion.sample(now);
        motion.retarget(first, false, now);
        let after = motion.sample(now);
        assert!((before.x - after.x).abs() < 0.001);
        assert!((before.width - after.width).abs() < 0.001);
        motion.retarget(second, true, now);
        assert_eq!(motion.sample(now), second);
    }

    #[test]
    fn cubic_bezier_matches_endpoints_and_is_monotone() {
        assert!(ease(0.) < 0.001);
        assert!((ease(1.) - 1.).abs() < 0.001);
        let mut previous = 0.;
        for i in 0..100 {
            let next = ease(i as f32 / 99.);
            assert!(next >= previous);
            previous = next;
        }
        assert!(ease(0.5) > 0.95);
    }
}
