//! Inbox list view: tasks grouped by what they need next, one row each, and
//! the single next-step action every view shares.

use gpui::{
    AnimationExt as _, AnyElement, Context, Div, FontWeight, IntoElement, ParentElement,
    SharedString, Stateful, Styled, div, ease_out_quint, prelude::*, px,
};
use gpui_component::{Icon, IconName, InteractiveElementExt as _, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::{Phase, Stage, Task},
    todo::{Colors, GROUPS, kind_ink, pill, relative_time, unix_now},
};

/// The full subject for the detail panel and board.
pub(crate) fn task_title(task: &Task) -> String {
    task.idea
        .original
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn list_title(original: &str, understanding: &str) -> String {
    let text = original.trim();
    if let Some((title, note)) = text.split_once("\n\n") {
        if !title.contains('\n')
            && title.chars().count() <= 15
            && note.trim() == understanding.trim()
            && !note.trim().is_empty()
        {
            return title.to_string();
        }
    }
    text.lines()
        .next()
        .unwrap_or(text)
        .trim()
        .chars()
        .take(10)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::list_title;

    #[test]
    fn list_titles_keep_generated_subjects_and_limit_plain_drafts() {
        assert_eq!(
            list_title(
                "统一侧栏和顶栏之间的间距\n\n调整窄窗口布局。",
                "调整窄窗口布局。"
            ),
            "统一侧栏和顶栏之间的间距"
        );
        assert_eq!(
            list_title(
                "一二三四五六七八九十十一十二",
                "一二三四五六七八九十十一十二"
            ),
            "一二三四五六七八九十"
        );
        assert_eq!(list_title("short", "short"), "short");
        assert_eq!(
            list_title("😀😀😀😀😀😀😀😀😀😀😀", ""),
            "😀😀😀😀😀😀😀😀😀😀"
        );
        assert_eq!(list_title("", ""), "");
        // Paragraphs in a plain draft are not a generated subject.
        assert_eq!(
            list_title("一二三四五六七八九十十一\n\n正文", "另一段理解"),
            "一二三四五六七八九十"
        );
    }

    /// The list treats the pointer the same way the board does: one click moves
    /// the selection, a double click opens the panel, Enter opens it for the
    /// cursor and Escape closes it.
    #[gpui::test]
    fn a_single_click_selects_and_a_double_click_opens_the_panel(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::test_window::{inbox_task, inbox_workbench};
        use crate::ui::inbox_tasks::ViewMode;
        let (app, mut vcx, _streams) =
            inbox_workbench(cx, ViewMode::List, vec![inbox_task("a"), inbox_task("b")]);

        let row = vcx.debug_bounds("todo-row-a").expect("row is drawn");
        vcx.simulate_click(row.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.cursor.as_deref(), Some("a"));
            assert!(
                app.todo_ui.panel.is_none(),
                "a single click must not reflow the page with the panel"
            );
        });

        let at = vcx
            .debug_bounds("todo-row-a")
            .expect("row is drawn")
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

        // Escape closes the panel; Enter opens it again for the cursor.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(app.todo_ui.panel.is_none(), "escape closes the panel");
        });
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.panel.as_deref(), Some("a"));
        });
    }
}

impl Tty7App {
    /// The task's next step as one labelled button. `scope` keeps ids apart
    /// where the same task shows twice (row and panel).
    pub(crate) fn todo_action(
        &self,
        task: &Task,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = task.id().to_string();
        let key = |name: &str| SharedString::from(format!("todo-{scope}-{name}-{id}"));
        match task.stage {
            Stage::Todo => pill("澄清", true, cx)
                .id(key("design"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let agent = this.todo_ui.index.agent;
                    this.todo_handoff(vec![id.clone()], Phase::Design, agent, window, cx);
                }))
                .into_any_element(),
            Stage::Designed => pill("执行", true, cx)
                .id(key("build"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let agent = this.todo_ui.index.agent;
                    this.todo_handoff(vec![id.clone()], Phase::Build, agent, window, cx);
                }))
                .into_any_element(),
            Stage::Designing | Stage::Building | Stage::Verifying | Stage::Failed => {
                let failed = task.stage == Stage::Failed;
                if self.todo_pane(&id, cx).is_some() {
                    pill("跳转", failed, cx)
                        .id(key("jump"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.todo_jump(&id, window, cx);
                        }))
                        .into_any_element()
                } else {
                    pill(if failed { "重试" } else { "继续" }, failed, cx)
                        .id(key("retry"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.todo_retry(&id, window, cx);
                        }))
                        .into_any_element()
                }
            }
            Stage::Done => pill("查看", false, cx)
                .id(key("view"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.todo_ui.cursor = Some(id.clone());
                    this.todo_ui.panel = Some(id.clone());
                    cx.notify();
                }))
                .into_any_element(),
            Stage::Discarded => pill("重开", false, cx)
                .id(key("reopen"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.todo_reopen(vec![id.clone()], cx);
                }))
                .into_any_element(),
        }
    }

    /// The selection box at the head of a row or card.
    pub(crate) fn todo_checkbox(
        &self,
        task: &Task,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let checked = self.todo_ui.selected.contains(&id);
        h_flex()
            .id(SharedString::from(format!("todo-{scope}-check-{id}")))
            .flex_shrink_0()
            .size(px(16.))
            .rounded(px(5.))
            .items_center()
            .justify_center()
            .border_1()
            .cursor_pointer()
            .when(checked, |b| b.bg(colors.blue).border_color(colors.blue))
            .when(!checked, |b| {
                b.border_color(colors.sub.opacity(0.55))
                    .hover(move |b| b.border_color(colors.sub))
            })
            .active(|b| b.opacity(0.85))
            .when(checked, |b| {
                b.child(
                    Icon::new(IconName::Check)
                        .size(px(11.))
                        .text_color(colors.board),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.todo_toggle_selected(&id, cx);
            }))
            .into_any_element()
    }

    fn todo_row(&self, task: &Task, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let id = task.id().to_string();
        let current = self.todo_ui.cursor.as_deref() == Some(id.as_str());
        let muted = !task.stage.open();
        let (status, _) = self.todo_status(task, cx);
        let status_ink = if status == "已中断" || status == "等你回答" {
            colors.red
        } else if !task.stage.open() {
            colors.faint
        } else if matches!(task.stage, Stage::Todo | Stage::Designed) {
            colors.faint
        } else {
            colors.blue
        };
        h_flex()
            .id(SharedString::from(format!("todo-row-{id}")))
            .when(cfg!(test), {
                let id = id.clone();
                move |row| row.debug_selector(move || format!("todo-row-{id}").into())
            })
            .items_center()
            .min_h(px(58.))
            .gap(px(12.))
            .px(px(10.))
            .py(px(10.))
            .rounded(px(9.))
            .cursor_pointer()
            .when(current, |row| row.bg(colors.chip))
            .when(!current, |row| row.hover(move |row| row.bg(colors.hover)))
            .active(|row| row.opacity(0.92))
            .child(self.todo_checkbox(task, "row", cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .when(muted, |title| title.text_color(colors.sub))
                            .child(list_title(&task.idea.original, &task.idea.understanding)),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(11.5))
                            .text_color(colors.faint)
                            .when_some(task.idea.kind, |meta, kind| {
                                let ink = kind_ink(kind, cx);
                                meta.child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(5.))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(ink)
                                        .child(div().size(px(5.)).rounded_full().bg(ink))
                                        .child(kind.label()),
                                )
                            })
                            .when_some(task.idea.project_name.clone(), |meta, project| {
                                meta.child(div().min_w_0().truncate().child(project))
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(relative_time(task.updated_at, now)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(status_ink)
                    .child(status),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |this: &mut Self, _, _, cx| this.todo_point_at(&id, false, cx)
            }))
            .on_double_click(
                cx.listener(move |this: &mut Self, _, _, cx| this.todo_point_at(&id, true, cx)),
            )
            .into_any_element()
    }

    pub(crate) fn todo_list(&self, visible: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let now = unix_now();
        let mut list = v_flex()
            .id("todo-list")
            .flex_1()
            .min_h_0()
            .gap(px(2.))
            .px(px(0.))
            .pb(px(crate::ui::todo::INBOX_BOTTOM_INSET))
            .overflow_y_scroll();
        if visible.is_empty() {
            let filtered = !self.todo_ui.tasks.is_empty();
            let copy = if filtered {
                "没有符合筛选的想法。"
            } else {
                "这里还没有想法。"
            };
            let mut empty = v_flex()
                .gap(px(10.))
                .items_start()
                .px(px(10.))
                .py(px(24.))
                .child(div().text_size(px(12.5)).text_color(colors.sub).child(copy));
            if filtered {
                empty = empty.child(
                    div()
                        .id("todo-clear-filters")
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors.blue)
                        .hover(move |link| link.text_color(colors.text))
                        .child("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.todo_project = None;
                            this.todo_ui.filter_kind = None;
                            this.todo_search
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            cx.notify();
                        })),
                );
            }
            return self.todo_view_fade(list.child(empty));
        }
        // Flat, in the same order J / K walk it: the work that needs the user
        // first, then what is moving, then what is finished.
        for (_, stages) in GROUPS {
            for task in self.todo_list_group(visible, stages, cx) {
                list = list.child(self.todo_row(task, now, cx));
            }
        }
        self.todo_view_fade(list)
    }

    /// 列表 and 看板 swap places with a 140ms fade, keyed by the switch count
    /// so each switch reads as one surface rather than a flash of layout.
    pub(crate) fn todo_view_fade(&self, view: Stateful<Div>) -> AnyElement {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return view.into_any_element();
        }
        view.with_animation(
            SharedString::from(format!("todo-content-{}", self.todo_ui.view_gen)),
            crate::ui::motion::animation(std::time::Duration::from_millis(140)).with_easing(ease_out_quint()),
            |view, delta| view.opacity(delta),
        )
        .into_any_element()
    }
}
