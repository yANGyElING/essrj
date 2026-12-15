//! Inbox list view: grouped rows matching the board's unified card vocabulary
//! (brand mark, project directory, optimized title + original words,
//! model/thinking pill, editable kind dropdown, execution status) with the
//! inline composer embedded at the bottom of `待办`.

use gpui::{
    AnimationExt as _, AnyElement, Context, Div, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, Stateful, Styled, Window, div, ease_out_quint,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, InteractiveElementExt as _, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    ideas::IdeaStatus,
    inbox_tasks::{Phase, Stage, Task},
    todo::{
        Colors, GROUPS, INBOX_BOTTOM_INSET, brand_mark, card_original, card_title,
        kind_dropdown_pill, model_thinking_pill, pill, relative_time, unix_now,
    },
    todo_state::{StatusFilter, TodoMenu, TodoMenuKind},
};

#[cfg(test)]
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
        assert_eq!(
            list_title("一二三四五六七八九十十一\n\n正文", "另一段理解"),
            "一二三四五六七八九十"
        );
    }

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
            assert!(app.todo_ui.panel.is_none());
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

        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(app.todo_ui.panel.is_none());
        });
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.todo_ui.panel.as_deref(), Some("a"));
        });
    }
}

impl Tty7App {
    /// The task's next step as one labelled button.
    pub(crate) fn todo_action(
        &self,
        task: &Task,
        scope: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = task.id().to_string();
        let key = |name: &str| SharedString::from(format!("todo-{scope}-{name}-{id}"));
        if task.idea.status == IdeaStatus::Paused {
            return pill("继续执行", true, cx)
                .id(key("resume"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.todo_write_status(vec![id.clone()], IdeaStatus::Pending, cx);
                    this.todo_retry(&id, window, cx);
                }))
                .into_any_element();
        }
        match task.stage {
            Stage::Todo => pill("开始澄清", true, cx)
                .id(key("design"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let agent = this.todo_ui.index.agent;
                    this.todo_handoff(vec![id.clone()], Phase::Design, agent, window, cx);
                }))
                .into_any_element(),
            Stage::Designed => pill("开始执行", true, cx)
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
                    pill("跳转会话", failed, cx)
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
            .size(px(15.))
            .rounded(px(4.5))
            .items_center()
            .justify_center()
            .border_1()
            .cursor_pointer()
            .when(checked, |b| b.bg(colors.blue).border_color(colors.blue))
            .when(!checked, |b| {
                b.border_color(colors.line_strong)
                    .hover(move |b| b.border_color(colors.sub))
            })
            .active(|b| b.opacity(0.85))
            .when(checked, |b| {
                b.child(
                    Icon::new(IconName::Check)
                        .size(px(10.))
                        .text_color(colors.board),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
        let waiting = task.waiting();
        let muted = !task.stage.open();
        let project = task.project_dir().unwrap_or_else(|| "未指定".to_string());
        let (model, thinking) = self.todo_model_thinking(task, cx);
        let model_pill = model_thinking_pill(model.as_deref(), thinking.as_deref(), cx);
        let kind = task.idea.kind.unwrap_or_default();
        let kind_open = matches!(
            self.todo_ui.menu.as_ref().map(|m| &m.kind),
            Some(TodoMenuKind::TaskKind(open_id)) if open_id == &id
        );
        let original = card_original(task);

        let border = if current {
            colors.blue.opacity(0.55)
        } else if waiting {
            colors.amber_border
        } else {
            gpui::transparent_black()
        };
        let bg = if current {
            colors.card_active
        } else if waiting {
            colors.amber_soft
        } else {
            colors.column
        };

        h_flex()
            .id(SharedString::from(format!("todo-row-{id}")))
            .when(cfg!(test), {
                let id = id.clone();
                move |row| row.debug_selector(move || format!("todo-row-{id}").into())
            })
            .items_center()
            .min_h(px(56.))
            .gap(px(10.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(10.))
            .border_1()
            .border_color(border)
            .bg(bg)
            .cursor_pointer()
            .when(!current, |row| {
                row.hover(move |row| row.bg(colors.hover).border_color(colors.line))
            })
            .active(|row| row.opacity(0.92))
            .child(self.todo_checkbox(task, "row", cx))
            .child(brand_mark(
                task.agent_kind(),
                waiting,
                &format!("row-{id}"),
                cx,
            ))
            .child(
                div()
                    .w(px(68.))
                    .flex_shrink_0()
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.text)
                    .child(project),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .when(muted, |title| title.text_color(colors.sub))
                            .child(card_title(task)),
                    )
                    .when_some(original, |col, text| {
                        col.child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(colors.orig)
                                .child(text),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .children(model_pill)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(colors.faint)
                            .child(relative_time(task.updated_at, now)),
                    )
                    .child(
                        kind_dropdown_pill(
                            SharedString::from(format!("todo-row-kind-{id}")),
                            kind,
                            kind_open,
                            cx,
                        )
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
                    .child(self.todo_status_pill(task, "row", cx)),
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

    pub(crate) fn todo_list(
        &self,
        visible: &[&Task],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        let now = unix_now();
        let mut list = v_flex()
            .id("todo-list")
            .flex_1()
            .min_h_0()
            .gap(px(4.))
            .px(px(0.))
            .pb(px(INBOX_BOTTOM_INSET))
            .overflow_y_scroll();

        if visible.is_empty() && !self.todo_compose_open {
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
            return self.todo_view_fade(
                list.child(empty)
                    .child(self.todo_inline_composer(window, cx)),
            );
        }

        let mut composer_placed = false;
        let mut first_group = true;
        for (group_label, stages) in GROUPS {
            let items: Vec<&Task> = self
                .todo_list_group(visible, stages, cx)
                .into_iter()
                .filter(|task| !StatusFilter::Paused.matches(task))
                .collect();
            let is_todo_group = group_label == "待办";
            if items.is_empty() && !(is_todo_group && self.todo_compose_open) {
                continue;
            }
            let count = items.len();
            list = list.child(
                h_flex()
                    .pt(px(if first_group { 2. } else { 12. }))
                    .pb(px(4.))
                    .px(px(6.))
                    .gap(px(7.))
                    .items_center()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.sub)
                    .child(group_label)
                    .child(
                        div()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(colors.faint)
                            .child(count.to_string()),
                    ),
            );
            first_group = false;
            for task in items {
                list = list.child(self.todo_row(task, now, cx));
            }
            if is_todo_group {
                composer_placed = true;
                list = list.child(self.todo_inline_composer(window, cx));
            }
        }

        let paused: Vec<&Task> = visible
            .iter()
            .copied()
            .filter(|task| StatusFilter::Paused.matches(task))
            .collect();
        if !paused.is_empty() {
            list = list.child(
                h_flex()
                    .pt(px(if first_group { 2. } else { 12. }))
                    .pb(px(4.))
                    .px(px(6.))
                    .gap(px(7.))
                    .items_center()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.sub)
                    .child("已暂停")
                    .child(
                        div()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(colors.faint)
                            .child(paused.len().to_string()),
                    ),
            );
            for task in paused {
                list = list.child(self.todo_row(task, now, cx));
            }
        }

        if !composer_placed {
            list = list.child(self.todo_inline_composer(window, cx));
        }

        self.todo_view_fade(list)
    }

    /// 列表 and 看板 swap places with a 140ms fade.
    pub(crate) fn todo_view_fade(&self, view: Stateful<Div>) -> AnyElement {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return view.into_any_element();
        }
        view.with_animation(
            SharedString::from(format!("todo-content-{}", self.todo_ui.view_gen)),
            crate::ui::motion::animation(std::time::Duration::from_millis(140))
                .with_easing(ease_out_quint()),
            |view, delta| view.opacity(delta),
        )
        .into_any_element()
    }
}
