//! Inbox board view: the same tasks as four columns, one per business
//! status: 待办 / 进行中 / 已暂停 / 已关闭.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, InteractiveElementExt as _, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::Task,
    todo::{Colors, INBOX_BOTTOM_INSET, day_label, kind_ink, relative_time, track, unix_now},
    todo_list::task_title,
    todo_state::StatusFilter,
};

/// Four equal lanes on a wide window; below that they keep this width and the
/// board scrolls sideways instead of squeezing the cards.
const COLUMN_MIN_WIDTH: f32 = 254.;
const COLUMN_GAP: f32 = 16.;

impl Tty7App {
    fn todo_card(&self, task: &Task, status: StatusFilter, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let note = task.idea.understanding.trim();
        let project = task.idea.project_name.clone();
        let stamp = match status {
            StatusFilter::Running | StatusFilter::Paused => {
                relative_time(task.updated_at, unix_now())
            }
            StatusFilter::Pending | StatusFilter::Closed => day_label(task.updated_at),
        };
        // Only the running lane shows progress, and reading it walks every
        // pane, so the card does not compute it for the other lanes.
        let running = (status == StatusFilter::Running).then(|| {
            let (state, ink) = self.todo_status(task, cx);
            let agent = task
                .record
                .as_ref()
                .map(|record| record.agent.label())
                .unwrap_or("");
            (state, ink, agent)
        });
        let v_flex = v_flex()
            .id(SharedString::from(format!("todo-card-{id}")))
            .when(cfg!(test), {
                let id = id.clone();
                move |card| card.debug_selector(move || format!("todo-card-{id}").into())
            })
            .w_full()
            .flex_shrink_0()
            .p(px(13.))
            .pb(px(11.))
            .rounded(px(10.))
            .border_1()
            .border_color(if current {
                colors.blue
            } else {
                colors.line_soft
            })
            .bg(if current { colors.chip } else { colors.card })
            .cursor_pointer()
            .hover(move |card| {
                if current {
                    card.border_color(colors.blue).bg(colors.chip)
                } else {
                    card.border_color(colors.line_strong).bg(colors.hover)
                }
            })
            .active(|card| card.opacity(0.96))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(20.9))
                    .line_clamp(2)
                    .child(task_title(task)),
            )
            .when(!note.is_empty(), |card| {
                card.child(
                    div()
                        .mt(px(4.))
                        .text_size(px(12.))
                        .line_height(px(19.2))
                        .text_color(colors.sub)
                        .line_clamp(2)
                        .child(note.to_string()),
                )
            })
            .when(status == StatusFilter::Running, |card| {
                let (state, state_ink, agent) =
                    running.clone().expect("the running lane asks for it");
                card.child(
                    h_flex()
                        .mt(px(9.))
                        .items_center()
                        .gap(px(7.))
                        .child(track(task.stage, task.phase(), cx))
                        .child(div().text_size(px(11.5)).text_color(state_ink).child(state))
                        .when(!agent.is_empty(), |row| {
                            row.child(
                                div()
                                    .ml_auto()
                                    .text_size(px(11.))
                                    .text_color(colors.sub)
                                    .child(agent),
                            )
                        }),
                )
            })
            .child(
                h_flex()
                    .mt(px(10.))
                    .items_center()
                    .gap(px(8.))
                    .when_some(task.idea.kind, |foot, kind| {
                        let ink = kind_ink(kind, cx);
                        foot.child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(5.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ink)
                                .child(div().size(px(5.)).rounded_full().bg(ink))
                                .child(kind.label()),
                        )
                    })
                    .when_some(project, |foot, project| {
                        foot.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(colors.sub)
                                .child(project),
                        )
                    })
                    .child(
                        div()
                            .ml_auto()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(colors.sub)
                            .child(stamp),
                    )
                    .when(status == StatusFilter::Closed, |foot| {
                        foot.child(
                            Icon::new(IconName::Check)
                                .size(px(12.))
                                .text_color(colors.green),
                        )
                    }),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |this: &mut Self, _, _, cx| this.todo_point_at(&id, false, cx)
            }))
            .on_double_click(
                cx.listener(move |this: &mut Self, _, _, cx| this.todo_point_at(&id, true, cx)),
            );
        v_flex.into_any_element()
    }

    pub(crate) fn todo_board(&self, visible: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        // One scroll for the whole row: lanes keep their content height and
        // line up under the composer, a long lane scrolls the board, and a
        // window too narrow for four comfortable lanes scrolls it sideways.
        // `h_flex()` centers on the cross axis by default; the lanes belong on
        // one line under the composer, so undo that here.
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
                let mut cards = v_flex().w_full().gap(px(8.));
                for task in tasks {
                    cards = cards.child(self.todo_card(task, status, cx));
                }
                v_flex()
                    .id(SharedString::from(format!("todo-column-{label}")))
                    .when(cfg!(test), |col| {
                        col.debug_selector(|| format!("todo-column-{label}").into())
                    })
                    .min_w(px(COLUMN_MIN_WIDTH))
                    .flex_1()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .h(px(28.))
                            .mb(px(8.))
                            .px(px(2.))
                            .gap(px(7.))
                            .items_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .child(label)
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(colors.sub)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(cards)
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

    const LANES: [&str; 4] = ["待办", "进行中", "已暂停", "已关闭"];

    fn lane(vcx: &mut gpui::VisualTestContext, label: &'static str) -> gpui::Bounds<gpui::Pixels> {
        vcx.debug_bounds(format!("todo-column-{label}").leak())
            .unwrap_or_else(|| panic!("lane {label} is drawn"))
    }

    #[gpui::test]
    fn board_columns_float_with_the_page_and_floor_at_the_card_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a")]);
        for width in [1600., 2000.] {
            vcx.simulate_resize(size(px(width), px(900.)));
            vcx.run_until_parked();
            let page = vcx.debug_bounds("todo-page").expect("the page is drawn");
            let shared = (page.size.width - px(COLUMN_GAP * 3.)) / 4.;
            assert!(
                shared > px(COLUMN_MIN_WIDTH),
                "this width is meant to be roomy: {shared:?}"
            );
            for label in LANES {
                let column = lane(&mut vcx, label);
                assert!(
                    (column.size.width - shared).abs() <= px(0.5),
                    "lane {label} takes its share of the page: {column:?} vs {shared:?}"
                );
            }
        }
        // A page too narrow for four comfortable lanes keeps the floor and lets
        // the board scroll sideways instead of squeezing the cards.
        vcx.simulate_resize(size(px(900.), px(900.)));
        vcx.run_until_parked();
        for label in LANES {
            let column = lane(&mut vcx, label);
            assert!(
                (column.size.width - px(COLUMN_MIN_WIDTH)).abs() <= px(0.5),
                "lane {label} keeps the card width: {column:?}"
            );
        }
    }

    #[gpui::test]
    fn board_lanes_start_under_the_composer(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) =
            inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a"), inbox_task("b")]);
        for (width, height) in [(1600., 900.), (900., 700.)] {
            vcx.simulate_resize(size(px(width), px(height)));
            vcx.run_until_parked();
            let composer = vcx
                .debug_bounds("todo-composer")
                .expect("composer is drawn");
            let board = vcx.debug_bounds("todo-board").expect("board is drawn");
            let mut tops = Vec::new();
            for label in LANES {
                let column = lane(&mut vcx, label);
                // The lanes sit on one line right under the composer — 16px is
                // the composer's own bottom margin, not spare height.
                assert!(
                    (column.top() - composer.bottom() - px(16.)).abs() <= px(1.),
                    "lane {label} floats below the composer: {column:?} vs {composer:?}"
                );
                // Lanes keep their content height: the board is the one thing
                // that scrolls, so a lane never stretches to fill it.
                assert!(
                    column.bottom() < board.bottom(),
                    "lane {label} should not stretch to the board height: {column:?} vs {board:?}"
                );
                tops.push(column.top());
            }
            assert!(
                tops.windows(2).all(|pair| pair[0] == pair[1]),
                "lane headers share one line: {tops:?}"
            );
        }
    }

    #[gpui::test]
    fn board_scrolls_the_row_not_each_lane(cx: &mut gpui::TestAppContext) {
        let tasks: Vec<_> = (0..14).map(|i| inbox_task(&format!("t{i}"))).collect();
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, tasks);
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
    fn board_composes_from_the_page(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, vec![inbox_task("a")]);
        assert!(
            vcx.debug_bounds("todo-composer").is_some(),
            "the page composer is the only entry"
        );
        vcx.simulate_keystrokes("c");
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(
                app.todo_compose_open,
                "c starts a draft from the board view"
            );
        });
    }

    #[gpui::test]
    fn the_bulk_bar_never_covers_the_last_card(cx: &mut gpui::TestAppContext) {
        let tasks: Vec<_> = (0..14).map(|i| inbox_task(&format!("t{i}"))).collect();
        let (app, mut vcx, _streams) = inbox_workbench(cx, ViewMode::Board, tasks);
        vcx.simulate_resize(size(px(1200.), px(700.)));
        // Selecting anything floats the bulk bar over the bottom edge.
        app.update(&mut vcx, |app, cx| {
            app.todo_ui.selected.insert("t0".into());
            cx.notify();
        });
        vcx.run_until_parked();
        let board = vcx.debug_bounds("todo-board").expect("board is drawn");
        // Wheel to the very bottom: the reserved padding is what keeps the last
        // card clear of the floating bar.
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

        // One click selects and leaves the page alone.
        let card = vcx.debug_bounds("todo-card-a").expect("card is drawn");
        vcx.simulate_click(card.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.cursor.as_deref(), Some("a"));
            assert!(
                app.todo_ui.panel.is_none(),
                "a single click must not reflow the page with the panel"
            );
        });

        // A double click opens it.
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

        // With the panel open, a single click on another card retargets it
        // instead of leaving two different selections on screen.
        let other = vcx.debug_bounds("todo-card-b").expect("card is drawn");
        vcx.simulate_click(other.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.cursor.as_deref(), Some("b"));
            assert_eq!(app.todo_ui.panel.as_deref(), Some("b"));
        });
    }
}
