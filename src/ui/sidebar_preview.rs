//! Read-only, window-level terminal preview for a hovered sidebar row.

use std::{
    cell::{Cell as FlagCell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Entity, Hsla, Pixels, SharedString, Size, Window,
    canvas, div, linear_color_stop, linear_gradient, prelude::*, px,
};
use gpui_component::ActiveTheme as _;
use tty7_core::core::{cli_agent::CLIAgent, machine::TabId};

use crate::ui::sidebar_motion::StickyValue;

/// How long the pointer has to stay on a row before the card opens. Short
/// enough to feel like an answer to the hover; long enough that crossing the
/// rail on the way somewhere else opens nothing.
pub(crate) const PREVIEW_DELAY: Duration = Duration::from_secs(1);
const FOLLOW_DELAY: Duration = Duration::from_millis(180);
const LEAVE_GRACE: Duration = Duration::from_millis(120);
const ENTER: Duration = Duration::from_millis(240);
const EXIT: Duration = Duration::from_millis(140);
const TRAVEL: Duration = Duration::from_millis(230);

/// The card's width. The title is allowed two lines, and this is the width
/// where a real session title — a sentence, not a word — fits.
const CARD_W: f32 = 380.;
/// The compact, continuous card: a 30px identity row, a 160px terminal well,
/// and a quiet 24px metadata row. There are no hard separators between them.
const HEAD_H: f32 = 30.;
const BODY_H: f32 = 160.;
const FOOT_H: f32 = 24.;
const CARD_INSET: f32 = 6.;
const CARD_R: f32 = 14.;
const WELL_R: f32 = 8.;
const WELL_GAP_Y: f32 = 2.;
const CARD_H: f32 = CARD_INSET * 2. + HEAD_H + BODY_H + FOOT_H + WELL_GAP_Y * 2.;
/// Air between the rail's edge and the card.
const GAP: f32 = 10.;
/// Keep the card off the window's edge.
const MARGIN: f32 = 8.;
/// How many terminal rows the preview shows. The 160px body has room for seven
/// compact rows with the same breathing room as the approved card.
const TAIL_LINES: usize = 7;
/// What the card's state line says, and the colour of its dot.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum State {
    /// Nothing to report: a plain shell, or an agent that never opened a session.
    #[default]
    Quiet,
    Working,
    Waiting,
    Done,
    Error,
}

/// What a card shows. Built from one leaf's terminal and session snapshot.
pub(crate) struct CardContent {
    pub title: SharedString,
    pub agent: Option<CLIAgent>,
    pub remote: bool,
    pub model: Option<SharedString>,
    pub provider: Option<SharedString>,
    pub thinking_level: Option<SharedString>,
    pub turns: Option<u64>,
    /// Seconds elapsed since the current status transition, when known.
    pub since_ms: Option<u64>,
    /// The newest assistant reply, shown as a compact secondary line.
    pub answer: Option<SharedString>,
    pub reply_at_secs: Option<u64>,
    /// The tail of the selected leaf's screen, newest last.
    pub lines: Vec<String>,
    pub state: State,
}

#[derive(Clone, Copy)]
struct Row {
    tab: TabId,
    bounds: Bounds<Pixels>,
}

struct Pending {
    row: Row,
    phase: Wait,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    Timing,
    CheckLayout,
    Ready,
}

struct Card {
    row: Row,
    content: CardContent,
    position: [StickyValue; 2],
    hitbox_enabled: Rc<FlagCell<bool>>,
}

struct Inner {
    hovered: Option<TabId>,
    card_hovered: bool,
    pending: Option<Pending>,
    card: Option<Card>,
    fade: StickyValue,
    token: u64,
    // Last frame's geometry for the armed and displayed rows only. The row
    // canvases fill it again before the window-level validation canvas runs.
    observed: HashMap<TabId, Bounds<Pixels>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            hovered: None,
            card_hovered: false,
            pending: None,
            card: None,
            fade: StickyValue::new(0.),
            token: 0,
            observed: HashMap::new(),
        }
    }
}

impl Inner {
    fn invalidate_timer(&mut self) -> u64 {
        self.token = self.token.wrapping_add(1);
        self.token
    }

    fn dismiss(&mut self, now: Instant, motion: bool) {
        if self.fade.target() != 0. || (!motion && self.fade.travelling(now)) {
            self.fade = StickyValue::new(self.fade.value(now)).with_length(EXIT);
            if motion {
                self.fade.set(0., now);
            } else {
                self.fade.land(0.);
            }
        }
    }

    fn clear_card(&mut self) {
        if let Some(card) = self.card.take() {
            // The last painted frame can still own this hitbox. Drop it
            // from the next input's hit test without waiting for a redraw.
            card.hitbox_enabled.set(false);
        }
        self.card_hovered = false;
    }

    fn tracks(&self, tab: TabId) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|wait| wait.row.tab == tab)
            || self.card.as_ref().is_some_and(|card| card.row.tab == tab)
    }
}

#[derive(Clone, Default)]
pub(crate) struct SidebarPreview(Rc<RefCell<Inner>>);

#[derive(Clone, Copy)]
enum Wake {
    Open,
    Dismiss,
}

impl SidebarPreview {
    fn wake_after(&self, token: u64, delay: Duration, wake: Wake, window: &Window, cx: &mut App) {
        let state = Rc::downgrade(&self.0);
        let handle = window.window_handle();
        cx.spawn(async move |cx: &mut gpui::AsyncApp| {
            cx.background_executor().timer(delay).await;
            let Some(state) = state.upgrade() else { return };
            let _ = handle.update(cx, |_, window, _| {
                let mut inner = state.borrow_mut();
                if inner.token != token {
                    return;
                }
                match wake {
                    Wake::Open => {
                        if let Some(wait) = inner.pending.as_mut() {
                            wait.phase = Wait::CheckLayout;
                        }
                    }
                    Wake::Dismiss => inner.dismiss(Instant::now(), motion_enabled()),
                }
                window.refresh();
            });
        })
        .detach();
    }

    pub(crate) fn enter_row(
        &self,
        tab: TabId,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut inner = self.0.borrow_mut();
        if inner.hovered == Some(tab) {
            return;
        }
        inner.hovered = Some(tab);
        inner.card_hovered = false;
        window.refresh();
        let token = inner.invalidate_timer();
        let already_open = inner.card.as_ref().is_some_and(|card| card.row.tab == tab);
        if already_open {
            inner.pending = None;
            Self::show(&mut inner, Instant::now(), motion_enabled());
            return;
        }
        let delay = if inner.card.is_some() && inner.fade.target() > 0. {
            FOLLOW_DELAY
        } else {
            PREVIEW_DELAY
        };
        inner.observed.insert(tab, bounds);
        inner.pending = Some(Pending {
            row: Row { tab, bounds },
            phase: Wait::Timing,
        });
        drop(inner);
        self.wake_after(token, delay, Wake::Open, window, cx);
    }

    pub(crate) fn leave_row(&self, tab: TabId, window: &Window, cx: &mut App) {
        let mut inner = self.0.borrow_mut();
        // MouseMove listeners can report enter(new) before leave(old).
        if inner.hovered != Some(tab) {
            return;
        }
        inner.hovered = None;
        inner.pending = None;
        let token = inner.invalidate_timer();
        if inner.card.is_some() {
            drop(inner);
            self.wake_after(token, LEAVE_GRACE, Wake::Dismiss, window, cx);
        }
    }

    fn hover_card(&self, hovered: bool, window: &mut Window, cx: &mut App) {
        let mut inner = self.0.borrow_mut();
        if inner.card.is_none() || inner.card_hovered == hovered {
            return;
        }
        inner.card_hovered = hovered;
        if !hovered && inner.hovered.is_some() {
            return;
        }
        window.refresh();
        let token = inner.invalidate_timer();
        if hovered {
            inner.hovered = None;
            inner.pending = None;
            Self::show(&mut inner, Instant::now(), motion_enabled());
        } else {
            drop(inner);
            self.wake_after(token, LEAVE_GRACE, Wake::Dismiss, window, cx);
        }
    }

    pub(crate) fn cancel(&self) -> bool {
        let mut inner = self.0.borrow_mut();
        let changed = inner.pending.is_some() || inner.card.is_some() || inner.hovered.is_some();
        if changed {
            inner.invalidate_timer();
            inner.hovered = None;
            inner.card_hovered = false;
            inner.pending = None;
            inner.clear_card();
            inner.observed.clear();
            inner.fade.land(0.);
        }
        changed
    }

    pub(crate) fn active(&self) -> bool {
        let inner = self.0.borrow();
        inner.pending.is_some() || inner.card.is_some()
    }

    pub(crate) fn begin_layout(&self) {
        self.0.borrow_mut().observed.clear();
    }

    pub(crate) fn observe_row(&self, tab: TabId, bounds: Bounds<Pixels>, window: &Window) {
        let mut inner = self.0.borrow_mut();
        if inner.tracks(tab) {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width > px(0.) && visible.size.height > px(0.) {
                // Use the unclipped row for anchoring, and require the visible
                // part to contain the pointer while a preview is waiting.
                if inner
                    .pending
                    .as_ref()
                    .is_none_or(|p| p.row.tab != tab || visible.contains(&window.mouse_position()))
                {
                    inner.observed.insert(tab, bounds);
                }
            }
        }
    }

    /// Installed before any row can arm a preview, including the first frame
    /// of a hover. Exit and reentry can both arrive before the next paint.
    pub(crate) fn window_exit_listener(&self) -> impl IntoElement + use<> {
        let preview = self.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && preview.cancel() {
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .size(px(0.))
    }

    /// Runs after the sidebar's rows prepaint. A removed, filtered, folded or
    /// moved row need not receive MouseMove and therefore can't own cancellation.
    pub(crate) fn window_layer(&self, card: Option<AnyElement>) -> impl IntoElement + use<> {
        let validation = self.clone();
        let input = self.clone();
        canvas(
            move |bounds, window, cx| {
                let invalid = {
                    let inner = validation.0.borrow();
                    let matches = |row: Row| inner.observed.get(&row.tab) == Some(&row.bounds);
                    inner.pending.as_ref().is_some_and(|p| !matches(p.row))
                        || inner.card.as_ref().is_some_and(|card| !matches(card.row))
                };
                if invalid {
                    if validation.cancel() {
                        window.defer(cx, |window, _| window.refresh());
                    }
                    return None;
                }
                if let Some(wait) = validation.0.borrow_mut().pending.as_mut()
                    && wait.phase == Wait::CheckLayout
                {
                    // The timer ran before this frame's layout. Confirm the
                    // source is still here before reading its terminal.
                    wait.phase = Wait::Ready;
                    window.defer(cx, |window, _| window.refresh());
                }
                // Only valid cards enter prepaint, so an invalid card neither
                // paints nor contributes a hitbox to this frame.
                let mut layer = div()
                    .size_full()
                    .relative()
                    .children(card)
                    .into_any_element();
                layer.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                Some(layer)
            },
            move |_, layer, window, cx| {
                if let Some(mut layer) = layer {
                    layer.paint(window, cx);
                }
                let scroll = input.clone();
                window.on_mouse_event(move |_: &gpui::ScrollWheelEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && scroll.cancel() {
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && input.cancel() {
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn take_ready(
        &self,
        pointer: gpui::Point<Pixels>,
    ) -> Option<(TabId, Bounds<Pixels>)> {
        let mut inner = self.0.borrow_mut();
        if inner.pending.as_ref()?.phase != Wait::Ready {
            return None;
        }
        let row = inner.pending.take()?.row;
        (inner.observed.get(&row.tab) == Some(&row.bounds) && row.bounds.contains(&pointer))
            .then_some((row.tab, row.bounds))
    }

    pub(crate) fn retain_tabs(&self, has_tab: impl Fn(TabId) -> bool) {
        let invalid = {
            let inner = self.0.borrow();
            inner.pending.as_ref().is_some_and(|p| !has_tab(p.row.tab))
                || inner
                    .card
                    .as_ref()
                    .is_some_and(|card| !has_tab(card.row.tab))
        };
        if invalid {
            self.cancel();
        }
    }

    fn show(inner: &mut Inner, now: Instant, motion: bool) {
        if inner.fade.target() != 1. {
            inner.fade = StickyValue::new(inner.fade.value(now)).with_length(ENTER);
            if motion {
                inner.fade.set(1., now);
            } else {
                inner.fade.land(1.);
            }
        }
    }

    pub(crate) fn open(
        &self,
        tab: TabId,
        bounds: Bounds<Pixels>,
        content: CardContent,
        viewport: Size<Pixels>,
        sidebar_edge: Pixels,
        now: Instant,
    ) {
        let mut inner = self.0.borrow_mut();
        let Some(placement) = place(bounds, viewport, sidebar_edge) else {
            inner.dismiss(now, motion_enabled());
            return;
        };
        Self::show_card(
            &mut inner,
            Row { tab, bounds },
            content,
            placement,
            now,
            motion_enabled(),
        );
    }

    fn show_card(
        inner: &mut Inner,
        row: Row,
        content: CardContent,
        placement: Placement,
        now: Instant,
        motion: bool,
    ) {
        let mut position = [StickyValue::new(placement.x), StickyValue::new(placement.y)];
        if let Some(card) = &inner.card
            && motion
        {
            position = card.position;
            for (value, target) in position.iter_mut().zip([placement.x, placement.y]) {
                if (value.target() - target).abs() > 0.5 {
                    *value = StickyValue::new(value.value(now)).with_length(TRAVEL);
                    value.set(target, now);
                }
            }
        }
        let hitbox_enabled = inner.card.as_ref().map_or_else(
            || Rc::new(FlagCell::new(true)),
            |card| card.hitbox_enabled.clone(),
        );
        inner.card = Some(Card {
            row,
            content,
            position,
            hitbox_enabled,
        });
        Self::show(inner, now, motion);
    }

    pub(crate) fn displayed_tab(&self) -> Option<TabId> {
        self.0.borrow().card.as_ref().map(|card| card.row.tab)
    }

    pub(crate) fn refresh_content(&self, tab: TabId, content: CardContent) -> bool {
        let mut inner = self.0.borrow_mut();
        let Some(card) = inner.card.as_mut().filter(|card| card.row.tab == tab) else {
            return false;
        };
        card.content = content;
        true
    }

    pub(crate) fn travelling(&self, now: Instant) -> bool {
        let inner = self.0.borrow();
        inner.card.as_ref().is_some_and(|card| {
            inner.fade.travelling(now) || card.position.iter().any(|value| value.travelling(now))
        })
    }

    pub(crate) fn settle(&self, now: Instant) {
        let mut inner = self.0.borrow_mut();
        if inner.fade.target() == 0. && !inner.fade.travelling(now) {
            inner.clear_card();
        }
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> bool {
        self.0.borrow().pending.is_some()
    }

    /// The card as it should be drawn this frame.
    pub(crate) fn render(
        &self,
        now: Instant,
        viewport: Size<Pixels>,
        sidebar_edge: Pixels,
        activity_clock: &Entity<crate::ui::activity_clock::ActivityClock>,
        cx: &App,
    ) -> Option<AnyElement> {
        let inner = self.0.borrow();
        let card = inner.card.as_ref()?;
        let p = inner.fade.value(now).clamp(0., 1.);
        if p <= 0.004 {
            return None;
        }
        let placement = place(card.row.bounds, viewport, sidebar_edge)?;
        let left = card.position[0].value(now).clamp(
            MARGIN,
            (viewport.width.as_f32() - placement.width - MARGIN).max(MARGIN),
        );
        let top = card.position[1].value(now).clamp(
            MARGIN,
            (viewport.height.as_f32() - placement.height - MARGIN).max(MARGIN),
        );

        let surfaces = cx.global::<crate::ui::presets::Surfaces>();
        let popover = surfaces.popover;
        let fill: Hsla = gpui::rgb(popover.base).into();
        let ink: Hsla = gpui::rgb(popover.text_resting).into();
        let dim = cx.theme().muted_foreground;
        let well: Hsla = gpui::rgb(crate::ui::presets::mix(
            popover.base,
            if crate::ui::presets::surface_is_dark(fill) { 0x000000 } else { 0x000000 },
            if crate::ui::presets::surface_is_dark(fill) { 0.22 } else { 0.035 },
        ))
        .into();
        let fills = *cx.global::<crate::ui::presets::ActiveFills>();
        let state_ink: Hsla = gpui::rgb(match card.content.state {
            State::Working => fills.working,
            State::Waiting => fills.sidebar_waiting,
            State::Done => fills.success,
            State::Error => fills.danger,
            State::Quiet => popover.text_resting,
        })
        .into();
        let dark_rail = crate::ui::presets::surface_is_dark(fill);
        let elapsed = (card.content.state == State::Working)
            .then(|| card.content.since_ms)
            .flatten()
            .map(|since| format_elapsed((crate::ui::todo::unix_now() * 1000).saturating_sub(since)));
        let reply_age = card.content.reply_at_secs.map(|at| {
            crate::ui::scm::path::relative_time(crate::ui::todo::unix_now() as i64, at as i64)
        });

        // The card is one continuous surface. The terminal is the only inset
        // well; title and metadata sit directly on the same material.
        let body: AnyElement = if !card.content.lines.is_empty() {
            div()
                .font(gpui::Font {
                    family: "Hack".into(),
                    ..Default::default()
                })
                .text_size(px(10.5))
                .line_height(px(18.))
                .text_color(dim)
                .children(card.content.lines.iter().enumerate().map(|(index, line)| {
                    let opacity = match index {
                        0 => 1.,
                        1 => 0.78,
                        _ => 0.52,
                    };
                    div()
                        .h(px(18.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .opacity(opacity)
                        .child(SharedString::from(line.clone()))
                        .into_any_element()
                }))
                .into_any_element()
        } else {
            card.content
                .answer
                .clone()
                .map(|answer| {
                    div()
                        .line_clamp(6)
                        .text_ellipsis()
                        .text_size(px(12.))
                        .line_height(px(21.))
                        .text_color(dim)
                        .child(answer)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element())
        };

        let state_label = match card.content.state {
            State::Working => Some(crate::ui::i18n::t(crate::ui::i18n::L10nKey::AgentStatusWorking)),
            State::Waiting => Some(crate::ui::i18n::t(crate::ui::i18n::L10nKey::AgentStatusWaiting)),
            State::Done => Some(crate::ui::i18n::t(crate::ui::i18n::L10nKey::AgentStatusDone)),
            State::Error => Some(crate::ui::i18n::t(crate::ui::i18n::L10nKey::AgentStatusError)),
            State::Quiet => None,
        };
        let state_text = match (state_label, elapsed) {
            (Some(label), Some(elapsed)) => Some(format!("{label} · {elapsed}")),
            (Some(label), None) => Some(label.to_string()),
            (None, _) => None,
        };
        let agent_icon = crate::ui::sidebar_rows::session_icon_shaded(
            card.content.agent,
            card.content.remote,
            22.,
            dark_rail,
        );
        let terminal_bg = linear_gradient(
            0.,
            linear_color_stop(well, 0.),
            linear_color_stop(gpui::transparent_black(), 1.),
        );
        let footer_model = card.content.model.clone().map(|model| {
            div()
                .flex_none()
                .text_color(ink)
                .child(model)
                .into_any_element()
        });
        let footer_provider = card.content.provider.clone().map(|provider| {
            div()
                .flex_none()
                .child(provider)
                .into_any_element()
        });
        let footer_thinking = card.content.thinking_level.clone().map(|level| {
            div()
                .flex_none()
                .child(SharedString::from(format!("think {level}")))
                .into_any_element()
        });
        let footer_right = {
            let mut right = div().flex().items_center().gap(px(8.));
            if let Some(turns) = card.content.turns {
                right = right.child(div().flex_none().child(SharedString::from(format!("{turns} turns"))));
            }
            if let Some(age) = reply_age {
                right = right.child(div().flex_none().child(SharedString::from(format!("reply {age}"))));
            }
            right
        };

        let left = (left - 5. * (1. - p)).max(MARGIN);
        let preview = self.clone();
        let motion = preview.clone();
        let leave = preview.clone();
        Some(
            div()
                .id("sidebar-preview-card")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(placement.width))
                .p(px(CARD_INSET))
                .opacity(p)
                .rounded(px(CARD_R))
                .bg(fill)
                .shadow_lg()
                .overflow_hidden()
                .child(crate::ui::activity_clock::ActivityClock::marker(
                    activity_clock,
                    crate::ui::activity_clock::Cadence::Elapsed,
                ))
                // Keep the hitbox for exactly as long as the card is drawn.
                // Re-entering a visible card can reverse an in-flight exit.
                .block_mouse_except_scroll_while(card.hitbox_enabled.clone())
                .on_mouse_move(move |_, window, cx| motion.hover_card(true, window, cx))
                .on_hover(move |hovered, window, cx| {
                    if !*hovered {
                        leave.hover_card(false, window, cx);
                    }
                })
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            // Layout can move the card without a MouseMove.
                            if !bounds.contains(&window.mouse_position()) {
                                preview.hover_card(false, window, cx);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .when(cfg!(test), |card| {
                    card.debug_selector(|| "sidebar-preview".into())
                })
                .child(
                    div()
                        .id("sidebar-preview-head")
                        .when(cfg!(test), |head| {
                            head.debug_selector(|| "sidebar-preview-head".into())
                        })
                        .h(px(HEAD_H))
                        .w_full()
                        .px(px(8.))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(agent_icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(ink)
                                .child(card.content.title.clone()),
                        )
                        .when_some(state_text, |head, text| {
                            head.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(px(10.5))
                                    .text_color(dim)
                                    .when(card.content.state != State::Quiet, |status| {
                                        status.child(div().size(px(6.)).rounded_full().bg(state_ink))
                                    })
                                    .child(SharedString::from(text)),
                            )
                        }),
                )
                .child(
                    div()
                        .id("sidebar-preview-body")
                        .when(cfg!(test), |body| {
                            body.debug_selector(|| "sidebar-preview-body".into())
                        })
                        .h(px(BODY_H))
                        .w_full()
                        .my(px(WELL_GAP_Y))
                        .p(px(10.))
                        .rounded(px(WELL_R))
                        .bg(terminal_bg)
                        .overflow_hidden()
                        .child(body),
                )
                .child(
                    div()
                        .id("sidebar-preview-foot")
                        .when(cfg!(test), |foot| {
                            foot.debug_selector(|| "sidebar-preview-foot".into())
                        })
                        .h(px(FOOT_H))
                        .w_full()
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .overflow_hidden()
                        .text_size(px(10.))
                        .text_color(dim)
                        .when_some(footer_model, |foot, model| foot.child(model))
                        .when_some(footer_provider, |foot, provider| {
                            foot.child(div().child("·")).child(provider)
                        })
                        .when_some(footer_thinking, |foot, thinking| {
                            foot.child(div().child("·")).child(thinking)
                        })
                        .child(div().flex_1())
                        .child(footer_right),
                )
                .into_any_element(),
        )
    }
}

fn format_elapsed(ms: u64) -> String {
    let total = ms / 1000;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn motion_enabled() -> bool {
    crate::ui::tab_strip::badge_motion_enabled()
}

#[derive(Clone, Copy)]
struct Placement {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn layout_size(viewport: Size<Pixels>, sidebar_edge: Pixels) -> Option<(f32, f32)> {
    let available = viewport.width.as_f32() - sidebar_edge.as_f32() - GAP - MARGIN;
    let height = CARD_H.min(viewport.height.as_f32() - 2. * MARGIN);
    // In a very narrow window, leave the source row usable. In a short one,
    // a whole card is the only card worth showing: its three bands are fixed.
    (available >= 160. && height >= CARD_H).then_some((CARD_W.min(available), height))
}

fn place(
    anchor: Bounds<Pixels>,
    viewport: Size<Pixels>,
    sidebar_edge: Pixels,
) -> Option<Placement> {
    let (width, height) = layout_size(viewport, sidebar_edge)?;
    Some(Placement {
        x: sidebar_edge.as_f32() + GAP,
        y: (anchor.center().y.as_f32() - height / 2.).clamp(
            MARGIN,
            (viewport.height.as_f32() - height - MARGIN).max(MARGIN),
        ),
        width,
        height,
    })
}

pub(crate) fn line_count(viewport: Size<Pixels>, sidebar_edge: Pixels) -> Option<usize> {
    layout_size(viewport, sidebar_edge).map(|_| TAIL_LINES)
}

/// Keep the newest visible content and the visible cursor's row. A new shell
/// often has its prompt near the top of an otherwise empty viewport.
pub(crate) fn tail_lines(
    snapshot: &crate::terminal::published::PublishedSnapshot,
    count: usize,
) -> Vec<String> {
    use alacritty_terminal::vte::ansi::CursorShape;
    let offset = snapshot.display_offset.min(snapshot.history_size);
    let cursor = (snapshot.cursor.shape != CursorShape::Hidden)
        .then(|| i64::from(snapshot.cursor.point.line.0) + offset as i64)
        .and_then(|row| usize::try_from(row).ok())
        .filter(|&row| row < snapshot.screen_lines);
    preview_lines(snapshot.screen_lines, cursor, count, |row| {
        snapshot
            .viewport_line(row, offset)
            .map(|row| row.cells.as_slice())
    })
}

use alacritty_terminal::term::cell::{Cell, Flags};

fn preview_lines<'a>(
    total: usize,
    cursor: Option<usize>,
    count: usize,
    row: impl Fn(usize) -> Option<&'a [Cell]>,
) -> Vec<String> {
    let last_output = (0..total).rev().find(|&i| {
        row(i).is_some_and(|cells| {
            cells.iter().any(|cell| {
                !cell.flags.intersects(
                    Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                ) && !cell.c.is_whitespace()
                    && !cell.c.is_control()
            })
        })
    });
    let end = match (last_output, cursor) {
        (Some(output), Some(cursor)) if cursor >= output && cursor - output < count => Some(cursor),
        (Some(output), _) => Some(output),
        (None, cursor) => cursor,
    };
    let Some(end) = end else {
        return Vec::new();
    };
    ((end + 1).saturating_sub(count)..=end)
        .map(|i| row(i).map(masked_row_text).unwrap_or_default())
        .collect()
}

fn masked_row_text(cells: &[Cell]) -> String {
    let mut text = String::new();
    for cell in cells {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
            text.push(' ');
            if cell.flags.contains(Flags::WIDE_CHAR) {
                text.push(' ');
            }
            continue;
        }
        text.push(cell.c);
        if let Some(marks) = cell.zerowidth() {
            text.extend(marks.iter().filter(|mark| !mark.is_control()));
        }
    }
    text.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn row(top: f32) -> Row {
        Row {
            tab: TabId::new(),
            bounds: Bounds::new(point(px(8.), px(top)), size(px(240.), px(46.))),
        }
    }

    fn content(title: &'static str) -> CardContent {
        CardContent {
            title: title.into(),
            agent: None,
            remote: false,
            model: None,
            provider: None,
            thinking_level: None,
            turns: None,
            since_ms: None,
            answer: None,
            reply_at_secs: None,
            lines: vec![],
            state: State::Quiet,
        }
    }

    #[test]
    fn repeated_dismissals_never_restart_the_exit() {
        let mut inner = Inner::default();
        inner.fade.land(1.);
        let now = Instant::now();
        inner.dismiss(now, true);
        inner.dismiss(now + EXIT / 2, true);
        assert!(!inner.fade.travelling(now + EXIT));
        assert_eq!(inner.fade.value(now + EXIT), 0.);
    }

    #[test]
    fn switching_rows_interpolates_from_current_position_and_reuses_opacity() {
        let mut inner = Inner::default();
        let (first, second) = (row(100.), row(300.));
        let viewport = size(px(1200.), px(800.));
        let a = place(first.bounds, viewport, px(260.)).unwrap();
        let b = place(second.bounds, viewport, px(260.)).unwrap();
        let start = Instant::now();
        SidebarPreview::show_card(&mut inner, first, content("first"), a, start, true);
        let switch = start + ENTER;
        SidebarPreview::show_card(&mut inner, second, content("second"), b, switch, true);
        let card = inner.card.as_ref().unwrap();
        assert_eq!(card.content.title.as_ref(), "second");
        assert_eq!(inner.fade.value(switch), 1.);
        assert_eq!(card.position[1].value(switch), a.y);
        let mid = card.position[1].value(switch + TRAVEL / 2);
        assert!(mid > a.y && mid < b.y);
        assert_eq!(card.position[1].value(switch + TRAVEL), b.y);
        inner.dismiss(switch, true);
        SidebarPreview::show(&mut inner, switch + EXIT / 2, true);
        assert_eq!(
            inner.fade.target(),
            1.,
            "returning during fade-out reverses it"
        );
    }

    #[test]
    fn placement_fits_beside_the_rail_even_when_narrow_or_short() {
        let anchor = row(580.).bounds;
        let viewport = size(px(540.), px(260.));
        let p = place(anchor, viewport, px(260.)).unwrap();
        assert_eq!(p.x, 270.);
        assert!(p.x + p.width <= 540. - MARGIN && p.y + p.height <= 260. - MARGIN);
        assert!(place(anchor, size(px(300.), px(600.)), px(260.)).is_none());
        // The compact card remains fixed-height, so a short window opens
        // nothing rather than cutting off its footer.
        assert!(place(anchor, size(px(540.), px(180.)), px(260.)).is_none());
    }

    #[test]
    fn conceal_masks_text_combining_marks_and_preserves_cell_width() {
        let mut mark = Cell {
            c: '秘',
            flags: Flags::HIDDEN | Flags::WIDE_CHAR,
            ..Cell::default()
        };
        mark.push_zerowidth('́');
        let cells = [
            Cell {
                c: 'a',
                ..Cell::default()
            },
            mark,
            Cell {
                flags: Flags::WIDE_CHAR_SPACER,
                ..Cell::default()
            },
            Cell {
                c: 's',
                flags: Flags::HIDDEN,
                ..Cell::default()
            },
            Cell {
                c: 'b',
                ..Cell::default()
            },
        ];
        assert_eq!(masked_row_text(&cells), "a   b");
    }

    #[test]
    fn a_new_shell_prompt_and_cursor_survive_trailing_blank_rows() {
        let mut rows = vec![vec![Cell::default(); 10]; 30];
        rows[1][0].c = '$';
        rows[1][1].c = 'x';
        let read = |row: usize| rows.get(row).map(Vec::as_slice);
        assert_eq!(preview_lines(30, Some(1), 9, read), ["", "$x"]);
        assert_eq!(preview_lines(30, Some(2), 2, read), ["$x", ""]);
        assert_eq!(preview_lines(30, None, 1, read), ["$x"]);
        assert_eq!(preview_lines(30, Some(29), 9, read), ["", "$x"]);

        rows[29][0].c = '#';
        let read = |row: usize| rows.get(row).map(Vec::as_slice);
        assert_eq!(preview_lines(30, Some(1), 2, read), ["", "#"]);
    }

    #[gpui::test]
    fn prepaint_drops_an_invalid_card_before_it_enters_the_frame(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let preview = app.update(&mut vcx, |app, _| app.sidebar_preview.clone());
        let source = row(100.);
        preview.open(
            source.tab,
            source.bounds,
            content("source has disappeared"),
            size(px(720.), px(520.)),
            px(260.),
            Instant::now(),
        );
        // No row reported geometry in this layout. A prebuilt candidate must
        // never reach prepaint, even before the deferred refresh runs.
        let candidate = |_: &mut Window, _: &mut App| {
            preview
                .window_layer(Some(
                    div()
                        .size_full()
                        .occlude()
                        .debug_selector(|| "invalid-preview-candidate".into())
                        .into_any_element(),
                ))
                .into_element()
        };
        vcx.draw(point(px(0.), px(0.)), size(px(720.), px(520.)), candidate);
        assert!(!preview.active());
        assert!(vcx.debug_bounds("invalid-preview-candidate").is_none());
    }

    #[gpui::test]
    fn a_visible_fading_card_accepts_hover_after_repaint(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let source = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(source, None, gpui::Modifiers::none());
        vcx.executor().advance_clock(PREVIEW_DELAY);
        vcx.run_until_parked();
        // GPUI tests disable motion. Set up a fade explicitly, then render it
        // before sending the mouse event so it uses the updated hitboxes.
        app.update(&mut vcx, |app, cx| {
            app.sidebar_preview
                .0
                .borrow_mut()
                .dismiss(Instant::now(), true);
            cx.notify();
        });
        vcx.run_until_parked();
        let card = vcx
            .debug_bounds("sidebar-preview")
            .expect("the fade is visible");
        assert_eq!(
            app.update(&mut vcx, |app, _| app
                .sidebar_preview
                .0
                .borrow()
                .fade
                .target()),
            0.
        );
        vcx.simulate_mouse_move(card.center(), None, gpui::Modifiers::none());
        app.update(&mut vcx, |app, _| {
            let state = app.sidebar_preview.0.borrow();
            assert!(state.card_hovered);
            assert_eq!(state.fade.target(), 1.);
        });
    }

    #[gpui::test]
    fn a_card_moving_past_a_still_pointer_starts_its_exit(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let source = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(source, None, gpui::Modifiers::none());
        vcx.executor().advance_clock(PREVIEW_DELAY);
        vcx.run_until_parked();
        let bounds = vcx.debug_bounds("sidebar-preview").unwrap();
        vcx.simulate_mouse_move(
            point(bounds.center().x, bounds.top() + px(2.)),
            None,
            gpui::Modifiers::none(),
        );
        app.update(&mut vcx, |app, cx| {
            let mut state = app.sidebar_preview.0.borrow_mut();
            assert!(state.card_hovered);
            let y = &mut state.card.as_mut().unwrap().position[1];
            y.land(y.target() + 40.);
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
        vcx.executor().advance_clock(LEAVE_GRACE);
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
    }

    #[gpui::test]
    fn the_card_stacks_a_head_a_body_and_a_state_line(cx: &mut gpui::TestAppContext) {
        let (_app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let source = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(source, None, gpui::Modifiers::none());
        vcx.executor().advance_clock(PREVIEW_DELAY);
        vcx.run_until_parked();
        let card = vcx
            .debug_bounds("sidebar-preview")
            .expect("the card is open");
        let head = vcx.debug_bounds("sidebar-preview-head").unwrap();
        let body = vcx.debug_bounds("sidebar-preview-body").unwrap();
        let foot = vcx.debug_bounds("sidebar-preview-foot").unwrap();
        // Three fixed bands: a card that slides down the rail must not resize
        // under the pointer.
        assert_eq!(head.size.height, px(HEAD_H));
        assert_eq!(body.size.height, px(BODY_H));
        assert_eq!(foot.size.height, px(FOOT_H));
        assert!(head.bottom() <= body.top() && body.bottom() <= foot.top());
        assert!(card.size.height >= px(HEAD_H + BODY_H + FOOT_H));
    }
}
