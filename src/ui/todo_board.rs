//! Inbox board view: the same tasks as four columns, one per business
//! status: 待办 / 进行中 / 已暂停 / 已关闭.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Role, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, h_flex, scroll::ScrollableElement, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::Task,
    todo::{Colors, day_label, project_ink, project_mark},
    todo_list::task_title,
    todo_state::StatusFilter,
};

/// Column width in the demo: four 400px columns plus 14px gaps and the
/// page's 24px side margins.
const COLUMN_WIDTH: f32 = 400.;
const COLUMN_GAP: f32 = 14.;
const BOARD_SIDE_PADDING: f32 = 24.;
pub(crate) const BOARD_PAGE_WIDTH: f32 =
    COLUMN_WIDTH * 4. + COLUMN_GAP * 3. + BOARD_SIDE_PADDING * 2.;

impl Tty7App {
    fn todo_card(&self, task: &Task, closed: bool, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let note = task.idea.understanding.trim();
        let project = task.idea.project_name.clone();
        let ink = project.as_ref().map(|name| project_ink(name, cx));
        let mark = project.as_ref().map(|name| project_mark(name));
        let short_id = id.chars().take(8).collect::<String>();
        v_flex()
            .id(SharedString::from(format!("todo-card-{id}")))
            .flex_shrink_0()
            .px(px(12.))
            .pt(px(12.))
            .pb(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(if current {
                colors.sub
            } else {
                colors.line_soft
            })
            .bg(colors.card)
            .cursor_pointer()
            .hover(move |card| card.border_color(colors.line_strong))
            .active(|card| card.opacity(0.94))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .mb(px(10.))
                    .h(px(24.))
                    .px(px(8.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colors.line_strong)
                    .text_size(px(11.))
                    .text_color(colors.sub)
                    .child(Icon::empty().path("icons/todo-calendar.svg").size(px(11.)))
                    .child(day_label(task.updated_at)),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(20.25))
                    .line_clamp(2)
                    .child(task_title(task)),
            )
            .when(!note.is_empty(), |card| {
                card.child(
                    div()
                        .mt(px(4.))
                        .text_size(px(12.))
                        .line_height(px(19.44))
                        .text_color(colors.sub)
                        .line_clamp(3)
                        .child(note.to_string()),
                )
            })
            .child(
                h_flex()
                    .mt(px(12.))
                    .items_center()
                    .gap(px(7.))
                    .when_some(mark, |foot, mark| {
                        let ink = ink.unwrap_or(colors.sub);
                        foot.child(
                            div()
                                .flex_shrink_0()
                                .size(px(16.))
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
                                .text_size(px(11.))
                                .text_color(colors.sub)
                                .child(project),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(colors.faint)
                            .child(format!("#{short_id}")),
                    )
                    .when(closed, |foot| {
                        foot.child(
                            h_flex()
                                .flex_shrink_0()
                                .ml_auto()
                                .gap(px(5.))
                                .items_center()
                                .text_size(px(11.))
                                .text_color(colors.green)
                                .child(Icon::new(IconName::Check).size(px(11.)))
                                .child("已完成"),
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
            .items_start()
            .gap(px(COLUMN_GAP))
            .px(px(BOARD_SIDE_PADDING))
            .pb(px(20.))
            .overflow_x_scroll();
        for (status, label) in StatusFilter::ALL {
            let tasks: Vec<&Task> = visible
                .iter()
                .copied()
                .filter(|task| status.matches(task))
                .collect();
            let closed = status == StatusFilter::Closed;
            let mut cards = v_flex()
                .flex_1()
                .min_h_0()
                .gap(px(8.))
                .pb(px(6.))
                .overflow_y_scrollbar();
            let count = tasks.len();
            if count == 0 {
                cards = cards.child(self.todo_board_empty(status, cx));
            }
            for task in tasks {
                cards = cards.child(self.todo_card(task, closed, cx));
            }
            board = board.child(
                v_flex()
                    .id(SharedString::from(format!("todo-column-{label}")))
                    .when(cfg!(test), |col| {
                        col.debug_selector(|| format!("todo-column-{label}").into())
                    })
                    .flex_shrink_0()
                    .w(px(COLUMN_WIDTH))
                    .h_full()
                    .min_h_0()
                    .p(px(8.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(colors.line_soft)
                    .bg(colors.column)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(6.))
                            .pb(px(11.))
                            .gap(px(8.))
                            .items_center()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.text)
                            .child(label)
                            .child(
                                div()
                                    .min_w(px(20.))
                                    .h(px(20.))
                                    .px(px(6.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(colors.chip)
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colors.sub)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(cards),
            );
        }
        self.todo_view_fade(board)
    }

    /// The demo's quiet empty state: three placeholder bars and a plus for
    /// starting the work, then one line saying what this column is for.
    fn todo_board_empty(&self, status: StatusFilter, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let (title, hint) = match status {
            StatusFilter::Running => ("没有进行中的任务", "待办交给 pi 之后，会在这里显示进度。"),
            StatusFilter::Paused => (
                "没有暂停的任务",
                "暂停 = Emma stash: pi 写好 handoff 后现场被暂存，可以随时继续。",
            ),
            _ => ("没有任务", "这里还没有想法。"),
        };
        v_flex()
            .flex_shrink_0()
            .gap(px(8.))
            .child(
                v_flex()
                    .h(px(64.))
                    .px(px(14.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(colors.line_soft)
                    .bg(colors.card)
                    .justify_center()
                    .child(
                        h_flex()
                            .items_end()
                            .gap(px(8.))
                            .child(div().w(px(34.)).h(px(34.)).rounded(px(6.)).bg(colors.chip))
                            .child(div().w(px(34.)).h(px(46.)).rounded(px(6.)).bg(colors.chip))
                            .child(div().w(px(34.)).h(px(58.)).rounded(px(6.)).bg(colors.chip))
                            .child(
                                div()
                                    .id("todo-board-add")
                                    .when(cfg!(test), |d| {
                                        d.debug_selector(|| "todo-board-add".into())
                                    })
                                    .role(Role::Button)
                                    .aria_label("新建任务")
                                    .ml_auto()
                                    .size(px(30.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(colors.blue.opacity(0.16))
                                    .text_color(colors.blue)
                                    .cursor_pointer()
                                    .hover(|button| button.bg(colors.blue.opacity(0.24)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.begin_todo_compose(window, cx);
                                    }))
                                    .child(Icon::new(IconName::Plus).size(px(14.))),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.text)
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(18.4))
                    .text_color(colors.faint)
                    .child(hint),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::size;

    #[gpui::test]
    fn board_columns_keep_a_fixed_width_when_the_window_grows(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.todo_set_view(crate::ui::inbox_tasks::ViewMode::Board, cx);
        });
        vcx.simulate_resize(size(px(1400.), px(900.)));
        vcx.run_until_parked();
        let narrow = vcx
            .debug_bounds("todo-column-待办")
            .expect("board column is drawn")
            .size
            .width;
        vcx.simulate_resize(size(px(2000.), px(900.)));
        vcx.run_until_parked();
        let wide = vcx
            .debug_bounds("todo-column-待办")
            .expect("board column is drawn")
            .size
            .width;
        assert_eq!(narrow, px(COLUMN_WIDTH));
        assert_eq!(wide, px(COLUMN_WIDTH));
    }

    #[gpui::test]
    fn board_never_exceeds_the_available_page_width(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.todo_set_view(crate::ui::inbox_tasks::ViewMode::Board, cx);
        });
        vcx.simulate_resize(size(px(1400.), px(900.)));
        vcx.run_until_parked();
        let page = vcx
            .debug_bounds("todo-page")
            .expect("board workbench is drawn");
        let column = vcx
            .debug_bounds("todo-column-待办")
            .expect("board column is drawn");
        assert!(column.origin.x >= page.origin.x);
        assert!(column.origin.x + column.size.width <= page.origin.x + page.size.width);

        vcx.simulate_resize(size(px(2000.), px(900.)));
        vcx.run_until_parked();
        let page = vcx
            .debug_bounds("todo-page")
            .expect("board workbench is drawn");
        let column = vcx
            .debug_bounds("todo-column-待办")
            .expect("board column is drawn");
        assert!(column.origin.x >= page.origin.x);
        assert!(column.origin.x + column.size.width <= page.origin.x + page.size.width);
    }

    #[gpui::test]
    fn add_button_starts_a_new_task(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.todo_set_view(crate::ui::inbox_tasks::ViewMode::Board, cx);
        });
        vcx.run_until_parked();
        let add = vcx
            .debug_bounds("todo-board-add")
            .expect("the add button is drawn");
        vcx.simulate_click(add.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            assert!(app.todo_compose_open, "the composer is open");
        });
    }
}
