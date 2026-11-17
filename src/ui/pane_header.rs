//! Pane titles keep pane gestures separate from the fixed window chrome.
use crate::ui::i18n::{L10nKey, t};
use gpui::{
    App, Context, EntityId, FocusHandle, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName};

use crate::ui::app::Tty7App;
use crate::ui::pane::PaneSlot;
use crate::ui::pane_drag::{self, DragPane};

pub(crate) const HEIGHT: f32 = crate::ui::app::TITLE_BAR_HEIGHT;
pub(crate) const CONTENT_INSET: f32 = 6.; // Additional to the terminal grid's own padding.
pub(crate) const INSET: f32 = 6.;
/// Brand disc on the title row.
const MARK_SIZE: f32 = 16.;
/// Width of the drag grip drawn left of the mark on split panes.
const GRIP_W: f32 = 10.;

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

/// Six-dot grip: the pane drag handle.
fn grip(ink: gpui::Hsla) -> gpui::Div {
    let dot = move || div().size(px(2.)).rounded_full().bg(ink);
    let col = move || {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(dot())
            .child(dot())
            .child(dot())
    };
    div().flex().gap(px(2.)).child(col()).child(col())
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
        // One pane's header is the tab's own title, so the tab's name belongs
        // there. A split is several independent names: every pane keeps its
        // own, and the tab's name must not be read into all of them at once.
        let tab_name = (!several)
            .then(|| self.tabs[self.active].name.clone())
            .flatten()
            .filter(|name| !name.trim().is_empty());
        // Below that: the user's name for this pane, then the agent's task
        // summary, then the last segment of the working directory.
        let title = tab_name
            .or_else(|| {
                slot.terminal()
                    .and_then(|terminal| terminal.read(cx).custom_title().map(str::to_string))
                    .filter(|name| !name.trim().is_empty())
            })
            .or_else(|| {
                slot.terminal().and_then(|terminal| {
                    let view = terminal.read(cx);
                    // The agent's summary, else the workspace's last segment.
                    view.agent_session()
                        .and_then(|s| s.title.clone())
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| {
                            view.cwd().and_then(|p| {
                                p.file_name().map(|n| n.to_string_lossy().into_owned())
                            })
                        })
                })
            })
            .unwrap_or_else(|| self.pane_label(self.active, slot, index, cx));
        // The rename box lands in the pane it names: the one it was opened
        // from in a split. A tab rename belongs to the tab's own surfaces —
        // the strip chip and the sidebar row — except when this header *is*
        // the tab's title, which is the only-pane case.
        let rename_input = self
            .renaming
            .as_ref()
            .filter(|r| {
                r.tab == self.tabs[self.active].tree_id.get()
                    && match r.pane {
                        Some(pane) => pane == id,
                        None => current && !several,
                    }
            })
            .map(|r| r.input.clone());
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
        let grip_focus = terminal_focus.clone();
        let rename_prefill = title.clone();
        let ready = slot.terminal().is_some();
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
            .map(|d| match rename_input {
                Some(input) => d
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(self.font_size))
                            .child(
                                gpui_component::input::Input::new(&input)
                                    .appearance(false)
                                    .px_0(),
                            ),
                    ),
                // While the box is open the area must not refocus the terminal
                // (that blurs and commits) or re-open rename on a double-click.
                None => d
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        window.focus(&terminal_focus, cx);
                    })
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        // Double-clicking the name renames what it belongs to:
                        // the tab when this is its only pane, otherwise this
                        // pane alone.
                        if matches!(ev, gpui::ClickEvent::Mouse(e) if e.down.click_count >= 2) {
                            cx.stop_propagation();
                            if several {
                                if ready {
                                    this.start_pane_rename(
                                        this.active,
                                        id,
                                        rename_prefill.clone(),
                                        window,
                                        cx,
                                    );
                                }
                            } else {
                                this.start_rename(this.active, window, cx);
                            }
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(self.font_size))
                            .text_color(cx.theme().foreground)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(title),
                    ),
            });
        // The disc comes from the shared row chrome module the sidebar's
        // Agents and Recent sections also draw from: full brand colour on the
        // active pane, a washed-out brand colour everywhere else. It names the
        // pane's own agent, not whichever leaf the tab's first agent happens to
        // be — in a split those are different panes, and the header already
        // carries this pane's own title.
        let agent = slot
            .terminal()
            .and_then(|terminal| terminal.read(cx).agent());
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
                agent,
                slot.terminal()
                    .is_some_and(|terminal| terminal.read(cx).remote_context().is_some()),
                MARK_SIZE,
                cx.theme().mono_font_family.clone(),
                cx.theme().muted_foreground,
                !current,
            ));
        // A dedicated grip left of the mark is the pane's only drag handle;
        // it exists only when there is a split to rearrange.
        let handle = draggable.then(|| {
            div()
                .id(("pane-grip", id.as_u64() as usize))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("pane-grip-{}", id.as_u64()).into())
                })
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(px(GRIP_W))
                .h(px(MARK_SIZE))
                .rounded(px(3.))
                .text_color(cx.theme().muted_foreground)
                .hover(|s| s.bg(cx.theme().muted.opacity(0.65)))
                .map(crate::ui::reorder::cursor_grab)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // Grabbing the grip still focuses its pane.
                    cx.stop_propagation();
                    window.focus(&grip_focus, cx);
                })
                .on_drag(DragPane, move |_, _, _, cx| {
                    cx.stop_propagation();
                    pane_drag::begin(&drag, id);
                    cx.new(|_| DragPane)
                })
                .child(grip(cx.theme().muted_foreground))
        });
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
            // Line the header's leading edge up with the terminal text below:
            // the body's inset plus the grid's own padding.
            .pl(px(CONTENT_INSET
                + crate::terminal::view::GRID_PAD_X
                + reservation.left))
            .pr(px(4. + reservation.right))
            .gap(px(8.))
            .overflow_hidden()
            .on_hover(move |hover, _, cx| {
                state.update(cx, |s, cx| {
                    s.hover = *hover;
                    cx.notify();
                });
            })
            .children(handle)
            .child(mark)
            .child(title_area)
            .child(crate::ui::app::window_move_gesture(
                div()
                    .id(("pane-header-window-drag", id.as_u64() as usize))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || {
                            format!("pane-header-window-drag-{}", id.as_u64()).into()
                        })
                    })
                    .h_full()
                    .flex_1()
                    .min_w_0(),
                ("pane-header-window-drag", id.as_u64() as usize),
                window,
                cx,
            ))
            .when_some(self.subagent_side_chip(&slot, cx), |header, chip| {
                header.child(chip)
            })
            .when(shown && several && slot.terminal().is_some(), |header| {
                header.child(
                    header_button(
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
            // A lone pane has nothing to close but the window, whose own
            // close button already sits in the corner.
            .when(several && (shown || current), |header| {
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
