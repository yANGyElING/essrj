//! Inbox detail panel: everything known about one task — brand/project/model
//! header, editable kind dropdown, 3-step pipeline bar, original user words,
//! artifacts (PRD, session, commits, PR), and lifecycle actions.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    SharedString, Styled, div, prelude::*, px,
};
use gpui_component::{Icon, IconName, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    ideas::IdeaStatus,
    inbox_tasks::{Stage, Task},
    todo::{
        Colors, brand_mark, card_original, card_title, kind_dropdown_pill, model_thinking_pill,
        pill, relative_time, track_bar, unix_now,
    },
    todo_state::{StatusFilter, TodoMenu, TodoMenuKind},
};

impl Tty7App {
    /// A small text button: 复制路径, 打开.
    fn todo_link(
        &self,
        key: String,
        label: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        div()
            .id(SharedString::from(key))
            .flex_shrink_0()
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.blue)
            .cursor_pointer()
            .hover(|link| link.opacity(0.75))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
            .into_any_element()
    }

    /// A path on one line with 复制路径 and 打开 beside it.
    fn todo_path(&self, key: &str, path: String, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let (copy, reveal) = (path.clone(), path.clone());
        h_flex()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_soft)
            .bg(colors.tray)
            .gap(px(10.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(colors.sub)
                    .child(path),
            )
            .child(self.todo_link(
                format!("{key}-copy"),
                "复制路径",
                cx,
                move |this, cx| this.todo_copy(copy.clone(), cx),
            ))
            .child(
                self.todo_link(format!("{key}-open"), "打开", cx, move |_, _| {
                    crate::ui::app::open_in_file_manager(std::path::Path::new(&reveal))
                }),
            )
            .into_any_element()
    }

    pub(crate) fn todo_panel(&self, task: &Task, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let now = unix_now();
        let id = task.id().to_string();
        let idea = &task.idea;
        let report = task.report.as_ref();
        let waiting = task.waiting();
        let paused = idea.status == IdeaStatus::Paused;
        let can_pause = StatusFilter::Running.matches(task);
        let can_discard = self.todo_can_discard(task, cx);
        let project = task.project_dir().unwrap_or_else(|| "未指定".to_string());
        let (model, thinking) = self.todo_model_thinking(task, cx);
        let model_pill = model_thinking_pill(model.as_deref(), thinking.as_deref(), cx);
        let kind = idea.kind.unwrap_or_default();
        let kind_open = matches!(
            self.todo_ui.menu.as_ref().map(|m| &m.kind),
            Some(TodoMenuKind::TaskKind(open_id)) if open_id == &id
        );
        let raw_text = card_original(task).unwrap_or_else(|| idea.original.trim().to_string());

        let assign = idea.project_path.is_none().then(|| {
            h_flex()
                .flex_wrap()
                .gap(px(6.))
                .pl(px(72.))
                .pb(px(6.))
                .children(self.todo_known_projects(cx).into_iter().map(|project| {
                    let id = id.clone();
                    pill(project.0.clone(), false, cx)
                        .id(SharedString::from(format!(
                            "todo-panel-project-{}",
                            project.1
                        )))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.todo_assign_project(id.clone(), project.clone(), cx)
                        }))
                }))
        });
        let section = |title: &'static str| {
            div()
                .mt(px(18.))
                .mb(px(7.))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.faint)
                .child(title)
        };
        let fact = |label: &'static str, value: String| {
            h_flex()
                .h(px(24.))
                .text_size(px(12.))
                .child(div().w(px(72.)).text_color(colors.faint).child(label))
                .child(div().flex_1().min_w_0().truncate().child(value))
        };
        let quote = |text: String| {
            div()
                .p(px(11.))
                .rounded(px(9.))
                .border_1()
                .border_color(colors.line_soft)
                .bg(colors.tray)
                .text_size(px(12.))
                .line_height(px(19.5))
                .text_color(colors.sub)
                .child(text)
        };

        let mut body = v_flex()
            .id("todo-panel-body")
            .flex_1()
            .min_h_0()
            .px(px(18.))
            .pt(px(16.))
            .pb(px(20.))
            .overflow_y_scroll()
            .child(
                div()
                    .mb(px(10.))
                    .text_size(px(15.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(22.5))
                    .child(card_title(task)),
            )
            .child(
                h_flex()
                    .mb(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .child(
                        kind_dropdown_pill(
                            SharedString::from(format!("todo-panel-kind-{id}")),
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
                    .child(self.todo_status_pill(task, "panel-inline", cx))
                    .child(
                        div()
                            .ml_auto()
                            .text_size(px(11.))
                            .text_color(colors.faint)
                            .child(relative_time(task.updated_at, now)),
                    ),
            )
            .child(track_bar(task.stage, task.phase(), waiting, paused, cx));

        if waiting {
            body = body.child(
                div()
                    .mt(px(12.))
                    .p(px(11.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(colors.amber_border)
                    .bg(colors.amber_soft)
                    .text_size(px(12.))
                    .line_height(px(18.5))
                    .text_color(colors.amber)
                    .child("Agent 正在等待你的决策确认，点击下方「跳转会话」回复后继续。"),
            );
        } else if let Some(error) = task.error() {
            body = body.child(
                div()
                    .mt(px(12.))
                    .p(px(11.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(colors.red.opacity(0.4))
                    .bg(colors.red_bg)
                    .text_size(px(12.))
                    .line_height(px(18.5))
                    .text_color(colors.red)
                    .child(error),
            );
        }

        body = body
            .child(section("用户原话"))
            .child(quote(raw_text))
            .child(section("执行信息"))
            .child(fact("项目目录", project.clone()))
            .children(assign)
            .child(fact("模型", model.unwrap_or_else(|| "待分配".into())))
            .child(fact("思考强度", thinking.unwrap_or_else(|| "—".into())))
            .child(fact("创建", relative_time(idea.created_at, now)))
            .child(fact("更新", relative_time(task.updated_at, now)))
            .when_some(task.agent_label(), |body, agent| {
                body.child(fact("Agent", agent))
            });

        if let Some(prd) = task.prd.clone() {
            body = body
                .child(section("PRD"))
                .child(self.todo_path("todo-prd", prd, cx));
        }
        if let Some(report) = report {
            if report.session_id.is_some() || report.session_file.is_some() {
                body = body.child(section("会话"));
                if let Some(session) = &report.session_id {
                    body = body.child(fact("会话 ID", session.clone()));
                }
                if let Some(file) = &report.session_file {
                    body = body.child(self.todo_path("todo-session", file.clone(), cx));
                }
            }
            if let Some(verify) = &report.verify {
                body = body.child(section("验收")).child(
                    h_flex()
                        .gap(px(8.))
                        .items_start()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if verify.passed {
                                    colors.green
                                } else {
                                    colors.red
                                })
                                .child(if verify.passed { "通过" } else { "未通过" }),
                        )
                        .children(
                            verify
                                .summary
                                .clone()
                                .map(|summary| div().flex_1().min_w_0().child(summary)),
                        ),
                );
            }
            if !report.commits.is_empty() {
                body = body.child(section("提交"));
                for commit in &report.commits {
                    let hash = commit.hash.clone();
                    let short: String = commit.hash.chars().take(7).collect();
                    body = body.child(
                        h_flex()
                            .h(px(26.))
                            .gap(px(10.))
                            .items_center()
                            .text_size(px(12.))
                            .child(self.todo_link(
                                format!("todo-commit-{hash}"),
                                "复制",
                                cx,
                                move |this, cx| this.todo_copy(hash.clone(), cx),
                            ))
                            .child(div().flex_shrink_0().text_color(colors.faint).child(short))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(commit.message.clone()),
                            )
                            .children(commit.time.clone().map(|time| {
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(colors.faint)
                                    .child(time)
                            })),
                    );
                }
            }
            if let Some(pr) = &report.pr {
                let branches = match (&pr.branch, &pr.base) {
                    (Some(branch), Some(base)) => Some(format!("{branch} → {base}")),
                    (Some(branch), None) => Some(branch.clone()),
                    _ => None,
                };
                body = body.child(section("PR")).child(
                    h_flex()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(colors.line_soft)
                        .bg(colors.tray)
                        .gap(px(10.))
                        .items_center()
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("#{} {}", pr.number, pr.title)),
                        )
                        .children(pr.state.clone().map(|state| {
                            div().flex_shrink_0().text_color(colors.green).child(state)
                        }))
                        .children(pr.url.clone().map(|url| {
                            self.todo_link("todo-pr-open".into(), "打开", cx, move |_, cx| {
                                cx.open_url(&url)
                            })
                        })),
                );
                if let Some(branches) = branches {
                    body = body.child(
                        div()
                            .mt(px(4.))
                            .text_size(px(11.5))
                            .text_color(colors.faint)
                            .child(branches),
                    );
                }
            }
        }

        let pause_id = id.clone();
        let discard = id.clone();
        v_flex()
            .id("todo-panel")
            .flex_shrink_0()
            .w(px(416.))
            .ml(px(16.))
            .mb(px(20.))
            .h_full()
            .min_h_0()
            .rounded(px(14.))
            .border_1()
            .border_color(colors.line)
            .bg(colors.column)
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(48.))
                    .px(px(16.))
                    .gap(px(8.))
                    .items_center()
                    .border_b_1()
                    .border_color(colors.line_soft)
                    .child(brand_mark(
                        task.agent_kind(),
                        waiting,
                        &format!("panel-{id}"),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.text)
                            .child(project),
                    )
                    .children(model_pill)
                    .child(
                        h_flex()
                            .id("todo-panel-close")
                            .ml_auto()
                            .flex_shrink_0()
                            .size(px(26.))
                            .rounded(px(7.))
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(colors.sub)
                            .hover(move |close| close.bg(colors.chip).text_color(colors.text))
                            .child(Icon::new(IconName::Close).size(px(13.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.todo_ui.panel = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(body)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(52.))
                    .px(px(16.))
                    .gap(px(8.))
                    .items_center()
                    .border_t_1()
                    .border_color(colors.line_soft)
                    .child(self.todo_action(task, "panel", cx))
                    .when(
                        matches!(task.stage, Stage::Todo | Stage::Designed) && !paused,
                        |footer| footer.child(self.todo_agent_segment(cx)),
                    )
                    .when(task.stage == Stage::Designed && !paused, |footer| {
                        let id = id.clone();
                        footer.child(
                            pill("重新澄清", false, cx)
                                .id("todo-panel-reclarify")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let agent = this.todo_ui.index.agent;
                                    this.todo_handoff(
                                        vec![id.clone()],
                                        crate::ui::inbox_tasks::Phase::Design,
                                        agent,
                                        window,
                                        cx,
                                    )
                                })),
                        )
                    })
                    .when(can_pause, |footer| {
                        footer.child(pill("暂停", false, cx).id("todo-panel-pause").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.todo_pause(pause_id.clone(), cx)
                            }),
                        ))
                    })
                    .child(div().flex_1())
                    .when(can_discard, |footer| {
                        footer.child(
                            pill("舍弃", false, cx)
                                .id("todo-panel-discard")
                                .bg(gpui::transparent_black())
                                .text_color(colors.sub)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.todo_discard(vec![discard.clone()], cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }
}
