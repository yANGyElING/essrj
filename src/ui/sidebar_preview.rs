//! Read-only, window-level summary peek card for a hovered sidebar row.

use std::{
    cell::{Cell as FlagCell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, BoxShadow, DispatchPhase, Entity, Hsla, Pixels, SharedString, Size,
    Window, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px,
};
use gpui_component::ActiveTheme as _;
use tty7_core::core::{cli_agent::CLIAgent, machine::TabId};

use crate::ui::i18n::{L10nKey, t, t_fmt};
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

/// Pure summary card width: roomy enough for two lines of real title and crisp
/// prose without feeling like a floating modal.
const CARD_W: f32 = 318.;
const CARD_R: f32 = 13.;
const CARD_PAD_X: f32 = 14.;
const PROSE_MAX_H: f32 = 78.;
const FOOT_FADE_H: f32 = 52.;
/// Minimum viewport height required to display even the most compact card.
const MIN_CARD_H: f32 = 92.;
/// Air between the rail's edge and the card.
const GAP: f32 = 10.;
/// Keep the card off the window's edge.
const MARGIN: f32 = 8.;

/// What the card's status pill says, and the colour of its dot and tint.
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

/// What a card shows. Built from one leaf's session and workspace snapshot.
pub(crate) struct CardContent {
    pub title: SharedString,
    pub agent: Option<CLIAgent>,
    pub remote: bool,
    /// Compact location shown beside the agent/host identity (e.g. `essrj · main`).
    pub location: Option<SharedString>,
    /// Abbreviated working directory / remote target for the footer fallback.
    pub cwd: Option<SharedString>,
    /// Number of terminal panes in the tab; shown as a subtle chip when > 1.
    pub panes: usize,
    pub model: Option<SharedString>,
    pub provider: Option<SharedString>,
    pub thinking_level: Option<SharedString>,
    pub turns: Option<u64>,
    /// Daemon epoch milliseconds at the current status transition, when known.
    pub since_ms: Option<u64>,
    /// Status-specific callout text (waiting prompt or error reason).
    pub message: Option<SharedString>,
    /// The newest assistant reply summary.
    pub answer: Option<SharedString>,
    pub reply_at_secs: Option<u64>,
    pub state: State,
}

impl CardContent {
    fn callout(&self) -> Option<&SharedString> {
        matches!(self.state, State::Waiting | State::Error)
            .then_some(self.message.as_ref())
            .flatten()
            .filter(|text| !text.trim().is_empty())
    }

    fn prose(&self) -> Option<&SharedString> {
        if self.callout().is_some() {
            return None;
        }
        self.answer
            .as_ref()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| self.message.as_ref().filter(|text| !text.trim().is_empty()))
    }

    fn has_footer(&self, has_reply_age: bool) -> bool {
        self.model.is_some()
            || self.cwd.as_ref().is_some_and(|cwd| !cwd.trim().is_empty())
            || has_reply_age
    }

    /// Estimated height for vertical anchoring and viewport clamping; the card
    /// itself sizes naturally to its content so compact tabs never carry dead space.
    fn estimated_height(&self) -> f32 {
        let head = if self.title.chars().count() > 24 {
            82.
        } else {
            63.
        };
        let has_foot = self.has_footer(self.reply_at_secs.is_some());
        if self.callout().is_some() {
            head + 48. + if has_foot { 38. } else { 12. }
        } else if self.prose().is_some() {
            head + 7. + PROSE_MAX_H + if has_foot { 32. } else { 12. }
        } else if has_foot {
            head + 42.
        } else {
            head + 12.
        }
    }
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
                    // source is still here before reading its session.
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
        let Some(placement) = place(bounds, content.estimated_height(), viewport, sidebar_edge)
        else {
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
        let placement = place(
            card.row.bounds,
            card.content.estimated_height(),
            viewport,
            sidebar_edge,
        )?;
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
        let dark = crate::ui::presets::surface_is_dark(fill);
        let ink: Hsla = gpui::rgb(popover.text_resting).into();
        let ink_2: Hsla = ink.opacity(if dark { 0.70 } else { 0.68 });
        let dim = cx.theme().muted_foreground;
        let mono_family = cx.theme().mono_font_family.clone();

        // Subtle surface border and ambient elevation shadow.
        let border_color: Hsla = if dark {
            gpui::rgba(0xffffff19).into()
        } else {
            gpui::rgba(0x00000017).into()
        };
        let chip_bg: Hsla = if dark {
            gpui::rgba(0xffffff13).into()
        } else {
            gpui::rgba(0x0000000e).into()
        };
        let shadows = if dark {
            vec![
                BoxShadow {
                    color: gpui::rgba(0x00000099).into(),
                    offset: point(px(0.), px(16.)),
                    blur_radius: px(36.),
                    spread_radius: px(-10.),
                    inset: false,
                },
                BoxShadow {
                    color: gpui::rgba(0x0000005c).into(),
                    offset: point(px(0.), px(6.)),
                    blur_radius: px(16.),
                    spread_radius: px(-4.),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: gpui::rgba(0x0f14232e).into(),
                    offset: point(px(0.), px(16.)),
                    blur_radius: px(36.),
                    spread_radius: px(-10.),
                    inset: false,
                },
                BoxShadow {
                    color: gpui::rgba(0x0f142316).into(),
                    offset: point(px(0.), px(4.)),
                    blur_radius: px(12.),
                    spread_radius: px(-4.),
                    inset: false,
                },
            ]
        };

        // Footer gradient tone: a shade deeper than the card base so long prose
        // feathers softly into a unified metadata band with zero hard divider.
        let fade_bottom: Hsla = gpui::rgb(crate::ui::presets::mix(
            popover.base,
            0x000000,
            if dark { 0.18 } else { 0.032 },
        ))
        .into();
        let fade_top = fade_bottom.opacity(0.);
        let foot_fade_bg = linear_gradient(
            180.,
            linear_color_stop(fade_top, 0.),
            linear_color_stop(fade_bottom, 0.70),
        );
        let foot_compact_bg = linear_gradient(
            180.,
            linear_color_stop(fade_top, 0.),
            linear_color_stop(fade_bottom, 0.56),
        );

        let fills = *cx.global::<crate::ui::presets::ActiveFills>();
        let state_ink: Hsla = gpui::rgb(match card.content.state {
            State::Working => fills.working,
            State::Waiting => fills.sidebar_waiting,
            State::Done => fills.success,
            State::Error => fills.danger,
            State::Quiet => popover.text_resting,
        })
        .into();

        let unix_now = crate::ui::todo::unix_now();
        let elapsed = (card.content.state == State::Working)
            .then(|| card.content.since_ms)
            .flatten()
            .map(|since| format_elapsed((unix_now * 1000).saturating_sub(since)));
        let reply_age = card
            .content
            .reply_at_secs
            .map(|at| crate::ui::sidebar_rows::compact_time_ago(unix_now, at));

        // Tier 1: Brand badge + Agent/Host identity · location + optional panes chip + status pill.
        let agent_icon = crate::ui::sidebar_rows::session_icon_shaded(
            card.content.agent,
            card.content.remote,
            19.,
            dark,
        );
        let identity_name: SharedString = match card.content.agent {
            Some(agent) => agent.display_name().into(),
            None if card.content.remote => "SSH".into(),
            None => t(L10nKey::SettingsShell).into(),
        };
        let status_pill = status_pill_element(
            card.content.state,
            state_ink,
            dark,
            elapsed.as_deref(),
            reply_age.as_deref(),
            &mono_family,
        );
        let panes_chip = (card.content.panes > 1).then(|| {
            div()
                .flex_none()
                .px(px(5.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(chip_bg)
                .font_family(mono_family.clone())
                .text_size(px(10.))
                .line_height(px(12.))
                .text_color(dim)
                .child(SharedString::from(format!(
                    "{} {}",
                    card.content.panes,
                    t(L10nKey::PanePickerTitle)
                )))
        });

        let footer_row = build_footer_row(
            &card.content,
            reply_age.as_deref(),
            ink,
            ink_2,
            dim,
            chip_bg,
            &mono_family,
        );

        // Tier 2 + 3: Unified summary & gradient metadata band (zero divider lines).
        let bottom_band: Option<AnyElement> = if let Some(callout_text) = card.content.callout() {
            let callout_bg = state_ink.opacity(if dark { 0.13 } else { 0.095 });
            let callout_el = div()
                .id("sidebar-preview-body")
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "sidebar-preview-body".into())
                })
                .px(px(CARD_PAD_X))
                .pt(px(8.))
                .pb(px(2.))
                .child(
                    div()
                        .relative()
                        .rounded(px(7.))
                        .bg(callout_bg)
                        .pl(px(11.))
                        .pr(px(10.))
                        .py(px(7.))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(6.))
                                .bottom(px(6.))
                                .w(px(2.5))
                                .rounded(px(2.))
                                .bg(state_ink),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(17.5))
                                .text_color(ink)
                                .line_clamp(3)
                                .text_ellipsis()
                                .child(callout_text.clone()),
                        ),
                );
            let mut stack = div().flex().flex_col().child(callout_el);
            if let Some(foot) = footer_row {
                stack = stack.child(
                    div()
                        .id("sidebar-preview-foot")
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "sidebar-preview-foot".into())
                        })
                        .mt(px(4.))
                        .pt(px(14.))
                        .pb(px(10.))
                        .px(px(CARD_PAD_X))
                        .bg(foot_compact_bg)
                        .child(foot),
                );
            } else {
                stack = stack.pb(px(10.));
            }
            Some(stack.into_any_element())
        } else if let Some(prose_text) = card.content.prose() {
            let has_foot = footer_row.is_some();
            let wrap = div()
                .id("sidebar-preview-body")
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "sidebar-preview-body".into())
                })
                .relative()
                .mt(px(7.))
                .overflow_hidden()
                .child(
                    div()
                        .px(px(CARD_PAD_X))
                        .pb(px(if has_foot { 32. } else { 12. }))
                        .child(
                            div()
                                .max_h(px(PROSE_MAX_H))
                                .overflow_hidden()
                                .text_size(px(12.))
                                .line_height(px(19.5))
                                .text_color(ink_2)
                                .line_clamp(4)
                                .child(prose_text.clone()),
                        ),
                )
                .when_some(footer_row, |wrap, foot| {
                    wrap.child(
                        div()
                            .id("sidebar-preview-foot")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "sidebar-preview-foot".into())
                            })
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(FOOT_FADE_H))
                            .px(px(CARD_PAD_X))
                            .pb(px(10.))
                            .flex()
                            .items_end()
                            .bg(foot_fade_bg)
                            .child(foot),
                    )
                });
            Some(wrap.into_any_element())
        } else {
            footer_row.map(|foot| {
                div()
                    .id("sidebar-preview-foot")
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "sidebar-preview-foot".into())
                    })
                    .mt(px(6.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .px(px(CARD_PAD_X))
                    .bg(foot_compact_bg)
                    .child(foot)
                    .into_any_element()
            })
        };

        let left = (left - 5. * (1. - p)).max(MARGIN);
        let preview = self.clone();
        let motion = preview.clone();
        let leave = preview.clone();
        let has_bottom = bottom_band.is_some();

        Some(
            div()
                .id("sidebar-preview-card")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(placement.width))
                .opacity(p)
                .rounded(px(CARD_R))
                .bg(fill)
                .border_1()
                .border_color(border_color)
                .shadow(shadows)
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
                        .w_full()
                        .pt(px(12.))
                        .px(px(CARD_PAD_X))
                        .when(!has_bottom, |head| head.pb(px(12.)))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(agent_icon)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(11.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(ink_2)
                                                .child(identity_name),
                                        )
                                        .when_some(card.content.location.clone(), |who, loc| {
                                            who.child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(11.))
                                                    .text_color(dim)
                                                    .opacity(0.55)
                                                    .child("·"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(mono_family.clone())
                                                    .text_size(px(10.5))
                                                    .text_color(dim)
                                                    .child(loc),
                                            )
                                        }),
                                )
                                .when_some(panes_chip, |meta, chip| meta.child(chip))
                                .when_some(status_pill, |meta, pill| meta.child(pill)),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(13.5))
                                .line_height(px(19.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(ink)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(card.content.title.clone()),
                        ),
                )
                .when_some(bottom_band, |card, band| card.child(band))
                .into_any_element(),
        )
    }
}

fn status_pill_element(
    state: State,
    state_ink: Hsla,
    dark: bool,
    elapsed: Option<&str>,
    reply_age: Option<&str>,
    mono_family: &SharedString,
) -> Option<AnyElement> {
    let (label, time) = match state {
        State::Working => (t(L10nKey::AgentStatusWorking), elapsed),
        State::Waiting => (t(L10nKey::AgentStatusWaiting), None),
        State::Done => (t(L10nKey::AgentStatusDone), reply_age),
        State::Error => (t(L10nKey::AgentStatusError), None),
        State::Quiet => return None,
    };
    let pill_bg = state_ink.opacity(if dark { 0.14 } else { 0.10 });
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(7.5))
            .py(px(2.5))
            .rounded_full()
            .bg(pill_bg)
            .text_color(state_ink)
            .child(div().flex_none().size(px(5.5)).rounded_full().bg(state_ink))
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .line_height(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(label),
            )
            .when_some(time, |pill, stamp| {
                pill.child(
                    div()
                        .flex_none()
                        .font_family(mono_family.clone())
                        .text_size(px(10.))
                        .line_height(px(12.5))
                        .opacity(0.88)
                        .child(SharedString::from(stamp.to_owned())),
                )
            })
            .into_any_element(),
    )
}

fn build_footer_row(
    content: &CardContent,
    reply_age: Option<&str>,
    ink: Hsla,
    ink_2: Hsla,
    dim: Hsla,
    chip_bg: Hsla,
    mono_family: &SharedString,
) -> Option<AnyElement> {
    let mut left_items: Vec<AnyElement> = Vec::new();
    let mut right_items: Vec<SharedString> = Vec::new();

    if let Some(model) = content.model.clone() {
        left_items.push(
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(ink)
                .child(model)
                .into_any_element(),
        );
        if let Some(level) = content.thinking_level.clone() {
            left_items.push(
                div()
                    .flex_none()
                    .px(px(5.5))
                    .py(px(1.5))
                    .rounded(px(4.))
                    .bg(chip_bg)
                    .text_size(px(9.5))
                    .line_height(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ink_2)
                    .child(level)
                    .into_any_element(),
            );
        }
        if let Some(provider) = content.provider.clone() {
            left_items.push(
                div()
                    .flex_none()
                    .text_color(dim)
                    .opacity(0.45)
                    .child("·")
                    .into_any_element(),
            );
            left_items.push(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(dim)
                    .child(provider)
                    .into_any_element(),
            );
        }
        if let Some(turns) = content.turns {
            let count = turns.to_string();
            right_items.push(SharedString::from(t_fmt(
                L10nKey::SidebarUsageTurns,
                &[("count", count.as_str())],
            )));
        }
        if let Some(age) = reply_age
            && content.state != State::Done
        {
            right_items.push(SharedString::from(age.to_owned()));
        }
    } else {
        if let Some(cwd) = content.cwd.clone().filter(|cwd| !cwd.trim().is_empty()) {
            left_items.push(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ink)
                    .child(cwd)
                    .into_any_element(),
            );
        }
        if let Some(age) = reply_age {
            right_items.push(SharedString::from(age.to_owned()));
        }
    }

    if left_items.is_empty() && right_items.is_empty() {
        return None;
    }

    let mut right = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(dim);
    for (index, item) in right_items.into_iter().enumerate() {
        if index > 0 {
            right = right.child(div().flex_none().opacity(0.45).child("·"));
        }
        right = right.child(div().flex_none().child(item));
    }

    Some(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .font_family(mono_family.clone())
            .text_size(px(10.5))
            .line_height(px(13.))
            .text_color(ink_2)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .overflow_hidden()
                    .children(left_items),
            )
            .child(right)
            .into_any_element(),
    )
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

fn layout_width(viewport: Size<Pixels>, sidebar_edge: Pixels) -> Option<f32> {
    let available = viewport.width.as_f32() - sidebar_edge.as_f32() - GAP - MARGIN;
    let max_h = viewport.height.as_f32() - 2. * MARGIN;
    (available >= 160. && max_h >= MIN_CARD_H).then_some(CARD_W.min(available))
}

pub(crate) fn fits_viewport(viewport: Size<Pixels>, sidebar_edge: Pixels) -> bool {
    layout_width(viewport, sidebar_edge).is_some()
}

fn place(
    anchor: Bounds<Pixels>,
    estimated_height: f32,
    viewport: Size<Pixels>,
    sidebar_edge: Pixels,
) -> Option<Placement> {
    let width = layout_width(viewport, sidebar_edge)?;
    let max_h = viewport.height.as_f32() - 2. * MARGIN;
    let height = estimated_height.clamp(MIN_CARD_H, max_h);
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
            location: None,
            cwd: None,
            panes: 1,
            model: None,
            provider: None,
            thinking_level: None,
            turns: None,
            since_ms: None,
            message: None,
            answer: None,
            reply_at_secs: None,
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
        let first_content = content("first");
        let second_content = content("second");
        let a = place(
            first.bounds,
            first_content.estimated_height(),
            viewport,
            px(260.),
        )
        .unwrap();
        let b = place(
            second.bounds,
            second_content.estimated_height(),
            viewport,
            px(260.),
        )
        .unwrap();
        let start = Instant::now();
        SidebarPreview::show_card(&mut inner, first, first_content, a, start, true);
        let switch = start + ENTER;
        SidebarPreview::show_card(&mut inner, second, second_content, b, switch, true);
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
        let p = place(anchor, 150., viewport, px(260.)).unwrap();
        assert_eq!(p.x, 270.);
        assert!(p.x + p.width <= 540. - MARGIN && p.y + p.height <= 260. - MARGIN);
        assert!(place(anchor, 150., size(px(300.), px(600.)), px(260.)).is_none());
        // Too short for even a compact summary card opens nothing.
        assert!(place(anchor, 150., size(px(540.), px(90.)), px(260.)).is_none());
    }

    #[test]
    fn compact_cards_estimate_shorter_than_summary_cards() {
        let compact = content("cargo watch");
        let mut with_summary = content("Redesign sidebar hover summary card");
        with_summary.answer = Some("Updated gradient footer and removed terminal well.".into());
        with_summary.model = Some("opus-4.5".into());
        assert!(compact.estimated_height() < with_summary.estimated_height());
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
    fn compact_card_omits_empty_body_and_stays_compact(cx: &mut gpui::TestAppContext) {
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
        assert!(vcx.debug_bounds("sidebar-preview-body").is_none());
        assert!(card.size.height >= head.size.height);
        assert!(
            card.size.height < px(140.),
            "a plain shell without summary stays compact instead of painting a 160px box"
        );
    }

    #[gpui::test]
    fn summary_card_layers_gradient_footer_over_prose_body(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let clock = app.read_with(&vcx, |app, _| app.activity_clock.clone());
        let preview = SidebarPreview::default();
        let source = row(120.);
        let viewport = size(px(900.), px(600.));
        let mut rich = content("Redesign sidebar hover summary card");
        rich.agent = Some(CLIAgent::Claude);
        rich.state = State::Working;
        rich.location = Some("essrj · main".into());
        rich.answer = Some(
            "Removed the dark terminal well and layered a soft gradient footer carrying model, thinking level, turns, and activity age."
                .into(),
        );
        rich.model = Some("opus-4.5".into());
        rich.thinking_level = Some("high".into());
        rich.turns = Some(7);
        preview.open(
            source.tab,
            source.bounds,
            rich,
            viewport,
            px(260.),
            Instant::now(),
        );
        vcx.draw(point(px(0.), px(0.)), viewport, |_, cx| {
            let card = preview
                .render(Instant::now(), viewport, px(260.), &clock, cx)
                .expect("summary card renders");
            div().size_full().relative().child(card)
        });
        let head = vcx.debug_bounds("sidebar-preview-head").unwrap();
        let body = vcx.debug_bounds("sidebar-preview-body").unwrap();
        let foot = vcx.debug_bounds("sidebar-preview-foot").unwrap();
        assert!(head.bottom() <= body.top());
        assert!(
            foot.top() >= body.top() && foot.bottom() <= body.bottom() + px(1.),
            "the gradient footer overlays the lower edge of the summary body"
        );
    }

    #[gpui::test]
    fn waiting_callout_stays_above_footer_without_overlap(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let clock = app.read_with(&vcx, |app, _| app.activity_clock.clone());
        let preview = SidebarPreview::default();
        let source = row(120.);
        let viewport = size(px(900.), px(600.));
        let mut waiting = content("Fix split mouse reporting");
        waiting.agent = Some(CLIAgent::Codex);
        waiting.state = State::Waiting;
        waiting.panes = 2;
        waiting.message = Some("Approve cargo test --workspace split_hit".into());
        waiting.model = Some("gpt-5.3-codex".into());
        waiting.thinking_level = Some("medium".into());
        waiting.turns = Some(4);
        preview.open(
            source.tab,
            source.bounds,
            waiting,
            viewport,
            px(260.),
            Instant::now(),
        );
        vcx.draw(point(px(0.), px(0.)), viewport, |_, cx| {
            let card = preview
                .render(Instant::now(), viewport, px(260.), &clock, cx)
                .expect("waiting card renders");
            div().size_full().relative().child(card)
        });
        let head = vcx.debug_bounds("sidebar-preview-head").unwrap();
        let body = vcx.debug_bounds("sidebar-preview-body").unwrap();
        let foot = vcx.debug_bounds("sidebar-preview-foot").unwrap();
        assert!(head.bottom() <= body.top());
        assert!(
            body.bottom() <= foot.top(),
            "callout text sits cleanly above the gradient footer so it is never obscured"
        );
    }
}
