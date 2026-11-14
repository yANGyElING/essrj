//! Inbox list view: tasks grouped by what they need next, one row each, and
//! the single next-step action every view shares.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::{InboxAgent, Phase, Stage, Task},
    todo::{
        Colors, GROUPS, kind_ink, pill, priority_bars, relative_time, track, unix_now,
    },
};

/// The first line of what the user wrote: a row's title.
pub(crate) fn task_title(task: &Task) -> String {
    let text = task.idea.original.trim();
    text.lines().next().unwrap_or(text).trim().to_string()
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
            .when(!checked, |b| b.border_color(colors.sub.opacity(0.55)))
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
        let status = self.todo_status(task, cx);
        let kind = task.idea.kind.map(|kind| {
            h_flex()
                .flex_shrink_0()
                .w(px(46.))
                .gap(px(5.))
                .items_center()
                .text_size(px(11.5))
                .text_color(colors.sub)
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(7.))
                        .rounded_full()
                        .bg(kind_ink(kind, cx)),
                )
                .child(kind.label())
        });
        h_flex()
            .id(SharedString::from(format!("todo-row-{id}")))
            .h(px(40.))
            .px(px(10.))
            .gap(px(10.))
            .rounded(px(8.))
            .items_center()
            .cursor_pointer()
            .when(current, |row| row.bg(colors.hover))
            .hover(move |row| row.bg(colors.hover))
            .child(self.todo_checkbox(task, "row", cx))
            .child(kind.unwrap_or_else(|| h_flex().flex_shrink_0().w(px(46.))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .when(muted, |title| title.text_color(colors.sub))
                    .when(task.stage == Stage::Discarded, |title| title.line_through())
                    .child(task_title(task)),
            )
            .when_some(task.idea.project_name.clone(), |row, project| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(120.))
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(colors.sub)
                        .child(project),
                )
            })
            .child(
                h_flex()
                    .flex_shrink_0()
                    .w(px(12.))
                    .children(task.idea.priority.map(|p| priority_bars(p, colors.text))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(62.))
                    .text_size(px(11.5))
                    .text_color(colors.sub)
                    .child(relative_time(task.updated_at, now)),
            )
            .child(track(task.stage, task.phase(), cx))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(46.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(status.1)
                    .child(status.0),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .w(px(104.))
                    .justify_end()
                    .child(self.todo_action(task, "row", cx)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.todo_ui.cursor = Some(id.clone());
                this.todo_ui.panel = Some(id.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn todo_list(&self, visible: &[&Task], cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let now = unix_now();
        let mut list = v_flex()
            .id("todo-list")
            .flex_1()
            .min_h_0()
            .px(px(16.))
            .pb(px(84.))
            .overflow_y_scroll();
        if visible.is_empty() {
            return list
                .child(
                    div()
                        .px(px(10.))
                        .py(px(24.))
                        .text_size(px(12.5))
                        .text_color(colors.sub)
                        .child("没有任务"),
                )
                .into_any_element();
        }
        for (label, stages) in GROUPS {
            let tasks = self.todo_list_group(visible, stages, cx);
            if tasks.is_empty() {
                continue;
            }
            // Finished work stays folded until asked for.
            let fold = match stages[0] {
                Stage::Done => Some(self.todo_ui.show_done),
                Stage::Discarded => Some(self.todo_ui.show_discarded),
                _ => None,
            };
            let done = stages[0] == Stage::Done;
            let header = h_flex()
                .id(SharedString::from(format!("todo-group-{label}")))
                .h(px(30.))
                .mt(px(8.))
                .px(px(10.))
                .gap(px(8.))
                .items_center()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.sub)
                .child(label)
                .child(
                    div()
                        .font_weight(FontWeight::NORMAL)
                        .child(tasks.len().to_string()),
                )
                .when_some(fold, |header, shown| {
                    header
                        .cursor_pointer()
                        .child(
                            Icon::new(if shown {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(12.)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ui = &mut this.todo_ui;
                            if done {
                                ui.show_done = !ui.show_done;
                            } else {
                                ui.show_discarded = !ui.show_discarded;
                            }
                            cx.notify();
                        }))
                });
            list = list.child(header);
            if fold != Some(false) {
                for task in tasks {
                    list = list.child(self.todo_row(task, now, cx));
                }
            }
        }
        list.into_any_element()
    }
}
