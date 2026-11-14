//! Inbox chrome: header, project rail, composer, and the floating bulk bar
//! and toast.

use gpui::{
    Context, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px,
};
use gpui_component::{Icon, IconName, Sizable as _, h_flex, input::Input, v_flex};

use crate::ui::{
    app::Tty7App,
    ideas::{IdeaKind, IdeaPriority},
    inbox_tasks::{InboxAgent, Phase, Stage, ViewMode},
    todo::{Colors, kind_ink, pill, priority_label},
};

impl Tty7App {
    pub(crate) fn todo_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let open = self.todo_ui.tasks.iter().filter(|t| t.stage.open()).count();
        let view = self.todo_ui.index.view;
        let segment = |label: &'static str, value: ViewMode, cx: &mut Context<Self>| {
            let active = view == value;
            h_flex()
                .id(label)
                .h(px(24.))
                .px(px(11.))
                .rounded(px(12.))
                .items_center()
                .text_size(px(12.))
                .cursor_pointer()
                .when(active, |s| s.bg(colors.card).text_color(colors.text))
                .when(!active, |s| s.text_color(colors.sub))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.todo_set_view(value, cx)))
        };
        h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(12.))
            .pt(px(18.))
            .px(px(24.))
            .pb(px(14.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight(650.))
                    .child("Inbox"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(colors.sub)
                    .child(format!("{open} 项未完成")),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(30.))
                    .w(px(220.))
                    .items_center()
                    .gap(px(7.))
                    .px(px(11.))
                    .rounded(px(15.))
                    .border_1()
                    .border_color(colors.line)
                    .bg(colors.card)
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(13.))
                            .flex_shrink_0()
                            .text_color(colors.sub),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.todo_search)
                                .appearance(false)
                                .xsmall()
                                .cleanable(true),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .p(px(3.))
                    .rounded(px(15.))
                    .bg(colors.column)
                    .child(segment("列表", ViewMode::List, cx))
                    .child(segment("看板", ViewMode::Board, cx)),
            )
    }

    /// Projects with their open-task counts. The list is the filter.
    pub(crate) fn todo_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let mut projects: Vec<(String, usize)> = Vec::new();
        let mut total = 0;
        for task in &self.todo_ui.tasks {
            let open = usize::from(task.stage.open());
            total += open;
            let Some(name) = &task.idea.project_name else {
                continue;
            };
            match projects.iter_mut().find(|(other, _)| other == name) {
                Some(entry) => entry.1 += open,
                None => projects.push((name.clone(), open)),
            }
        }
        let row = |value: Option<String>, label: String, count: usize, cx: &mut Context<Self>| {
            let active = self.todo_project == value;
            let id = SharedString::from(format!("todo-rail-{value:?}"));
            h_flex()
                .id(id)
                .h(px(28.))
                .px(px(10.))
                .gap(px(8.))
                .rounded(px(8.))
                .items_center()
                .text_size(px(12.5))
                .cursor_pointer()
                .when(active, |r| r.bg(colors.column).text_color(colors.text))
                .when(!active, |r| {
                    r.text_color(colors.sub)
                        .hover(move |r| r.bg(colors.column).text_color(colors.text))
                })
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(colors.sub)
                        .child(count.to_string()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.todo_project = value.clone();
                    cx.notify();
                }))
        };
        v_flex()
            .id("todo-rail")
            .flex_shrink_0()
            .w(px(168.))
            .h_full()
            .gap(px(2.))
            .pl(px(16.))
            .pr(px(8.))
            .overflow_y_scroll()
            .child(row(None, "全部".into(), total, cx))
            .children(
                projects
                    .into_iter()
                    .map(|(name, count)| row(Some(name.clone()), name, count, cx))
                    .collect::<Vec<_>>(),
            )
    }

    /// One line to type into; project, kind and priority unfold beneath it
    /// once it has focus.
    pub(crate) fn todo_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let open = self.todo_compose_open;
        let busy = self.todo_compose_busy;
        let chip = move |label: SharedString, active: bool, ink: Option<Hsla>| {
            h_flex()
                .h(px(24.))
                .px(px(10.))
                .rounded(px(12.))
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .text_size(px(11.5))
                .cursor_pointer()
                .when(active, |c| c.bg(colors.chip).text_color(colors.text))
                .when(!active, |c| {
                    c.text_color(colors.sub)
                        .hover(move |c| c.bg(colors.hover).text_color(colors.text))
                })
                .when_some(ink, |c, ink| {
                    c.child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(ink))
                })
                .child(label)
        };
        let projects = self.todo_known_projects(cx);
        let chosen = self.todo_ui.compose_project.as_ref().map(|p| p.1.clone());
        let project_chips = projects.into_iter().map(|project| {
            let active = chosen.as_ref() == Some(&project.1);
            chip(project.0.clone().into(), active, None)
                .id(SharedString::from(format!("todo-compose-project-{}", project.1)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let same = this.todo_ui.compose_project.as_ref() == Some(&project);
                    this.todo_ui.compose_project = (!same).then(|| project.clone());
                    cx.notify();
                }))
        })
        .collect::<Vec<_>>();
        let kind_chips = IdeaKind::ALL.into_iter().map(|value| {
            chip(
                value.label().into(),
                self.todo_compose_kind == Some(value),
                Some(kind_ink(value, cx)),
            )
            .id(SharedString::from(format!("todo-compose-kind-{value:?}")))
            .on_click(cx.listener(move |this, _, _, cx| {
                let same = this.todo_compose_kind == Some(value);
                this.todo_compose_kind = (!same).then_some(value);
                cx.notify();
            }))
        })
        .collect::<Vec<_>>();
        let priority_chips = IdeaPriority::ALL.into_iter().map(|value| {
            chip(
                format!("优先级 {}", priority_label(value)).into(),
                self.todo_compose_priority == Some(value),
                None,
            )
            .id(SharedString::from(format!("todo-compose-priority-{value:?}")))
            .on_click(cx.listener(move |this, _, _, cx| {
                let same = this.todo_compose_priority == Some(value);
                this.todo_compose_priority = (!same).then_some(value);
                cx.notify();
            }))
        })
        .collect::<Vec<_>>();
        let divider = || div().flex_shrink_0().w(px(1.)).h(px(14.)).bg(colors.line);
        v_flex()
            .id("todo-composer")
            .flex_shrink_0()
            .mx(px(16.))
            .mb(px(12.))
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(colors.line)
            .bg(colors.card)
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.todo_compose_open {
                    this.begin_todo_compose(window, cx);
                }
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::Plus)
                            .size(px(13.))
                            .flex_shrink_0()
                            .text_color(colors.sub),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.todo_compose).appearance(false).xsmall()),
                    )
                    .when(open, |row| {
                        row.child(
                            pill(if busy { "添加中…" } else { "添加" }, true, cx)
                                .id("todo-compose-submit")
                                .when(busy, |button| button.opacity(0.55))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.submit_todo_compose(window, cx)
                                })),
                        )
                    }),
            )
            .when(open, |composer| {
                composer.child(
                    h_flex()
                        .id("todo-compose-chips")
                        .items_center()
                        .gap(px(4.))
                        .overflow_x_scroll()
                        .children(project_chips)
                        .child(divider())
                        .children(kind_chips)
                        .child(divider())
                        .children(priority_chips),
                )
            })
            .when_some(self.todo_compose_error.clone(), |composer, error| {
                composer.child(div().text_size(px(11.5)).text_color(colors.red).child(error))
            })
    }

    /// The Pi | Claude choice, shared by the bulk bar and the detail panel.
    pub(crate) fn todo_agent_segment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let current = self.todo_ui.index.agent;
        h_flex()
            .flex_shrink_0()
            .p(px(2.))
            .rounded(px(13.))
            .bg(colors.column)
            .children(InboxAgent::ALL.into_iter().map(|agent| {
                let active = agent == current;
                h_flex()
                    .id(SharedString::from(format!("todo-agent-{}", agent.label())))
                    .h(px(22.))
                    .px(px(10.))
                    .rounded(px(11.))
                    .items_center()
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .when(active, |s| s.bg(colors.card).text_color(colors.text))
                    .when(!active, |s| s.text_color(colors.sub))
                    .child(agent.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.todo_set_agent(agent, cx)))
            }))
    }

    pub(crate) fn todo_overlays(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let ui = &self.todo_ui;
        let stage_of = |id: &String| ui.task(id).map(|task| task.stage);
        let design: Vec<String> = ui
            .selected
            .iter()
            .filter(|id| stage_of(id) == Some(Stage::Todo))
            .cloned()
            .collect();
        let build: Vec<String> = ui
            .selected
            .iter()
            .filter(|id| stage_of(id) == Some(Stage::Designed))
            .cloned()
            .collect();
        let discard: Vec<String> = ui
            .selected
            .iter()
            .filter(|id| {
                ui.task(id)
                    .is_some_and(|task| self.todo_can_discard(task, cx))
            })
            .cloned()
            .collect();
        let float = || {
            h_flex()
                .items_center()
                .gap(px(8.))
                .h(px(42.))
                .px(px(10.))
                .rounded(px(21.))
                .border_1()
                .border_color(colors.line)
                .bg(colors.card)
                .shadow_lg()
                .text_size(px(12.))
        };
        let bar = (!ui.selected.is_empty()).then(|| {
            let agent = ui.index.agent;
            let (design_count, build_count) = (design.len(), build.len());
            float()
                .id("todo-bulk")
                .child(
                    div()
                        .px(px(6.))
                        .text_color(colors.sub)
                        .child(format!("已选 {}", ui.selected.len())),
                )
                .child(self.todo_agent_segment(cx))
                .when(design_count > 0, |bar| {
                    bar.child(
                        pill(format!("澄清 {design_count}"), false, cx)
                            .id("todo-bulk-design")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.todo_handoff(design.clone(), Phase::Design, agent, window, cx)
                            })),
                    )
                })
                .when(build_count > 0, |bar| {
                    bar.child(
                        pill(format!("执行 {build_count}"), true, cx)
                            .id("todo-bulk-build")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.todo_handoff(build.clone(), Phase::Build, agent, window, cx)
                            })),
                    )
                })
                .when(!discard.is_empty(), |bar| {
                    bar.child(
                        pill("舍弃", false, cx)
                            .id("todo-bulk-discard")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.todo_discard(discard.clone(), cx)
                            })),
                    )
                })
                .child(
                    pill("取消", false, cx)
                        .id("todo-bulk-cancel")
                        .bg(gpui::transparent_black())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.todo_ui.selected.clear();
                            cx.notify();
                        })),
                )
        });
        let toast = ui.toast.as_ref().map(|toast| {
            let undo = toast.undo.clone();
            float()
                .id("todo-toast")
                .px(px(16.))
                .child(toast.text.clone())
                .when(!undo.is_empty(), |toast| {
                    toast.child(
                        div()
                            .id("todo-toast-undo")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.blue)
                            .cursor_pointer()
                            .child("撤销")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.todo_undo_discard(undo.clone(), cx)
                            })),
                    )
                })
        });
        v_flex()
            .absolute()
            .bottom(px(22.))
            .left_0()
            .right_0()
            .items_center()
            .gap(px(8.))
            .children(toast)
            .children(bar)
    }
}
