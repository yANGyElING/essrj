//! Small motions on the sidebar's session rows: the hover wash fading in and
//! out, the close button sliding in, a new row unfolding, the rows below a
//! closed one sliding up into its place, and a status mark fading in when it
//! changes.
//!
//! Driven by timestamps rather than `with_animation`, because the row is a
//! `Stateful<Div>` that still has a context menu and a reorder animation put on
//! it afterwards: every motion here is a plain style value computed for this
//! frame, and the sidebar asks for another frame while any of them runs.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels};
use tty7_core::core::machine::TabId;

use crate::core::cli_agent::AgentStatus;

const HOVER: Duration = Duration::from_millis(120);
const CLOSE: Duration = Duration::from_millis(140);
const ENTER: Duration = Duration::from_millis(180);
const SLIDE: Duration = Duration::from_millis(200);
const STATUS: Duration = Duration::from_millis(220);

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
    entered: HashMap<TabId, Instant>,
    slides: HashMap<TabId, (f32, Instant)>,
    status_changed: HashMap<TabId, Instant>,
}

fn progress(start: Instant, length: Duration, now: Instant) -> Option<f32> {
    let t = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    (t < 1.).then(|| 1. - (1. - t).powi(3))
}

impl RowMotion {
    /// Called once per sidebar render, before last frame's row rectangles are
    /// blanked. `slots` are those rectangles, indexed like the previous
    /// frame's tabs; `pitch` is how far one row moves when another leaves.
    pub(crate) fn observe(
        &self,
        ids: &[TabId],
        statuses: &[Option<AgentStatus>],
        slots: &[Bounds<Pixels>],
        pitch: f32,
    ) {
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        let current: HashSet<TabId> = ids.iter().copied().collect();
        if m.primed {
            // Rows below a closed one slide up from where they were drawn.
            let top_of = |i: usize| {
                slots
                    .get(i)
                    .filter(|b| b.size.height.as_f32() > 0.)
                    .map(|b| b.top().as_f32())
            };
            let gone: Vec<f32> = m
                .order
                .iter()
                .enumerate()
                .filter(|(_, id)| !current.contains(id))
                .filter_map(|(i, _)| top_of(i))
                .collect();
            if !gone.is_empty() {
                let order = m.order.clone();
                for (i, id) in order.iter().enumerate() {
                    if !current.contains(id) {
                        continue;
                    }
                    let Some(top) = top_of(i) else { continue };
                    let above = gone.iter().filter(|g| **g < top).count();
                    if above > 0 {
                        m.slides.insert(*id, (above as f32 * pitch, now));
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
        }
        m.primed = true;
        m.order = ids.to_vec();
        m.status = ids.iter().copied().zip(statuses.iter().copied()).collect();
        m.entered
            .retain(|id, at| current.contains(id) && now - *at < ENTER);
        m.slides
            .retain(|id, (_, at)| current.contains(id) && now - *at < SLIDE);
        m.status_changed
            .retain(|id, at| current.contains(id) && now - *at < STATUS);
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

    /// The hover wash's opacity, `None` when the row is not hovered at all.
    pub(crate) fn hover(&self, id: TabId) -> Option<f32> {
        self.reveal(id, HOVER)
    }

    /// The close button's reveal, 0 to 1.
    pub(crate) fn close(&self, id: TabId) -> f32 {
        self.reveal(id, CLOSE).unwrap_or(0.)
    }

    /// How far a new row has unfolded, while it is still unfolding.
    pub(crate) fn enter(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().entered.get(&id)?;
        progress(at, ENTER, Instant::now())
    }

    /// How far below its place the row is still drawn, while it slides up.
    pub(crate) fn slide(&self, id: TabId) -> Option<f32> {
        let (offset, at) = *self.inner.borrow().slides.get(&id)?;
        progress(at, SLIDE, Instant::now()).map(|p| offset * (1. - p))
    }

    /// The status mark's opacity while it fades in after a change.
    pub(crate) fn status(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().status_changed.get(&id)?;
        progress(at, STATUS, Instant::now())
    }

    /// Whether any motion still needs frames.
    pub(crate) fn running(&self) -> bool {
        let now = Instant::now();
        let m = self.inner.borrow();
        let hover = m.hovered.is_some_and(|(_, at)| now - at < CLOSE.max(HOVER))
            || m.unhovered
                .is_some_and(|(_, at)| now - at < CLOSE.max(HOVER));
        hover || !m.entered.is_empty() || !m.slides.is_empty() || !m.status_changed.is_empty()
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
        m.observe(&[a, b], &[None, None], &[], 48.);
        assert!(m.enter(a).is_none() && m.enter(b).is_none());
        assert!(!m.running());
    }

    #[test]
    fn a_new_row_unfolds_and_rows_below_a_closed_one_slide_up() {
        let m = RowMotion::default();
        let (a, b, c) = (TabId::new(), TabId::new(), TabId::new());
        m.observe(&[a, b, c], &[None, None, None], &[], 48.);
        // b closes: c was drawn below it and slides up by one pitch; a stays.
        m.observe(
            &[a, c],
            &[None, None],
            &[slot(0.), slot(48.), slot(96.)],
            48.,
        );
        assert!(m.slide(a).is_none());
        assert!(m.slide(c).is_some_and(|dy| dy > 0. && dy <= 48.));
        let d = TabId::new();
        m.observe(&[a, c, d], &[None, None, None], &[slot(0.), slot(48.)], 48.);
        assert!(m.enter(d).is_some());
        assert!(m.running());
    }

    #[test]
    fn a_status_change_fades_in_but_the_first_status_does_not() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(&[a], &[Some(AgentStatus::Working)], &[], 48.);
        assert!(m.status(a).is_none());
        m.observe(&[a], &[Some(AgentStatus::Done)], &[], 48.);
        assert!(m.status(a).is_some());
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
}
