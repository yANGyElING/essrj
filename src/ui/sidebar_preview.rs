//! Read-only, window-level terminal preview for a hovered sidebar row.

use std::{
    cell::{Cell as FlagCell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Hsla, Pixels, SharedString, Size, Window, canvas, div,
    prelude::*, px,
};
use gpui_component::ActiveTheme as _;

use crate::ui::sidebar_motion::StickyValue;
use tty7_core::core::machine::TabId;

/// How long the pointer has to stay on a row before the card opens. Short
/// enough to feel like an answer to the hover; long enough that crossing the
/// rail on the way somewhere else opens nothing.
pub(crate) const PREVIEW_DELAY: Duration = Duration::from_secs(1);
const FOLLOW_DELAY: Duration = Duration::from_millis(180);
const LEAVE_GRACE: Duration = Duration::from_millis(120);
const ENTER: Duration = Duration::from_millis(240);
const EXIT: Duration = Duration::from_millis(140);
const TRAVEL: Duration = Duration::from_millis(230);

/// The card's width. The title along the bottom is allowed two lines, and this
/// is the width where a real session title — a sentence, not a word — fits.
const CARD_W: f32 = 380.;
/// The terminal's share: nine lines at the body's line height.
const SHOT_H: f32 = 172.;
/// The title strip, fixed even when the title takes one line, so moving down
/// the rail slides the card instead of resizing it under the pointer.
const CAPTION_H: f32 = 52.;
/// Air between the rail's edge and the card.
const GAP: f32 = 10.;
/// Keep the card off the window's edge.
const MARGIN: f32 = 8.;
/// How much of a session's tail the card shows.
const TAIL_LINES: usize = 9;
/// Body size and line height of the snapshot: one step down from the terminal,
/// so the card reads as a picture of the screen and not a second terminal.
const BODY_SIZE: f32 = 10.5;
const BODY_LINE: f32 = 16.;
const SHOT_PAD: f32 = 12.;
/// Title size and line height.
const CAP_SIZE: f32 = 12.5;
const CAP_LINE: f32 = 17.;

/// What a card shows. Built off the terminal once, when the second runs out.
pub(crate) struct CardContent {
    pub title: SharedString,
    /// The agent's state, when it is one the person has to act on. `None` for
    /// a session that is simply running: a preview does not narrate normality.
    pub alert: Option<SharedString>,
    /// Whether `alert` is a failure, which turns the dot red instead of amber.
    pub failed: bool,
    /// The tail of the screen, newest last, already trimmed.
    pub lines: Vec<String>,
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
        let hairline: Hsla = gpui::rgb(crate::ui::presets::mix(
            popover.base,
            popover.text_resting,
            0.16,
        ))
        .into();
        let ink: Hsla = gpui::rgb(popover.text_resting).into();
        let dim = cx.theme().muted_foreground;
        let screen: Hsla = cx.theme().background;
        let alert_ink: Hsla = match card.content.failed {
            true => cx.theme().danger,
            false => cx.theme().warning,
        };
        // The title strip sits a step above the card's own fill, so the screen
        // and the title read as two surfaces rather than one.
        let caption_fill: Hsla = gpui::rgb(crate::ui::presets::mix(
            popover.base,
            popover.text_resting,
            0.04,
        ))
        .into();

        let body = gpui::Font {
            family: "Hack".into(),
            ..Default::default()
        };
        let lines: Vec<AnyElement> = card
            .content
            .lines
            .iter()
            .map(|line| {
                div()
                    .h(px(BODY_LINE))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(SharedString::from(line.clone()))
                    .into_any_element()
            })
            .collect();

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
                .opacity(p)
                .rounded(px(12.))
                .bg(fill)
                .border_1()
                .border_color(hairline)
                .shadow_lg()
                .overflow_hidden()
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
                        .id("sidebar-preview-screen")
                        .h(px(placement.height - CAPTION_H - 2.))
                        .w_full()
                        .bg(screen)
                        .px(px(SHOT_PAD + 2.))
                        .py(px(SHOT_PAD))
                        .overflow_hidden()
                        .font(body)
                        .text_size(px(BODY_SIZE))
                        .line_height(px(BODY_LINE))
                        .text_color(dim)
                        .children(lines),
                )
                .child(
                    div()
                        .h(px(CAPTION_H))
                        .w_full()
                        .border_t_1()
                        .border_color(hairline)
                        .bg(caption_fill)
                        .px(px(12.))
                        .py(px(8.))
                        .flex()
                        .items_start()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .line_clamp(2)
                                .text_ellipsis()
                                .text_size(px(CAP_SIZE))
                                .line_height(px(CAP_LINE))
                                .text_color(ink)
                                .child(card.content.title.clone()),
                        )
                        .when_some(card.content.alert.clone(), |caption, alert| {
                            caption.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .pt(px(2.))
                                    .child(div().size(px(6.)).rounded_full().bg(alert_ink))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(dim)
                                            .whitespace_nowrap()
                                            .child(alert),
                                    ),
                            )
                        }),
                )
                .into_any_element(),
        )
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
    let height = (SHOT_H + CAPTION_H + 2.).min(viewport.height.as_f32() - 2. * MARGIN);
    // In a very narrow window, leave the source row usable. On short windows
    // keep at least one full line of text and the caption.
    (available >= 160. && height >= CAPTION_H + 2. + 2. * SHOT_PAD + BODY_LINE)
        .then_some((CARD_W.min(available), height))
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
    let (_, height) = layout_size(viewport, sidebar_edge)?;
    Some((((height - CAPTION_H - 2. - 2. * SHOT_PAD) / BODY_LINE) as usize).min(TAIL_LINES))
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
            alert: None,
            failed: false,
            lines: vec![],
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
        let viewport = size(px(540.), px(180.));
        let p = place(anchor, viewport, px(260.)).unwrap();
        assert_eq!(p.x, 270.);
        assert!(p.x + p.width <= 540. - MARGIN && p.y + p.height <= 180. - MARGIN);
        assert!(place(anchor, size(px(300.), px(600.)), px(260.)).is_none());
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
}
