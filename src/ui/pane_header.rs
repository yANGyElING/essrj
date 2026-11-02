//! Pane titles keep pane gestures separate from the fixed window chrome.
use gpui::{
    App, Context, EntityId, FocusHandle, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::pane::PaneSlot;
use crate::ui::pane_drag::{self, DragPane};

pub(crate) const HEIGHT: f32 = 28.;
pub(crate) const CONTENT_INSET: f32 = 6.; // Additional to the terminal grid's own padding.
pub(crate) const INSET: f32 = 5.;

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
    shown: bool,
    generation: usize,
}

fn button(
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
        .text_color(cx.theme().muted_foreground)
        .when(shown, |d| {
            d.focusable()
                .cursor_pointer()
                .hover(|s| {
                    s.bg(cx.theme().muted.opacity(0.65))
                        .text_color(cx.theme().foreground)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(icon.size(px(13.)))
}

fn fade(
    d: gpui::Stateful<gpui::Div>,
    id: EntityId,
    part: &'static str,
    generation: usize,
    shown: bool,
) -> gpui::AnyElement {
    let opacity = if shown { 1. } else { 0. };
    if cfg!(test) || !crate::ui::tab_strip::badge_motion_enabled() || generation == 0 {
        return d.opacity(opacity).into_any_element();
    }
    use gpui::AnimationExt as _;
    d.with_animation(
        (
            SharedString::from(format!("{part}-{}", id.as_u64())),
            generation,
        ),
        gpui::Animation::new(std::time::Duration::from_millis(160)),
        move |el, delta| el.opacity(if shown { delta } else { 1. - delta }),
    )
    .into_any_element()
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
                    shown: false,
                    generation: 0,
                }
            });
        let focus = state.read(cx).focus.clone();
        let close_focus = state.read(cx).close_focus.clone();
        let zoom_focus = state.read(cx).zoom_focus.clone();
        let shown = state.read(cx).hover || focus.contains_focused(window, cx);
        let generation = state.update(cx, |state, _| {
            if shown != state.shown {
                state.shown = shown;
                state.generation += 1;
            }
            state.generation
        });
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
            .child(div().flex_1().min_w_0().truncate().child(title));
        let tab = &self.tabs[self.active];
        let mark = div()
            .id(("pane-mark", id.as_u64() as usize))
            .w(px(15.))
            .h(px(15.))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-mark-{}", id.as_u64()).into())
            })
            .when(current, |d| {
                let phase = self.pane_target_phase.get();
                let alpha = if crate::ui::tab_strip::badge_motion_enabled() {
                    0.55 + 0.45 * (1. + (phase * std::f32::consts::TAU).cos()) / 2.
                } else {
                    1.
                };
                d.flex().items_center().child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(gpui::rgb(0x4b83ee).opacity(alpha)),
                )
            })
            .when(!current, |d| {
                // The disc comes from the shared row chrome module the
                // sidebar's Agents and Recent sections also draw from.
                d.child(crate::ui::sidebar_rows::session_icon(
                    tab.agent(cx),
                    tab.pane
                        .focused_or_first(window, cx)
                        .is_some_and(|leaf| leaf.read(cx).remote_context().is_some()),
                    15.,
                    cx.theme().mono_font_family.clone(),
                    cx.theme().muted_foreground,
                ))
            });
        let close = button(
            id,
            "pane-close",
            Icon::new(IconName::Close),
            t(L10nKey::AppMenuClosePaneTab).into(),
            shown,
            cx,
        )
        .absolute()
        .left(px(-4.5))
        .top(px(-4.5))
        .when(shown, |d| {
            d.track_focus(&close_focus)
                .tab_index(1)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_pane_header(id, window, cx);
                }))
                .on_key_down(
                    cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.close_pane_header(id, window, cx);
                        }
                    }),
                )
        });
        let can_zoom = several && slot.terminal().is_some();
        let zoom = button(
            id,
            "pane-zoom",
            Icon::new(if maximized {
                IconName::Minimize
            } else {
                IconName::Maximize
            }),
            t(if maximized {
                L10nKey::PaneRestore
            } else {
                L10nKey::AppMenuZoomPane
            })
            .into(),
            shown && can_zoom,
            cx,
        )
        .when(shown && can_zoom, |d| {
            d.track_focus(&zoom_focus)
                .tab_index(2)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.zoom_pane_header(id, window, cx);
                }))
                .on_key_down(
                    cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.zoom_pane_header(id, window, cx);
                        }
                    }),
                )
        });
        div()
            .id(("pane-header", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-header-{}", id.as_u64()).into())
            })
            .track_focus(&focus)
            .tab_group()
            .tab_index(0)
            .on_hover(move |hover, _, cx| {
                state.update(cx, |state, cx| {
                    state.hover = *hover;
                    cx.notify();
                })
            })
            .on_key_down({
                let terminal_focus = slot.focus_handle(cx);
                move |ev, window, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        window.focus(&terminal_focus, cx);
                    }
                    if ev.keystroke.key == "tab" {
                        cx.stop_propagation();
                        let targets = if can_zoom {
                            vec![&focus, &close_focus, &zoom_focus]
                        } else {
                            vec![&focus, &close_focus]
                        };
                        let at = targets
                            .iter()
                            .position(|handle| handle.is_focused(window))
                            .unwrap_or(0);
                        let next = if ev.keystroke.modifiers.shift {
                            (at + targets.len() - 1) % targets.len()
                        } else {
                            (at + 1) % targets.len()
                        };
                        window.focus(targets[next], cx);
                    }
                }
            })
            .flex_none()
            .h(px(HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .pl(px(12. + reservation.left))
            .pr(px(3. + reservation.right))
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(cx.theme().muted_foreground)
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .relative()
                    .size(px(15.))
                    .child(fade(mark, id, "pane-mark-fade", generation, !shown))
                    .child(fade(close, id, "pane-close-fade", generation, shown)),
            )
            .child(title_area)
            .child(fade(
                zoom,
                id,
                "pane-zoom-fade",
                generation,
                shown && can_zoom,
            ))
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
                body_top: 7.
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
