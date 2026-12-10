//! Inbox chrome: header, project rail, composer, and the floating bulk bar
//! and toast.

use gpui::{
    AnimationExt as _, AnyElement, BoxShadow, Context, Focusable as _, FontWeight, Hsla,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Role, SharedString, Styled,
    Transformation, Window, div, ease_out_quint, percentage, point, prelude::*, px,
};
use gpui_component::{
    Icon, IconName, Sizable as _, h_flex, input::Input, tooltip::Tooltip, v_flex,
};

use crate::ui::{
    app::Tty7App,
    ideas::IdeaKind,
    inbox_tasks::{InboxAgent, Phase, Stage, ViewMode},
    todo::{Colors, kind_ink, pill},
    todo_state::StatusFilter,
};

impl Tty7App {
    pub(crate) fn todo_header(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Colors::new(cx);
        let view = self.todo_ui.index.view;
        // In local-chrome mode the window's own actions float over the top of
        // this page: the trailing cluster always, the leading one while the
        // sidebar is collapsed. The header is the first row, so it must stop
        // short of them the way the document headers do —
        // `DocumentChrome::header_padding` is the same reservation, and this
        // page keeps its own margins around it.
        let local = self.local_window_chrome(cx);
        let (lead, tail) = header_padding(
            local,
            self.sidebar_open(cx),
            window.is_fullscreen(),
            crate::ui::tab_strip::chrome_tiles(cx),
        );
        // With no title-bar row above, dragging the header moves the window.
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
                    .size(px(28.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(active, |button| {
                        button
                            .bg(colors.column)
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
        h_flex()
            .id("todo-header")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-header".into()))
            .flex_shrink_0()
            .items_center()
            .flex_wrap()
            .gap(px(24.))
            .pt(px(30.))
            .pl(px((lead - 24.).max(0.)))
            .pr(px((tail - 24. + 8.).max(0.)))
            .pb(px(18.))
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
                                    .child(div().size(px(6.)).rounded_full().bg(colors.blue))
                                    .child(format!(
                                        "{} 进行中",
                                        self.todo_ui
                                            .tasks
                                            .iter()
                                            .filter(|task| { StatusFilter::Running.matches(task) })
                                            .count()
                                    )),
                            )
                            .child(format!(
                                "{} 待办",
                                self.todo_ui
                                    .tasks
                                    .iter()
                                    .filter(|task| { StatusFilter::Pending.matches(task) })
                                    .count()
                            ))
                            .child(format!(
                                "{} 已暂停",
                                self.todo_ui
                                    .tasks
                                    .iter()
                                    .filter(|task| { StatusFilter::Paused.matches(task) })
                                    .count()
                            ))
                            .child(format!(
                                "{} 已关闭",
                                self.todo_ui
                                    .tasks
                                    .iter()
                                    .filter(|task| { StatusFilter::Closed.matches(task) })
                                    .count()
                            )),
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
                            .h(px(34.))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .px(px(11.))
                            .rounded(px(9.))
                            .bg(colors.chip)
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
                            .bg(colors.chip)
                            .child(layout("列表", "icons/list-flat.svg", ViewMode::List, cx))
                            .child(layout("看板", "icons/todo-board.svg", ViewMode::Board, cx)),
                    ),
            )
    }

    /// Two groups of quiet chips: the project and the type. The common values
    /// show first; the rest wait behind 更多.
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
                    s.bg(colors.column)
                        .text_color(colors.text)
                        .border_1()
                        .border_color(colors.line)
                })
                .when(!active, |s| {
                    s.text_color(colors.sub)
                        .hover(move |s| s.bg(colors.card).text_color(colors.text))
                })
                .active(|s| s.opacity(0.86))
                .when_some(dot, |s, ink| {
                    s.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(ink))
                })
                .child(label)
        };
        let group = |label: &'static str| {
            h_flex().min_w_0().items_center().gap(px(2.)).child(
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
        let more_projects = projects.len() > 2;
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
                        project_expanded || *i < 2 || self.todo_project.as_ref() == Some(name)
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
        let expanded = self.todo_ui.kind_filter_expanded;
        let selected = self.todo_ui.filter_kind;
        let mut ranked_kinds = IdeaKind::ALL.to_vec();
        ranked_kinds.sort_by_key(|kind| {
            std::cmp::Reverse(
                self.todo_ui
                    .tasks
                    .iter()
                    .filter(|task| task.idea.kind == Some(*kind))
                    .count(),
            )
        });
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
            .children(
                ranked_kinds
                    .into_iter()
                    .enumerate()
                    .filter(|(i, kind)| expanded || *i < 3 || selected == Some(*kind))
                    .map(|(_, kind)| {
                        let chosen = selected == Some(kind);
                        chip(
                            format!("todo-kind-{}", kind.key()),
                            kind.label().into(),
                            chosen,
                            Some(kind_ink(kind, cx)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.todo_ui.filter_kind = (!chosen).then_some(kind);
                            this.todo_ui.kind_filter_expanded = false;
                            cx.notify();
                        }))
                    })
                    .collect::<Vec<_>>(),
            )
            .child(
                chip(
                    "todo-kind-more".into(),
                    if expanded { "收起" } else { "更多" }.into(),
                    false,
                    None,
                )
                .text_color(colors.faint)
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size(px(11.)),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.todo_ui.kind_filter_expanded = !this.todo_ui.kind_filter_expanded;
                    cx.notify();
                })),
            );
        h_flex()
            .id("todo-filters")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-filters".into()))
            .flex_shrink_0()
            .min_w_0()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .mb(px(20.))
            .child(project_group.mr(px(14.)))
            .child(kind_group)
    }

    /// The draft: the project it is filed under on the first line, the note
    /// under it, and 优化 / 添加 at the bottom right. Enter files the draft;
    /// Shift+Enter makes a new line. The type is not a choice — 优化 reads it
    /// out of the note.
    pub(crate) fn todo_composer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Colors::new(cx);
        let open = self.todo_compose_open;
        let focused = open
            && self
                .todo_compose
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
        v_flex()
            .id("todo-composer")
            .when(cfg!(test), |d| d.debug_selector(|| "todo-composer".into()))
            .flex_shrink_0()
            .relative()
            .mb(px(16.))
            .px(px(0.))
            .pt(px(10.))
            .pb(px(9.))
            .rounded(px(14.))
            .border_1()
            .border_color(if focused {
                colors.line_strong
            } else {
                colors.line
            })
            .when(focused, |composer| {
                composer.shadow(vec![BoxShadow {
                    color: colors.blue.opacity(0.09),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(3.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            })
            .bg(colors.column)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.todo_ui.compose_project_open {
                        this.todo_ui.compose_project_open = false;
                        cx.notify();
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && this.todo_ui.compose_project_open {
                    this.todo_ui.compose_project_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.todo_compose_open {
                    this.begin_todo_compose(window, cx);
                }
            }))
            .when(!open, |composer| {
                composer.child(
                    h_flex()
                        .id("todo-compose-collapsed")
                        .w_full()
                        .h(px(38.))
                        .px(px(8.))
                        .rounded(px(8.))
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .text_color(colors.faint)
                        .hover(move |row| row.bg(colors.hover))
                        .child(Icon::new(IconName::Plus).size(px(13.)))
                        .child("记下想法…"),
                )
            })
            .when(open, |composer| {
                composer
                    .child(
                        h_flex()
                            .id("todo-compose-project-line")
                            .w_full()
                            .min_h(px(26.))
                            .items_center()
                            .child(self.todo_compose_project_trigger(cx)),
                    )
                    .child(self.todo_compose_editor(cx))
                    .when_some(self.todo_compose_error.clone(), |composer, error| {
                        composer.child(
                            div()
                                .px(px(2.))
                                .pt(px(2.))
                                .text_size(px(11.5))
                                .text_color(colors.red)
                                .child(error),
                        )
                    })
            })
            // Painted last so it floats over the draft; it takes no space.
            .when(open && self.todo_ui.compose_project_open, |composer| {
                composer.child(self.todo_compose_project_menu(cx))
            })
    }

    /// The current project, pinned above the draft. Clicking it unfolds the
    /// list of projects over the field.
    fn todo_compose_project_trigger(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let chosen = self.todo_ui.compose_project.as_ref().map(|p| p.0.clone());
        let label = chosen.clone().unwrap_or_else(|| "选择项目".to_string());
        let expanded = self.todo_ui.compose_project_open;
        h_flex()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.todo_ui.compose_project_open = !this.todo_ui.compose_project_open;
                    cx.notify();
                }),
            )
            .id("todo-compose-project")
            .when(cfg!(test), |trigger| {
                trigger.debug_selector(|| "todo-compose-project".into())
            })
            .h(px(26.))
            .pl(px(6.))
            .pr(px(8.))
            .gap(px(6.))
            .rounded(px(7.))
            .items_center()
            .flex_shrink_0()
            .max_w(px(260.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .role(Role::Button)
            .aria_label("项目")
            .aria_expanded(expanded)
            .when(chosen.is_some(), |tag| tag.text_color(colors.text))
            .when(chosen.is_none(), |tag| tag.text_color(colors.sub))
            .hover(move |tag| tag.bg(colors.hover).text_color(colors.text))
            .child(
                Icon::empty()
                    .path("icons/folder.svg")
                    .size(px(14.))
                    .text_color(colors.sub),
            )
            .child(div().min_w_0().truncate().child(label))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(11.))
                    .text_color(colors.faint)
                    .when(expanded, |chev| {
                        chev.transform(Transformation::rotate(percentage(0.5)))
                    }),
            )
    }

    /// The projects to file under, floating over the draft under the badge.
    fn todo_compose_project_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        let chosen = self.todo_ui.compose_project.clone();
        rows.push(self.todo_compose_project_row("不指定项目", chosen.is_none(), None, colors, cx));
        for project in self.todo_known_projects(cx) {
            let active = chosen.as_ref() == Some(&project);
            let name = project.0.clone();
            rows.push(self.todo_compose_project_row(&name, active, Some(project), colors, cx));
        }
        let menu = v_flex()
            .id("todo-compose-project-menu")
            .when(cfg!(test), |menu| {
                menu.debug_selector(|| "todo-compose-project-menu".into())
            })
            .absolute()
            .top(px(38.))
            .left(px(10.))
            .w(px(232.))
            .max_h(px(220.))
            .overflow_y_scroll()
            .p(px(4.))
            .gap(px(1.))
            .rounded(px(10.))
            .border_1()
            .border_color(colors.line)
            .bg(colors.card)
            .shadow_lg()
            .children(rows);
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return menu.into_any_element();
        }
        menu.with_animation(
            "todo-compose-project-menu-in",
            crate::ui::motion::animation(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()),
            |menu, delta| menu.opacity(delta).top(px(38. - 4. * (1. - delta))),
        )
        .into_any_element()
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
            .h(px(30.))
            .px(px(8.))
            .rounded(px(6.))
            .items_center()
            .gap(px(8.))
            .text_size(px(12.5))
            .cursor_pointer()
            .role(Role::Button)
            .aria_selected(active)
            .when(active, |row| row.bg(colors.hover).text_color(colors.text))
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
                        .size(px(13.))
                        .text_color(colors.blue),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.todo_ui.compose_project = project.clone();
                this.todo_ui.compose_project_open = false;
                let handle = this.todo_compose.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// The draft itself, and under it 优化 and 添加.
    fn todo_compose_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::new(cx);
        let busy = self.todo_compose_busy;
        let polishing = self.todo_compose_polishing;
        let editor = v_flex()
            .id("todo-compose-box")
            .when(cfg!(test), |box_| {
                box_.debug_selector(|| "todo-compose-box".into())
            })
            .w_full()
            .min_w_0()
            .gap(px(4.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .mt(px(2.))
                    .when(cfg!(test), |d| {
                        d.debug_selector(|| "todo-compose-input".into())
                    })
                    .child(
                        Input::new(&self.todo_compose)
                            .appearance(false)
                            .xsmall()
                            .h(px(72.)),
                    ),
            )
            .child(
                h_flex()
                    .id("todo-compose-actions")
                    .when(cfg!(test), |row| {
                        row.debug_selector(|| "todo-compose-actions".into())
                    })
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .mt(px(6.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(colors.line_soft)
                    .child(
                        // A quiet action: rewrite the draft, then let the user
                        // read the answer before pressing 添加.
                        div()
                            .id("todo-compose-polish")
                            .role(Role::Button)
                            .aria_label(if polishing { "正在优化" } else { "优化" })
                            .when(cfg!(test), |d| {
                                d.debug_selector(|| "todo-compose-polish".into())
                            })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded(px(8.))
                            .text_color(colors.sub)
                            .cursor_pointer()
                            .hover(move |button| button.bg(colors.hover).text_color(colors.text))
                            .active(move |button| button.bg(colors.card).text_color(colors.text))
                            .tooltip(move |window, cx| {
                                Tooltip::new(if polishing {
                                    "正在优化…"
                                } else {
                                    "优化"
                                })
                                .build(window, cx)
                            })
                            .when(busy || polishing, |button| button.opacity(0.55))
                            .child(
                                div()
                                    .size(px(15.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(polishing && crate::ui::motion::enabled(), |slot| {
                                        slot.child(
                                            Icon::new(IconName::LoaderCircle)
                                                .size(px(15.))
                                                .with_animation(
                                                    "todo-compose-polish-spin",
                                                    crate::ui::motion::animation(
                                                        std::time::Duration::from_millis(900),
                                                    )
                                                    .repeat(),
                                                    |icon, delta| {
                                                        icon.transform(Transformation::rotate(
                                                            percentage(delta),
                                                        ))
                                                    },
                                                ),
                                        )
                                    })
                                    .when(polishing && !crate::ui::motion::enabled(), |slot| {
                                        slot.child(Icon::new(IconName::LoaderCircle).size(px(15.)))
                                    })
                                    .when(!polishing, |slot| {
                                        slot.child(
                                            Icon::empty().path("icons/sparkle.svg").size(px(15.)),
                                        )
                                    }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.polish_todo_compose(cx)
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
                            .h(px(28.))
                            .px(px(13.))
                            .rounded(px(8.))
                            .items_center()
                            .justify_center()
                            .bg(colors.text)
                            .text_size(px(12.5))
                            .font_weight(FontWeight(600.))
                            .text_color(colors.board)
                            .cursor_pointer()
                            .hover(|button| button.opacity(0.9))
                            .active(|button| button.opacity(0.86))
                            .when(busy, |button| button.opacity(0.55))
                            .child(if busy { "添加中…" } else { "添加" })
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_todo_compose(window, cx)
                            })),
                    ),
            );
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return editor.into_any_element();
        }
        // The draft rises into place under the project it is filed under.
        editor
            .with_animation(
                "todo-compose-editor-in",
                crate::ui::motion::animation(std::time::Duration::from_millis(140)).with_easing(ease_out_quint()),
                |editor, delta| editor.opacity(delta),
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

    /// The tile count the strip layout reserves; the rail layout reserves one.
    const STRIP: f32 = 3.;

    #[test]
    fn plain_title_rows_keep_the_page_margin() {
        assert_eq!(header_padding(false, true, false, STRIP), (24., 24.));
        assert_eq!(header_padding(false, false, true, STRIP), (24., 24.));
    }

    #[test]
    fn floating_chrome_is_reserved_on_the_edge_it_occupies() {
        let chrome = crate::ui::tab_strip::trailing_chrome_w(false, STRIP);
        // Sidebar open: only the trailing cluster floats over this page.
        assert_eq!(
            header_padding(true, true, false, STRIP),
            (24., 24. + chrome)
        );
        // Collapsed: the leading cluster joins it, and fullscreen drops the
        // OS window buttons from the trailing width.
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

    /// The Inbox page draws in the terminal column with no title-bar row
    /// above it, so its header shares the top strip with the floating window
    /// chrome. Every control there must stop short of the chrome — and of the
    /// leading cluster once the sidebar is collapsed — instead of sliding
    /// underneath.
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

    /// The reservation must also hold at the smallest window the app allows.
    /// The header now sits inside a 24px centered rail, so the floating window
    /// chrome only has to clear the rail's own right margin.
    #[gpui::test]
    fn header_controls_survive_the_narrowest_window(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        // `ui::windows`' minimum window size, with the default-wide sidebar.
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
                control.right() <= chrome.left(),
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

    /// 优化 with nothing to read asks for words instead of starting a model
    /// call, and leaves no spinner behind.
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

    /// Closing the composer abandons the request, not just its answer: the
    /// child is told to stop and a later result can never reach a new draft.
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
            assert!(
                app.todo_compose_polish_cancel.is_none(),
                "the finished request lets go of its token"
            );
        });
    }

    /// The composer carries two trailing actions, not one: a quiet icon that
    /// rewrites the draft, then the primary 添加. They share the row, in that
    /// order, and the icon stays square.
    #[gpui::test]
    fn polish_sits_beside_add_once_the_composer_is_open(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
        });
        vcx.run_until_parked();

        let polish = vcx
            .debug_bounds("todo-compose-polish")
            .expect("优化 is drawn beside 添加");
        let add = vcx
            .debug_bounds("todo-compose-submit")
            .expect("添加 is drawn");
        assert!(
            polish.right() <= add.left(),
            "优化 overlaps 添加: {polish:?} vs {add:?}"
        );
        assert!(
            (polish.size.width - polish.size.height).abs() < px(0.5),
            "优化 is not square: {polish:?}"
        );
    }

    /// 优化 rewrites the text in the input it was typed into. There is no
    /// second line, no review block and no undo: the answer is the draft now,
    /// cursor in place, ready to be typed over.
    #[gpui::test]
    fn the_rewrite_lands_in_the_same_line(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
            app.todo_compose.update(cx, |input, cx| {
                input.set_value("把侧栏间距统一", window, cx)
            });
            app.todo_compose_title = Some("统一侧栏间距".into());
        });
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("todo-compose-polish").is_some(),
            "the input line stays where it was"
        );
        assert!(
            vcx.debug_bounds("todo-compose-submit").is_some(),
            "添加 stays on the same line"
        );
        assert!(
            vcx.debug_bounds("todo-compose-title").is_none(),
            "the name never becomes a second line"
        );
        assert!(
            vcx.debug_bounds("todo-compose-review").is_none(),
            "there is no review block to step out of"
        );
        // The name still reaches the idea's row.
        app.read_with(&vcx, |app, cx| {
            assert_eq!(app.todo_compose_title.as_deref(), Some("统一侧栏间距"));
            assert_eq!(app.todo_compose.read(cx).value(), "把侧栏间距统一");
        });
    }

    /// The type is read from the note, never picked, and so is the priority:
    /// the composer offers one project, above the draft, and nothing else.
    #[gpui::test]
    fn the_composer_asks_for_a_project_not_a_type(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
        });
        vcx.run_until_parked();
        let picker = vcx
            .debug_bounds("todo-compose-project")
            .expect("the project picker sits above the draft");
        assert!(
            vcx.debug_bounds("todo-compose-project-menu").is_none(),
            "the list waits for a click"
        );
        assert!(
            vcx.debug_bounds("todo-compose-kind-Feature").is_none(),
            "the kind is Pi's answer, not a chip"
        );
        assert!(
            vcx.debug_bounds("todo-compose-chips").is_none(),
            "priority is no longer a choice"
        );
        let actions = vcx
            .debug_bounds("todo-compose-actions")
            .expect("the action row is drawn");
        let polish = vcx
            .debug_bounds("todo-compose-polish")
            .expect("the draft is open");
        assert!(
            picker.origin.y < polish.origin.y,
            "the project line sits above the draft, not beside it"
        );
        assert!(
            actions.origin.y <= polish.origin.y
                && polish.origin.y + polish.size.height
                    <= actions.origin.y + actions.size.height + px(0.5),
            "优化 sits inside the footer row"
        );
        let composer = vcx
            .debug_bounds("todo-composer")
            .expect("the composer is one rounded surface");
        assert!(
            picker.left() >= composer.left() && picker.right() <= composer.right(),
            "the picker is inside the composer"
        );

        // The list floats over the draft: the actions stay drawn underneath.
        app.update_in(&mut vcx, |app, _, cx| {
            app.todo_ui.compose_project_open = true;
            cx.notify();
        });
        vcx.run_until_parked();
        let menu = vcx
            .debug_bounds("todo-compose-project-menu")
            .expect("the list unfolds under the picker");
        assert!(
            (menu.size.width - px(232.)).abs() < px(0.5),
            "the floating list keeps its width: {menu:?}"
        );
        assert!(
            menu.origin.y > picker.origin.y,
            "the list opens below the picker"
        );
        assert!(
            vcx.debug_bounds("todo-compose-polish").is_some(),
            "the list floats over the draft instead of pushing the actions away"
        );
        // Escape closes just the list, not the composer around it.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("todo-compose-project-menu").is_none(),
            "Escape closes the project list"
        );
        assert!(
            vcx.debug_bounds("todo-compose-polish").is_some(),
            "the draft is still open after dismissing the list"
        );
    }

    /// Clicking the project badge opens the list once, and it stays open
    /// after the mouse is released.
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
            "a click opens the list and it stays open after mouse-up"
        );
    }

    /// Focusing the draft by clicking it never shifts the composer: the
    /// picker and actions stay put. The composer extends to the input, so a
    /// focused border and shadow change only paint — not layout.
    #[gpui::test]
    fn clicking_the_input_keeps_its_height(cx: &mut gpui::TestAppContext) {
        use gpui::{Focusable as _, Modifiers};
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            app.begin_todo_compose(window, cx);
        });
        vcx.run_until_parked();
        let opened = vcx
            .debug_bounds("todo-compose-input")
            .expect("the draft is open");
        vcx.simulate_click(
            opened.origin + gpui::point(px(30.), px(20.)),
            Modifiers::none(),
        );
        vcx.run_until_parked();
        let focused = vcx
            .debug_bounds("todo-compose-input")
            .expect("the draft is still open");
        assert_eq!(
            (opened.origin.y, opened.size.height),
            (focused.origin.y, focused.size.height),
            "focusing the draft moves or resizes it: {opened:?} -> {focused:?}"
        );
        let focused_now = vcx.update(|window, cx| {
            app.read_with(cx, |app, cx| {
                app.todo_compose
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            })
        });
        assert!(focused_now, "the click lands in the draft");
    }

    /// A closed composer offers one way in — the plus. 优化 only appears once
    /// there is a draft to act on.
    #[gpui::test]
    fn polish_stays_out_of_the_collapsed_composer(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.simulate_resize(size(px(1200.), px(800.)));
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("todo-compose-polish").is_none(),
            "优化 is hidden until the composer opens"
        );
        assert!(
            vcx.debug_bounds("todo-compose-submit").is_none(),
            "添加 is hidden until the composer opens"
        );
    }
}
