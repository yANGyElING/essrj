use gpui::{AppContext as _, Canvas, Context, Entity, Styled, Task, canvas};
use std::cell::Cell;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cadence {
    Glyph,
    Elapsed,
    At(Instant),
}

impl Cadence {
    fn deadline(self, now: Instant) -> Instant {
        now + Duration::from_millis(match self {
            Self::Glyph => 160,
            Self::Elapsed => 1000,
            Self::At(at) => return at,
        })
    }

    pub(crate) fn run(motion: bool) -> Self {
        if motion { Self::Glyph } else { Self::Elapsed }
    }
}

pub(crate) struct ActivityClock {
    origin: Cell<Instant>,
    sample: Cell<Duration>,
    wanted: Cell<Option<Cadence>>,
    pending: Option<(Instant, Task<()>)>,
    glyph_face: Cell<usize>,
    glyph_at: Cell<Instant>,
}

impl Default for ActivityClock {
    fn default() -> Self {
        Self {
            origin: Cell::new(Instant::now()),
            sample: Cell::default(),
            wanted: Cell::default(),
            pending: None,
            glyph_face: Cell::new(0),
            glyph_at: Cell::new(Instant::now()),
        }
    }
}

impl ActivityClock {
    pub(crate) fn begin_frame(&self) {
        let now = Instant::now();
        if self.wanted.take().is_none() {
            self.origin.set(now);
            self.glyph_face.set(0);
            self.glyph_at.set(now);
        }
        self.sample.set(now - self.origin.get());
    }

    pub(crate) fn phase(&self, period_ms: u64) -> f32 {
        (self.sample.get().as_millis() % u128::from(period_ms)) as f32 / period_ms as f32
    }

    /// The running arc's visible frame. A frame advances at most once per
    /// repaint, so a late timer can hold a face a little longer but never skip
    /// one: the face is what the reader sees, and skipping reads as a stutter.
    pub(crate) fn glyph_step(&self) -> usize {
        const PERIOD: Duration = Duration::from_millis(160);
        const FACES: usize = 4;
        let now = Instant::now();
        if now.saturating_duration_since(self.glyph_at.get()) >= PERIOD {
            self.glyph_at.set(now);
            self.glyph_face.set(self.glyph_face.get().wrapping_add(1));
        }
        self.glyph_face.get() % FACES
    }

    pub(crate) fn motion_phase(&self, period_ms: u64, enabled: bool) -> f32 {
        if enabled { self.phase(period_ms) } else { 0. }
    }

    pub(crate) fn marker(clock: &Entity<Self>, cadence: Cadence) -> Canvas<()> {
        let clock = clock.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if !bounds.is_empty()
                    && window.content_mask().bounds.intersects(&bounds)
                    && clock.read(cx).register_visible(cadence)
                {
                    clock.update(cx, |clock, cx| clock.request(cadence, cx));
                }
            },
        )
        .absolute()
        .inset_0()
    }

    fn register_visible(&self, cadence: Cadence) -> bool {
        if let Some(fastest) = self.wanted.get() {
            if fastest == cadence {
                return false;
            }
            let now = Instant::now();
            if fastest.deadline(now) <= cadence.deadline(now) {
                return false;
            }
        }
        self.wanted.set(Some(cadence));
        true
    }

    fn request(&mut self, cadence: Cadence, cx: &mut Context<Self>) {
        let now = Instant::now();
        let deadline = cadence.deadline(now);
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending <= deadline)
        {
            return;
        }
        let timer = cx
            .background_executor()
            .timer(deadline.saturating_duration_since(now));
        let task = cx.spawn(async move |clock, cx| {
            timer.await;
            let _ = clock.update(cx, |clock, cx| {
                if !clock
                    .pending
                    .as_ref()
                    .is_some_and(|(pending, _)| *pending == deadline)
                {
                    return;
                }
                clock.pending.take();
                if let Some(wanted) = clock.wanted.get() {
                    if let Cadence::At(at) = wanted
                        && at > deadline
                        && at > Instant::now()
                    {
                        clock.request(wanted, cx);
                        return;
                    }
                    if super::perf::enabled() {
                        super::perf::record("activity wake", Duration::ZERO);
                    }
                    cx.notify();
                }
            });
        });
        self.pending = Some((deadline, task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_updates_do_not_dim_a_motion_disabled_badge() {
        let clock = ActivityClock::default();
        assert!(clock.register_visible(Cadence::Elapsed));
        clock.sample.set(Duration::from_millis(500));
        assert_eq!(clock.motion_phase(2000, false), 0.);
        assert_eq!(clock.motion_phase(2000, true), 0.25);
    }

    #[test]
    fn a_late_glyph_wake_advances_one_face_without_skipping() {
        let clock = ActivityClock::default();
        clock
            .glyph_at
            .set(Instant::now() - Duration::from_millis(320));
        assert_eq!(clock.glyph_step(), 1);
        assert_eq!(clock.glyph_step(), 1);
        for expected in 2..=4 {
            clock
                .glyph_at
                .set(Instant::now() - Duration::from_millis(160));
            assert_eq!(clock.glyph_step(), expected % 4);
        }
        clock
            .glyph_at
            .set(Instant::now() - Duration::from_millis(160));
        assert_eq!(clock.glyph_step(), 1);
    }

    #[test]
    fn same_cadence_enters_the_scheduler_once_per_frame() {
        for markers in [1, 10, 100] {
            let clock = ActivityClock::default();
            for _ in 0..2 {
                clock.begin_frame();
                let requests = (0..markers)
                    .filter(|_| clock.register_visible(Cadence::Glyph))
                    .count();
                assert_eq!(requests, 1);
            }
        }
    }

    #[test]
    fn only_a_faster_visible_consumer_upgrades_the_frame_request() {
        let clock = ActivityClock::default();
        assert!(clock.register_visible(Cadence::Elapsed));
        assert!(clock.register_visible(Cadence::Glyph));
        assert!(!clock.register_visible(Cadence::Elapsed));
        clock.begin_frame();
        assert!(clock.register_visible(Cadence::Elapsed));
        clock.begin_frame();
        assert!(clock.register_visible(Cadence::Elapsed));
        clock.begin_frame();
        clock.begin_frame();
        assert!(clock.wanted.get().is_none());
    }
}
