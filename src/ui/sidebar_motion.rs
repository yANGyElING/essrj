//! The rail's motion clock and its one timing scale.
//!
//! Every animated thing in the left sidebar reads a duration from here:
//!
//! | Token | ms | What it is for |
//! |---|---|---|
//! | [`HOVER`] | 120 | the smallest feedback: a wash, a chrome reveal, a header action |
//! | [`STATE`] | 200 | a state or ink change: status marks, bucket ink, a closing panel |
//! | [`MOVE`] | 300 | structure inside the rail: rows entering, gaps closing, a fold, a pill |
//! | [`TRAVEL`] | 380 | a piece moving across the list: the selection pill, a promoted card |
//!
//! Everything above the hover beat uses [`sticky`] — a critically damped
//! spring with a long tail and no overshoot. It front-loads less than a
//! quint curve (about 87% at half the duration) so the last third still has
//! visible travel, the way an iOS spring settles into place. Hover keeps its
//! short cubic ease: pointer feedback should answer immediately, not glide.
//! Exits take the next token down where the app can tell entrance from exit
//! (a closing panel or fold is [`STATE`], its opening is [`MOVE`]), so leaving
//! never feels slower than arriving.
//!
//! Small motions on the session rows — the hover wash fading in and out, the
//! close button sliding in, a new row unfolding, the rows below a closed one
//! sliding up into its place, a status mark fading in when it changes, and a
//! row growing into the second line its title just earned — are driven by
//! timestamps rather than `with_animation`, because a row is a
//! `Stateful<Div>` that still has a context menu and a reorder animation put on
//! it afterwards: every motion here is a plain style value computed for this
//! frame, and the sidebar asks for another frame while any of them runs.
//!
//! The same object also carries the keyed hover used by the Recent rows and
//! group headers, so one `running()` answer covers every fade on the rail.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels, SharedString};
use tty7_core::core::machine::TabId;

use crate::core::cli_agent::AgentStatus;

/// Immediate feedback: a hover wash, a close button, a header action.
pub(crate) const HOVER_MS: u64 = 120;
/// A state or ink change. Also the duration a leaving thing gets.
pub(crate) const STATE_MS: u64 = 200;
/// Structure inside the rail: a row unfolding, a gap closing, a fold, a pill.
pub(crate) const MOVE_MS: u64 = 300;
/// A piece travelling across the list: the selection pill, a promoted card.
pub(crate) const TRAVEL_MS: u64 = 380;

pub(crate) const HOVER: Duration = Duration::from_millis(HOVER_MS);
pub(crate) const STATE: Duration = Duration::from_millis(STATE_MS);
pub(crate) const MOVE: Duration = Duration::from_millis(MOVE_MS);
pub(crate) const TRAVEL: Duration = Duration::from_millis(TRAVEL_MS);

/// The spring's natural frequency. Critically damped, so no overshoot; 7.0
/// leaves a visible last third without feeling slow.
const STICKY_OMEGA: f32 = 7.0;

fn spring_raw(t: f32, zeta: f32, omega: f32) -> f32 {
    if zeta >= 1. {
        return 1. - (-omega * t).exp() * (1. + omega * t);
    }
    let wd = omega * (1. - zeta * zeta).sqrt();
    1. - (-zeta * omega * t).exp()
        * ((wd * t).cos() + (zeta * omega / wd) * (wd * t).sin())
}

fn spring(t: f32, zeta: f32, omega: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let end = spring_raw(1., zeta, omega);
    spring_raw(t, zeta, omega) / end
}

/// The iOS spring: critically damped, 0 to 1, no overshoot, long tail.
pub(crate) fn sticky(t: f32) -> f32 {
    spring(t, 1., STICKY_OMEGA)
}

#[derive(Default)]
pub(crate) struct RowMotion {
    inner: RefCell<Inner>,
}

#[derive(Default)]
struct Inner {
    primed: bool,
    order: Vec<TabId>,
    status: HashMap<TabId, Option<AgentStatus>>,
    hovered: Option<(TabId, Instant)>,
    unhovered: Option<(TabId, Instant)>,
    /// The same two slots for rows that are not tabs — Recent rows and group
    /// headers — keyed by the id they already carry.
    keyed_hovered: Option<(SharedString, Instant)>,
    keyed_unhovered: Option<(SharedString, Instant)>,
    entered: HashMap<TabId, Instant>,
    slides: HashMap<TabId, (f32, Instant)>,
    status_changed: HashMap<TabId, Instant>,
    /// Whether each row drew a second line last frame, and when that flipped.
    /// A row with one has a title of its own; without one it is only its
    /// directory, and that is the difference between a one-line row and a
    /// two-line one.
    lines: HashMap<TabId, bool>,
    lines_changed: HashMap<TabId, Instant>,
}

fn progress(start: Instant, length: Duration, now: Instant) -> Option<f32> {
    let t = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    (t < 1.).then(|| 1. - (1. - t).powi(3))
}

/// The same clock, read through the sticky spring. Rows unfold, gaps close
/// and status marks fade on the same iOS tail as the animated elements.
fn spring_progress(start: Instant, length: Duration, now: Instant) -> Option<f32> {
    let t = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    (t < 1.).then(|| sticky(t))
}

impl RowMotion {
    /// Called once per sidebar render, before last frame's row rectangles are
    /// blanked. `slots` are those rectangles, indexed like the previous
    /// frame's tabs; `lines` is whether each tab's row draws a second line now;
    /// `gap` is the air between two rows, which a closing row takes with it.
    pub(crate) fn observe(
        &self,
        ids: &[TabId],
        statuses: &[Option<AgentStatus>],
        lines: &[bool],
        slots: &[Bounds<Pixels>],
        gap: f32,
    ) {
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        let current: HashSet<TabId> = ids.iter().copied().collect();
        if m.primed {
            // Rows below a closed one slide up from where they were drawn.
            //
            // Rows are not all one height, so the distance a row moves is not
            // a pitch: it is the height each closed row above it was drawn at,
            // plus the gap that closed up with it.
            let top_of = |i: usize| {
                slots
                    .get(i)
                    .filter(|b| b.size.height.as_f32() > 0.)
                    .map(|b| b.top().as_f32())
            };
            let gone: Vec<(f32, f32)> = m
                .order
                .iter()
                .enumerate()
                .filter(|(_, id)| !current.contains(id))
                .filter_map(|(i, _)| {
                    let drawn = slots.get(i).filter(|b| b.size.height.as_f32() > 0.)?;
                    Some((drawn.top().as_f32(), drawn.size.height.as_f32()))
                })
                .collect();
            if !gone.is_empty() {
                let order = m.order.clone();
                for (i, id) in order.iter().enumerate() {
                    if !current.contains(id) {
                        continue;
                    }
                    let Some(top) = top_of(i) else { continue };
                    let offset: f32 = gone
                        .iter()
                        .filter(|(closed_top, _)| *closed_top < top)
                        .map(|(_, height)| height + gap)
                        .sum();
                    if offset > 0. {
                        m.slides.insert(*id, (offset, now));
                    }
                }
            }
            for id in ids {
                if !m.order.contains(id) {
                    m.entered.insert(*id, now);
                }
            }
            for (id, status) in ids.iter().zip(statuses) {
                if status.is_some() && m.status.get(id).is_some_and(|prev| prev != status) {
                    m.status_changed.insert(*id, now);
                }
            }
            for (id, two) in ids.iter().zip(lines) {
                if m.lines.get(id).is_some_and(|prev| prev != two) {
                    m.lines_changed.insert(*id, now);
                }
            }
        }
        m.primed = true;
        m.order = ids.to_vec();
        m.status = ids.iter().copied().zip(statuses.iter().copied()).collect();
        m.lines = ids.iter().copied().zip(lines.iter().copied()).collect();
        m.entered
            .retain(|id, at| current.contains(id) && now - *at < MOVE);
        m.slides
            .retain(|id, (_, at)| current.contains(id) && now - *at < STATE);
        m.status_changed
            .retain(|id, at| current.contains(id) && now - *at < STATE);
        m.lines_changed
            .retain(|id, at| current.contains(id) && now - *at < MOVE);
        if m.hovered.is_some_and(|(id, _)| !current.contains(&id)) {
            m.hovered = None;
        }
    }

    pub(crate) fn set_hover(&self, id: TabId, hovered: bool) {
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        if hovered {
            // The pointer can reach the next row before the last one hears it
            // left; that one still fades out.
            if let Some((prev, _)) = m.hovered.filter(|(prev, _)| *prev != id) {
                m.unhovered = Some((prev, now));
            }
            m.hovered = Some((id, now));
            if m.unhovered.is_some_and(|(u, _)| u == id) {
                m.unhovered = None;
            }
        } else if m.hovered.is_some_and(|(h, _)| h == id) {
            m.hovered = None;
            m.unhovered = Some((id, now));
        }
    }

    fn reveal(&self, id: TabId, length: Duration) -> Option<f32> {
        let now = Instant::now();
        let m = self.inner.borrow();
        match (m.hovered, m.unhovered) {
            (Some((h, at)), _) if h == id => Some(progress(at, length, now).unwrap_or(1.)),
            (_, Some((u, at))) if u == id => progress(at, length, now).map(|p| 1. - p),
            _ => None,
        }
    }

    /// Handle a hover change for a row that is not a tab (a Recent row, a
    /// group header). The two keyed slots mirror the tab slots exactly, so a
    /// row that leaves halfway through a fade never snaps shut.
    pub(crate) fn set_hover_key(&self, key: SharedString, hovered: bool) {
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        if hovered {
            if let Some((prev, _)) = m
                .keyed_hovered
                .as_ref()
                .filter(|(prev, _)| *prev != key)
            {
                m.keyed_unhovered = Some((prev.clone(), now));
            }
            m.keyed_hovered = Some((key.clone(), now));
            if m.keyed_unhovered
                .as_ref()
                .is_some_and(|(u, _)| *u == key)
            {
                m.keyed_unhovered = None;
            }
        } else if m
            .keyed_hovered
            .as_ref()
            .is_some_and(|(h, _)| *h == key)
        {
            m.keyed_hovered = None;
            m.keyed_unhovered = Some((key, now));
        }
    }

    /// The hover wash for a keyed row, `None` when it is not hovered at all.
    pub(crate) fn hover_key(&self, key: &SharedString) -> Option<f32> {
        let now = Instant::now();
        let m = self.inner.borrow();
        match (&m.keyed_hovered, &m.keyed_unhovered) {
            (Some((h, at)), _) if h == key => Some(progress(*at, HOVER, now).unwrap_or(1.)),
            (_, Some((u, at))) if u == key => progress(*at, HOVER, now).map(|p| 1. - p),
            _ => None,
        }
    }

    /// The hover wash's opacity, `None` when the row is not hovered at all.
    pub(crate) fn hover(&self, id: TabId) -> Option<f32> {
        self.reveal(id, HOVER)
    }

    /// The close button's reveal, 0 to 1. It shares the hover beat: the
    /// button is chrome for the same gesture, not a second animation.
    pub(crate) fn close(&self, id: TabId) -> f32 {
        self.reveal(id, HOVER).unwrap_or(0.)
    }

    /// How far a new row has unfolded, while it is still unfolding.
    pub(crate) fn enter(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().entered.get(&id)?;
        spring_progress(at, MOVE, Instant::now())
    }

    /// How far below its place the row is still drawn, while it slides up.
    /// A removal takes [`STATE`], one step under the entrance's [`MOVE`].
    pub(crate) fn slide(&self, id: TabId) -> Option<f32> {
        let (offset, at) = *self.inner.borrow().slides.get(&id)?;
        spring_progress(at, STATE, Instant::now()).map(|p| offset * (1. - p))
    }

    /// The status mark's opacity while it fades in after a change.
    pub(crate) fn status(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().status_changed.get(&id)?;
        spring_progress(at, STATE, Instant::now())
    }

    /// How far a row has grown into its second line, while it is growing.
    /// A row that just gained its title is one line shorter than it is drawn
    /// now; the caller interpolates the two heights with this.
    pub(crate) fn lines(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().lines_changed.get(&id)?;
        spring_progress(at, MOVE, Instant::now())
    }

    /// Whether any motion still needs frames.
    pub(crate) fn running(&self) -> bool {
        let now = Instant::now();
        let m = self.inner.borrow();
        let tab_hover = m.hovered.is_some_and(|(_, at)| now - at < HOVER)
            || m.unhovered.is_some_and(|(_, at)| now - at < HOVER);
        let keyed_hover = m
            .keyed_hovered
            .as_ref()
            .is_some_and(|(_, at)| now - *at < HOVER)
            || m.keyed_unhovered
                .as_ref()
                .is_some_and(|(_, at)| now - *at < HOVER);
        tab_hover
            || keyed_hover
            || !m.entered.is_empty()
            || !m.slides.is_empty()
            || !m.status_changed.is_empty()
            || !m.lines_changed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn slot(top: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(top)),
            size: size(px(200.), px(46.)),
        }
    }

    #[test]
    fn the_first_frame_animates_nothing() {
        let m = RowMotion::default();
        let (a, b) = (TabId::new(), TabId::new());
        m.observe(&[a, b], &[None, None], &[false, false], &[], 2.);
        assert!(m.enter(a).is_none() && m.enter(b).is_none());
        assert!(!m.running());
    }

    #[test]
    fn a_new_row_unfolds_and_rows_below_a_closed_one_slide_up() {
        let m = RowMotion::default();
        let (a, b, c) = (TabId::new(), TabId::new(), TabId::new());
        m.observe(
            &[a, b, c],
            &[None, None, None],
            &[false, false, false],
            &[],
            2.,
        );
        // b closes: c was drawn below it and slides up by b's own 46px plus
        // the 2px gap that closed with it; a stays.
        m.observe(
            &[a, c],
            &[None, None],
            &[false, false],
            &[slot(0.), slot(48.), slot(96.)],
            2.,
        );
        assert!(m.slide(a).is_none());
        // The first frame has already decayed a little, so this is the stored
        // 48px and not exactly it.
        assert!(m.slide(c).is_some_and(|dy| dy > 47. && dy <= 48.));
        let d = TabId::new();
        m.observe(
            &[a, c, d],
            &[None, None, None],
            &[false, false, false],
            &[slot(0.), slot(48.)],
            2.,
        );
        assert!(m.enter(d).is_some());
        assert!(m.running());
    }

    #[test]
    fn a_status_change_fades_in_but_the_first_status_does_not() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(&[a], &[Some(AgentStatus::Working)], &[false], &[], 2.);
        assert!(m.status(a).is_none());
        m.observe(&[a], &[Some(AgentStatus::Done)], &[false], &[], 2.);
        assert!(m.status(a).is_some());
    }

    /// A row that only had its directory gains a name above it: it grows into
    /// the second line once, and a later frame leaves it alone.
    #[test]
    fn a_row_that_gains_its_second_line_grows_once() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(&[a], &[None], &[false], &[], 2.);
        assert!(m.lines(a).is_none());
        m.observe(&[a], &[None], &[true], &[], 2.);
        assert!(m.lines(a).is_some_and(|p| p < 1.));
        assert!(m.running());
        // The same state next frame is not a second growth.
        let m = RowMotion::default();
        m.observe(&[a], &[None], &[true], &[], 2.);
        m.observe(&[a], &[None], &[true], &[], 2.);
        assert!(m.lines(a).is_none());
    }

    #[test]
    fn hover_reveals_and_leaving_fades_out() {
        let m = RowMotion::default();
        let a = TabId::new();
        assert!(m.hover(a).is_none());
        m.set_hover(a, true);
        assert!(m.hover(a).is_some());
        m.set_hover(a, false);
        assert!(m.hover(a).is_some_and(|p| p <= 1.));
    }

    #[test]
    fn keyed_rows_share_the_same_hover_beat() {
        let m = RowMotion::default();
        let key = SharedString::from("recent-task");
        assert!(m.hover_key(&key).is_none());
        m.set_hover_key(key.clone(), true);
        assert!(m.hover_key(&key).is_some_and(|p| p > 0.));
        assert!(m.running());
        m.set_hover_key(key.clone(), false);
        assert!(m.hover_key(&key).is_some_and(|p| p < 1.));
        assert!(m.running());
    }

    #[test]
    fn the_sticky_spring_has_a_long_tail_and_never_overshoots() {
        assert_eq!(sticky(0.), 0.);
        assert_eq!(sticky(1.), 1.);
        assert!((0..=100).all(|i| sticky(i as f32 / 100.) <= 1.0001));
        let half = sticky(0.5);
        assert!((0.84..0.90).contains(&half), "half-way was {half}");
        assert!(sticky(0.9) > 0.98, "the tail is still moving at 90%");
    }
}
