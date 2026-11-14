//! Inbox board view: the same tasks as five columns, left to right in the
//! order work moves.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::{Stage, Task},
    todo::{Colors, kind_ink, priority_bars, relative_time, track, unix_now},
    todo_list::task_title,
};

const COLUMNS: [(&str, &[Stage]); 5] = [
    ("待办", &[Stage::Todo]),
    ("澄清中", &[Stage::Designing]),
    ("已澄清", &[Stage::Designed]),
    ("执行中", &[Stage::Failed, Stage::Building, Stage::Verifying]),
    ("已完成", &[Stage::Done]),
];

impl Tty7App {
    fn todo_card(&self, task: &Task, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let status = self.todo_status(task, cx);
        v_flex()
            .id(SharedString::from(format!("todo-card-{id}")))
            .flex_shrink_0()
            .p(px(11.))
            .gap(px(9.))
            .rounded(px(10.))
            .border_1()
            .border_color(if current { colors.sub } else { colors.line })
            .bg(colors.card)
            .cursor_pointer()
            .hover(move |card| card.border_color(colors.sub))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .pt(px(2.))
                            .child(self.todo_checkbox(task, "card", cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .line_clamp(2)
                            .child(task_title(task)),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(11.5))
                    .text_color(colors.sub)
                    .when_some(task.idea.kind, |meta, kind| {
                        meta.child(
                            h_flex()
                                .flex_shrink_0()
                                .gap(px(5.))
                                .items_center()
                                .child(
                                    div()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(kind_ink(kind, cx)),
                                )
                                .child(kind.label()),
                        )
                    })
                    .when_some(task.idea.project_name.clone(), |meta, project| {
                        meta.child(div().min_w_0().truncate().child(project))
                    })
                    .children(task.idea.priority.map(|p| priority_bars(p, colors.text)))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(relative_time(task.updated_at, now)),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(track(task.stage, task.phase(), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status.1)
                            .child(status.0),
                    )
                    .child(self.todo_action(task, "card", cx)),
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
        let now = unix_now();
        let mut board = h_flex()
            .id("todo-board")
            .flex_1()
            .min_h_0()
            .items_start()
            .gap(px(10.))
            .px(px(16.))
            .pb(px(16.))
            .overflow_x_scroll();
        for (label, stages) in COLUMNS {
            let tasks = self.todo_group(visible, stages);
            let mut cards = v_flex()
                .id(SharedString::from(format!("todo-column-{label}")))
                .flex_1()
                .min_h_0()
                .gap(px(8.))
                .px(px(8.))
                .pb(px(72.))
                .overflow_y_scroll();
            let count = tasks.len();
            for task in tasks {
                cards = cards.child(self.todo_card(task, now, cx));
            }
            board = board.child(
                v_flex()
                    .flex_1()
                    .min_w(px(220.))
                    .h_full()
                    .min_h_0()
                    .rounded(px(12.))
                    .bg(colors.column)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(38.))
                            .px(px(14.))
                            .gap(px(8.))
                            .items_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(label)
                            .child(
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(colors.sub)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(cards),
            );
        }
        board.into_any_element()
    }
}
