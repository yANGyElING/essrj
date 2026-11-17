//! Inbox board view: the same tasks as four columns, one per business
//! status: 待办 / 进行中 / 已暂停 / 已关闭.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{Icon, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::Task,
    todo::{Colors, day_label, kind_ink, project_ink, project_mark},
    todo_list::task_title,
    todo_state::StatusFilter,
};

impl Tty7App {
    fn todo_card(&self, task: &Task, closed: bool, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let note = task.idea.understanding.trim();
        let project = task.idea.project_name.clone();
        let ink = project.as_ref().map(|name| project_ink(name, cx));
        let mark = project.as_ref().map(|name| project_mark(name));
        v_flex()
            .id(SharedString::from(format!("todo-card-{id}")))
            .flex_shrink_0()
            .px(px(11.))
            .pt(px(10.))
            .pb(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(if current { colors.sub } else { colors.line_soft })
            .bg(colors.card)
            .cursor_pointer()
            .when(closed, |card| {
                card.opacity(0.66).hover(|card| card.opacity(1.))
            })
            .hover(move |card| card.border_color(colors.line_strong))
            .active(|card| card.opacity(0.94))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .mb(px(8.))
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colors.chip)
                    .text_size(px(10.5))
                    .text_color(colors.sub)
                    .child(
                        Icon::empty()
                            .path("icons/todo-calendar.svg")
                            .size(px(11.)),
                    )
                    .child(day_label(task.updated_at)),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(18.))
                    .line_clamp(2)
                    .child(task_title(task)),
            )
            .when(!note.is_empty(), |card| {
                card.child(
                    div()
                        .mt(px(3.))
                        .text_size(px(11.5))
                        .line_height(px(18.))
                        .text_color(colors.sub)
                        .line_clamp(3)
                        .child(note.to_string()),
                )
            })
            .child(
                h_flex()
                    .mt(px(10.))
                    .items_center()
                    .gap(px(8.))
                    .when_some(mark, |foot, mark| {
                        let ink = ink.unwrap_or(colors.sub);
                        foot.child(
                            div()
                                .flex_shrink_0()
                                .size(px(15.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(ink.opacity(0.22))
                                .text_size(px(7.5))
                                .font_weight(FontWeight(700.))
                                .text_color(ink)
                                .child(mark),
                        )
                    })
                    .when_some(project, |foot, project| {
                        foot.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(colors.faint)
                                .child(project),
                        )
                    })
                    .when_some(task.idea.kind, |foot, kind| {
                        let ink = kind_ink(kind, cx);
                        foot.child(
                            h_flex()
                                .flex_shrink_0()
                                .ml_auto()
                                .h(px(18.))
                                .px(px(6.))
                                .rounded(px(5.))
                                .items_center()
                                .gap(px(5.))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .bg(ink.opacity(0.12))
                                .text_color(ink)
                                .child(div().size(px(5.)).flex_shrink_0().rounded_full().bg(ink))
                                .child(kind.label()),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.todo_ui.cursor = Some(id.clone());
                this.todo_ui.panel = Some(id.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn todo_board(&self, visible: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let mut board = h_flex()
            .id("todo-board")
            .flex_1()
            .min_h_0()
            .items_stretch()
            .mt(px(22.))
            .gap(px(10.))
            .px(px(16.))
            .pb(px(16.))
            .overflow_x_scroll();
        for (status, label) in StatusFilter::ALL {
            let tasks: Vec<&Task> = visible
                .iter()
                .copied()
                .filter(|task| status.matches(task))
                .collect();
            let closed = status == StatusFilter::Closed;
            let mut cards = v_flex()
                .id(SharedString::from(format!("todo-column-{label}")))
                .flex_1()
                .min_h_0()
                .gap(px(6.))
                .pb(px(72.))
                .overflow_y_scroll();
            let count = tasks.len();
            for task in tasks {
                cards = cards.child(self.todo_card(task, closed, cx));
            }
            board = board.child(
                v_flex()
                    .flex_1()
                    .min_w(px(200.))
                    .h_full()
                    .min_h_0()
                    .p(px(7.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(colors.line_soft)
                    .bg(colors.column)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(6.))
                            .gap(px(6.))
                            .items_center()
                            .text_size(px(11.))
                            .text_color(colors.sub)
                            .child(label)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(colors.faint)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(cards),
            );
        }
        self.todo_view_fade(board)
    }
}
