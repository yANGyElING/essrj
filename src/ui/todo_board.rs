//! Inbox board view: four recessed columns (`待办 / 进行中 / 已暂停 / 已关闭`),
//! empty `已暂停` auto-folding into a narrow vertical rail, card-shaped bottom
//! inline composer inside `待办`, editable kind dropdowns, and drag-and-drop.

use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, BoxShadow, Context, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Render, Role, SharedString, Styled, Window, div, point,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, InteractiveElementExt as _, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    ideas::IdeaStatus,
    inbox_tasks::{Phase, Stage, Task},
    todo::{
        Colors, INBOX_BOTTOM_INSET, brand_mark, card_original, card_title, day_label,
        kind_dropdown_pill, model_thinking_pill, relative_time, track_bar, unix_now,
    },
    todo_state::{StatusFilter, TodoMenu, TodoMenuKind},
};

/// Minimum width of an expanded lane before the board scrolls sideways.
const COLUMN_MIN_WIDTH: f32 = 276.;
/// Width of a collapsed vertical lane rail.
const RAIL_WIDTH: f32 = 44.;
const COLUMN_GAP: f32 = 14.;

#[derive(Clone)]
struct DragInboxTask {
    id: String,
    title: String,
}

struct DragTaskPreview {
    title: String,
}

impl Render for DragTaskPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        h_flex()
            .max_w(px(260.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.card)
            .shadow_lg()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.text)
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

fn lane_status_icon(status: StatusFilter, colors: Colors) -> AnyElement {
    match status {
        StatusFilter::Pending => div()
            .flex_shrink_0()
            .size(px(13.))
            .rounded_full()
            .border_1()
            .border_color(colors.sub)
            .into_any_element(),
        StatusFilter::Running => div()
            .flex_shrink_0()
            .size(px(13.))
            .rounded_full()
            .border_1()
            .border_color(colors.blue)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded_full().bg(colors.blue))
            .into_any_element(),
        StatusFilter::Paused => div()
            .flex_shrink_0()
            .size(px(13.))
            .rounded_full()
            .border_1()
            .border_color(colors.amber)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .child(div().w(px(1.5)).h(px(5.5)).rounded(px(1.)).bg(colors.amber))
            .child(div().w(px(1.5)).h(px(5.5)).rounded(px(1.)).bg(colors.amber))
            .into_any_element(),
        StatusFilter::Closed => div()
            .flex_shrink_0()
            .size(px(14.))
            .rounded_full()
            .bg(colors.green)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Check)
                    .size(px(9.5))
                    .text_color(colors.board),
            )
            .into_any_element(),
    }
}

impl Tty7App {
    /// Triggers the natural next step when clicking a card's execution status pill.
    pub(crate) fn todo_status_click(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.todo_ui.task(&id).cloned() else {
            return;
        };
        let agent = self.todo_ui.index.agent;
        if task.idea.status == IdeaStatus::Paused {
            self.todo_write_status(vec![id.clone()], IdeaStatus::Pending, cx);
            self.todo_retry(&id, window, cx);
        } else if task.waiting() {
            self.todo_point_at(&id, true, cx);
        } else {
            match task.stage {
                Stage::Todo => self.todo_handoff(vec![id], Phase::Design, agent, window, cx),
                Stage::Designed => self.todo_handoff(vec![id], Phase::Build, agent, window, cx),
                Stage::Designing | Stage::Building | Stage::Verifying | Stage::Failed => {
                    if self.todo_pane(&id, cx).is_some() {
                        self.todo_jump(&id, window, cx);
                    } else {
                        self.todo_retry(&id, window, cx);
                    }
                }
                Stage::Done => self.todo_point_at(&id, true, cx),
                Stage::Discarded => self.todo_reopen(vec![id], cx),
            }
        }
    }

    /// Status pill styled by execution state (`待澄清 / 已澄清 / 执行中 / 待决策 / 已完成`).
    pub(crate) fn todo_status_pill(
        &self,
        task: &Task,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let (label, _) = self.todo_status(task, cx);
        let waiting = task.waiting();
        let paused = task.idea.status == IdeaStatus::Paused;
        let interrupted = self.todo_interrupted(task, cx);

        let (text, bg, has_dot, bordered) = if paused {
            (colors.amber, colors.amber_bg, false, false)
        } else if waiting {
            (colors.amber, colors.amber_bg, true, false)
        } else if interrupted || task.stage == Stage::Failed {
            (colors.red, colors.red_bg, true, false)
        } else {
            match task.stage {
                Stage::Todo => (colors.faint, gpui::transparent_black(), false, false),
                Stage::Designed => (colors.text, colors.chip, false, true),
                Stage::Designing | Stage::Building | Stage::Verifying => {
                    (colors.blue, colors.blue_bg, true, false)
                }
                Stage::Done => (colors.green, colors.green_bg, false, false),
                Stage::Failed => (colors.red, colors.red_bg, true, false),
                Stage::Discarded => (colors.faint, gpui::transparent_black(), false, false),
            }
        };
        let display = if task.stage == Stage::Todo && !paused {
            "待澄清"
        } else {
            label
        };

        h_flex()
            .id(SharedString::from(format!("todo-{scope}-status-{id}")))
            .role(Role::Button)
            .aria_label(display)
            .flex_shrink_0()
            .h(px(20.))
            .px(px(7.))
            .gap(px(5.))
            .rounded(px(6.))
            .items_center()
            .bg(bg)
            .when(bordered, |p| p.border_1().border_color(colors.line))
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(text)
            .cursor_pointer()
            .hover(move |p| {
                if task.stage == Stage::Todo && !paused {
                    p.bg(colors.chip).text_color(colors.text)
                } else {
                    p.opacity(0.84)
                }
            })
            .when(has_dot, |p| {
                p.child(div().size(px(5.)).flex_shrink_0().rounded_full().bg(text))
            })
            .child(display)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.todo_status_click(id.clone(), window, cx);
            }))
            .into_any_element()
    }

    fn todo_card(&self, task: &Task, status: StatusFilter, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let checked = self.todo_ui.selected.contains(&id);
        let selecting = !self.todo_ui.selected.is_empty();
        let waiting = task.waiting();
        let paused = status == StatusFilter::Paused;
        let closed = status == StatusFilter::Closed;

        let title = card_title(task);
        let original = card_original(task);
        let project = task.project_dir().unwrap_or_else(|| "未指定".to_string());
        let (model, thinking) = self.todo_model_thinking(task, cx);
        let model_pill = model_thinking_pill(model.as_deref(), thinking.as_deref(), cx);
        let kind = task.idea.kind.unwrap_or_default();
        let kind_open = matches!(
            self.todo_ui.menu.as_ref().map(|m| &m.kind),
            Some(TodoMenuKind::TaskKind(open_id)) if open_id == &id
        );
        let stamp = match status {
            StatusFilter::Running | StatusFilter::Paused => {
                relative_time(task.updated_at, unix_now())
            }
            StatusFilter::Pending | StatusFilter::Closed => day_label(task.updated_at),
        };
        let show_track = status == StatusFilter::Running || paused || task.stage == Stage::Designed;

        let group_name: SharedString = format!("todo-card-grp-{id}").into();
        let drag_payload = DragInboxTask {
            id: id.clone(),
            title: title.clone(),
        };

        let base_bg = if current {
            colors.card_active
        } else {
            colors.card
        };
        let base_border = if current {
            colors.blue.opacity(0.6)
        } else if waiting {
            colors.amber_border
        } else {
            colors.line
        };

        let card = v_flex()
            .id(SharedString::from(format!("todo-card-{id}")))
            .group(group_name.clone())
            .when(cfg!(test), {
                let id = id.clone();
                move |card| card.debug_selector(move || format!("todo-card-{id}").into())
            })
            .relative()
            .w_full()
            .flex_shrink_0()
            .p(px(12.))
            .pb(px(11.))
            .rounded(px(11.))
            .border_1()
            .border_color(base_border)
            .bg(base_bg)
            .when(closed && !current, |c| c.opacity(0.80))
            .cursor_pointer()
            .hover(move |card| {
                let card = card.opacity(1.0);
                if current {
                    card.border_color(colors.blue.opacity(0.75))
                        .bg(colors.card_active)
                } else if waiting {
                    card.border_color(colors.amber.opacity(0.58))
                        .bg(colors.hover)
                } else {
                    card.border_color(colors.line_strong).bg(colors.hover)
                }
            })
            .active(|card| card.opacity(0.96))
            // Soft warm-yellow breathing tint overlay for decision-waiting tasks (no red bar)
            .when(waiting, |card| {
                let wash = div()
                    .absolute()
                    .inset_0()
                    .rounded(px(10.))
                    .bg(colors.amber_soft);
                let wash = if crate::ui::motion::enabled()
                    && crate::ui::tab_strip::badge_motion_enabled()
                {
                    wash.with_animation(
                        SharedString::from(format!("todo-wait-wash-{id}")),
                        crate::ui::motion::animation(Duration::from_millis(2600)).repeat(),
                        |el, delta| {
                            let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                            el.opacity(0.45 + 0.55 * wave)
                        },
                    )
                    .into_any_element()
                } else {
                    wash.into_any_element()
                };
                card.child(wash)
            })
            // Row 1: Brand icon + Project (leaf directory) + Model|Thinking + Checkbox
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .mb(px(8.))
                    .gap(px(7.))
                    .items_center()
                    .child(brand_mark(task.agent_kind(), waiting, &id, cx))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.text)
                            .child(project),
                    )
                    .child(
                        h_flex()
                            .ml_auto()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .children(model_pill)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .when(!(checked || selecting), |wrap| {
                                        wrap.opacity(0.)
                                            .group_hover(group_name.clone(), |s| s.opacity(1.))
                                    })
                                    .child(self.todo_checkbox(task, "card", cx)),
                            ),
                    ),
            )
            // Row 2: Agent-optimized title (max 2 lines)
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(20.))
                    .text_color(if closed { colors.sub } else { colors.text })
                    .line_clamp(2)
                    .child(title),
            )
            // Row 3: User original words (smaller, softer)
            .when_some(original, |card, text| {
                card.child(
                    div()
                        .mt(px(5.))
                        .text_size(px(11.5))
                        .line_height(px(17.8))
                        .text_color(colors.orig)
                        .line_clamp(2)
                        .child(text),
                )
            })
            // Optional 3-segment micro progress bar
            .when(show_track, |card| {
                card.child(div().mt(px(9.)).child(track_bar(
                    task.stage,
                    task.phase(),
                    waiting,
                    paused,
                    cx,
                )))
            })
            // Row 4: Footer — Time + Editable Kind dropdown + Execution Status
            .child(
                h_flex()
                    .mt(px(10.))
                    .pt(px(9.))
                    .border_t_1()
                    .border_color(colors.line_soft)
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(colors.faint)
                            .child(stamp),
                    )
                    .child(
                        kind_dropdown_pill(
                            SharedString::from(format!("todo-card-kind-{id}")),
                            kind,
                            kind_open,
                            cx,
                        )
                        .when(cfg!(test), {
                            let id = id.clone();
                            move |d| d.debug_selector(move || format!("todo-card-kind-{id}").into())
                        })
                        .on_mouse_down(MouseButton::Left, {
                            let id = id.clone();
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let already = matches!(
                                    this.todo_ui.menu.as_ref().map(|m| &m.kind),
                                    Some(TodoMenuKind::TaskKind(open_id)) if open_id == &id
                                );
                                if already {
                                    this.todo_ui.close_menu();
                                } else {
                                    this.todo_ui.compose_project_open = false;
                                    this.todo_ui.menu = Some(TodoMenu {
                                        kind: TodoMenuKind::TaskKind(id.clone()),
                                        position: ev.position,
                                    });
                                }
                                cx.notify();
                            })
                        }),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .child(self.todo_status_pill(task, "card", cx)),
                    ),
            )
            .on_drag(drag_payload, |drag, _, _, cx| {
                cx.new(|_| DragTaskPreview {
                    title: drag.title.clone(),
                })
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this: &mut Self, _, _, cx| this.todo_point_at(&id, false, cx)
            }))
            .on_double_click(cx.listener({
                let id = id.clone();
                move |this: &mut Self, _, _, cx| this.todo_point_at(&id, true, cx)
            }));

        if waiting && crate::ui::motion::enabled() && crate::ui::tab_strip::badge_motion_enabled() {
            let amber = colors.amber;
            card.with_animation(
                SharedString::from(format!("todo-wait-breathe-{id}")),
                crate::ui::motion::animation(Duration::from_millis(2600)).repeat(),
                move |el, delta| {
                    let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                    el.border_color(amber.opacity(0.26 + 0.32 * wave))
                        .shadow(vec![BoxShadow {
                            color: amber.opacity(0.10 + 0.16 * wave),
                            offset: point(px(0.), px(4.)),
                            blur_radius: px(14. + 8. * wave),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                },
            )
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }

    /// Narrow 44px vertical rail for a collapsed column (e.g. empty `已暂停`).
    fn todo_collapsed_rail(
        &self,
        status: StatusFilter,
        label: &'static str,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        let vertical_chars: Vec<String> = label.chars().map(|ch| ch.to_string()).collect();
        v_flex()
            .id(SharedString::from(format!("todo-column-{label}")))
            .when(cfg!(test), |col| {
                col.debug_selector(|| format!("todo-column-{label}").into())
            })
            .role(Role::Button)
            .aria_label(format!("展开 {label}"))
            .w(px(RAIL_WIDTH))
            .min_w(px(RAIL_WIDTH))
            .flex_shrink_0()
            .min_h(px(220.))
            .py(px(12.))
            .gap(px(12.))
            .items_center()
            .rounded(px(14.))
            .border_1()
            .border_color(colors.tray_line)
            .bg(colors.tray)
            .cursor_pointer()
            .hover(move |rail| rail.border_color(colors.line_strong).bg(colors.column))
            .child(lane_status_icon(status, colors))
            .child(
                v_flex()
                    .items_center()
                    .gap(px(2.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.sub)
                    .children(vertical_chars.into_iter().map(|ch| div().child(ch))),
            )
            .child(
                div()
                    .mt_auto()
                    .min_w(px(20.))
                    .h(px(20.))
                    .px(px(5.))
                    .rounded(px(6.))
                    .bg(colors.chip)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .text_color(colors.sub)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.todo_ui.expand_lane(status);
                cx.notify();
            }))
            .on_drop(cx.listener(move |this, drag: &DragInboxTask, window, cx| {
                this.todo_move_to_lane(drag.id.clone(), status, window, cx);
            }))
            .into_any_element()
    }

    pub(crate) fn todo_board(
        &self,
        visible: &[&Task],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        let board = h_flex()
            .id("todo-board")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-board".into()))
            .w_full()
            .flex_1()
            .min_h_0()
            .items_start()
            .gap(px(COLUMN_GAP))
            .pb(px(INBOX_BOTTOM_INSET))
            .overflow_scroll()
            .children(StatusFilter::ALL.into_iter().map(|(status, label)| {
                let tasks: Vec<&Task> = visible
                    .iter()
                    .copied()
                    .filter(|task| status.matches(task))
                    .collect();
                let count = tasks.len();
                if self.todo_ui.lane_collapsed(status, count) {
                    return self.todo_collapsed_rail(status, label, count, cx);
                }
                let mut cards = v_flex().w_full().gap(px(8.));
                if tasks.is_empty() && !(status == StatusFilter::Pending && self.todo_compose_open)
                {
                    cards = cards.child(
                        div()
                            .w_full()
                            .py(px(22.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(colors.line_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .text_color(colors.faint)
                            .child("暂无任务"),
                    );
                } else {
                    for task in tasks {
                        cards = cards.child(self.todo_card(task, status, cx));
                    }
                }
                v_flex()
                    .id(SharedString::from(format!("todo-column-{label}")))
                    .when(cfg!(test), |col| {
                        col.debug_selector(|| format!("todo-column-{label}").into())
                    })
                    .min_w(px(COLUMN_MIN_WIDTH))
                    .flex_1()
                    .p(px(10.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(colors.tray_line)
                    .bg(colors.tray)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(28.))
                            .mb(px(8.))
                            .px(px(4.))
                            .gap(px(8.))
                            .items_center()
                            .child(lane_status_icon(status, colors))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.text)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colors.faint)
                                    .child(count.to_string()),
                            )
                            .child(
                                h_flex()
                                    .ml_auto()
                                    .items_center()
                                    .gap(px(2.))
                                    .when(status == StatusFilter::Pending, |tools| {
                                        tools.child(
                                            div()
                                                .id("todo-col-quick-add")
                                                .role(Role::Button)
                                                .aria_label("新建想法")
                                                .size(px(24.))
                                                .rounded(px(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(colors.faint)
                                                .cursor_pointer()
                                                .hover(move |b| {
                                                    b.bg(colors.chip).text_color(colors.text)
                                                })
                                                .child(Icon::new(IconName::Plus).size(px(13.)))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.begin_todo_compose(window, cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "todo-col-collapse-{label}"
                                            )))
                                            .role(Role::Button)
                                            .aria_label(format!("收起 {label}"))
                                            .size(px(24.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(colors.faint)
                                            .cursor_pointer()
                                            .hover(move |b| {
                                                b.bg(colors.chip).text_color(colors.text)
                                            })
                                            .child(Icon::new(IconName::ChevronLeft).size(px(13.)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.todo_ui.collapse_lane(status);
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(cards)
                    .when(status == StatusFilter::Pending, |col| {
                        col.child(self.todo_inline_composer(window, cx))
                    })
                    .on_drop(cx.listener(move |this, drag: &DragInboxTask, window, cx| {
                        this.todo_move_to_lane(drag.id.clone(), status, window, cx);
                    }))
                    .into_any_element()
            }));
        self.todo_view_fade(board)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::test_window::{inbox_task, inbox_workbench};
    use crate::ui::inbox_tasks::ViewMode;
    use gpui::size;

    const ACTIVE_LANES: [&str; 3] = ["待办", "进行中", "已关闭"];

    fn lane(vcx: &mut gpui::VisualTestContext, label: &'static str) -> gpui::Bounds<gpui::Pixels> {
        vcx.debug_bounds(format!("todo-column-{label}").leak())
            .unwrap_or_else(|| panic!("lane {label} is drawn"))
    }

    #[gpui::test]
    fn empty_paused_lane_auto_folds_into_narrow_rail_and_expands_on_click(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a")]);
        vcx.simulate_resize(size(px(1400.), px(900.)));
        vcx.run_until_parked();

        // Empty `已暂停` folds to the 44px vertical rail; the three expanded
        // lanes split the remaining space evenly.
        let paused = lane(&mut vcx, "已暂停");
        assert!(
            (paused.size.width - px(RAIL_WIDTH)).abs() <= px(0.5),
            "empty paused lane folds to vertical rail: {paused:?}"
        );
        let page = vcx.debug_bounds("todo-page").expect("page is drawn");
        let shared = (page.size.width - px(RAIL_WIDTH) - px(COLUMN_GAP * 3.)) / 3.;
        for label in ACTIVE_LANES {
            let column = lane(&mut vcx, label);
            assert!(
                (column.size.width - shared).abs() <= px(0.5),
                "expanded lane {label} shares width: {column:?} vs {shared:?}"
            );
        }

        // Clicking the folded rail expands `已暂停` to a full lane.
        vcx.simulate_click(paused.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        let expanded = lane(&mut vcx, "已暂停");
        assert!(
            expanded.size.width >= px(COLUMN_MIN_WIDTH),
            "clicked rail expands into a full lane: {expanded:?}"
        );
    }

    #[gpui::test]
    fn board_has_no_top_composer_and_opens_inline_inside_pending_lane(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a")]);
        vcx.simulate_resize(size(px(1400.), px(900.)));
        vcx.run_until_parked();

        let pending = lane(&mut vcx, "待办");
        let add_btn = vcx
            .debug_bounds("todo-compose-add")
            .expect("bottom add button sits inside 待办");
        assert!(
            add_btn.left() >= pending.left() && add_btn.right() <= pending.right(),
            "add button lives inside 待办 column: {add_btn:?} vs {pending:?}"
        );

        // Clicking `+ 新建想法` opens the composer right at the bottom of `待办`.
        vcx.simulate_click(add_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| {
            assert!(app.todo_compose_open);
        });
        let card_a = vcx.debug_bounds("todo-card-a").expect("card a is drawn");
        let composer = vcx
            .debug_bounds("todo-composer")
            .expect("inline composer opens in place");
        let pending_after = lane(&mut vcx, "待办");
        assert!(
            composer.top() >= card_a.bottom(),
            "inline composer opens below existing cards: {composer:?} vs {card_a:?}"
        );
        assert!(
            composer.left() >= pending_after.left() && composer.right() <= pending_after.right(),
            "inline composer stays inside 待办 column: {composer:?} vs {pending_after:?}"
        );
    }

    #[gpui::test]
    fn clicking_card_kind_pill_opens_dropdown_and_dispatches_kind_change(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a")]);
        vcx.simulate_resize(size(px(1400.), px(900.)));
        vcx.run_until_parked();

        let pill = vcx
            .debug_bounds("todo-card-kind-a")
            .expect("card kind dropdown pill is drawn");
        vcx.simulate_click(pill.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("todo-kind-menu").is_some());
        for key in ["feature", "enhance", "bug", "refactor", "docs"] {
            assert!(
                vcx.debug_bounds(format!("todo-kind-opt-{key}").leak())
                    .is_some(),
                "kind option {key} is drawn"
            );
        }

        let enhance = vcx
            .debug_bounds("todo-kind-opt-enhance")
            .expect("优化 option is drawn");
        vcx.simulate_click(enhance.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        // Clicking an option closes the floating portal menu and dispatches the
        // kind write; when the synthetic task has no file on disk, the write
        // error rolls the kind back cleanly and surfaces a toast.
        app.read_with(&vcx, |app, _| {
            assert!(app.todo_ui.menu.is_none());
            assert_eq!(
                app.todo_ui.task("a").and_then(|t| t.idea.kind),
                Some(crate::ui::ideas::IdeaKind::Bug)
            );
            assert!(
                app.todo_ui.toast.is_some(),
                "kind change or write failure reports status via toast"
            );
        });
        assert!(vcx.debug_bounds("todo-kind-menu").is_none());
    }

    #[gpui::test]
    fn board_scrolls_the_row_not_each_lane(cx: &mut gpui::TestAppContext) {
        let tasks: Vec<_> = (0..14).map(|i| inbox_task(&format!("t{i}"))).collect();
        let (_app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, tasks);
        vcx.simulate_resize(size(px(1200.), px(600.)));
        vcx.run_until_parked();
        let board = vcx.debug_bounds("todo-board").expect("board is drawn");
        let before = lane(&mut vcx, "待办");
        assert!(
            before.size.height > board.size.height,
            "the lane is taller than the board: {before:?} vs {board:?}"
        );
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: board.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-160.))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.run_until_parked();
        let after = lane(&mut vcx, "待办");
        assert!(
            after.top() < before.top(),
            "the wheel scrolls the whole row: {before:?} -> {after:?}"
        );
    }

    #[gpui::test]
    fn the_bulk_bar_never_covers_the_last_card(cx: &mut gpui::TestAppContext) {
        let tasks: Vec<_> = (0..14).map(|i| inbox_task(&format!("t{i}"))).collect();
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, tasks);
        vcx.simulate_resize(size(px(1200.), px(700.)));
        app.update(&mut vcx, |app, cx| {
            app.todo_ui.selected.insert("t0".into());
            cx.notify();
        });
        vcx.run_until_parked();
        let board = vcx.debug_bounds("todo-board").expect("board is drawn");
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: board.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-4000.))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.run_until_parked();
        let last = vcx
            .debug_bounds("todo-card-t13")
            .expect("the last card is drawn");
        let bar = vcx
            .debug_bounds("todo-bulk")
            .expect("the bulk bar is drawn");
        assert!(
            last.bottom() <= bar.top(),
            "the bar sits over the last card: {last:?} vs {bar:?}"
        );
    }

    #[gpui::test]
    fn a_double_click_opens_the_detail_panel(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) =
            inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a"), inbox_task("b")]);

        let card = vcx.debug_bounds("todo-card-a").expect("card is drawn");
        vcx.simulate_click(card.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.cursor.as_deref(), Some("a"));
            assert!(app.todo_ui.panel.is_none());
        });

        let at = vcx
            .debug_bounds("todo-card-a")
            .expect("card is drawn")
            .center();
        vcx.simulate_event(gpui::MouseDownEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.panel.as_deref(), Some("a"));
        });

        let other = vcx.debug_bounds("todo-card-b").expect("card is drawn");
        vcx.simulate_click(other.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.cursor.as_deref(), Some("b"));
            assert_eq!(app.todo_ui.panel.as_deref(), Some("b"));
        });
    }
}
