//! Native Inbox board over Emma's user-level idea store.
//!
//! The board mirrors `~/.emma/ideas`; the one write is a new pending idea from
//! the inline composer, which goes through [`crate::ui::ideas::create_idea`] and
//! takes Emma's own store lock. The anatomy follows the demo — header, filter
//! pills, three-tier columns and cards — using the demo surface palette in the
//! active light/dark appearance.

use gpui::{
    App, BoxShadow, Context, Div, Focusable as _, FontWeight, Hsla, IntoElement, KeyDownEvent,
    ParentElement, SharedString, Styled, Window, div, point, prelude::*, px,
};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, input::Input, v_flex,
};

use crate::ui::{
    app::Tty7App,
    ideas::{IdeaEntry, IdeaKind, IdeaPriority, IdeaStatus},
};

#[derive(Clone, Copy)]
struct Colors {
    board: Hsla,
    column: Hsla,
    card: Hsla,
    hover: Hsla,
    chip: Hsla,
    line: Hsla,
    text: Hsla,
    sub: Hsla,
}

impl Colors {
    fn new(cx: &App) -> Self {
        let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
        let color =
            |dark_value, light_value| gpui::rgb(if dark { dark_value } else { light_value }).into();
        Self {
            board: color(0x17181c, 0xf6f6f8),
            column: color(0x1e1f24, 0xececf0),
            card: color(0x26272d, 0xffffff),
            hover: color(0x2b2c33, 0xfcfcfd),
            chip: color(0x31323a, 0xf0f0f3),
            line: color(0x2a2b31, 0xe0e0e6),
            text: color(0xececf0, 0x1c1c21),
            sub: color(0xa3a4ad, 0x6a6a74),
        }
    }
}

/// Four columns, the closed one holding both statuses that left the runway.
const COLUMNS: [(&str, &str, &str); 4] = [
    (
        "待办",
        "没有待办",
        "点右上角「新建」记下第一件事；它会先以 pending idea 落进 Emma 的 idea store。",
    ),
    (
        "进行中",
        "没有进行中的任务",
        "待办交给 pi 之后，会在这里显示进度。",
    ),
    (
        "已暂停",
        "没有暂停的任务",
        "暂停 = Emma stash：pi 写好 handoff 后现场被暂存，可以随时继续。",
    ),
    (
        "已关闭",
        "还没有关闭的任务",
        "Emma 会话 completed / released 后进入这里，已废弃的 idea 也收在这列。",
    ),
];

impl Tty7App {
    pub(crate) fn open_todo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_active_pane(window, cx);
        self.todo_open = true;
        self.todo_focus.focus(window, cx);
        self.refresh_recent_ideas(cx);
        cx.notify();
    }

    /// Opens the new-item composer in the Pending column and puts the cursor
    /// in it. Reopening keeps whatever was already typed, so a draft survives
    /// a glance back at the terminal.
    pub(crate) fn begin_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.todo_compose_open = true;
        self.todo_compose_error = None;
        let handle = self.todo_compose.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn cancel_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.todo_compose_open = false;
        self.todo_compose_error = None;
        self.todo_compose_kind = None;
        self.todo_compose_priority = None;
        self.todo_compose
            .update(cx, |state, cx| state.set_value("", window, cx));
        window.focus(&self.todo_focus, cx);
        cx.notify();
    }

    /// Writes the composer's text as a pending Emma idea and refreshes the
    /// board. The write is dispatched to the background executor: the idea
    /// store takes a lock and touches the disk, neither of which belongs on
    /// the render thread.
    pub(crate) fn submit_todo_compose(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_compose_busy {
            return;
        }
        let original = self.todo_compose.read(cx).value().trim().to_string();
        if original.is_empty() {
            self.todo_compose_error = Some("先写点内容，再添加".into());
            cx.notify();
            return;
        }
        let project = self.recent_workspace_key(cx).map(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            (name, path.display().to_string())
        });
        let kind = self.todo_compose_kind;
        let priority = self.todo_compose_priority;
        self.todo_compose_busy = true;
        self.todo_compose_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let project = project
                        .as_ref()
                        .map(|(name, path)| (name.as_str(), path.as_str()));
                    crate::ui::ideas::create_idea(&original, &original, kind, priority, project)
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.todo_compose_busy = false;
                match result {
                    Ok(_) => {
                        app.todo_compose_open = false;
                        app.todo_compose_kind = None;
                        app.todo_compose_priority = None;
                        app.todo_compose
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        // Make sure the new card is actually on screen: a
                        // filter or a search left over from before the create
                        // would hide the thing the user just added.
                        app.todo_project = None;
                        app.todo_kind = None;
                        app.todo_search
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        // The input is about to leave the tree; hand focus
                        // back to the board so Escape and the next click do
                        // not land on a detached element.
                        window.focus(&app.todo_focus, cx);
                        app.refresh_recent_ideas(cx);
                        cx.notify();
                    }
                    Err(error) => {
                        app.todo_compose_error = Some(error.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_todo(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = unix_now();
        let visible = self.todo_visible(cx);
        v_flex()
            .id("todo-workbench")
            .track_focus(&self.todo_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && this.todo_compose_open {
                    cx.stop_propagation();
                    this.cancel_todo_compose(window, cx);
                }
            }))
            .font_family(crate::ui::theme::stock_ui_font(cx))
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(Colors::new(cx).board)
            .text_color(Colors::new(cx).text)
            .child(self.todo_header(cx))
            .child(
                h_flex()
                    .id("todo-board")
                    .flex_1()
                    .min_h_0()
                    .gap(px(12.))
                    .px(px(24.))
                    .pb(px(24.))
                    .overflow_x_scroll()
                    .children(COLUMNS.iter().enumerate().map(
                        |(index, (label, empty_title, empty_body))| {
                            let ideas: Vec<&IdeaEntry> = visible
                                .iter()
                                .copied()
                                .filter(|idea| match index {
                                    0 => idea.status == IdeaStatus::Pending,
                                    1 => idea.status == IdeaStatus::Running,
                                    2 => idea.status == IdeaStatus::Paused,
                                    _ => matches!(
                                        idea.status,
                                        IdeaStatus::Implemented | IdeaStatus::Discarded
                                    ),
                                })
                                .collect();
                            // Owned, not a borrowed `impl IntoElement`: the
                            // column captures `self`, and an `FnMut` closure
                            // cannot hand a reference to its captures back out.
                            self.todo_column(index, label, empty_title, empty_body, ideas, now, cx)
                                .into_any_element()
                        },
                    )),
            )
    }

    fn todo_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_shrink_0()
            .gap(px(16.))
            .pt(px(20.))
            .px(px(24.))
            .pb(px(12.))
            .child(
                h_flex()
                    .items_end()
                    .gap(px(12.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight(650.))
                                    .child("Inbox"),
                            )
                            .child(self.todo_summary(cx)),
                    )
                    .child(self.todo_search_field(cx))
                    .child(self.todo_new_button(cx)),
            )
            .child(self.todo_filters(cx))
    }

    fn todo_new_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = crate::ui::presets::surface_is_dark(Colors::new(cx).board);
        let (fill, ink) = if dark {
            (0xe8e9eeu32, 0x17181cu32)
        } else {
            (0x1c1c21u32, 0xf7f7f9u32)
        };
        h_flex()
            .id("todo-new")
            .flex_shrink_0()
            .h(px(32.))
            .px(px(13.))
            .gap(px(6.))
            .rounded(px(16.))
            .items_center()
            .bg(gpui::rgb(fill))
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(gpui::rgb(ink))
            .cursor_pointer()
            .hover(|button| button.opacity(0.88))
            .child(
                Icon::new(IconName::Plus)
                    .size(px(13.))
                    .text_color(gpui::rgb(ink)),
            )
            .child("新建")
            .on_click(cx.listener(|this, _, window, cx| this.begin_todo_compose(window, cx)))
    }

    fn todo_summary(&self, cx: &App) -> impl IntoElement {
        let count = |status: IdeaStatus| {
            self.todo_ideas
                .iter()
                .filter(|idea| idea.status == status)
                .count()
        };
        let muted = Colors::new(cx).sub;
        let blue = kind_ink(IdeaKind::Feature, cx);
        let dot = |ink: Hsla| div().flex_shrink_0().size(px(7.)).rounded_full().bg(ink);
        h_flex()
            .items_center()
            .gap(px(12.))
            .text_size(px(12.))
            .text_color(muted)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(dot(blue))
                    .child(format!("{} 进行中", count(IdeaStatus::Running))),
            )
            .child(format!("{} 待办", count(IdeaStatus::Pending)))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(format!("{} 已暂停", count(IdeaStatus::Paused))),
            )
    }

    fn todo_search_field(&self, cx: &App) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .h(px(32.))
            .w(px(220.))
            .items_center()
            .gap(px(7.))
            .pl(px(11.))
            .pr(px(12.))
            .rounded(px(16.))
            .border_1()
            .border_color(Colors::new(cx).line)
            .bg(Colors::new(cx).card)
            .child(
                Icon::new(IconName::Search)
                    .size(px(13.))
                    .flex_shrink_0()
                    .text_color(Colors::new(cx).sub),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.todo_search)
                        .appearance(false)
                        .xsmall()
                        .cleanable(true),
                ),
            )
    }

    fn todo_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut projects: Vec<String> = Vec::new();
        for idea in &self.todo_ideas {
            if let Some(name) = &idea.project_name {
                if !projects.contains(name) {
                    projects.push(name.clone());
                }
            }
        }
        let project_group = h_flex()
            .flex_shrink_0()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(15.))
            .bg(Colors::new(cx).column)
            .child(self.project_chip(None, "全部项目".into(), cx))
            .children(projects.into_iter().map(|name| {
                let label = SharedString::from(name.clone());
                self.project_chip(Some(name), label, cx)
            }));
        let kind_group = h_flex()
            .flex_shrink_0()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(15.))
            .bg(Colors::new(cx).column)
            .child(self.kind_chip(None, "全部类型".into(), cx))
            .children(
                IdeaKind::ALL
                    .into_iter()
                    .map(|kind| self.kind_chip(Some(kind), kind.label().into(), cx)),
            );
        h_flex()
            .id("todo-filters")
            .min_w_0()
            .overflow_x_scroll()
            .items_center()
            .gap(px(8.))
            .child(project_group)
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(1.))
                    .h(px(18.))
                    .bg(Colors::new(cx).line),
            )
            .child(kind_group)
    }

    fn project_chip(
        &self,
        value: Option<String>,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let active = self.todo_project == value;
        let click = value.clone();
        let id = SharedString::from(format!("todo-project-{value:?}"));
        filter_chip(label, active, None, cx)
            .id(id)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.todo_project = click.clone();
                cx.notify();
            }))
    }

    fn kind_chip(
        &self,
        value: Option<IdeaKind>,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let active = self.todo_kind == value;
        let id = SharedString::from(format!(
            "todo-kind-{}",
            value.map(|kind| kind.label()).unwrap_or("all")
        ));
        filter_chip(label, active, value.map(|kind| kind_ink(kind, cx)), cx)
            .id(id)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.todo_kind = value;
                cx.notify();
            }))
    }

    #[allow(clippy::too_many_arguments)]
    fn todo_column(
        &self,
        index: usize,
        label: &str,
        empty_title: &str,
        empty_body: &str,
        ideas: Vec<&IdeaEntry>,
        now: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = Colors::new(cx).sub;
        let compose_open = index == 0 && self.todo_compose_open;
        let count = ideas.len();
        let mut body = v_flex()
            .id(("todo-column", index))
            .flex_1()
            .min_h_0()
            .gap(px(8.))
            .p(px(1.))
            .overflow_y_scroll();
        if compose_open {
            body = body.child(self.todo_composer(cx));
        }
        if ideas.is_empty() && !compose_open {
            body = body.child(empty_card(empty_title, empty_body, cx));
        }
        body = body.children(ideas.into_iter().map(|idea| self.idea_card(idea, now, cx)));
        v_flex()
            .flex_1()
            .min_w(px(236.))
            .max_w(px(340.))
            .h_full()
            .min_h_0()
            .rounded(px(18.))
            .p(px(8.))
            .bg(Colors::new(cx).column)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(12.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label.to_string())
                    .child(
                        h_flex()
                            .justify_center()
                            .min_w(px(22.))
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(9.))
                            .bg(Colors::new(cx).card)
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(count.to_string()),
                    )
                    .when(index == 0, |header| {
                        header.child(div().flex_1()).child(
                            h_flex()
                                .id("todo-column-new")
                                .flex_shrink_0()
                                .size(px(22.))
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_color(muted)
                                .hover(|button| {
                                    button
                                        .bg(Colors::new(cx).card)
                                        .text_color(Colors::new(cx).text)
                                })
                                .child(Icon::new(IconName::Plus).size(px(13.)))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.begin_todo_compose(window, cx)
                                })),
                        )
                    }),
            )
            .child(body)
    }

    /// The inline composer in the Pending column. It is deliberately the same
    /// card shape as an inbox item: what is typed here appears below as that
    /// card once the file is written.
    fn todo_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::new(cx);
        let muted = colors.sub;
        let line = colors.line;
        let kind = self.todo_compose_kind;
        let priority = self.todo_compose_priority;
        // A chip on the composer: unlike the board's filter chips this one sits
        // on a card, so its selected rung has to be the chip grey rather than
        // the card colour it is painted on.
        let compose_chip = move |label: SharedString, active: bool, ink: Option<Hsla>| {
            let mut chip = h_flex()
                .h(px(26.))
                .px(px(11.))
                .rounded(px(13.))
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .text_size(px(11.5))
                .cursor_pointer()
                .when(active, |chip| chip.bg(colors.chip).text_color(colors.text))
                .when(!active, |chip| {
                    chip.text_color(muted)
                        .hover(move |chip| chip.bg(colors.hover).text_color(colors.text))
                });
            if let Some(ink) = ink {
                chip = chip.child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(ink));
            }
            chip.child(label)
        };
        let kind_chip = |value: IdeaKind, cx: &mut Context<Self>| {
            let active = kind == Some(value);
            let ink = kind_ink(value, cx);
            compose_chip(value.label().into(), active, Some(ink))
                .id(SharedString::from(format!("todo-compose-kind-{value:?}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.todo_compose_kind = if this.todo_compose_kind == Some(value) {
                        None
                    } else {
                        Some(value)
                    };
                    cx.notify();
                }))
        };
        let priority_chip = |value: IdeaPriority, cx: &mut Context<Self>| {
            let active = priority == Some(value);
            let ink = match value {
                IdeaPriority::High => kind_ink(IdeaKind::Bug, cx),
                _ => muted,
            };
            compose_chip(priority_label(value).into(), active, Some(ink))
                .id(SharedString::from(format!(
                    "todo-compose-priority-{value:?}"
                )))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.todo_compose_priority = if this.todo_compose_priority == Some(value) {
                        None
                    } else {
                        Some(value)
                    };
                    cx.notify();
                }))
        };
        let busy = self.todo_compose_busy;
        v_flex()
            .id("todo-composer")
            .flex_shrink_0()
            .p(px(12.))
            .rounded(px(14.))
            .bg(colors.card)
            .shadow(card_shadow(cx))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(7.))
                    .mb(px(9.))
                    .child(Icon::new(IconName::Plus).size(px(13.)).text_color(muted))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .child("新建 Inbox 条目"),
                    )
                    .child(
                        div()
                            .id("todo-compose-close")
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .text_color(muted)
                            .hover(|button| button.text_color(Colors::new(cx).text))
                            .child(Icon::new(IconName::Close).size(px(11.)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_todo_compose(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(line)
                    .bg(colors.column)
                    .px(px(10.))
                    .py(px(7.))
                    .child(Input::new(&self.todo_compose).appearance(false).xsmall()),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(5.))
                    .mt(px(9.))
                    .children(IdeaKind::ALL.into_iter().map(|value| kind_chip(value, cx))),
            )
            .child(
                h_flex().flex_wrap().gap(px(5.)).mt(px(5.)).children(
                    IdeaPriority::ALL
                        .into_iter()
                        .map(|value| priority_chip(value, cx)),
                ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(10.))
                    .when_some(self.todo_compose_error.clone(), |row, error| {
                        row.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(px(11.))
                                .text_color(kind_ink(IdeaKind::Bug, cx))
                                .child(error),
                        )
                    })
                    .when(self.todo_compose_error.is_none(), |row| {
                        row.child(div().flex_1())
                    })
                    .child(
                        div()
                            .id("todo-compose-cancel")
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(px(14.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(muted)
                            .cursor_pointer()
                            .hover(|button| button.bg(Colors::new(cx).hover))
                            .child("取消")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_todo_compose(window, cx)
                            })),
                    )
                    .child(
                        div()
                            .id("todo-compose-submit")
                            .flex_shrink_0()
                            .h(px(28.))
                            .px(px(12.))
                            .rounded(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .bg(cx.theme().accent)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().accent_foreground)
                            .cursor_pointer()
                            .when(busy, |button| button.opacity(0.55))
                            .child(if busy {
                                "添加中…"
                            } else {
                                "添加到 Inbox"
                            })
                            .when(!busy, |button| {
                                button.on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_todo_compose(window, cx)
                                }))
                            }),
                    ),
            )
    }

    fn idea_card(&self, idea: &IdeaEntry, now: u64, cx: &App) -> impl IntoElement {
        let muted = Colors::new(cx).sub;
        let dim = muted.opacity(0.75);
        let card = Colors::new(cx).card;
        let hover = Colors::new(cx).hover;
        let chip_bg = Colors::new(cx).chip;
        let discarded = idea.status == IdeaStatus::Discarded;

        let mut chips = h_flex().flex_wrap().gap(px(6.)).mb(px(10.));
        if let Some(kind) = idea.kind {
            let ink = kind_ink(kind, cx);
            chips = chips.child(
                h_flex()
                    .h(px(22.))
                    .px(px(8.))
                    .rounded(px(11.))
                    .items_center()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(ink.opacity(0.12))
                    .text_color(ink)
                    .child(kind.label()),
            );
        }
        if let Some(priority) = idea.priority {
            let ink = match priority {
                IdeaPriority::High => kind_ink(IdeaKind::Bug, cx),
                _ => muted,
            };
            chips = chips.child(
                h_flex()
                    .h(px(22.))
                    .px(px(8.))
                    .rounded(px(11.))
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .bg(chip_bg)
                    .text_color(ink)
                    .child(priority_bars(priority, ink))
                    .child(priority_label(priority)),
            );
        }
        chips = chips.child(
            h_flex()
                .h(px(22.))
                .px(px(8.))
                .rounded(px(11.))
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .bg(chip_bg)
                .text_color(muted)
                .child(
                    Icon::empty()
                        .path("icons/todo-calendar.svg")
                        .size(px(12.))
                        .text_color(muted),
                )
                .child(created_label(idea.created_at, now)),
        );

        let project = idea
            .project_name
            .clone()
            .unwrap_or_else(|| "未绑定项目".into());
        let state = footer_state(idea, cx);

        v_flex()
            .flex_shrink_0()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(card)
            .shadow(card_shadow(cx))
            .hover(move |style| style.bg(hover))
            .child(chips)
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(19.))
                    .mb(px(4.))
                    .pr(px(20.))
                    .line_clamp(2)
                    .when(
                        matches!(idea.status, IdeaStatus::Implemented | IdeaStatus::Discarded),
                        |title| title.text_color(muted),
                    )
                    .when(discarded, |title| title.line_through())
                    .child(
                        idea.understanding
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
            )
            .when_some(description_of(idea), |body, text| {
                body.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(muted)
                        .line_clamp(2)
                        .child(text),
                )
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(12.))
                    .min_h(px(26.))
                    .text_size(px(11.5))
                    .text_color(muted)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .size(px(22.))
                            .rounded_full()
                            .justify_center()
                            .items_center()
                            .bg(chip_bg)
                            .text_size(px(10.))
                            .font_weight(FontWeight(650.))
                            .text_color(Colors::new(cx).text)
                            .child(initials(&project)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(project),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(dim)
                            .when(idea.status != IdeaStatus::Pending, |id| id.hidden())
                            .child(format!("#{}", short_id(&idea.id))),
                    )
                    .child(div().flex_1())
                    .children(state),
            )
    }

    fn todo_visible(&self, cx: &App) -> Vec<&IdeaEntry> {
        let query = self.todo_search.read(cx).value().trim().to_lowercase();
        self.todo_ideas
            .iter()
            .filter(|idea| {
                self.todo_project
                    .as_ref()
                    .is_none_or(|project| idea.project_name.as_ref() == Some(project))
                    && self.todo_kind.is_none_or(|kind| idea.kind == Some(kind))
                    && (query.is_empty()
                        || idea.title.to_lowercase().contains(&query)
                        || idea.original.to_lowercase().contains(&query)
                        || idea.understanding.to_lowercase().contains(&query)
                        || idea.id.to_lowercase().contains(&query))
            })
            .collect()
    }
}

fn filter_chip(label: SharedString, active: bool, ink: Option<Hsla>, cx: &App) -> Div {
    let fg = Colors::new(cx).text;
    let muted = Colors::new(cx).sub;
    let mut chip = h_flex()
        .h(px(26.))
        .px(px(12.))
        .rounded(px(13.))
        .items_center()
        .gap(px(6.))
        .flex_shrink_0()
        .text_size(px(12.))
        .cursor_pointer()
        .when(active, |chip| {
            chip.bg(Colors::new(cx).card)
                .text_color(fg)
                .shadow(card_shadow(cx))
        })
        .when(!active, |chip| {
            chip.text_color(muted).hover(|chip| chip.text_color(fg))
        });
    if let Some(ink) = ink {
        chip = chip.child(div().flex_shrink_0().size(px(8.)).rounded_full().bg(ink));
    }
    chip.child(label)
}

fn empty_card(title: &str, body: &str, cx: &App) -> impl IntoElement {
    let muted = Colors::new(cx).sub;
    let card = Colors::new(cx).card;
    let column = Colors::new(cx).column;
    let tile = |left: f32, height: f32| {
        div()
            .absolute()
            .left(px(left))
            .top(px(12.))
            .w(px(46.))
            .h(px(height))
            .rounded(px(7.))
            .bg(card)
            .shadow(card_shadow(cx))
    };
    v_flex()
        .flex_shrink_0()
        .p(px(14.))
        .rounded(px(14.))
        .bg(card)
        .shadow(card_shadow(cx))
        .child(
            div()
                .relative()
                .w_full()
                .h(px(104.))
                .rounded(px(12.))
                .overflow_hidden()
                .bg(column)
                .child(tile(12., 74.))
                .child(tile(66., 50.))
                .child(tile(120., 34.))
                .child(
                    h_flex()
                        .absolute()
                        .right(px(16.))
                        .bottom(px(18.))
                        .w(px(38.))
                        .h(px(22.))
                        .rounded(px(11.))
                        .justify_center()
                        .items_center()
                        .bg(cx.theme().accent)
                        .child(
                            Icon::new(IconName::Plus)
                                .size(px(12.))
                                .text_color(cx.theme().accent_foreground),
                        ),
                ),
        )
        .child(
            div()
                .mt(px(14.))
                .mb(px(4.))
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(muted)
                .child(body.to_string()),
        )
}

fn footer_state(idea: &IdeaEntry, cx: &App) -> Option<gpui::AnyElement> {
    let muted = Colors::new(cx).sub;
    let (ink, icon, label) = match idea.status {
        IdeaStatus::Pending => return None,
        IdeaStatus::Running => (kind_ink(IdeaKind::Feature, cx), None, "进行中"),
        IdeaStatus::Paused => (muted, None, "已暂停"),
        IdeaStatus::Implemented => (
            kind_ink(IdeaKind::Enhance, cx),
            Some(IconName::Check),
            "已完成",
        ),
        IdeaStatus::Discarded => (muted, Some(IconName::Close), "已废弃"),
    };
    Some(
        h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            .text_size(px(11.5))
            .text_color(ink)
            .when_some(icon, |row, icon| {
                row.child(Icon::new(icon).size(px(12.)).text_color(ink))
            })
            .when(idea.status == IdeaStatus::Running, |row| {
                row.child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(ink))
            })
            .child(label)
            .into_any_element(),
    )
}

fn priority_bars(priority: IdeaPriority, ink: Hsla) -> impl IntoElement {
    let filled = match priority {
        IdeaPriority::High => 3,
        IdeaPriority::Medium => 2,
        IdeaPriority::Low => 1,
    };
    h_flex()
        .flex_shrink_0()
        .items_end()
        .gap(px(1.5))
        .h(px(10.))
        .children((0..3).map(move |bar| {
            div()
                .w(px(2.))
                .h(px(3. + 3. * bar as f32))
                .rounded(px(1.))
                .bg(ink.opacity(if bar < filled { 1. } else { 0.28 }))
        }))
}

fn priority_label(priority: IdeaPriority) -> &'static str {
    match priority {
        IdeaPriority::High => "高",
        IdeaPriority::Medium => "中",
        IdeaPriority::Low => "低",
    }
}

fn kind_ink(kind: IdeaKind, cx: &App) -> Hsla {
    let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
    let (dark_ink, light_ink) = match kind {
        IdeaKind::Feature => (0x6aa6f8, 0x2563c9),
        IdeaKind::Bug => (0xf47c7c, 0xc23535),
        IdeaKind::Enhance => (0x45c48d, 0x16794b),
        IdeaKind::Refactor => (0xbd93f7, 0x7442c4),
        IdeaKind::Docs => return Colors::new(cx).sub,
    };
    gpui::rgb(if dark { dark_ink } else { light_ink }).into()
}

/// The demo's single 1px drop, softened on light surfaces.
fn card_shadow(cx: &App) -> Vec<BoxShadow> {
    let dark = crate::ui::presets::surface_is_dark(Colors::new(cx).board);
    vec![BoxShadow {
        color: gpui::black().opacity(if dark { 0.32 } else { 0.07 }),
        offset: point(px(0.), px(1.)),
        blur_radius: px(2.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Keep the original note available below the clarified understanding.
fn description_of(idea: &IdeaEntry) -> Option<String> {
    if idea.understanding.trim() == idea.original.trim() {
        return None;
    }
    Some(
        idea.original
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Compact project initials for the footer avatar.
fn initials(project: &str) -> String {
    let parts: Vec<&str> = project
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [] => "·".into(),
        [only] => only.chars().take(2).collect::<String>().to_uppercase(),
        [first, second, ..] => format!(
            "{}{}",
            first.chars().next().unwrap_or('·'),
            second.chars().next().unwrap_or('·')
        )
        .to_uppercase(),
    }
}

/// Idea ids are UUIDs, so the card shows a short stem the reader can match
/// against the file name.
fn short_id(id: &str) -> &str {
    let end = id
        .char_indices()
        .nth(8)
        .map(|(index, _)| index)
        .unwrap_or(id.len());
    &id[..end]
}

/// Gregorian month/day of the persisted UTC creation timestamp.
fn created_label(created_at: u64, _now: u64) -> String {
    if created_at == 0 {
        return "—".into();
    }
    let z = (created_at / 86_400) as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    format!("{month}月{day}日")
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_follow_the_project_name() {
        assert_eq!(initials("essrj"), "ES");
        assert_eq!(initials("pi-tty7"), "PT");
        assert_eq!(initials("emma"), "EM");
        assert_eq!(initials("emma子项目"), "EM");
    }

    #[test]
    fn short_ids_keep_the_stem_readable() {
        assert_eq!(short_id("3f2a9c1e-1111-2222"), "3f2a9c1e");
        assert_eq!(short_id("abc"), "abc");
    }

    #[test]
    fn creation_dates_are_stable_calendar_days() {
        assert_eq!(created_label(0, 0), "—");
        assert_eq!(created_label(1, 0), "1月1日");
        assert_eq!(created_label(1_709_164_800, 0), "2月29日");
        assert_eq!(created_label(1_730_419_200, 0), "11月1日");
    }

    #[test]
    fn description_preserves_the_original_note() {
        let idea = IdeaEntry {
            id: "id".into(),
            title: "标题行".into(),
            original: "标题行\n\n正文内容".into(),
            understanding: "梳理后的目标".into(),
            status: IdeaStatus::Pending,
            kind: None,
            priority: None,
            created_at: 1,
            project_path: None,
            project_name: None,
        };
        assert_eq!(description_of(&idea).as_deref(), Some("标题行 正文内容"));
    }
}
