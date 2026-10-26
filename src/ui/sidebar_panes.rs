//! A transient locator, not a second persistent tab tree.
use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, EntityId, FocusHandle, IntoElement, MouseButton, Pixels, ScrollHandle,
    SharedString, Window, canvas, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, tooltip::Tooltip, v_flex};
use tty7_core::core::machine::TabId;

use crate::ui::{
    app::Tty7App,
    i18n::{L10nKey, t},
    pane::PaneSlot,
};

pub(crate) struct PanePicker {
    tab: TabId,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    trigger: FocusHandle,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    selected: Option<EntityId>,
    scroll: ScrollHandle,
}

pub(crate) fn trigger_width(count: usize, scale: f32) -> f32 {
    if count <= 1 {
        return 0.;
    }
    // The glyph's 12px cell and the 4px gap to the count are a fixed reserve
    // (the icon below renders `flex_shrink_0`, so it can never be squeezed),
    // the 10px on top is breathing room; only the digit run widens the budget
    // past the 32px single-digit floor.
    (12. + 4. + count.to_string().len() as f32 * 6. + 10.).max(32.) * scale
}

struct Trigger {
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
}

impl Tty7App {
    pub(crate) fn pane_picker_trigger(
        &self,
        tab: TabId,
        count: usize,
        scale: f32,
        content_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let trigger_id = SharedString::from(format!("pane-trigger-{tab}"));
        let state = window.use_keyed_state(
            trigger_id.clone(),
            cx,
            |_, cx| Trigger {
                anchor: Rc::new(Cell::new(None)),
                focus: cx.focus_handle(),
            },
        );
        let anchor = state.read(cx).anchor.clone();
        let focus = state.read(cx).focus.clone();
        let click_anchor = anchor.clone();
        let click_focus = focus.clone();
        h_flex()
            .id(trigger_id.clone())
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-trigger-{tab}").into())
            })
            // The glyph reads its ink from a colour spelled out on itself (see
            // below), so a group scopes the trigger's hover to it.
            .group(trigger_id.clone())
            .track_focus(&focus)
            .tab_index(0)
            .relative()
            .flex_none()
            .w(px(trigger_width(count, scale)))
            .h(px((22. * scale).min(content_height)))
            .gap(px(4. * scale))
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(cx.theme().muted_foreground)
            .text_size(px(10. * scale))
            .hover(|s| {
                s.bg(cx.theme().muted.opacity(0.5))
                    .text_color(cx.theme().foreground)
            })
            .child(
                canvas(
                    move |bounds, _, _| anchor.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                gpui::svg()
                    .path("icons/split-right.svg")
                    // The icon's cell is fixed: neither the digit count nor
                    // the row may shrink it out of view.
                    .flex_shrink_0()
                    .size(px(12. * scale))
                    // A raw svg tints from its *own* text colour — the
                    // trigger's `text_color` above never reaches it — so
                    // without this the glyph paints nothing at all and only
                    // the count shows. `group_hover` mirrors onto it the
                    // hover swap the count inherits.
                    .text_color(cx.theme().muted_foreground)
                    .group_hover(trigger_id.clone(), |s| {
                        s.text_color(cx.theme().foreground)
                    })
                    .when(cfg!(test), |icon| {
                        icon.debug_selector(move || {
                            format!("pane-trigger-icon-{tab}").into()
                        })
                    }),
            )
            .child(
                div().flex_shrink_0().when(cfg!(test), |cell| {
                    cell.debug_selector(move || {
                        format!("pane-trigger-count-{tab}").into()
                    })
                })
                .child(count.to_string()),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_pane_picker(tab, click_anchor.clone(), click_focus.clone(), window, cx);
            }))
            .on_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        let state = state.read(cx);
                        this.open_pane_picker(
                            tab,
                            state.anchor.clone(),
                            state.focus.clone(),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .tooltip(|window, cx| Tooltip::new(t(L10nKey::PanePickerTitle)).build(window, cx))
            .into_any_element()
    }

    fn open_pane_picker(
        &mut self,
        tab: TabId,
        anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
        trigger: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .pane_picker
            .as_ref()
            .is_some_and(|picker| picker.tab == tab)
        {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(target) = self
            .tabs
            .iter()
            .find(|t| t.tree_id.get() == tab && t.pane.leaves().len() > 1)
        else {
            return;
        };
        let selected = target
            .pane
            .focused_leaf(window, cx)
            .or_else(|| target.focus_target())
            .map(|slot| slot.entity_id());
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        window.focus(&focus, cx);
        self.pane_picker = Some(PanePicker {
            tab,
            anchor,
            trigger,
            focus,
            previous,
            selected,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    fn close_pane_picker(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.pane_picker.take() {
            if restore {
                if self
                    .tabs
                    .iter()
                    .any(|tab| tab.tree_id.get() == picker.tab && tab.pane.leaves().len() > 1)
                {
                    window.focus(&picker.trigger, cx);
                } else if let Some(previous) = picker.previous {
                    window.focus(&previous, cx);
                } else {
                    self.focus_active(window, cx);
                }
            }
            cx.notify();
        }
    }

    fn choose_picker_pane(
        &mut self,
        tab: TabId,
        leaf: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A stale connecting entity must not resolve to its replacement or a neighbouring row.
        if !self.tabs.iter().any(|target| {
            target.tree_id.get() == tab
                && target
                    .pane
                    .leaves()
                    .iter()
                    .any(|slot| slot.entity_id() == leaf)
        }) {
            return;
        }
        self.close_pane_picker(false, window, cx);
        self.reveal_pane(leaf.as_u64(), window, cx);
    }

    fn close_picker_pane(
        &mut self,
        tab: TabId,
        leaf: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_named_pane(tab, leaf, window, cx);
        if self.sidebar_close_confirm.is_some() {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(target) = self.tabs.iter().find(|target| target.tree_id.get() == tab) else {
            self.close_pane_picker(true, window, cx);
            return;
        };
        let leaves = target.pane.leaves();
        if leaves.len() <= 1 {
            self.close_pane_picker(true, window, cx);
            return;
        }
        if let Some(picker) = self.pane_picker.as_mut() {
            if picker
                .selected
                .is_none_or(|id| !leaves.iter().any(|slot| slot.entity_id() == id))
            {
                picker.selected = leaves.first().map(|slot| slot.entity_id());
                picker.scroll.scroll_to_item(0);
            }
            window.focus(&picker.focus, cx);
            cx.notify();
        }
    }

    fn picker_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.pane_picker.as_ref() else {
            return;
        };
        if key == "escape" {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.tree_id.get() == picker.tab) else {
            return;
        };
        let ids: Vec<_> = tab
            .pane
            .leaves()
            .iter()
            .map(|slot| slot.entity_id())
            .collect();
        let at = ids
            .iter()
            .position(|id| Some(*id) == picker.selected)
            .unwrap_or(0);
        if matches!(key, "enter" | "delete") {
            if let Some(id) = picker.selected.filter(|id| ids.contains(id)) {
                let tab = picker.tab;
                if key == "enter" {
                    self.choose_picker_pane(tab, id, window, cx);
                } else {
                    self.close_picker_pane(tab, id, window, cx);
                }
            }
            return;
        }
        if ids.is_empty() {
            return;
        }
        let next = match key {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(ids.len() - 1),
            "home" => 0,
            "end" => ids.len() - 1,
            _ => return,
        };
        if let Some(picker) = self.pane_picker.as_mut() {
            picker.selected = Some(ids[next]);
            picker.scroll.scroll_to_item(next);
        }
        cx.notify();
    }

    pub(crate) fn render_pane_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let picker = self.pane_picker.as_ref()?;
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.tree_id.get() == picker.tab);
        if index.is_none_or(|i| self.tabs[i].pane.leaves().len() <= 1) {
            self.close_pane_picker(true, window, cx);
            return None;
        }
        let index = index?;
        let tab = &self.tabs[index];
        let leaves = tab.pane.leaves();
        let selected = picker
            .selected
            .filter(|id| leaves.iter().any(|slot| slot.entity_id() == *id));
        let tab_id = picker.tab;
        let anchor = picker.anchor.get()?;
        let focus = picker.focus.clone();
        let current = if index == self.active {
            self.maximized.as_ref().map(|pane| pane.entity_id())
        } else {
            None
        }
        .or_else(|| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target())
                .map(|slot| slot.entity_id())
        });
        let width = 300_f32
            .min(window.viewport_size().width.as_f32() - 8.)
            .max(1.);
        let height = (leaves.len() as f32 * 34.)
            .min(272.)
            .min((window.viewport_size().height.as_f32() - 48.).max(34.));
        let top = anchor
            .bottom()
            .as_f32()
            .min(window.viewport_size().height.as_f32() - height - 42.)
            .max(4.);
        let left = anchor
            .left()
            .as_f32()
            .min(window.viewport_size().width.as_f32() - width - 4.)
            .max(4.);
        let mut body = v_flex()
            .id("pane-picker-list")
            .track_scroll(&picker.scroll)
            .max_h(px(height))
            .overflow_y_scroll();
        for (n, slot) in leaves.iter().enumerate() {
            let id = slot.entity_id();
            let status = match slot {
                PaneSlot::Connecting(pending) => Some(match &pending.read(cx).state {
                    crate::ui::pending_pane::PendingState::Connecting => crate::ui::i18n::t_fmt(
                        L10nKey::PendingConnecting,
                        &[("machine", pending.read(cx).machine.as_ref())],
                    ),
                    crate::ui::pending_pane::PendingState::Failed(reason) => reason.to_string(),
                }),
                PaneSlot::Ready(terminal) => crate::ui::tab_strip::agent_status_label(
                    terminal.read(cx).agent_session().map(|s| s.status),
                )
                .map(str::to_string),
            };
            let label = self.pane_label(index, slot, n, cx);
            let close = div()
                .id(("picker-close", id.as_u64() as usize))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("picker-close-{}", id.as_u64()).into())
                })
                .occlude()
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().muted))
                .child(Icon::new(IconName::Close).size(px(13.)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_picker_pane(tab_id, id, window, cx);
                }));
            body = body.child(
                h_flex()
                    .id(("picker-pane", id.as_u64() as usize))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || format!("picker-pane-{}", id.as_u64()).into())
                    })
                    .h(px(34.))
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .cursor_pointer()
                    .when(selected == Some(id), |d| d.bg(cx.theme().muted))
                    .hover(|s| s.bg(cx.theme().muted))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .when(current == Some(id), |d| d.bg(gpui::rgb(0x4b83ee))),
                    )
                    .child(
                        div()
                            .when(cfg!(test), |d| {
                                d.debug_selector(move || {
                                    format!("picker-label-{}", id.as_u64()).into()
                                })
                            })
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(label),
                    )
                    .children(status.map(|label| {
                        div()
                            .when(cfg!(test), |d| {
                                d.debug_selector(move || {
                                    format!("picker-status-{}", id.as_u64()).into()
                                })
                            })
                            .min_w_0()
                            .max_w(px(width * 0.4))
                            .flex_shrink_1()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(label)
                    }))
                    .child(close)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.choose_picker_pane(tab_id, id, window, cx);
                    })),
            );
        }
        let card = v_flex()
            .occlude()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(width))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(6.))
            .shadow_lg()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(cx.theme().foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(32.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(t(L10nKey::PanePickerTitle)),
            )
            .child(body);
        Some(
            div()
                .id("pane-picker-overlay")
                .absolute()
                .inset_0()
                .track_focus(&focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_pane_picker(true, window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                    if matches!(
                        ev.keystroke.key.as_str(),
                        "escape" | "enter" | "delete" | "up" | "down" | "home" | "end"
                    ) {
                        cx.stop_propagation();
                        this.picker_key(ev.keystroke.key.as_str(), window, cx);
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn background_picker_preserves_activation_and_tracks_identity_after_reorder(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let (target, wanted, _other_stream) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[1].pane.first_leaf().unwrap();
            let (other, stream) = quiet_test_pane(920, window, cx);
            let wanted = PaneSlot::Ready(other);
            app.tabs[1].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.37,
                Pane::leaf(first.clone()),
                Pane::leaf(wanted.clone()),
            );
            let target = app.tabs[1].tree_id.get();
            let anchor = Rc::new(Cell::new(Some(Bounds {
                origin: gpui::point(px(20.), px(40.)),
                size: gpui::size(px(32.), px(22.)),
            })));
            app.open_pane_picker(target, anchor, cx.focus_handle(), window, cx);
            assert_eq!(app.active, 0, "opening a background list is not activation");
            assert_eq!(
                app.tabs[1].focus_target().unwrap().entity_id(),
                first.entity_id()
            );
            app.tabs.swap(0, 1);
            app.active = 1;
            (target, wanted, stream)
        });
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.pane_picker.as_ref().unwrap().tab, target);
            app.picker_key("end", window, cx);
            assert_eq!(
                app.pane_picker.as_ref().unwrap().selected,
                Some(wanted.entity_id())
            );
            app.picker_key("enter", window, cx);
            assert!(app.pane_picker.is_none());
            assert_eq!(app.active, 0);
            assert_eq!(
                app.tabs[0].focus_target().unwrap().entity_id(),
                wanted.entity_id()
            );
            assert!(wanted.contains_focused(window, cx));
        });
    }

    #[gpui::test]
    fn picker_stale_leaf_is_not_retargeted_and_escape_restores_trigger(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::Pane;
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let _other_stream = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let (other, stream) = quiet_test_pane(921, window, cx);
            let other = PaneSlot::Ready(other);
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first.clone()),
                Pane::leaf(other.clone()),
            );
            let tab = app.tabs[0].tree_id.get();
            let trigger = cx.focus_handle();
            app.open_pane_picker(tab, Rc::new(Cell::new(None)), trigger.clone(), window, cx);
            app.tabs[0].pane.close_leaf(other.entity_id());
            app.choose_picker_pane(tab, other.entity_id(), window, cx);
            assert!(
                app.pane_picker.is_some(),
                "a stale selection must not resolve to another pane"
            );
            app.tabs[0].pane.split_leaf(
                first.entity_id(),
                gpui::Axis::Horizontal,
                false,
                other.clone(),
            );
            app.picker_key("escape", window, cx);
            assert!(app.pane_picker.is_none());
            assert!(trigger.is_focused(window));
            stream
        });
    }

    #[gpui::test]
    fn direct_close_keeps_keyboard_in_the_picker(cx: &mut gpui::TestAppContext) {
        use crate::ui::pane::Pane;
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let (trigger, remaining) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let mut pending = || {
                PaneSlot::Connecting(cx.new(|cx| {
                    PendingPane::new(
                        "test",
                        PendingSpawn {
                            workspace: None,
                            working_directory: None,
                            restore_pane: None,
                            shell: None,
                            agent: None,
                            agent_session_id: None,
                            agent_launch_argv: None,
                            owner: None,
                            font_size: 13.,
                        },
                        cx,
                    )
                }))
            };
            let closing = pending();
            let remaining = pending();
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::split_node(
                    gpui::Axis::Vertical,
                    0.5,
                    Pane::leaf(closing),
                    Pane::leaf(remaining.clone()),
                ),
            );
            let trigger = cx.focus_handle();
            let tab = app.tabs[0].tree_id.get();
            app.open_pane_picker(
                tab,
                Rc::new(Cell::new(Some(Bounds {
                    origin: gpui::point(px(20.), px(40.)),
                    size: gpui::size(px(32.), px(22.)),
                }))),
                trigger.clone(),
                window,
                cx,
            );
            app.picker_key("down", window, cx);
            app.picker_key("delete", window, cx);
            assert_eq!(app.tabs[0].pane.leaves().len(), 2);
            let picker = app
                .pane_picker
                .as_ref()
                .expect("the remaining list stays open");
            assert!(
                picker.focus.is_focused(window),
                "direct close must not send keys to the terminal"
            );
            assert!(
                app.tabs[0]
                    .pane
                    .leaves()
                    .iter()
                    .any(|slot| Some(slot.entity_id()) == picker.selected)
            );
            (trigger, remaining.entity_id())
        });
        vcx.run_until_parked();
        vcx.simulate_keystrokes("end");
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.pane_picker.as_ref().unwrap().selected, Some(remaining))
        });
        vcx.simulate_keystrokes("escape");
        app.update_in(&mut vcx, |app, window, _| {
            assert!(app.pane_picker.is_none());
            assert!(trigger.is_focused(window));
        });
    }

    fn pending_for_test(cx: &mut Context<Tty7App>, machine: String, failed: bool) -> PaneSlot {
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        PaneSlot::Connecting(cx.new(|cx| {
            let mut pending = PendingPane::new(
                machine,
                PendingSpawn {
                    workspace: None,
                    working_directory: None,
                    restore_pane: None,
                    shell: None,
                    agent: None,
                    agent_session_id: None,
                    agent_launch_argv: None,
                    owner: None,
                    font_size: 13.,
                },
                cx,
            );
            if failed {
                pending.fail("connection failed: ".repeat(30), cx);
            }
            pending
        }))
    }

    #[gpui::test]
    fn split_trigger_preserves_row_height_at_all_sidebar_sizes(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        for font_size in [12., 16., 24.] {
            let first = app.update_in(&mut vcx, |app, _, cx| {
                cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
                cx.global_mut::<Config>().sidebar_font_size = font_size;
                let first = app.tabs[0].pane.first_leaf().unwrap();
                app.tabs[0].pane = Pane::leaf(first.clone());
                cx.notify();
                first
            });
            vcx.run_until_parked();
            let single = vcx.debug_bounds("sidebar-row-0").unwrap();
            let tab = app.update_in(&mut vcx, |app, _, cx| {
                let pending = pending_for_test(cx, "test".into(), false);
                app.tabs[0].pane = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    Pane::leaf(first),
                    Pane::leaf(pending),
                );
                cx.notify();
                app.tabs[0].tree_id.get()
            });
            vcx.run_until_parked();
            let multi = vcx.debug_bounds("sidebar-row-0").unwrap();
            let other = vcx.debug_bounds("sidebar-row-1").unwrap();
            let trigger = vcx
                .debug_bounds(format!("pane-trigger-{tab}").leak())
                .unwrap();
            assert_eq!(multi.size.height, single.size.height, "font={font_size}");
            assert_eq!(multi.size.height, other.size.height, "font={font_size}");
            assert!(trigger.top() >= multi.top() + px(4.));
            assert!(trigger.bottom() <= multi.bottom() - px(4.));
        }
    }

    #[gpui::test]
    fn split_trigger_shows_glyph_and_count_together_for_multi_pane_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        // One extra digit vs two: the single- and double-digit shapes of the
        // trigger, where a starved budget would first eat the glyph.
        for extra in [1usize, 9] {
            let (tab, scale) = app.update_in(&mut vcx, |app, _, cx| {
                let first = app.tabs[0].pane.first_leaf().unwrap();
                let mut tree = Pane::leaf(first);
                for n in 0..extra {
                    tree = Pane::split_node(
                        gpui::Axis::Horizontal,
                        0.5,
                        tree,
                        Pane::leaf(pending_for_test(cx, format!("test-{n}"), false)),
                    );
                }
                app.tabs[0].pane = tree;
                cx.notify();
                let scale = cx.global::<Config>().sidebar_font_size
                    / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT;
                (app.tabs[0].tree_id.get(), scale)
            });
            vcx.run_until_parked();
            let trigger = vcx
                .debug_bounds(format!("pane-trigger-{tab}").leak())
                .unwrap();
            let icon = vcx
                .debug_bounds(format!("pane-trigger-icon-{tab}").leak())
                .unwrap();
            let count = vcx
                .debug_bounds(format!("pane-trigger-count-{tab}").leak())
                .unwrap();
            // The glyph keeps its whole fixed cell — never squeezed to make
            // room for the digits beside it.
            assert!(
                icon.size.width >= px(12. * scale) - px(0.5),
                "extra={extra}: the glyph keeps its fixed cell, got {icon:?}"
            );
            assert!(count.size.width > px(0.), "extra={extra}: the count shows");
            assert!(
                icon.right() <= count.left(),
                "extra={extra}: the count rides after the glyph, not over it"
            );
            assert!(
                trigger.left() <= icon.left() && count.right() <= trigger.right(),
                "extra={extra}: glyph and count both stay inside the trigger"
            );
        }
    }

    #[gpui::test]
    fn long_status_keeps_labels_and_close_buttons_inside_picker(cx: &mut gpui::TestAppContext) {
        use crate::ui::pane::Pane;
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let ids = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let connecting = pending_for_test(cx, "long-machine-name-".repeat(30), false);
            let failed = pending_for_test(cx, "failed-machine".into(), true);
            let ids = [connecting.entity_id(), failed.entity_id()];
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::split_node(
                    gpui::Axis::Vertical,
                    0.5,
                    Pane::leaf(connecting),
                    Pane::leaf(failed),
                ),
            );
            let tab = app.tabs[0].tree_id.get();
            app.open_pane_picker(
                tab,
                Rc::new(Cell::new(Some(Bounds {
                    origin: gpui::point(px(20.), px(40.)),
                    size: gpui::size(px(32.), px(22.)),
                }))),
                cx.focus_handle(),
                window,
                cx,
            );
            ids
        });
        vcx.run_until_parked();
        for id in ids {
            let row = vcx
                .debug_bounds(format!("picker-pane-{}", id.as_u64()).leak())
                .unwrap();
            let label = vcx
                .debug_bounds(format!("picker-label-{}", id.as_u64()).leak())
                .unwrap();
            let status = vcx
                .debug_bounds(format!("picker-status-{}", id.as_u64()).leak())
                .unwrap();
            let close = vcx
                .debug_bounds(format!("picker-close-{}", id.as_u64()).leak())
                .unwrap();
            assert!(label.size.width >= px(24.), "label: {label:?}");
            assert!(status.size.width <= px(120.), "status: {status:?}");
            assert!(label.right() <= status.left());
            assert!(status.right() <= close.left());
            assert_eq!(close.size.width, px(24.));
            assert!(
                close.right() <= row.right() - px(8.),
                "close: {close:?}, row: {row:?}"
            );
        }
    }

    #[test]
    fn trigger_has_no_budget_for_single_pane_and_grows_for_counts() {
        assert_eq!(trigger_width(1, 1.), 0.);
        assert_eq!(trigger_width(2, 1.), 32.);
        assert!(trigger_width(100, 1.) > trigger_width(2, 1.));
        assert_eq!(trigger_width(2, 1.5), 48.);
        // The 32px floor always covers the fixed icon cell, the gap to the
        // count and one digit; extra digits only ever widen the box past it.
        assert!(trigger_width(2, 1.) >= 12. + 4. + 6.);
    }
}
