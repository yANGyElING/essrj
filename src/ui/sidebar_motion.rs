//! The rail's motion clock and its one timing scale.
//!
//! Every animated thing in the left sidebar reads a duration from here:
//!
//! | Token | ms | What it is for |
//! |---|---|---|
//! | [`HOVER`] | 120 | the smallest feedback: a wash, a chrome reveal, a header action |
//! | [`PRESS`] | 90 | the squish under the pointer, before the release acts |
//! | [`STATE`] | 200 | a state or ink change: status marks, bucket ink, a closing panel |
//! | [`MOVE`] | 300 | structure inside the rail: rows entering, gaps closing, a fold, a pill |
//! | [`TRAVEL`] | 380 | a piece moving across the list: a promoted card |
//! | [`SELECTION_TRAVEL`] | 240 | the selection pill — same spring, shorter clock |
//! | [`POP_MS`] | 420 | a confirmation glyph or a port's dot popping into place |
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
//! sliding up into its place, a status mark fading in when it changes, and the
//! directory line arriving under a row that just got its name — are driven by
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
/// The press answer: a row squishes under the pointer before the release
/// switches tabs. Short enough to be felt as feedback, not as a wait.
pub(crate) const PRESS_MS: u64 = 90;
/// A state or ink change. Also the duration a leaving thing gets.
pub(crate) const STATE_MS: u64 = 200;
/// Structure inside the rail: a row unfolding, a gap closing, a fold, a pill.
pub(crate) const MOVE_MS: u64 = 300;
/// A piece travelling across the list: a promoted card.
pub(crate) const TRAVEL_MS: u64 = 380;
/// The selection pill's own clock. Same [`sticky`] curve, a shorter length:
/// at 380ms the last third of the spring still had visible travel after the
/// eye had already arrived, which read as "still going" after a click. Only
/// the pill takes this shorter beat — a card promoted in the pane stack keeps
/// [`TRAVEL_MS`], because that is a bigger object crossing more distance.
pub(crate) const SELECTION_TRAVEL_MS: u64 = 240;
/// A mark landing outside a session row: the confirmation glyph, the port
/// badge. The reference notification badge pops over 500ms; this is one step
/// shorter and still gets its overshoot and its slide in that time.
pub(crate) const POP_MS: u64 = 420;

pub(crate) const HOVER: Duration = Duration::from_millis(HOVER_MS);
pub(crate) const PRESS: Duration = Duration::from_millis(PRESS_MS);
pub(crate) const STATE: Duration = Duration::from_millis(STATE_MS);
pub(crate) const MOVE: Duration = Duration::from_millis(MOVE_MS);
pub(crate) const TRAVEL: Duration = Duration::from_millis(TRAVEL_MS);
pub(crate) const SELECTION_TRAVEL: Duration = Duration::from_millis(SELECTION_TRAVEL_MS);

/// The spring's natural frequency. Critically damped, so no overshoot; 7.0
/// leaves a visible last third without feeling slow.
const STICKY_OMEGA: f32 = 7.0;

/// `spring_raw(1., 1., STICKY_OMEGA)`, kept as a constant so every card can
/// sample the shared curve without recomputing the same exponential endpoint.
/// This is presentation math only; keeping the exact normalisation preserves
/// the authored curve and all of its existing fixed-clock tests.
const STICKY_NORMALIZER: f32 = 0.99270493;

/// The iOS spring: critically damped, 0 to 1, no overshoot, long tail.
pub(crate) fn sticky(t: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    (1. - (-STICKY_OMEGA * t).exp() * (1. + STICKY_OMEGA * t)) / STICKY_NORMALIZER
}

/// The app's spring on gpui's animation channel.
///
/// [`StickyValue`] is for values the app computes itself every frame (layout
/// widths, positions, a stack's opening). For a style value the framework can
/// drive — an opacity, a glyph size, a row sliding into place — this is the
/// same curve handed to `with_animation`, so both channels read as one hand.
/// Use the motion tokens for `length`.
pub(crate) fn sticky_animation(length: Duration) -> gpui::Animation {
    crate::ui::motion::animation(length).with_easing(sticky)
}

/// One scalar travelling on [`sticky`]: where it is, where it is going, and
/// since when.
///
/// This is the unit every per-frame animation in the UI is meant to be built
/// from. A caller sets a target when a state changes and reads [`Self::value`]
/// while it renders; [`Self::travelling`] says whether another frame is
/// needed. The value always leaves from what is drawn at that moment, so a
/// target that reverses halfway does not jump. [`Self::with_delay`] lets a
/// group of values cascade — the one knob the pane stack uses to settle card
/// by card.
///
/// The clock is passed in rather than read here: renders already have one
/// `Instant::now()` per frame to share, and tests can hand it a fixed clock
/// instead of sleeping.
#[derive(Clone, Copy)]
pub(crate) struct StickyValue {
    from: f32,
    target: f32,
    /// When the current travel started; `None` once nothing has ever moved.
    at: Option<Instant>,
    length: Duration,
    delay: Duration,
}

impl StickyValue {
    /// A value at rest.
    pub(crate) fn new(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            at: None,
            length: MOVE,
            delay: Duration::ZERO,
        }
    }

    /// Travel on a beat other than [`MOVE`], such as [`TRAVEL`] or [`STATE`].
    pub(crate) fn with_length(mut self, length: Duration) -> Self {
        self.length = length;
        self
    }

    /// Start this much after the target is set. Used to stagger a group.
    pub(crate) fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Aim at `target`, leaving from whatever is drawn at `now`.
    pub(crate) fn set(&mut self, target: f32, now: Instant) {
        self.from = self.value(now);
        self.target = target;
        self.at = Some(now);
    }

    /// Where the value is heading.
    pub(crate) fn target(&self) -> f32 {
        self.target
    }

    /// Aim at `target` without restarting a travel already under way.
    ///
    /// For a destination that moves while the value is still going there — a
    /// row re-laid out under a moving pill, a card whose rank is shifting.
    /// Restarting the clock on every such frame would make the value chase a
    /// target it never reaches.
    pub(crate) fn retarget(&mut self, target: f32) {
        self.target = target;
    }

    /// Put the value at rest, exactly where asked.
    pub(crate) fn land(&mut self, value: f32) {
        self.from = value;
        self.target = value;
        self.at = None;
    }

    /// Pretend the current travel started `elapsed` ago. Tests use it instead
    /// of sleeping; the app always reads the real clock.
    #[cfg(test)]
    pub(crate) fn backdate(&mut self, elapsed: Duration) {
        if let Some(at) = self.at {
            self.at = Some(at - elapsed);
        }
    }

    /// The value drawn at `now`.
    pub(crate) fn value(&self, now: Instant) -> f32 {
        let Some(at) = self.at else {
            return self.target;
        };
        let elapsed = now.saturating_duration_since(at);
        let delay = crate::ui::motion::scale(self.delay);
        let length = crate::ui::motion::scale(self.length);
        if elapsed < delay {
            return self.from;
        }
        let t = (elapsed - delay).as_secs_f32() / length.as_secs_f32();
        if t >= 1. {
            return self.target;
        }
        self.from + (self.target - self.from) * sticky(t)
    }

    /// Whether the value still has to move before it reaches its target.
    pub(crate) fn travelling(&self, now: Instant) -> bool {
        self.at.is_some_and(|at| {
            now.saturating_duration_since(at)
                < crate::ui::motion::scale(self.delay) + crate::ui::motion::scale(self.length)
        })
    }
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
    /// The row under the pointer while the button is down, and the row that
    /// was just released: the press squishes in and back out on [`PRESS`].
    pressed: Option<(TabId, Instant)>,
    /// Which press has completed its hold and may be dragged. gpui starts a
    /// drag on the first move after a press, so instead of waiting out a hold
    /// timer — which made a quick press-and-drag before the timer fired pick
    /// nothing up — every row is draggable from the press. The hold is still
    /// remembered so a later frame can distinguish a lift from a click.
    armed: Option<TabId>,
    released: Option<(TabId, Instant)>,
    /// The same two slots for rows that are not tabs — Recent rows and group
    /// headers — keyed by the id they already carry.
    keyed_hovered: Option<(SharedString, Instant)>,
    keyed_unhovered: Option<(SharedString, Instant)>,
    entered: HashMap<TabId, Instant>,
    slides: HashMap<TabId, (f32, Instant)>,
    status_changed: HashMap<TabId, Instant>,
    /// The unread count each row showed last frame, so the count pill's
    /// arrival can be told from the dot simply staying there.
    unread: HashMap<TabId, usize>,
    /// When each row's status mark last arrived, for the dot's entrance.
    appeared: HashMap<TabId, Instant>,
    /// Whether each row drew a second line last frame, and when that flipped:
    /// the directory under a titled row fades in instead of appearing.
    second: HashMap<TabId, bool>,
    second_added: HashMap<TabId, Instant>,
    /// How far each row is still drawn from its place while a drag reorders
    /// the column. A row's place jumps the instant another row crosses it —
    /// the list is laid out in the new order at once — so the jump is
    /// cancelled here and let go on the spring: the row stays where the eye
    /// last saw it and then travels into its new place.
    shifts: HashMap<TabId, StickyValue>,
}

fn progress(start: Instant, length: Duration, now: Instant) -> Option<f32> {
    let length = crate::ui::motion::scale(length);
    let t = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    (t < 1.).then(|| 1. - (1. - t).powi(3))
}

/// The same clock, read through the sticky spring. Rows unfold, gaps close
/// and status marks fade on the same iOS tail as the animated elements.
fn spring_progress(start: Instant, length: Duration, now: Instant) -> Option<f32> {
    let length = crate::ui::motion::scale(length);
    let t = now.saturating_duration_since(start).as_secs_f32() / length.as_secs_f32();
    (t < 1.).then(|| sticky(t))
}

impl RowMotion {
    /// Called once per sidebar render, before last frame's row rectangles are
    /// blanked. `slots` are those rectangles, indexed like the previous
    /// frame's tabs; `unread` is each row's unread count now; `second` is
    /// whether each tab's row draws its directory line now; `pitch` is how far
    /// one row moves when another leaves.
    pub(crate) fn observe(
        &self,
        ids: &[TabId],
        statuses: &[Option<AgentStatus>],
        unread: &[usize],
        second: &[bool],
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
            for ((id, status), unread) in ids.iter().zip(statuses).zip(unread) {
                let before = m.status.get(id).copied().flatten();
                let shown = m.unread.get(id).copied().unwrap_or(0);
                // The mark arrives — a session gains a status, or a running
                // one gains unseen attention. Only then does it slide in;
                // a mere change of state is the ink fade.
                if (status.is_some() && before.is_none()) || (*unread > 0 && shown == 0) {
                    m.appeared.insert(*id, now);
                }
                if status.is_some() && m.status.get(id).is_some_and(|prev| prev != status) {
                    m.status_changed.insert(*id, now);
                }
            }
            for (id, has_line) in ids.iter().zip(second) {
                // Only gaining the line is animated: a row that loses it
                // stops drawing it outright, so stamping a removal here would
                // keep asking for frames with nothing left to fade.
                if *has_line && m.second.get(id).is_some_and(|prev| !prev) {
                    m.second_added.insert(*id, now);
                }
            }
        }
        // Which rows were actually on screen last frame: `slots` is indexed
        // like the old order, which is about to be replaced.
        let drawn: HashSet<TabId> = m
            .order
            .iter()
            .copied()
            .zip(slots)
            .filter(|(_, bounds)| bounds.size.height.as_f32() > 0.)
            .map(|(id, _)| id)
            .collect();
        m.primed = true;
        m.order = ids.to_vec();
        m.status = ids.iter().copied().zip(statuses.iter().copied()).collect();
        m.unread = ids.iter().copied().zip(unread.iter().copied()).collect();
        m.second = ids.iter().copied().zip(second.iter().copied()).collect();
        m.entered
            .retain(|id, at| current.contains(id) && now - *at < MOVE);
        m.slides
            .retain(|id, (_, at)| current.contains(id) && now - *at < STATE);
        m.status_changed
            .retain(|id, at| current.contains(id) && now - *at < STATE);
        m.appeared
            .retain(|id, at| current.contains(id) && now - *at < MOVE);
        m.second_added
            .retain(|id, at| current.contains(id) && now - *at < STATE);
        // A row held away from its place keeps travelling only while it is on
        // screen and still has ground to cover; anything else would ask for
        // frames with nothing left to move.
        m.shifts
            .retain(|id, value| current.contains(id) && value.travelling(now));
        if m.hovered.is_some_and(|(id, _)| !current.contains(&id)) {
            m.hovered = None;
        }
        // A press is released by the mouse-up, but the row can be gone before
        // that arrives: filtered away, folded with its group, or the list
        // closed. An undrawn row has no rectangle, so it lets go here instead
        // of staying squished until it next appears.
        if m.pressed.is_some_and(|(id, _)| !drawn.contains(&id)) {
            m.pressed = None;
            m.armed = None;
        }
        if m.released.is_some_and(|(id, _)| !drawn.contains(&id)) {
            m.released = None;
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
            if let Some((prev, _)) = m.keyed_hovered.as_ref().filter(|(prev, _)| *prev != key) {
                m.keyed_unhovered = Some((prev.clone(), now));
            }
            m.keyed_hovered = Some((key.clone(), now));
            if m.keyed_unhovered.as_ref().is_some_and(|(u, _)| *u == key) {
                m.keyed_unhovered = None;
            }
        } else if m.keyed_hovered.as_ref().is_some_and(|(h, _)| *h == key) {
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

    /// Whether the pointer is on the row right now, whatever the motion
    /// setting: reduced motion draws hover as a plain style, and the stack's
    /// painted ring needs the same answer the wash reads.
    pub(crate) fn is_hovered(&self, id: TabId) -> bool {
        self.inner.borrow().hovered.is_some_and(|(h, _)| h == id)
    }

    /// Whether the button is down on the row right now.
    pub(crate) fn is_pressed(&self, id: TabId) -> bool {
        self.inner.borrow().pressed.is_some_and(|(p, _)| p == id)
    }

    /// Drops the keyed hover slots: the rows they name are not drawn any
    /// more, so no pointer-leave will ever clear them.
    pub(crate) fn clear_keyed_hover(&self) {
        let mut m = self.inner.borrow_mut();
        m.keyed_hovered = None;
        m.keyed_unhovered = None;
    }

    /// The row's press: the button went down on it, or came up a moment ago.
    pub(crate) fn set_pressed(&self, id: TabId, pressed: bool) {
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        if pressed {
            if m.pressed.is_some_and(|(prev, _)| prev == id) {
                return;
            }
            // One pointer can only press one row; a press that arrives on a
            // new row releases the one it left.
            if let Some((prev, _)) = m.pressed {
                m.released = Some((prev, now));
            }
            m.pressed = Some((id, now));
            m.armed = None;
            if m.released.is_some_and(|(prev, _)| prev == id) {
                m.released = None;
            }
        } else if m.pressed.is_some_and(|(prev, _)| prev == id) {
            m.pressed = None;
            m.armed = None;
            m.released = Some((id, now));
        }
    }

    /// Lets the lift go: the drag has begun, or the gesture ended.
    pub(crate) fn disarm(&self) {
        self.inner.borrow_mut().armed = None;
    }

    /// Drops any press. Called when the sidebar leaves the screen: its rows
    /// will not be there to hear the mouse-up.
    pub(crate) fn release_pressed(&self) {
        let mut m = self.inner.borrow_mut();
        m.pressed = None;
        m.armed = None;
        m.released = None;
    }

    /// How far the press is in, `None` when the row is not being pressed and
    /// has finished springing back.
    pub(crate) fn press(&self, id: TabId) -> Option<f32> {
        let now = Instant::now();
        let m = self.inner.borrow();
        match (m.pressed, m.released) {
            (Some((p, at)), _) if p == id => Some(progress(at, PRESS, now).unwrap_or(1.)),
            (_, Some((r, at))) if r == id => progress(at, PRESS, now).map(|p| 1. - p),
            _ => None,
        }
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

    /// Linear progress of the mark's arrival on the row, `None` once it has
    /// landed. The caller shapes it with [`sticky`]: one clock drives the
    /// slide, the scale and the fade, so the mark settles like every other
    /// piece of structure in the rail.
    pub(crate) fn appearing(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().appeared.get(&id)?;
        let t = Instant::now().saturating_duration_since(at).as_secs_f32()
            / crate::ui::motion::scale(MOVE).as_secs_f32();
        (t < 1.).then_some(t)
    }

    /// The directory line's ink while it fades in under a row that just got
    /// its name. A row does not change height when that happens, so this is
    /// the whole of the motion: the line arrives, the list stays still.
    pub(crate) fn second_line(&self, id: TabId) -> Option<f32> {
        let at = *self.inner.borrow().second_added.get(&id)?;
        spring_progress(at, STATE, Instant::now())
    }

    /// The row's place jumped by `delta` as another row crossed it: hold it
    /// where it is drawn this frame and let it travel in from there.
    ///
    /// The jump is taken against what is drawn right now, not against a place
    /// the row has already left, so a drag that reverses halfway turns around
    /// from wherever the row had got to and never snaps back to a position it
    /// was drawn at a moment ago. That is the whole difference between this
    /// and restarting an animation on every crossing.
    pub(crate) fn shift(&self, id: TabId, delta: f32) {
        if delta == 0. {
            return;
        }
        let now = Instant::now();
        let mut m = self.inner.borrow_mut();
        let value = m.shifts.entry(id).or_insert_with(|| StickyValue::new(0.));
        let drawn = value.value(now);
        value.land(drawn + delta);
        value.set(0., now);
    }

    /// How far the row is still drawn from its place, while it travels in.
    pub(crate) fn shifted(&self, id: TabId) -> Option<f32> {
        let now = Instant::now();
        let m = self.inner.borrow();
        let value = m.shifts.get(&id)?;
        value.travelling(now).then(|| value.value(now))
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
        let press = m.pressed.is_some_and(|(_, at)| now - at < PRESS)
            || m.released.is_some_and(|(_, at)| now - at < PRESS);
        tab_hover
            || keyed_hover
            || press
            || !m.entered.is_empty()
            || !m.slides.is_empty()
            || !m.status_changed.is_empty()
            || !m.appeared.is_empty()
            || !m.second_added.is_empty()
            || m.shifts.values().any(|value| value.travelling(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    /// A session row as the rail draws it: one height for every row.
    fn slot(top: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(top)),
            size: size(px(200.), px(38.)),
        }
    }

    #[test]
    fn the_first_frame_animates_nothing() {
        let m = RowMotion::default();
        let (a, b) = (TabId::new(), TabId::new());
        m.observe(&[a, b], &[None, None], &[0, 0], &[false, false], &[], 40.);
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
            &[0, 0, 0],
            &[false, false, false],
            &[],
            40.,
        );
        // b closes: c was drawn below it and slides up by one pitch; a stays.
        m.observe(
            &[a, c],
            &[None, None],
            &[0, 0],
            &[false, false],
            &[slot(0.), slot(40.), slot(80.)],
            40.,
        );
        assert!(m.slide(a).is_none());
        assert!(m.slide(c).is_some_and(|dy| dy > 0. && dy <= 40.));
        let d = TabId::new();
        m.observe(
            &[a, c, d],
            &[None, None, None],
            &[0, 0, 0],
            &[false, false, false],
            &[slot(0.), slot(40.)],
            40.,
        );
        assert!(m.enter(d).is_some());
        assert!(m.running());
    }

    #[test]
    fn a_crossing_keeps_drawing_the_row_after_the_preview_ends() {
        let m = RowMotion::default();
        let (a, b) = (TabId::new(), TabId::new());
        m.observe(&[a, b], &[None, None], &[0, 0], &[false, false], &[], 46.);
        // b crosses a: a's place jumps a row down, so it starts a pitch above
        // it. The preview will be gone on the very next frame — the pointer
        // left for another group, or the mouse was released mid-travel.
        m.shift(a, -46.);
        let start = m.shifted(a).expect("the row was drawn off its place");
        assert!((start - -46.).abs() < 0.001, "drawn at {start}");
        m.observe(&[b, a], &[None, None], &[0, 0], &[false, false], &[], 46.);
        let mid = m
            .shifted(a)
            .expect("ending the preview did not end the travel");
        assert!(mid > start && mid < 0., "mid-crossing: {mid}");
        assert!(m.running(), "the spring still needs frames");
    }

    #[test]
    fn a_status_change_fades_in_but_the_first_status_does_not() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(
            &[a],
            &[Some(AgentStatus::Working)],
            &[0],
            &[false],
            &[],
            40.,
        );
        assert!(m.status(a).is_none());
        m.observe(&[a], &[Some(AgentStatus::Done)], &[0], &[false], &[], 40.);
        assert!(m.status(a).is_some());
    }

    /// The dot settles in when the mark arrives — a status appears, or unseen
    /// attention lands under an existing one — not on every state change.
    #[test]
    fn a_mark_arriving_settles_once() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(&[a], &[None], &[0], &[false], &[], 40.);
        assert!(m.appearing(a).is_none());
        m.observe(
            &[a],
            &[Some(AgentStatus::Working)],
            &[0],
            &[false],
            &[],
            40.,
        );
        assert!(m.appearing(a).is_some(), "the mark arrived");
        assert!(m.running());
        // Working to done is the ink fade; the arrival clock must stand.
        let stamp = m.inner.borrow().appeared[&a];
        m.observe(&[a], &[Some(AgentStatus::Done)], &[0], &[false], &[], 40.);
        assert_eq!(
            m.inner.borrow().appeared[&a],
            stamp,
            "a state change popped"
        );
        // Let the first pop land, then unseen attention arrives: that is a
        // badge appearing too, and it settles on its own clock.
        m.inner
            .borrow_mut()
            .appeared
            .insert(a, Instant::now() - MOVE);
        assert!(m.appearing(a).is_none());
        m.observe(&[a], &[Some(AgentStatus::Done)], &[2], &[false], &[], 40.);
        assert!(m.appearing(a).is_some(), "the count badge arrived");
    }

    #[test]
    fn the_badge_pop_overshoots_then_lands() {
        use crate::ui::tab_strip::badge_pop_scale;
        assert!(badge_pop_scale(0.) < 0.6);
        assert_eq!(badge_pop_scale(1.), 1.);
        let peak = (0..=100)
            .map(|i| badge_pop_scale(i as f32 / 100.))
            .fold(0., f32::max);
        assert!((1.1..1.25).contains(&peak), "the pop crested at {peak}");
    }

    /// A row that only had its directory gains a name above it: the directory
    /// line fades in once, and a later frame leaves it alone.
    #[test]
    fn a_row_that_gains_its_second_line_fades_it_in_once() {
        let m = RowMotion::default();
        let a = TabId::new();
        m.observe(&[a], &[None], &[0], &[false], &[], 40.);
        assert!(m.second_line(a).is_none());
        m.observe(&[a], &[None], &[0], &[true], &[], 40.);
        assert!(m.second_line(a).is_some_and(|p| p < 1.));
        assert!(m.running());
        // The same state next frame is not a second fade.
        let m = RowMotion::default();
        m.observe(&[a], &[None], &[0], &[true], &[], 40.);
        m.observe(&[a], &[None], &[0], &[true], &[], 40.);
        assert!(m.second_line(a).is_none());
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
    fn a_press_squishes_in_and_springs_back_on_release() {
        let m = RowMotion::default();
        let a = TabId::new();
        assert!(m.press(a).is_none());
        m.set_pressed(a, true);
        assert!(m.press(a).is_some_and(|p| p > 0.));
        assert!(m.running(), "the press asks for frames");
        m.set_pressed(a, false);
        assert!(m.press(a).is_some_and(|p| p <= 1.), "the release fades out");
        // A press on another row releases the first.
        m.set_pressed(a, true);
        let b = TabId::new();
        m.set_pressed(b, true);
        assert!(m.press(b).is_some());
        assert!(m.press(a).is_some_and(|p| p <= 1.));
        // A row that leaves the list is forgotten.
        m.observe(&[b], &[None], &[0], &[false], &[], 40.);
        assert!(m.press(a).is_none());
    }

    /// A row filtered away or folded while the button is down never hears the
    /// mouse-up, so its press has to be dropped when it stops being drawn —
    /// otherwise the next time it appears it is already squished.
    #[test]
    fn a_press_is_dropped_when_its_row_stops_being_drawn() {
        let m = RowMotion::default();
        let (a, b) = (TabId::new(), TabId::new());
        m.observe(&[a, b], &[None, None], &[0, 0], &[false, false], &[], 40.);
        m.set_pressed(a, true);
        m.observe(
            &[a, b],
            &[None, None],
            &[0, 0],
            &[false, false],
            &[slot(0.), slot(40.)],
            40.,
        );
        assert!(m.press(a).is_some(), "a drawn row keeps its press");
        m.observe(
            &[a, b],
            &[None, None],
            &[0, 0],
            &[false, false],
            &[gpui::Bounds::default(), slot(40.)],
            40.,
        );
        assert!(m.press(a).is_none(), "an undrawn row kept its press");
        // The same when the whole rail leaves the screen.
        m.set_pressed(b, true);
        m.release_pressed();
        assert!(m.press(b).is_none());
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
    fn a_sticky_value_leaves_from_where_it_is_drawn() {
        let now = Instant::now();
        let mut value = StickyValue::new(0.);
        value.set(1., now);
        let half = now + MOVE / 2;
        let drawn = value.value(half);
        assert!(drawn > 0.5 && drawn < 1., "halfway was {drawn}");
        // Reversing mid-flight continues from the drawn value, not the start.
        value.set(0., half);
        assert_eq!(value.value(half), drawn);
        assert!(value.travelling(half));
        assert_eq!(value.value(half + MOVE), 0.);
        assert!(!value.travelling(half + MOVE));
    }

    #[test]
    fn a_delayed_sticky_value_waits_where_it_is_before_it_moves() {
        let now = Instant::now();
        let delay = Duration::from_millis(60);
        let mut value = StickyValue::new(0.).with_delay(delay);
        value.set(1., now);
        assert!(value.travelling(now), "a delayed travel is still pending");
        assert_eq!(value.value(now), 0.);
        assert_eq!(value.value(now + delay / 2), 0.);
        assert!(value.value(now + delay + MOVE / 2) > 0.);
        assert_eq!(value.value(now + delay + MOVE), 1.);
        assert!(!value.travelling(now + delay + MOVE));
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

    #[test]
    fn a_crossed_row_holds_its_drawn_place_and_travels_in() {
        let m = RowMotion::default();
        let a = TabId::new();
        assert!(
            m.shifted(a).is_none(),
            "a row at rest is drawn at its place"
        );
        // One slot up: the row is drawn a whole stride below where it now
        // sits, then closes the gap on the rail's clock.
        m.shift(a, 48.);
        let drawn = m.shifted(a).expect("the crossing asks for frames");
        assert!((drawn - 48.).abs() < 0.5, "it jumped: {drawn}");
        assert!(m.running());
        // A crossing of nothing is not a crossing.
        let b = TabId::new();
        m.shift(b, 0.);
        assert!(m.shifted(b).is_none(), "a zero crossing asks for frames");
    }

    /// The row's place jumps when another row crosses it, and the offset it
    /// carries into that frame is what keeps it drawn where it was. A drag
    /// that reverses has to keep that promise too: the second jump is taken
    /// against the drawn place, so the row turns around from wherever it had
    /// got to instead of snapping back to the slot it just left.
    #[test]
    fn a_reversed_crossing_turns_around_where_the_row_is_drawn() {
        let m = RowMotion::default();
        let a = TabId::new();
        let mut place = 100.;
        m.shift(a, 48.);
        place -= 48.;
        std::thread::sleep(Duration::from_millis(90));
        let before = place + m.shifted(a).expect("still travelling");
        assert!(before > place, "the row had not left its place yet");
        // The drag reverses: the place drops back to where it started.
        m.shift(a, -48.);
        place += 48.;
        let after = place + m.shifted(a).expect("still travelling");
        assert!(
            (after - before).abs() < 0.5,
            "the reversal jumped from {before} to {after}"
        );
    }
}
