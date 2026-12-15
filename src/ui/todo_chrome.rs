//! Inbox chrome: header, project/kind filters, bottom inline card composer,
//! floating dropdown menus, bulk bar and toast.

use gpui::{
    AnimationExt as _, AnyElement, BoxShadow, Context, Focusable as _, FontWeight, Hsla,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Role, SharedString,
    Styled, Transformation, Window, div, ease_out_quint, percentage, point, prelude::*, px,
};
use gpui_component::{
    Icon, IconName, Sizable as _, h_flex, input::Input, tooltip::Tooltip, v_flex,
};

use crate::core::{cli_agent::CLIAgent, config::Config};
use crate::ui::{
    app::Tty7App,
    ideas::IdeaKind,
    inbox_tasks::{InboxAgent, Phase, Stage, ViewMode},
    todo::{
        Colors, brand_mark, kind_dropdown_pill, kind_ink, model_thinking_pill, pill,
        todo_kind_label,
    },
    todo_state::{StatusFilter, TodoMenu, TodoMenuKind},
};

impl Tty7App {
    pub(crate) fn todo_header(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Colors::new(cx);
        let view = self.todo_ui.index.view;
        let local = self.local_window_chrome(cx);
        let (lead, tail) = header_padding(
            local,
            self.sidebar_open(cx),
            window.is_fullscreen(),
            crate::ui::tab_strip::chrome_tiles(cx),
        );
        let slack = div()
            .id("todo-header-slack")
            .when(cfg!(test), |d| {
                d.debug_selector(|| "todo-header-slack".into())
            })
            .flex_1()
            .min_w_0()
            .h_full();
        let slack = if local {
            crate::ui::app::title_bar_drag(slack, "todo-header-slack", window, cx)
        } else {
            slack
        };
        let layout =
            |label: &'static str, icon: &'static str, value: ViewMode, cx: &mut Context<Self>| {
                let active = view == value;
                div()
                    .id(SharedString::from(format!("todo-layout-{label}")))
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |button| {
                        button
                            .bg(colors.chip)
                            .text_color(colors.text)
                            .border_1()
                            .border_color(colors.line)
                    })
                    .when(!active, |button| {
                        button
                            .text_color(colors.faint)
                            .hover(move |button| button.text_color(colors.sub))
                    })
                    .active(|button| button.opacity(0.86))
                    .tooltip({
                        let label = label;
                        move |window, cx| Tooltip::new(label).build(window, cx)
                    })
                    .child(Icon::empty().path(icon).size(px(15.)))
                    .on_click(cx.listener(move |this, _, _, cx| this.todo_set_view(value, cx)))
            };
        let running_count = self
            .todo_ui
            .tasks
            .iter()
            .filter(|task| StatusFilter::Running.matches(task))
            .count();
        let waiting_count = self
            .todo_ui
            .tasks
            .iter()
            .filter(|task| task.waiting())
            .count();
        let pending_count = self
            .todo_ui
            .tasks
            .iter()
            .filter(|task| StatusFilter::Pending.matches(task))
            .count();
        let paused_count = self
            .todo_ui
            .tasks
            .iter()
            .filter(|task| StatusFilter::Paused.matches(task))
            .count();
        let closed_count = self
            .todo_ui
            .tasks
            .iter()
            .filter(|task| StatusFilter::Closed.matches(task))
            .count();

        h_flex()
            .id("todo-header")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-header".into()))
            .flex_shrink_0()
            .items_center()
            .flex_wrap()
            .gap(px(20.))
            .pt(px(26.))
            .pl(px((lead - 24.).max(0.)))
            .pr(px((tail - 24. + 8.).max(0.)))
            .pb(px(14.))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_baseline()
                    .gap(px(14.))
                    .child(
                        div()
                            .when(cfg!(test), |d| d.debug_selector(|| "todo-title".into()))
                            .text_size(px(20.))
                            .font_weight(FontWeight(600.))
                            .child("Inbox"),
                    )
                    .child(
                        h_flex()
                            .gap(px(12.))
                            .text_size(px(12.))
                            .text_color(colors.sub)
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .text_color(colors.text)
                                    .child(div().size(px(6.)).rounded_full().bg(colors.blue))
                                    .child(format!("{running_count} 进行中")),
                            )
                            .when(waiting_count > 0, |row| {
                                row.child(
                                    h_flex()
                                        .gap(px(6.))
                                        .items_center()
                                        .text_color(colors.amber)
                                        .child(div().size(px(6.)).rounded_full().bg(colors.amber))
                                        .child(format!("{waiting_count} 待决策")),
                                )
                            })
                            .child(format!("{pending_count} 待办"))
                            .child(format!("{paused_count} 已暂停"))
                            .child(format!("{closed_count} 已关闭")),
                    ),
            )
            .child(slack)
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .w(px(248.))
                            .h(px(32.))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .px(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(colors.line_soft)
                            .bg(colors.column)
                            .text_size(px(12.5))
                            .text_color(colors.faint)
                            .child(Icon::new(IconName::Search).size(px(14.)))
                            .child(Input::new(&self.todo_search).appearance(false).xsmall()),
                    )
                    .child(
                        h_flex()
                            .id("todo-view-toggle")
                            .when(cfg!(test), |d| {
                                d.debug_selector(|| "todo-view-toggle".into())
                            })
                            .flex_shrink_0()
                            .p(px(3.))
                            .gap(px(2.))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(colors.line_soft)
                            .bg(colors.column)
                            .child(layout("列表", "icons/list-flat.svg", ViewMode::List, cx))
                            .child(layout("看板", "icons/todo-board.svg", ViewMode::Board, cx)),
                    ),
            )
    }

    /// Two groups of quiet chips: the project and the type.
    pub(crate) fn todo_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let chip = |id: String, label: String, active: bool, dot: Option<Hsla>| {
            h_flex()
                .id(SharedString::from(id))
                .role(Role::Button)
                .aria_label(label.clone())
                .aria_selected(active)
                .flex_shrink_0()
                .h(px(24.))
                .px(px(8.))
                .rounded(px(6.))
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(active, |s| {
                    s.bg(colors.chip)
                        .text_color(colors.text)
                        .border_1()
                        .border_color(colors.line)
                })
                .when(!active, |s| {
                    s.text_color(colors.sub)
                        .hover(move |s| s.bg(colors.column).text_color(colors.text))
                })
                .active(|s| s.opacity(0.86))
                .when_some(dot, |s, ink| {
                    s.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(ink))
                })
                .child(label)
        };
        let group = |label: &'static str| {
            h_flex().min_w_0().items_center().gap(px(3.)).child(
                div()
                    .flex_shrink_0()
                    .pr(px(6.))
                    .text_size(px(11.5))
                    .text_color(colors.faint)
                    .child(label),
            )
        };
        let mut projects: Vec<String> = self
            .todo_ui
            .tasks
            .iter()
            .filter_map(|task| task.idea.project_name.clone())
            .collect();
        projects.sort();
        projects.dedup();
        projects.sort_by_key(|name| {
            std::cmp::Reverse(
                self.todo_ui
                    .tasks
                    .iter()
                    .filter(|task| task.idea.project_name.as_ref() == Some(name))
                    .count(),
            )
        });
        let project_expanded = self.todo_ui.project_filter_expanded;
        let more_projects = projects.len() > 3;
        let project_group = group("项目")
            .child(
                chip(
                    "todo-project-all".into(),
                    "全部".into(),
                    self.todo_project.is_none(),
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.todo_project = None;
                    cx.notify();
                })),
            )
            .children(
                projects
                    .into_iter()
                    .enumerate()
                    .filter(|(i, name)| {
                        project_expanded || *i < 3 || self.todo_project.as_ref() == Some(name)
                    })
                    .map(|(_, name)| {
                        let chosen = self.todo_project.as_ref() == Some(&name);
                        chip(format!("todo-project-{name}"), name.clone(), chosen, None).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.todo_project = (!chosen).then(|| name.clone());
                                this.todo_ui.project_filter_expanded = false;
                                cx.notify();
                            }),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
            .when(more_projects, |group| {
                group.child(
                    chip(
                        "todo-project-more".into(),
                        if project_expanded { "收起" } else { "更多" }.into(),
                        false,
                        None,
                    )
                    .text_color(colors.faint)
                    .child(
                        Icon::new(if project_expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(11.)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.todo_ui.project_filter_expanded =
                            !this.todo_ui.project_filter_expanded;
                        cx.notify();
                    })),
                )
            });

        let selected = self.todo_ui.filter_kind;
        let ordered_kinds = [
            IdeaKind::Feature,
            IdeaKind::Enhance,
            IdeaKind::Bug,
            IdeaKind::Refactor,
            IdeaKind::Docs,
        ];
        let kind_group = group("类型")
            .child(
                chip(
                    "todo-kind-all".into(),
                    "全部".into(),
                    selected.is_none(),
                    None,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.todo_ui.filter_kind = None;
                    cx.notify();
                })),
            )
            .children(ordered_kinds.into_iter().map(|kind| {
                let chosen = selected == Some(kind);
                chip(
                    format!("todo-kind-{}", kind.key()),
                    todo_kind_label(kind).into(),
                    chosen,
                    Some(kind_ink(kind, cx)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.todo_ui.filter_kind = (!chosen).then_some(kind);
                    cx.notify();
                }))
            }));

        h_flex()
            .id("todo-filters")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-filters".into()))
            .flex_shrink_0()
            .min_w_0()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .mb(px(16.))
            .child(project_group.mr(px(12.)))
            .child(kind_group)
    }

    /// Bottom inline composer embedded at the foot of the `待办` column (and
    /// the `待办` group in list view). When open, it mirrors a registered Todo
    /// card 1:1: Brand + Project dropdown + Model|Thinking on top; editable
    /// optimized title + user original body in the middle; editable kind
    /// dropdown + 优化 + 添加 in the footer.
    pub(crate) fn todo_inline_composer(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::new(cx);
        if !self.todo_compose_open {
            return h_flex()
                .id("todo-compose-add")
                .when(cfg!(test), |d| {
                    d.debug_selector(|| "todo-compose-add".into())
                })
                .role(Role::Button)
                .aria_label("新建想法")
                .mt(px(8.))
                .w_full()
                .h(px(34.))
                .px(px(10.))
                .rounded(px(9.))
                .items_center()
                .gap(px(7.))
                .text_size(px(12.5))
                .text_color(colors.sub)
                .cursor_pointer()
                .hover(move |row| row.bg(colors.chip).text_color(colors.text))
                .child(Icon::new(IconName::Plus).size(px(13.)))
                .child("新建想法")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.begin_todo_compose(window, cx);
                }))
                .into_any_element();
        }

        let busy = self.todo_compose_busy;
        let polishing = self.todo_compose_polishing;
        let polished = self.todo_compose_title.is_some();
        let active_kind = self.todo_compose_kind.unwrap_or_default();
        let kind_open = matches!(
            self.todo_ui.menu.as_ref().map(|m| &m.kind),
            Some(TodoMenuKind::ComposeKind)
        );
        let proj_open = matches!(
            self.todo_ui.menu.as_ref().map(|m| &m.kind),
            Some(TodoMenuKind::ComposeProject)
        ) || self.todo_ui.compose_project_open;

        let agent_cli = match self.todo_ui.index.agent {
            InboxAgent::Pi => CLIAgent::Pi,
            InboxAgent::Claude => CLIAgent::Claude,
        };
        let config = cx.global::<Config>();
        let model_pill = model_thinking_pill(
            config.agent_model.as_deref(),
            config.agent_effort.as_deref(),
            cx,
        );
        let project_label = self
            .todo_ui
            .compose_project
            .as_ref()
            .map(|p| p.0.clone())
            .unwrap_or_else(|| "选择项目".to_string());
        let project_chosen = self.todo_ui.compose_project.is_some();

        let card = v_flex()
            .id("todo-composer")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-composer".into()))
            .mt(px(8.))
            .w_full()
            .flex_shrink_0()
            .p(px(12.))
            .pb(px(11.))
            .rounded(px(11.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.card)
            .shadow(vec![BoxShadow {
                color: colors.blue.opacity(0.10),
                offset: point(px(0.), px(0.)),
                blur_radius: px(4.),
                spread_radius: px(0.),
                inset: false,
            }])
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape"
                    && (this.todo_ui.menu.is_some() || this.todo_ui.compose_project_open)
                {
                    this.todo_ui.close_menu();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            // Row 1: Brand icon + Project dropdown + Model|Thinking + Close
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .mb(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .child(brand_mark(Some(agent_cli), false, "compose", cx))
                    .child(
                        h_flex()
                            .id("todo-compose-project")
                            .when(cfg!(test), |d| {
                                d.debug_selector(|| "todo-compose-project".into())
                            })
                            .role(Role::Button)
                            .aria_label("项目")
                            .aria_expanded(proj_open)
                            .h(px(22.))
                            .px(px(5.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .items_center()
                            .min_w_0()
                            .max_w(px(140.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if project_chosen {
                                colors.text
                            } else {
                                colors.sub
                            })
                            .cursor_pointer()
                            .hover(move |b| b.bg(colors.chip).text_color(colors.text))
                            .child(div().min_w_0().truncate().child(project_label))
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size(px(10.))
                                    .text_color(colors.faint)
                                    .when(proj_open, |chev| {
                                        chev.transform(Transformation::rotate(percentage(0.5)))
                                    }),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    let already = matches!(
                                        this.todo_ui.menu.as_ref().map(|m| &m.kind),
                                        Some(TodoMenuKind::ComposeProject)
                                    );
                                    if already {
                                        this.todo_ui.close_menu();
                                    } else {
                                        this.todo_ui.compose_project_open = true;
                                        this.todo_ui.menu = Some(TodoMenu {
                                            kind: TodoMenuKind::ComposeProject,
                                            position: ev.position,
                                        });
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        h_flex()
                            .ml_auto()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .children(model_pill)
                            .child(
                                div()
                                    .id("todo-compose-close")
                                    .role(Role::Button)
                                    .aria_label("取消新建")
                                    .flex_shrink_0()
                                    .size(px(20.))
                                    .rounded(px(5.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(colors.faint)
                                    .cursor_pointer()
                                    .hover(move |b| b.bg(colors.chip).text_color(colors.text))
                                    .child(Icon::new(IconName::Close).size(px(11.)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.cancel_todo_compose(window, cx);
                                    })),
                            ),
                    ),
            )
            // Row 2: Polished editable Title (when present)
            .when(polished, |card| {
                card.child(
                    div()
                        .id("todo-compose-title-wrap")
                        .when(cfg!(test), |d| {
                            d.debug_selector(|| "todo-compose-title".into())
                        })
                        .w_full()
                        .min_w_0()
                        .mb(px(3.))
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.text)
                        .child(
                            Input::new(&self.todo_compose_title_input)
                                .appearance(false)
                                .xsmall(),
                        ),
                )
            })
            // Row 3: User original words
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .when(cfg!(test), |d| {
                        d.debug_selector(|| "todo-compose-input".into())
                    })
                    .when(polished, |d| d.text_color(colors.orig))
                    .child(
                        Input::new(&self.todo_compose)
                            .appearance(false)
                            .xsmall()
                            .h(px(if polished { 50. } else { 64. })),
                    ),
            )
            .when_some(self.todo_compose_error.clone(), |card, error| {
                card.child(
                    div()
                        .pt(px(4.))
                        .text_size(px(11.))
                        .text_color(colors.red)
                        .child(error),
                )
            })
            // Row 4: Footer — editable Kind dropdown + 优化 + 添加
            .child(
                h_flex()
                    .id("todo-compose-actions")
                    .when(cfg!(test), |row| {
                        row.debug_selector(|| "todo-compose-actions".into())
                    })
                    .w_full()
                    .min_w_0()
                    .mt(px(10.))
                    .pt(px(9.))
                    .border_t_1()
                    .border_color(colors.line_soft)
                    .items_center()
                    .gap(px(6.))
                    .child(
                        kind_dropdown_pill("todo-compose-kind", active_kind, kind_open, cx)
                            .when(cfg!(test), |d| {
                                d.debug_selector(|| "todo-compose-kind".into())
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    let already = matches!(
                                        this.todo_ui.menu.as_ref().map(|m| &m.kind),
                                        Some(TodoMenuKind::ComposeKind)
                                    );
                                    if already {
                                        this.todo_ui.close_menu();
                                    } else {
                                        this.todo_ui.compose_project_open = false;
                                        this.todo_ui.menu = Some(TodoMenu {
                                            kind: TodoMenuKind::ComposeKind,
                                            position: ev.position,
                                        });
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        h_flex()
                            .ml_auto()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                h_flex()
                                    .id("todo-compose-polish")
                                    .role(Role::Button)
                                    .aria_label(if polishing { "正在优化" } else { "优化" })
                                    .when(cfg!(test), |d| {
                                        d.debug_selector(|| "todo-compose-polish".into())
                                    })
                                    .flex_shrink_0()
                                    .h(px(24.))
                                    .px(px(8.))
                                    .gap(px(4.))
                                    .rounded(px(6.))
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colors.sub)
                                    .cursor_pointer()
                                    .hover(move |b| b.bg(colors.chip).text_color(colors.text))
                                    .when(busy || polishing, |b| b.opacity(0.55))
                                    .child(
                                        div()
                                            .size(px(13.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(
                                                polishing && crate::ui::motion::enabled(),
                                                |slot| {
                                                    slot.child(
                                                        Icon::new(IconName::LoaderCircle)
                                                            .size(px(13.))
                                                            .with_animation(
                                                                "todo-compose-polish-spin",
                                                                crate::ui::motion::animation(
                                                                    std::time::Duration::from_millis(
                                                                        900,
                                                                    ),
                                                                )
                                                                .repeat(),
                                                                |icon, delta| {
                                                                    icon.transform(
                                                                        Transformation::rotate(
                                                                            percentage(delta),
                                                                        ),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                },
                                            )
                                            .when(
                                                polishing && !crate::ui::motion::enabled(),
                                                |slot| {
                                                    slot.child(
                                                        Icon::new(IconName::LoaderCircle)
                                                            .size(px(13.)),
                                                    )
                                                },
                                            )
                                            .when(!polishing, |slot| {
                                                slot.child(
                                                    Icon::empty()
                                                        .path("icons/sparkle.svg")
                                                        .size(px(13.)),
                                                )
                                            }),
                                    )
                                    .child(if polishing {
                                        "优化中"
                                    } else if polished {
                                        "重生成"
                                    } else {
                                        "优化"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.polish_todo_compose(cx);
                                    })),
                            )
                            .child(
                                h_flex()
                                    .id("todo-compose-submit")
                                    .role(Role::Button)
                                    .aria_label("添加")
                                    .when(cfg!(test), |button| {
                                        button.debug_selector(|| "todo-compose-submit".into())
                                    })
                                    .flex_shrink_0()
                                    .h(px(24.))
                                    .px(px(10.))
                                    .rounded(px(6.))
                                    .items_center()
                                    .justify_center()
                                    .bg(colors.text)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight(600.))
                                    .text_color(colors.board)
                                    .cursor_pointer()
                                    .hover(|button| button.opacity(0.9))
                                    .active(|button| button.opacity(0.86))
                                    .when(busy, |button| button.opacity(0.55))
                                    .child(if busy { "添加中…" } else { "添加" })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.submit_todo_compose(window, cx);
                                    })),
                            ),
                    ),
            );

        if !crate::ui::tab_strip::badge_motion_enabled() {
            return card.into_any_element();
        }
        card.with_animation(
            "todo-compose-card-in",
            crate::ui::motion::animation(std::time::Duration::from_millis(160))
                .with_easing(ease_out_quint()),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
    }

    /// The Pi | Claude choice, shared by the bulk bar and the detail panel.
    pub(crate) fn todo_agent_segment(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let current = self.todo_ui.index.agent;
        h_flex()
            .flex_shrink_0()
            .p(px(2.))
            .rounded(px(10.))
            .border_1()
            .border_color(colors.line_soft)
            .bg(colors.tray)
            .children(InboxAgent::ALL.into_iter().map(|agent| {
                let active = agent == current;
                h_flex()
                    .id(SharedString::from(format!("todo-agent-{}", agent.label())))
                    .h(px(22.))
                    .px(px(9.))
                    .rounded(px(7.))
                    .items_center()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(active, |s| s.bg(colors.chip).text_color(colors.text))
                    .when(!active, |s| s.text_color(colors.sub))
                    .child(agent.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.todo_set_agent(agent, cx)))
            }))
    }

    /// Floating portal dropdown menu (kind picker or composer project picker),
    /// rendered over the whole workbench so scroll containers never clip it.
    fn todo_portal_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = if let Some(menu) = self.todo_ui.menu.clone() {
            menu
        } else if self.todo_ui.compose_project_open && self.todo_compose_open {
            // Support direct test toggles of `compose_project_open`.
            TodoMenu {
                kind: TodoMenuKind::ComposeProject,
                position: point(px(120.), px(220.)),
            }
        } else {
            return None;
        };

        let colors = Colors::new(cx);
        let wb = self.todo_ui.workbench_bounds.get();
        let viewport = window.viewport_size();
        let (origin_x, origin_y, wb_w, wb_h) = match wb {
            Some(bounds) => (
                bounds.origin.x,
                bounds.origin.y,
                bounds.size.width,
                bounds.size.height,
            ),
            None => (px(0.), px(0.), viewport.width, viewport.height),
        };
        let local_x = (menu.position.x - origin_x).max(px(8.));
        let local_y = (menu.position.y - origin_y).max(px(8.));

        let (selector, menu_w, menu_h, rows): (&'static str, f32, f32, Vec<AnyElement>) =
            match &menu.kind {
                TodoMenuKind::TaskKind(task_id) => {
                    let current = self
                        .todo_ui
                        .task(task_id)
                        .and_then(|t| t.idea.kind)
                        .unwrap_or_default();
                    let ordered = [
                        IdeaKind::Feature,
                        IdeaKind::Enhance,
                        IdeaKind::Bug,
                        IdeaKind::Refactor,
                        IdeaKind::Docs,
                    ];
                    let rows = ordered
                        .into_iter()
                        .map(|kind| {
                            let active = kind == current;
                            let id = task_id.clone();
                            let ink = kind_ink(kind, cx);
                            h_flex()
                                .id(SharedString::from(format!("todo-kind-opt-{}", kind.key())))
                                .when(cfg!(test), move |d| {
                                    d.debug_selector(move || {
                                        format!("todo-kind-opt-{}", kind.key()).into()
                                    })
                                })
                                .h(px(28.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .cursor_pointer()
                                .role(Role::Button)
                                .aria_selected(active)
                                .when(active, |r| {
                                    r.bg(colors.chip)
                                        .text_color(colors.text)
                                        .font_weight(FontWeight::MEDIUM)
                                })
                                .when(!active, |r| {
                                    r.text_color(colors.sub)
                                        .hover(move |r| r.bg(colors.hover).text_color(colors.text))
                                })
                                .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(ink))
                                .child(div().flex_1().child(todo_kind_label(kind)))
                                .when(active, |r| {
                                    r.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(colors.blue),
                                    )
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.todo_ui.close_menu();
                                    this.todo_set_kind(id.clone(), kind, cx);
                                    cx.notify();
                                }))
                                .into_any_element()
                        })
                        .collect();
                    ("todo-kind-menu", 142., 5. * 29. + 10., rows)
                }
                TodoMenuKind::ComposeKind => {
                    let current = self.todo_compose_kind.unwrap_or_default();
                    let ordered = [
                        IdeaKind::Feature,
                        IdeaKind::Enhance,
                        IdeaKind::Bug,
                        IdeaKind::Refactor,
                        IdeaKind::Docs,
                    ];
                    let rows = ordered
                        .into_iter()
                        .map(|kind| {
                            let active = kind == current;
                            let ink = kind_ink(kind, cx);
                            h_flex()
                                .id(SharedString::from(format!(
                                    "todo-compose-kind-opt-{}",
                                    kind.key()
                                )))
                                .when(cfg!(test), move |d| {
                                    d.debug_selector(move || {
                                        format!("todo-compose-kind-opt-{}", kind.key()).into()
                                    })
                                })
                                .h(px(28.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .cursor_pointer()
                                .role(Role::Button)
                                .aria_selected(active)
                                .when(active, |r| {
                                    r.bg(colors.chip)
                                        .text_color(colors.text)
                                        .font_weight(FontWeight::MEDIUM)
                                })
                                .when(!active, |r| {
                                    r.text_color(colors.sub)
                                        .hover(move |r| r.bg(colors.hover).text_color(colors.text))
                                })
                                .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(ink))
                                .child(div().flex_1().child(todo_kind_label(kind)))
                                .when(active, |r| {
                                    r.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(colors.blue),
                                    )
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.todo_compose_kind = Some(kind);
                                    this.todo_compose_kind_manual = true;
                                    this.todo_ui.close_menu();
                                    let handle = if this.todo_compose_title.is_some() {
                                        this.todo_compose_title_input.read(cx).focus_handle(cx)
                                    } else {
                                        this.todo_compose.read(cx).focus_handle(cx)
                                    };
                                    window.focus(&handle, cx);
                                    cx.notify();
                                }))
                                .into_any_element()
                        })
                        .collect();
                    ("todo-kind-menu", 142., 5. * 29. + 10., rows)
                }
                TodoMenuKind::ComposeProject => {
                    let chosen = self.todo_ui.compose_project.clone();
                    let known = self.todo_known_projects(cx);
                    let count = (known.len() + 1).min(7) as f32;
                    let mut rows = Vec::with_capacity(known.len() + 1);
                    rows.push(self.todo_compose_project_row(
                        "不指定项目",
                        chosen.is_none(),
                        None,
                        colors,
                        cx,
                    ));
                    for project in known {
                        let active = chosen.as_ref() == Some(&project);
                        let name = project.0.clone();
                        rows.push(self.todo_compose_project_row(
                            &name,
                            active,
                            Some(project),
                            colors,
                            cx,
                        ));
                    }
                    ("todo-compose-project-menu", 220., count * 30. + 10., rows)
                }
            };

        let left = local_x.min((wb_w - px(menu_w + 12.)).max(px(8.)));
        let top = if local_y + px(menu_h + 18.) <= wb_h {
            local_y + px(14.)
        } else {
            (local_y - px(menu_h + 14.)).max(px(8.))
        };

        let card = v_flex()
            .id(selector)
            .when(cfg!(test), move |d| {
                d.debug_selector(move || selector.into())
            })
            .occlude()
            .absolute()
            .top(top)
            .left(left)
            .w(px(menu_w))
            .max_h(px(220.))
            .overflow_y_scroll()
            .p(px(4.))
            .gap(px(1.))
            .rounded(px(10.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.card)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows);

        Some(
            div()
                .id("todo-portal-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.todo_ui.close_menu();
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn todo_compose_project_row(
        &self,
        label: &str,
        active: bool,
        project: Option<(String, String)>,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: SharedString = format!(
            "todo-compose-project-{}",
            project
                .as_ref()
                .map(|p| p.0.clone())
                .unwrap_or_else(|| "none".into())
        )
        .into();
        h_flex()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .id(id.clone())
            .when(cfg!(test), move |row| {
                row.debug_selector(move || id.to_string())
            })
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .cursor_pointer()
            .role(Role::Button)
            .aria_selected(active)
            .when(active, |row| row.bg(colors.chip).text_color(colors.text))
            .when(!active, |row| {
                row.text_color(colors.sub)
                    .hover(move |row| row.bg(colors.hover).text_color(colors.text))
            })
            .when(!active && project.is_none(), |row| {
                row.text_color(colors.faint)
            })
            .child(div().flex_1().min_w_0().truncate().child(label.to_string()))
            .when(active, |row| {
                row.child(
                    Icon::new(IconName::Check)
                        .size(px(12.))
                        .text_color(colors.blue),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.todo_ui.compose_project = project.clone();
                this.todo_ui.close_menu();
                let handle = this.todo_compose.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn todo_overlays(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
                .border_color(colors.line_strong)
                .bg(colors.card)
                .shadow_lg()
                .text_size(px(12.))
        };
        let bar = (!ui.selected.is_empty()).then(|| {
            let agent = ui.index.agent;
            let (design_count, build_count) = (design.len(), build.len());
            float()
                .id("todo-bulk")
                .when(cfg!(test), |d| d.debug_selector(|| "todo-bulk".into()))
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
                    bar.child(pill("舍弃", false, cx).id("todo-bulk-discard").on_click(
                        cx.listener(move |this, _, _, cx| this.todo_discard(discard.clone(), cx)),
                    ))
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
        let portal = self.todo_portal_menu(window, cx);
        div().absolute().inset_0().children(portal).child(
            v_flex()
                .absolute()
                .bottom(px(22.))
                .left_0()
                .right_0()
                .items_center()
                .gap(px(8.))
                .children(toast)
                .children(bar),
        )
    }
}

/// The page margin on both sides of the Inbox header, widened to clear the
/// floating window chrome when the app draws its own title row.
fn header_padding(local: bool, sidebar_open: bool, fullscreen: bool, tiles: f32) -> (f32, f32) {
    const MARGIN: f32 = 24.;
    if !local {
        return (MARGIN, MARGIN);
    }
    let lead = MARGIN
        + if sidebar_open {
            0.
        } else {
            crate::ui::tab_strip::collapsed_chrome_w()
        };
    let tail = MARGIN + crate::ui::tab_strip::trailing_chrome_w(fullscreen, tiles);
    (lead, tail)
}

#[cfg(test)]
mod header_padding_tests {
    use super::*;

    const STRIP: f32 = 3.;

    #[test]
    fn plain_title_rows_keep_the_page_margin() {
        assert_eq!(header_padding(false, true, false, STRIP), (24., 24.));
        assert_eq!(header_padding(false, false, true, STRIP), (24., 24.));
    }

    #[test]
    fn floating_chrome_is_reserved_on_the_edge_it_occupies() {
        let chrome = crate::ui::tab_strip::trailing_chrome_w(false, STRIP);
        assert_eq!(
            header_padding(true, true, false, STRIP),
            (24., 24. + chrome)
        );
        let collapsed = crate::ui::tab_strip::collapsed_chrome_w();
        assert_eq!(
            header_padding(true, false, false, STRIP),
            (24. + collapsed, 24. + chrome)
        );
        assert_eq!(
            header_padding(true, false, true, STRIP).1,
            24. + crate::ui::tab_strip::trailing_chrome_w(true, STRIP)
        );
    }
}

#[cfg(test)]
#[cfg(target_os = "windows")]
mod header_layout_tests {
    use crate::core::config::Config;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::{px, size};

    #[gpui::test]
    fn header_controls_stop_short_of_the_floating_window_chrome(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();

        let chrome = vcx
            .debug_bounds("local-window-chrome")
            .expect("the window chrome floats over the open page");
        for selector in ["todo-view-toggle"] {
            let control = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"));
            assert!(
                control.right() <= chrome.left(),
                "{selector} runs under the window chrome: {control:?} vs {chrome:?}"
            );
        }

        app.update(&mut vcx, |app, cx| {
            app.sidebar_collapsed = true;
            cx.global_mut::<Config>().sidebar_collapsed = true;
            cx.notify();
        });
        vcx.run_until_parked();

        let expand = vcx
            .debug_bounds("sidebar-expand-button")
            .expect("the collapsed sidebar leaves leading chrome");
        let title = vcx
            .debug_bounds("todo-title")
            .expect("the page title is drawn");
        assert!(
            title.left() >= expand.right(),
            "the title runs under the leading chrome: {title:?} vs {expand:?}"
        );
        let filters = vcx
            .debug_bounds("todo-filters")
            .expect("the filters are drawn");
        assert_eq!(
            title.left() - filters.left(),
            px(146.5),
            "the title and filters no longer share the centered rail: {title:?} vs {filters:?}"
        );
        let chrome = vcx
            .debug_bounds("local-window-chrome")
            .expect("the trailing chrome stays put");
        let view = vcx
            .debug_bounds("todo-view-toggle")
            .expect("the layout toggle is drawn");
        assert!(
            view.right() <= chrome.left(),
            "the layout toggle runs under the window chrome: {view:?} vs {chrome:?}"
        );
    }

    #[gpui::test]
    fn header_controls_survive_the_narrowest_window(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(720.), px(520.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();

        let chrome = vcx
            .debug_bounds("local-window-chrome")
            .expect("the window chrome floats over the open page");
        for selector in ["todo-view-toggle"] {
            let control = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"));
            assert!(
                control.right() <= chrome.left() || control.top() >= chrome.bottom(),
                "{selector} runs under the window chrome at the minimum size: {control:?} vs {chrome:?}"
            );
        }
    }

    #[gpui::test]
    fn filters_intersect_project_kind_and_search(cx: &mut gpui::TestAppContext) {
        use crate::ui::ideas::{IdeaEntry, IdeaKind, IdeaStatus};
        use crate::ui::inbox_tasks::Stage;
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            let task = |id: &str, project: &str, kind, stage| crate::ui::inbox_tasks::Task {
                idea: IdeaEntry {
                    id: id.into(),
                    title: "修复布局".into(),
                    original: "修复布局".into(),
                    understanding: "修复布局".into(),
                    status: IdeaStatus::Pending,
                    kind: Some(kind),
                    priority: None,
                    created_at: 0,
                    project_path: None,
                    project_name: Some(project.into()),
                },
                stage,
                record: None,
                report: None,
                prd: None,
                updated_at: 0,
            };
            app.todo_ui.tasks = vec![
                task("a", "tty7", IdeaKind::Bug, Stage::Todo),
                task("b", "tty7", IdeaKind::Feature, Stage::Todo),
                task("c", "other", IdeaKind::Bug, Stage::Todo),
                task("d", "tty7", IdeaKind::Bug, Stage::Done),
            ];
            app.todo_project = Some("tty7".into());
            app.todo_ui.filter_kind = Some(IdeaKind::Bug);
            assert_eq!(
                app.todo_visible(cx)
                    .iter()
                    .map(|task| task.id())
                    .collect::<Vec<_>>(),
                vec!["a", "d"]
            );
            app.todo_search
                .update(cx, |input, cx| input.set_value("missing", window, cx));
            assert!(app.todo_visible(cx).is_empty());
            app.todo_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            app.todo_project = None;
            app.todo_ui.filter_kind = None;
            assert_eq!(app.todo_visible(cx).len(), 4);
        });
    }

    #[gpui::test]
    fn polishing_an_empty_draft_asks_for_words(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.begin_todo_compose(window, cx);
            app.polish_todo_compose(cx);
        });

        app.read_with(&vcx, |app, _| {
            assert_eq!(
                app.todo_compose_error.as_deref(),
                Some("先写点内容，再优化")
            );
            assert!(!app.todo_compose_polishing);
            assert!(app.todo_compose_polish_cancel.is_none());
        });
    }

    #[gpui::test]
    fn closing_the_composer_cancels_a_polish_in_flight(cx: &mut gpui::TestAppContext) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let cancel = Arc::new(AtomicBool::new(false));
        app.update_in(&mut vcx, |app, window, cx| {
            app.begin_todo_compose(window, cx);
            app.todo_compose_polishing = true;
            app.todo_compose_polish_cancel = Some(cancel.clone());
        });
        let generation = app.read_with(&vcx, |app, _| app.todo_compose_polish_gen);

        app.update_in(&mut vcx, |app, window, cx| {
            app.cancel_todo_compose(window, cx)
        });

        assert!(cancel.load(Ordering::Relaxed), "the helper is told to stop");
        app.read_with(&vcx, |app, _| {
            assert!(!app.todo_compose_polishing);
            assert_eq!(app.todo_compose_polish_gen, generation.wrapping_add(1));
            assert!(app.todo_compose_polish_cancel.is_none());
        });
    }

    /// The inline composer sits inside the pending column/group, carries the
    /// project dropdown, editable kind dropdown, 优化, and 添加 — and once
    /// polished displays both the editable title and the user's original body.
    #[gpui::test]
    fn inline_composer_shows_kind_picker_and_polished_title_above_body(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::Modifiers;
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
            app.todo_compose.update(cx, |input, cx| {
                input.set_value("把侧栏间距统一", window, cx)
            });
            app.todo_compose_title_input
                .update(cx, |input, cx| input.set_value("统一侧栏间距", window, cx));
            app.todo_compose_title = Some("统一侧栏间距".into());
        });
        vcx.run_until_parked();

        let title = vcx
            .debug_bounds("todo-compose-title")
            .expect("optimized title renders above original body");
        let body = vcx
            .debug_bounds("todo-compose-input")
            .expect("original body stays visible underneath");
        assert!(
            title.origin.y < body.origin.y,
            "title sits above original body: {title:?} vs {body:?}"
        );

        let kind_btn = vcx
            .debug_bounds("todo-compose-kind")
            .expect("kind dropdown pill is drawn in footer");
        let polish = vcx
            .debug_bounds("todo-compose-polish")
            .expect("优化 is drawn beside 添加");
        let add = vcx
            .debug_bounds("todo-compose-submit")
            .expect("添加 is drawn");
        assert!(kind_btn.right() <= polish.left());
        assert!(polish.right() <= add.left());

        // Clicking the kind dropdown opens the floating portal menu.
        vcx.simulate_click(kind_btn.center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("todo-kind-menu").is_some(),
            "clicking kind pill opens the kind dropdown"
        );
        // Picking Bug sets manual kind and closes the menu.
        let bug_opt = vcx
            .debug_bounds("todo-compose-kind-opt-bug")
            .expect("Bug option is drawn");
        vcx.simulate_click(bug_opt.center(), Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.todo_compose_kind, Some(crate::ui::ideas::IdeaKind::Bug));
            assert!(app.todo_compose_kind_manual);
        });
        assert!(vcx.debug_bounds("todo-kind-menu").is_none());
    }

    #[gpui::test]
    fn a_single_click_opens_the_project_list(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
        });
        vcx.run_until_parked();
        let picker = vcx
            .debug_bounds("todo-compose-project")
            .expect("the picker is drawn");
        vcx.simulate_click(picker.center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("todo-compose-project-menu").is_some(),
            "a click opens the project dropdown"
        );
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("todo-compose-project-menu").is_none(),
            "Escape dismisses the dropdown without closing the composer"
        );
        assert!(vcx.debug_bounds("todo-composer").is_some());
    }

    #[gpui::test]
    fn polish_stays_out_of_the_collapsed_composer(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();

        assert!(vcx.debug_bounds("todo-compose-add").is_some());
        assert!(vcx.debug_bounds("todo-compose-polish").is_none());
        assert!(vcx.debug_bounds("todo-compose-submit").is_none());
    }
}
