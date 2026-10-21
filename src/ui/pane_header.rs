//! Compact chrome for split panes; the title is also their drag handle.
use gpui::{App, Context, EntityId, MouseButton, SharedString, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::pane::PaneSlot;
use crate::ui::pane_drag::{self, DragPane};

pub(crate) const HEIGHT: f32 = 28.;
pub(crate) const RADIUS: f32 = 8.;
pub(crate) const CONTENT_INSET: f32 = RADIUS;
pub(crate) const GROUP: &str = "terminal-pane";
pub(crate) const INSET: f32 = 5.;

fn button(
    id: EntityId,
    name: &'static str,
    icon: Icon,
    tip: SharedString,
    focused: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id((name, id.as_u64() as usize))
        .when(cfg!(test), |d| {
            d.debug_selector(move || format!("{name}-{}", id.as_u64()).into())
        })
        // Visibility (not opacity) also removes hidden mouse listeners.
        .when(!focused, |d| {
            d.invisible().group_hover(GROUP, |s| s.visible())
        })
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(cx.theme().muted_foreground)
        .hover(|s| {
            s.bg(cx.theme().muted.opacity(0.65))
                .text_color(cx.theme().foreground)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(icon.size(px(13.)))
}

impl Tty7App {
    pub(crate) fn render_pane_header(
        &self,
        slot: &PaneSlot,
        index: usize,
        maximized: bool,
        draggable: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = slot.entity_id();
        let (title, agent) = match slot {
            PaneSlot::Ready(terminal) => {
                let view = terminal.read(cx);
                let label = crate::ui::machine_mirror::TabView {
                    id: self.tabs[self.active].tree_id.get(),
                    name: None,
                    title: crate::terminal::view::DEFAULT_TITLE.to_string(),
                    osc_title: view.stated_title().map(str::to_string),
                    cwd: view.cwd().map(|p| p.display().to_string()),
                    agent: view.agent(),
                    status: None,
                    live: !view.terminal.exited,
                    panes: 1,
                };
                (
                    crate::ui::tab_strip::label_of(&label, index, view.display_home(cx).as_deref()),
                    view.agent(),
                )
            }
            PaneSlot::Connecting(pending) => {
                let view = pending.read(cx);
                (view.machine.to_string(), view.spawn.agent)
            }
        };
        let focus = slot.focus_handle(cx);
        let drag = self.pane_drag.clone();
        let title_area = div()
            .id(("pane-title", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-title-{}", id.as_u64()).into())
            })
            .relative()
            .h_full()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(12.))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.focus(&focus, cx);
            })
            .when(draggable, |d| {
                d.map(crate::ui::reorder::cursor_grab)
                    .on_drag(DragPane, move |_, _, _, cx| {
                        cx.stop_propagation();
                        pane_drag::begin(&drag, id);
                        cx.new(|_| DragPane)
                    })
            })
            .when(focused, |d| {
                d.text_color(cx.theme().foreground).child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .top(px(8.))
                        .w(px(2.))
                        .h(px(12.))
                        .rounded(px(1.))
                        .bg(cx.theme().drag_border),
                )
            })
            .child(match agent {
                Some(agent) => gpui::svg()
                    .path(agent.icon_path())
                    .size(px(14.))
                    .text_color(gpui::rgb(agent.icon_rgb()))
                    .into_any_element(),
                None => Icon::empty()
                    .path("icons/terminal.svg")
                    .size(px(14.))
                    .into_any_element(),
            })
            .child(div().flex_1().min_w_0().truncate().child(title));
        div()
            .id(("pane-header", id.as_u64() as usize))
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-header-{}", id.as_u64()).into())
            })
            .flex_none()
            .h(px(HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .pr(px(3.))
            .text_size(px(12.))
            .text_color(cx.theme().muted_foreground)
            .child(title_area)
            .when(slot.terminal().is_some(), |d| {
                let icon = if maximized {
                    Icon::new(IconName::Minimize)
                } else {
                    Icon::new(IconName::Maximize)
                };
                let tip = if maximized {
                    t(L10nKey::PaneRestore)
                } else {
                    t(L10nKey::AppMenuZoomPane)
                };
                d.child(
                    button(id, "pane-zoom", icon, tip.into(), focused, cx).on_click(cx.listener(
                        move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.zoom_pane_header(id, window, cx);
                        },
                    )),
                )
            })
            .child(
                button(
                    id,
                    "pane-close",
                    Icon::new(IconName::Close),
                    t(L10nKey::AppMenuClosePaneTab).into(),
                    focused,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_pane_header(id, window, cx);
                })),
            )
            .into_any_element()
    }
}
