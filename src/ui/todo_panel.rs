//! Inbox detail panel: everything known about one task — where it stands,
//! what was asked, and what the agent left behind (PRD, session, commits, PR).

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};
use gpui_component::{Icon, IconName, h_flex, v_flex};

use crate::ui::{
    app::Tty7App,
    inbox_tasks::{Stage, Task},
    todo::{Colors, pill, priority_label, relative_time, track, unix_now},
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
        let status = self.todo_status(task, cx);
        let can_discard = self.todo_can_discard(task, cx);
        // A task filed without a project can still be given one; offer the
        // known ones right where the gap shows.
        let assign = idea.project_path.is_none().then(|| {
            h_flex()
                .flex_wrap()
                .gap(px(6.))
                .pl(px(64.))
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
                .mb(px(6.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.sub)
                .child(title)
        };
        let fact = |label: &'static str, value: String| {
            h_flex()
                .h(px(24.))
                .text_size(px(12.))
                .child(div().w(px(64.)).text_color(colors.sub).child(label))
                .child(div().flex_1().min_w_0().truncate().child(value))
        };
        let quote = |text: String| {
            div()
                .p(px(10.))
                .rounded(px(8.))
                .bg(colors.column)
                .text_size(px(12.))
                .line_height(px(18.))
                .child(text)
        };

        let mut body = v_flex()
            .id("todo-panel-body")
            .flex_1()
            .min_h_0()
            .px(px(18.))
            .pb(px(18.))
            .overflow_y_scroll()
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(track(task.stage, task.phase(), cx))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status.1)
                            .child(status.0),
                    ),
            );
        if let Some(error) = task.error() {
            body = body.child(
                div()
                    .mt(px(10.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(colors.red.opacity(0.4))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(colors.red)
                    .child(error),
            );
        }
        body = body
            .child(section("原始要求"))
            .child(quote(idea.original.trim().to_string()))
            .child(section("信息"))
            .child(fact(
                "项目",
                idea.project_name.clone().unwrap_or_else(|| "未指定".into()),
            ))
            .children(assign)
            .child(fact(
                "类型",
                idea.kind.map_or("—", |kind| kind.label()).to_string(),
            ))
            .child(fact(
                "优先级",
                idea.priority.map_or("—", priority_label).to_string(),
            ))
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
                            .h(px(24.))
                            .gap(px(10.))
                            .items_center()
                            .text_size(px(12.))
                            .child(self.todo_link(
                                format!("todo-commit-{hash}"),
                                "复制",
                                cx,
                                move |this, cx| this.todo_copy(hash.clone(), cx),
                            ))
                            .child(div().flex_shrink_0().text_color(colors.sub).child(short))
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
                                    .text_color(colors.sub)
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
                body =
                    body.child(section("PR")).child(
                        h_flex()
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
                                div().flex_shrink_0().text_color(colors.sub).child(state)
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
                            .text_color(colors.sub)
                            .child(branches),
                    );
                }
            }
        }
        let discard = id.clone();
        v_flex()
            .id("todo-panel")
            .flex_shrink_0()
            .w(px(420.))
            .h_full()
            .min_h_0()
            .border_l_1()
            .border_color(colors.line)
            .bg(colors.board)
            // A click in the panel is not a click on the list behind it.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(46.))
                    .px(px(18.))
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::ui::todo_list::task_title(task)),
                    )
                    .child(
                        h_flex()
                            .id("todo-panel-close")
                            .flex_shrink_0()
                            .size(px(24.))
                            .rounded(px(12.))
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(colors.sub)
                            .hover(move |close| close.bg(colors.chip))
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
                    .px(px(18.))
                    .gap(px(8.))
                    .items_center()
                    .border_t_1()
                    .border_color(colors.line)
                    .child(self.todo_action(task, "panel", cx))
                    .when(
                        matches!(task.stage, Stage::Todo | Stage::Designed),
                        |footer| footer.child(self.todo_agent_segment(cx)),
                    )
                    .when(task.stage == Stage::Designed, |footer| {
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
                    .child(div().flex_1())
                    .when(can_discard, |footer| {
                        footer.child(pill("舍弃", false, cx).id("todo-panel-discard").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.todo_discard(vec![discard.clone()], cx)
                            }),
                        ))
                    }),
            )
            .into_any_element()
    }
}
