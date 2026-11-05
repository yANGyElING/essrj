//! Pane titles keep pane gestures separate from the fixed window chrome.
use gpui::{App, Context, EntityId, FocusHandle, MouseButton, SharedString, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName};
use crate::ui::i18n::{L10nKey, t};

use crate::ui::app::Tty7App;
use crate::ui::pane::PaneSlot;
use crate::ui::pane_drag::{self, DragPane};

pub(crate) const HEIGHT: f32 = crate::ui::app::TITLE_BAR_HEIGHT;
pub(crate) const CONTENT_INSET: f32 = 6.; // Additional to the terminal grid's own padding.
pub(crate) const INSET: f32 = 6.;
/// Brand disc on the title row.
const MARK_SIZE: f32 = 16.;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Reservation {
    pub left: f32,
    pub right: f32,
    pub body_top: f32,
}

impl Reservation {
    pub(crate) fn for_bounds(
        pane: gpui::Bounds<gpui::Pixels>,
        patches: &[gpui::Bounds<gpui::Pixels>],
    ) -> Self {
        let mut result = Self::default();
        for patch in patches {
            if pane.top() >= patch.bottom()
                || pane.bottom() <= patch.top()
                || pane.left() >= patch.right()
                || pane.right() <= patch.left()
            {
                continue;
            }
            // A patch that fills a narrow pane hides its title but never its first line.
            if patch.left() <= pane.left() {
                result.left = result
                    .left
                    .max((patch.right().min(pane.right()) - pane.left()).as_f32());
            } else {
                result.right = result.right.max((pane.right() - patch.left()).as_f32());
            }
            result.body_top = result
                .body_top
                .max((patch.bottom() - pane.top() - px(HEIGHT)).as_f32().max(0.));
        }
        result
    }
}

struct HeaderState {
    hover: bool,
    focus: FocusHandle,
    close_focus: FocusHandle,
    zoom_focus: FocusHandle,
}

fn header_button(
    id: EntityId,
    name: &'static str,
    icon: Icon,
    tip: SharedString,
    shown: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id((name, id.as_u64() as usize))
        .when(cfg!(test), |d| {
            d.debug_selector(move || format!("{name}-{}", id.as_u64()).into())
        })
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .opacity(if shown { 1. } else { 0. })
        .text_color(cx.theme().muted_foreground)
        .when(shown, |d| {
            d.focusable()
                .cursor_pointer()
                .hover(|s| {
                    s.bg(cx.theme().muted.opacity(0.65))
                        .text_color(cx.theme().foreground)
                })
                // iOS-style tactile acknowledgement: compress only while
                // pressed, without moving the fixed title-bar geometry.
                .active(|s| {
                    s.bg(cx.theme().muted.opacity(0.82))
                        .text_color(cx.theme().foreground)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(icon.size(px(13.)))
}

impl Tty7App {
    pub(crate) fn pane_label(
        &self,
        tab_index: usize,
        slot: &PaneSlot,
        index: usize,
        cx: &App,
    ) -> String {
        match slot {
            PaneSlot::Ready(terminal) => {
                let view = terminal.read(cx);
                let label = crate::ui::machine_mirror::TabView {
                    id: self.tabs[tab_index].tree_id.get(),
                    name: None,
                    title: crate::terminal::view::DEFAULT_TITLE.to_string(),
                    osc_title: view.stated_title().map(str::to_string),
                    task_title: view.agent_session().and_then(|s| s.title.clone()),
                    cwd: view.cwd().map(|p| p.display().to_string()),
                    agent: view.agent(),
                    status: None,
                    live: !view.terminal.exited,
                    panes: 1,
                };
                crate::ui::tab_strip::label_of(&label, index, view.display_home(cx).as_deref())
            }
            PaneSlot::Connecting(pending) => pending.read(cx).machine.to_string(),
        }
    }

    pub(crate) fn render_pane_header(
        &self,
        slot: &PaneSlot,
        index: usize,
        maximized: bool,
        draggable: bool,
        current: bool,
        several: bool,
        reservation: Reservation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = slot.entity_id();
        let title = self.pane_label(self.active, slot, index, cx);
        let state =
            window.use_keyed_state(("pane-header-state", id.as_u64() as usize), cx, |_, cx| {
                HeaderState {
                    hover: false,
                    focus: cx.focus_handle(),
                    close_focus: cx.focus_handle(),
                    zoom_focus: cx.focus_handle(),
                }
            });
        let focus = state.read(cx).focus.clone();
        let close_focus = state.read(cx).close_focus.clone();
        let zoom_focus = state.read(cx).zoom_focus.clone();
        let shown = state.read(cx).hover || focus.contains_focused(window, cx);
        let terminal_focus = slot.focus_handle(cx);
        let drag = self.pane_drag.clone();
        let title_area = div()
            .id(("pane-title", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-title-{}", id.as_u64()).into())
            })
            .h_full()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.focus(&terminal_focus, cx);
            })
            .when(draggable, |d| {
                d.map(crate::ui::reorder::cursor_grab)
                    .on_drag(DragPane, move |_, _, _, cx| {
                        cx.stop_propagation();
                        pane_drag::begin(&drag, id);
                        cx.new(|_| DragPane)
                    })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(self.font_size))
                    .text_color(cx.theme().foreground)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(title),
            );
        let tab = &self.tabs[self.active];
        // The disc comes from the shared row chrome module the sidebar's
        // Agents and Recent sections also draw from: full brand colour on the
        // active pane, neutral grey everywhere else.
        let mark = div()
            .id(("pane-mark", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-mark-{}", id.as_u64()).into())
            })
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(MARK_SIZE))
            .child(crate::ui::sidebar_rows::session_icon_shaded(
                tab.agent(cx),
                slot.terminal()
                    .is_some_and(|terminal| terminal.read(cx).remote_context().is_some()),
                MARK_SIZE,
                cx.theme().mono_font_family.clone(),
                cx.theme().muted_foreground,
                !current,
            ));
        div()
            .id(("pane-header", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-header-{}", id.as_u64()).into())
            })
            .track_focus(&focus)
            .tab_group()
            .tab_index(0)
            .on_key_down({
                let terminal_focus = slot.focus_handle(cx);
                move |ev, window, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        window.focus(&terminal_focus, cx);
                    }
                }
            })
            .flex_none()
            .h(px(HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .pl(px(10. + reservation.left))
            .pr(px(4. + reservation.right))
            .gap(px(8.))
            .overflow_hidden()
            .on_hover(move |hover, _, cx| { state.update(cx, |s, cx| { s.hover = *hover; cx.notify(); }); })
            .child(mark)
            .child(title_area)
            .child(crate::ui::app::window_move_gesture(
                div()
                    .id(("pane-header-window-drag", id.as_u64() as usize))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || format!("pane-header-window-drag-{}", id.as_u64()).into())
                    })
                    .h_full()
                    .flex_1()
                    .min_w_0(),
                ("pane-header-window-drag", id.as_u64() as usize),
                window,
                cx,
            ))
            .when(shown && several && slot.terminal().is_some(), |header| {
                header.child(
                    header_button(
                        id,
                        "pane-zoom",
                        Icon::new(if maximized { IconName::Minimize } else { IconName::Maximize }),
                        t(if maximized {
                            L10nKey::PaneRestore
                        } else {
                            L10nKey::AppMenuZoomPane
                        })
                        .into(),
                        true,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.zoom_pane_header(id, window, cx);
                    }))
                    .track_focus(&zoom_focus),
                )
            })
            .when(shown || current, |header| {
                header.child(
                    header_button(
                        id,
                        "pane-close",
                        Icon::new(IconName::Close),
                        t(L10nKey::AppMenuClosePaneTab).into(),
                        true,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_pane_header(id, window, cx);
                    }))
                    .track_focus(&close_focus),
                )
            })
            .when_some(
                self.split_confirmation.filter(|(pane, _)| *pane == id),
                |header, (_, generation)| {
                    header.child(crate::ui::tab_strip::confirmation_glyph(
                        "split-confirmation",
                        generation,
                        MARK_SIZE,
                        12.,
                        cx,
                    ))
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, point, size};
    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui::Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }
    #[test]
    fn reservations_follow_actual_intersection_not_tree_edge() {
        let patch = rect(800., 0., 200., 40.);
        assert_eq!(
            Reservation::for_bounds(rect(0., 5., 600., 600.), &[patch]),
            Reservation::default()
        );
        assert_eq!(
            Reservation::for_bounds(rect(700., 5., 295., 300.), &[patch]),
            Reservation {
                left: 0.,
                right: 195.,
                body_top: 0.
            }
        );
        assert_eq!(
            Reservation::for_bounds(rect(900., 15., 95., 200.), &[patch]),
            Reservation {
                left: 95.,
                right: 0.,
                body_top: 0.
            }
        );
        assert_eq!(
            Reservation::for_bounds(rect(700., 50., 295., 300.), &[patch]),
            Reservation::default()
        );
    }
}
