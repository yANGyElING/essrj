//! The Inbox workbench: Emma ideas as tasks, handed to an agent for design
//! and then for implementation.
//!
//! This file is the shell — open/compose lifecycle, the frame, keyboard and
//! the helpers every part shares. The parts live beside it: `todo_chrome`
//! (header, filters, inline card composer, floating menus/bulk bar),
//! `todo_list`, `todo_board`, `todo_panel`. State and actions are in
//! `todo_state`; the model in `inbox_tasks`.

use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, Context, Div, Focusable as _, FontWeight, Hsla,
    IntoElement, KeyDownEvent, ParentElement, SharedString, Styled, Window, canvas, div,
    prelude::*, px,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};

use crate::core::{cli_agent::CLIAgent, config::Config};
use crate::ui::{
    app::Tty7App,
    ideas::{IdeaKind, IdeaPriority},
    inbox_tasks::{Phase, Stage, Task, ViewMode},
    todo_state::StatusFilter,
};

/// Shared content width of the Inbox page. Keeping both views on the same
/// column means switching between them does not shift the surrounding chrome.
pub(crate) const INBOX_MAX_WIDTH: f32 = 1440.;

/// Room under the content for the floating bulk bar and toast, which sit 22px
/// off the bottom edge and are 42 high. Both views reserve it so the last row
/// or card can always be scrolled clear of them.
pub(crate) const INBOX_BOTTOM_INSET: f32 = 84.;

#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) board: Hsla,
    pub(crate) tray: Hsla,
    pub(crate) tray_line: Hsla,
    pub(crate) column: Hsla,
    pub(crate) card: Hsla,
    pub(crate) card_active: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) chip: Hsla,
    pub(crate) line: Hsla,
    /// The quieter hairline inside cards and panels.
    pub(crate) line_soft: Hsla,
    pub(crate) text: Hsla,
    /// Readable secondary text: counts, metadata, and quiet labels.
    pub(crate) sub: Hsla,
    /// User's raw original words below the optimized title.
    pub(crate) orig: Hsla,
    /// Decorative only: group labels and inactive icons.
    pub(crate) faint: Hsla,
    /// Card hover edges and the composer's focus edge: a step above `line`.
    pub(crate) line_strong: Hsla,
    pub(crate) blue: Hsla,
    pub(crate) blue_bg: Hsla,
    pub(crate) green: Hsla,
    pub(crate) green_bg: Hsla,
    pub(crate) amber: Hsla,
    pub(crate) amber_bg: Hsla,
    pub(crate) amber_soft: Hsla,
    pub(crate) amber_border: Hsla,
    pub(crate) red: Hsla,
    pub(crate) red_bg: Hsla,
}

impl Colors {
    pub(crate) fn new(cx: &App) -> Self {
        let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
        let color =
            |dark_value, light_value| gpui::rgb(if dark { dark_value } else { light_value }).into();
        let blue: Hsla = color(0x82aaff, 0x2f6fe4);
        let green: Hsla = color(0x4cc38a, 0x1a7f52);
        let amber: Hsla = color(0xf0c25c, 0xb8780a);
        let red: Hsla = color(0xff7b85, 0xc93c45);
        Self {
            board: color(0x0a0b0e, 0xf6f7f9),
            tray: color(0x101116, 0xeff1f5),
            tray_line: color(0x1b1d24, 0xe3e6ed),
            column: color(0x13141a, 0xffffff),
            card: color(0x16171f, 0xffffff),
            card_active: color(0x191e2c, 0xf2f6ff),
            hover: color(0x1b1d26, 0xfcfcfd),
            chip: color(0x1d1f28, 0xebedf2),
            line: color(0x232530, 0xdfe2ea),
            line_strong: color(0x343847, 0xc6cbd6),
            line_soft: color(0x1b1d26, 0xeaecf2),
            text: color(0xeef0f5, 0x191b22),
            sub: color(0x969aa8, 0x5c606e),
            orig: color(0x787d8e, 0x7b8091),
            faint: color(0x5d6170, 0x9095a4),
            blue,
            blue_bg: blue.opacity(if dark { 0.13 } else { 0.10 }),
            green,
            green_bg: green.opacity(if dark { 0.13 } else { 0.10 }),
            amber,
            amber_bg: amber.opacity(if dark { 0.14 } else { 0.14 }),
            amber_soft: amber.opacity(if dark { 0.065 } else { 0.09 }),
            amber_border: amber.opacity(if dark { 0.36 } else { 0.40 }),
            red,
            red_bg: red.opacity(if dark { 0.13 } else { 0.10 }),
        }
    }
}

/// List order: what needs the user first, finished work last.
pub(crate) const GROUPS: [(&str, &[Stage]); 6] = [
    ("需处理", &[Stage::Failed]),
    (
        "进行中",
        &[Stage::Designing, Stage::Building, Stage::Verifying],
    ),
    ("已澄清", &[Stage::Designed]),
    ("待办", &[Stage::Todo]),
    ("已完成", &[Stage::Done]),
    ("已舍弃", &[Stage::Discarded]),
];

impl Tty7App {
    pub(crate) fn open_todo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_wake_activation();
        self.remember_active_pane(window, cx);
        self.todo_open = true;
        self.recent_open = false;
        self.todo_focus.focus(window, cx);
        self.refresh_recent_ideas(cx);
        self.todo_start_polling(cx);
        cx.notify();
    }

    /// Opens the inline card composer at the bottom of `待办` and focuses it.
    pub(crate) fn begin_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.todo_compose_open && self.todo_ui.compose_project.is_none() {
            self.todo_ui.compose_project = self.recent_workspace_key(cx).map(|path| {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                (name, path.display().to_string())
            });
        }
        self.todo_ui.expand_lane(StatusFilter::Pending);
        self.todo_ui.close_menu();
        self.todo_compose_open = true;
        self.todo_compose_error = None;
        let handle = if self.todo_compose_title.is_some() {
            self.todo_compose_title_input.read(cx).focus_handle(cx)
        } else {
            self.todo_compose.read(cx).focus_handle(cx)
        };
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn cancel_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_todo_polish();
        self.todo_compose_open = false;
        self.todo_compose_error = None;
        self.todo_compose_title = None;
        self.todo_compose_title_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.todo_compose_kind_manual = false;
        self.todo_ui.close_menu();
        window.focus(&self.todo_focus, cx);
        cx.notify();
    }

    /// A 优化 answer belongs to the draft it read. Once that draft is gone,
    /// late results must not land in the next one.
    fn invalidate_todo_polish(&mut self) {
        if self.todo_compose_polishing {
            self.todo_compose_polish_gen = self.todo_compose_polish_gen.wrapping_add(1);
            self.todo_compose_polishing = false;
            if let Some(cancel) = self.todo_compose_polish_cancel.take() {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Generates an optimized title + inferred kind through one isolated Pi
    /// call while preserving the user's original words directly below it so the
    /// composer card mirrors a registered card.
    pub(crate) fn polish_todo_compose(&mut self, cx: &mut Context<Self>) {
        if self.todo_compose_busy || self.todo_compose_polishing {
            return;
        }
        let original = self.todo_compose.read(cx).value().trim().to_string();
        if original.is_empty() {
            self.todo_compose_error = Some("先写点内容，再优化".into());
            cx.notify();
            return;
        }
        let mut options = cx.global::<Config>().session_titles.clone();
        if options.provider_uuid.is_none() && options.model.is_none() {
            let config = cx.global::<Config>();
            options.provider_uuid = config.agent_provider;
            options.model = config.agent_model.clone();
        }
        let providers = cx.global::<Config>().agent_providers.clone();
        self.todo_compose_polish_gen = self.todo_compose_polish_gen.wrapping_add(1);
        let generation = self.todo_compose_polish_gen;
        let expected = original.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.todo_compose_polish_cancel = Some(cancel.clone());
        self.todo_compose_polishing = true;
        self.todo_compose_error = None;
        self.todo_ui.close_menu();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    smol::unblock(move || {
                        crate::core::pi_one_shot::polish(&options, &providers, &original, || {
                            cancel.load(std::sync::atomic::Ordering::Relaxed)
                        })
                    })
                    .await
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                if app.todo_compose_polish_gen != generation {
                    return;
                }
                app.todo_compose_polishing = false;
                app.todo_compose_polish_cancel = None;
                match result {
                    Ok(polished) => {
                        // Typing during the call outranks the answer.
                        let current = app.todo_compose.read(cx).value().trim().to_string();
                        if app.todo_compose_open && current == expected {
                            // Keep the user's original words intact below and
                            // lift the generated title into the editable header.
                            let title = polished.title.trim().to_string();
                            app.todo_compose_title_input.update(cx, |state, cx| {
                                state.set_value(title.clone(), window, cx);
                            });
                            app.todo_compose_title = Some(title.into());
                            if !app.todo_compose_kind_manual {
                                let inferred = polished
                                    .kind
                                    .as_deref()
                                    .and_then(IdeaKind::from_key)
                                    .unwrap_or_else(|| infer_idea_kind(&current));
                                app.todo_compose_kind = Some(inferred);
                            }
                            app.todo_compose_error = None;
                            let handle = app.todo_compose_title_input.read(cx).focus_handle(cx);
                            window.focus(&handle, cx);
                        }
                    }
                    Err(error) => {
                        log::warn!("inbox note polish failed: {error}");
                        app.todo_compose_error = Some(polish_error_message(error).into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Writes the composer's text as a pending Emma idea.
    pub(crate) fn submit_todo_compose(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_compose_busy {
            return;
        }
        self.invalidate_todo_polish();
        let note = self.todo_compose.read(cx).value().trim().to_string();
        let edited_title = self
            .todo_compose_title
            .as_ref()
            .map(|_| {
                self.todo_compose_title_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string()
            })
            .filter(|t| !t.is_empty())
            .or_else(|| {
                self.todo_compose_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(ToOwned::to_owned)
            });
        if note.is_empty() && edited_title.is_none() {
            self.todo_compose_error = Some("先写点内容，再添加".into());
            cx.notify();
            return;
        }
        let body = if note.is_empty() {
            edited_title.clone().unwrap_or_default()
        } else {
            note
        };
        let original = composed_original(edited_title.as_deref(), &body);
        let project = self.todo_ui.compose_project.clone();
        let kind = Some(
            self.todo_compose_kind
                .unwrap_or_else(|| infer_idea_kind(&body)),
        );
        let priority = self.todo_compose_priority;
        self.todo_compose_busy = true;
        self.todo_compose_error = None;
        self.todo_ui.close_menu();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let project = project
                        .as_ref()
                        .map(|(name, path)| (name.as_str(), path.as_str()));
                    crate::ui::ideas::create_idea(&original, &body, kind, priority, project)
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.todo_compose_busy = false;
                match result {
                    Ok(idea) => {
                        app.todo_compose
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        app.todo_compose_title_input
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        app.todo_compose_title = None;
                        app.todo_compose_kind = None;
                        app.todo_compose_kind_manual = false;
                        app.todo_compose_open = false;
                        app.todo_ui.close_menu();
                        if app.todo_project.is_some() && app.todo_project != idea.project_name {
                            app.todo_project = None;
                        }
                        app.todo_search
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        app.todo_ui.cursor = Some(idea.id);
                        app.todo_toast("已添加到待办", Vec::new(), cx);
                        app.refresh_recent_ideas(cx);
                    }
                    Err(error) => app.todo_compose_error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Tasks passing the project rail and the search box, unordered.
    pub(crate) fn todo_visible(&self, cx: &App) -> Vec<&Task> {
        let query = self.todo_search.read(cx).value().trim().to_lowercase();
        self.todo_ui
            .tasks
            .iter()
            .filter(|task| {
                let idea = &task.idea;
                let dir_match = task
                    .project_dir()
                    .is_some_and(|name| name.to_lowercase().contains(&query));
                let model_match = task
                    .record
                    .as_ref()
                    .and_then(|r| r.model.as_deref())
                    .is_some_and(|m| m.to_lowercase().contains(&query));
                self.todo_project
                    .as_ref()
                    .is_none_or(|project| idea.project_name.as_ref() == Some(project))
                    && self
                        .todo_ui
                        .filter_kind
                        .is_none_or(|kind| idea.kind == Some(kind))
                    && (query.is_empty()
                        || idea.original.to_lowercase().contains(&query)
                        || idea.id.to_lowercase().contains(&query)
                        || dir_match
                        || model_match
                        || idea
                            .project_name
                            .as_ref()
                            .is_some_and(|name| name.to_lowercase().contains(&query)))
            })
            .collect()
    }

    /// Visible tasks of one list group.
    pub(crate) fn todo_list_group<'a>(
        &self,
        visible: &[&'a Task],
        stages: &[Stage],
        cx: &App,
    ) -> Vec<&'a Task> {
        by_urgency(
            visible
                .iter()
                .copied()
                .filter(|task| {
                    let stage = if self.todo_interrupted(task, cx) {
                        Stage::Failed
                    } else {
                        task.stage
                    };
                    stages.contains(&stage)
                })
                .collect(),
        )
    }

    /// Ids in the order the list shows them: what J / K walk.
    fn todo_order(&self, cx: &App) -> Vec<String> {
        let visible = self.todo_visible(cx);
        GROUPS
            .iter()
            .flat_map(|(_, stages)| self.todo_list_group(&visible, stages, cx))
            .map(|task| task.id().to_string())
            .collect()
    }

    pub(crate) fn todo_point_at(&mut self, id: &str, open_panel: bool, cx: &mut Context<Self>) {
        self.todo_ui.cursor = Some(id.to_string());
        if open_panel || self.todo_ui.panel.is_some() {
            self.todo_ui.panel = Some(id.to_string());
        }
        cx.notify();
    }

    fn todo_move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let order = self.todo_order(cx);
        if order.is_empty() {
            return;
        }
        let at = self
            .todo_ui
            .cursor
            .as_ref()
            .and_then(|id| order.iter().position(|other| other == id));
        let next = match at {
            Some(at) => (at as isize + delta).clamp(0, order.len() as isize - 1) as usize,
            None => 0,
        };
        self.todo_ui.cursor = Some(order[next].clone());
        if self.todo_ui.panel.is_some() {
            self.todo_ui.panel = self.todo_ui.cursor.clone();
        }
        cx.notify();
    }

    pub(crate) fn todo_toggle_selected(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.todo_ui.selected.remove(id) {
            self.todo_ui.selected.insert(id.to_string());
        }
        cx.notify();
    }

    fn todo_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if key == "escape" {
            cx.stop_propagation();
            if self.todo_ui.menu.is_some() || self.todo_ui.compose_project_open {
                self.todo_ui.close_menu();
            } else if self.todo_ui.panel.take().is_some() {
            } else if !self.todo_ui.selected.is_empty() {
                self.todo_ui.selected.clear();
            } else if self.todo_compose_open {
                self.cancel_todo_compose(window, cx);
                return;
            }
            window.focus(&self.todo_focus, cx);
            cx.notify();
            return;
        }
        let modifiers = ev.keystroke.modifiers;
        if !self.todo_focus.is_focused(window)
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
        {
            return;
        }
        match key {
            "c" => self.begin_todo_compose(window, cx),
            "/" => {
                let handle = self.todo_search.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            "v" => {
                let next = match self.todo_ui.index.view {
                    ViewMode::List => ViewMode::Board,
                    ViewMode::Board => ViewMode::List,
                };
                self.todo_set_view(next, cx);
            }
            "j" | "down" => self.todo_move_cursor(1, cx),
            "k" | "up" => self.todo_move_cursor(-1, cx),
            "x" => {
                if let Some(id) = self.todo_ui.cursor.clone() {
                    self.todo_toggle_selected(&id, cx);
                }
            }
            "enter" => {
                self.todo_ui.panel = self.todo_ui.cursor.clone();
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn render_todo(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = Colors::new(cx);
        let visible = self.todo_visible(cx);
        let content = match self.todo_ui.index.view {
            ViewMode::List => self.todo_list(&visible, window, cx).into_any_element(),
            ViewMode::Board => self.todo_board(&visible, window, cx).into_any_element(),
        };
        let panel = self
            .todo_ui
            .panel
            .as_deref()
            .and_then(|id| self.todo_ui.task(id));
        let bounds_cell = self.todo_ui.workbench_bounds.clone();
        let rail = |child: AnyElement| {
            div()
                .w_full()
                .flex_shrink_0()
                .min_w_0()
                .px(px(24.))
                .max_w(px(INBOX_MAX_WIDTH))
                .mx_auto()
                .child(child)
        };
        v_flex()
            .id("todo-workbench")
            .track_focus(&self.todo_focus)
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, window, cx| this.todo_key(ev, window, cx)),
            )
            .font_family(crate::ui::theme::stock_ui_font(cx))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(colors.board)
            .text_color(colors.text)
            .child(
                canvas(
                    move |bounds, _window, _cx| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(rail(self.todo_header(window, cx).into_any_element()))
            .child(rail(self.todo_filters(cx).into_any_element()))
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(INBOX_MAX_WIDTH))
                    .mx_auto()
                    .px(px(24.))
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_start()
                    .child(
                        v_flex()
                            .id("todo-page")
                            .when(cfg!(test), |d| d.debug_selector(|| "todo-page".into()))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .min_h_0()
                            .child(content),
                    )
                    .when_some(panel, |row, task| row.child(self.todo_panel(task, cx))),
            )
            .child(self.todo_overlays(window, cx))
    }
}

// ---------------------------------------------------------------------------
// Shared pieces.

/// One short sentence for the composer.
fn polish_error_message(error: crate::core::pi_one_shot::Error) -> &'static str {
    use crate::core::pi_one_shot::Error;
    match error {
        Error::TimedOut => "优化超时，请重试",
        Error::InvalidPrompt => "内容太长，先精简一下再优化",
        Error::ProviderUnavailable | Error::IncompleteRoute => "Pi 模型未配置，先检查模型设置",
        Error::RuntimeUnavailable => "找不到 Pi 运行时，先完成 Pi 安装",
        Error::InvalidOutput => "没能优化出结果，请重试",
        Error::Cancelled | Error::Disabled | Error::Setup | Error::Process => {
            "优化失败，请稍后再试"
        }
    }
}

/// What Emma stores as the idea's original text: the optimized title on its own
/// leading paragraph, followed by the user's raw note.
pub(crate) fn composed_original(title: Option<&str>, note: &str) -> String {
    let title = title.map(str::trim).unwrap_or_default();
    if title.is_empty() || title == note.trim() {
        note.to_string()
    } else {
        format!("{title}\n\n{note}")
    }
}

/// Optimized title (first non-empty line of `original`).
pub(crate) fn card_title(task: &Task) -> String {
    task.idea
        .original
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// User's original body shown beneath the optimized title without duplicating
/// the title itself.
pub(crate) fn card_original(task: &Task) -> Option<String> {
    let title = card_title(task);
    let raw = task.idea.original.trim();
    if let Some((lead, rest)) = raw.split_once("\n\n") {
        let rest = rest.trim();
        if !rest.is_empty() && lead.trim() == title && rest != title {
            return Some(rest.to_string());
        }
    }
    let note = task.idea.understanding.trim();
    if !note.is_empty() && note != title {
        return Some(note.to_string());
    }
    None
}

/// Chinese display name for Inbox kind pills and filters.
pub(crate) fn todo_kind_label(kind: IdeaKind) -> &'static str {
    match kind {
        IdeaKind::Feature => "功能",
        IdeaKind::Bug => "Bug",
        IdeaKind::Enhance => "优化",
        IdeaKind::Refactor => "重构",
        IdeaKind::Docs => "文档",
    }
}

/// Lightweight local heuristic used as the user types in the composer (and as
/// a fallback when 优化 did not return a kind).
pub(crate) fn infer_idea_kind(text: &str) -> IdeaKind {
    let lower = text.to_lowercase();
    if [
        "修复",
        "bug",
        "报错",
        "重叠",
        "穿透",
        "异常",
        "崩溃",
        "失效",
        "卡死",
        "没刷新",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return IdeaKind::Bug;
    }
    if ["文档", "说明", "readme", "注释", "手册"]
        .iter()
        .any(|k| lower.contains(k))
    {
        return IdeaKind::Docs;
    }
    if ["重构", "清理", "拆分", "解耦", "架构"]
        .iter()
        .any(|k| lower.contains(k))
    {
        return IdeaKind::Refactor;
    }
    if [
        "优化", "样式", "间距", "动画", "延迟", "体验", "更好", "美化", "对齐", "呼吸",
    ]
    .iter()
    .any(|k| lower.contains(k))
    {
        return IdeaKind::Enhance;
    }
    IdeaKind::Feature
}

fn by_urgency(mut tasks: Vec<&Task>) -> Vec<&Task> {
    tasks.sort_by_key(|task| {
        let rank = match task.idea.priority {
            Some(IdeaPriority::High) => 0,
            Some(IdeaPriority::Medium) => 1,
            Some(IdeaPriority::Low) => 2,
            None => 3,
        };
        (rank, std::cmp::Reverse(task.updated_at))
    });
    tasks
}

/// The quiet pill every action is: filled when it is the row's next step.
pub(crate) fn pill(label: impl Into<gpui::SharedString>, primary: bool, cx: &App) -> Div {
    let colors = Colors::new(cx);
    let (fill, ink) = if primary {
        (colors.text, colors.board)
    } else {
        (colors.chip, colors.text)
    };
    h_flex()
        .flex_shrink_0()
        .h(px(26.))
        .px(px(11.))
        .rounded(px(9.))
        .items_center()
        .justify_center()
        .bg(fill)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .cursor_pointer()
        .hover(|pill| pill.opacity(0.86))
        .child(label.into())
}

pub(crate) fn stage_ink(stage: Stage, cx: &App) -> Hsla {
    let colors = Colors::new(cx);
    match stage {
        Stage::Designing | Stage::Building | Stage::Verifying => colors.blue,
        Stage::Done => colors.green,
        Stage::Failed => colors.red,
        Stage::Designed => colors.text,
        Stage::Todo | Stage::Discarded => colors.sub,
    }
}

/// 3-segment micro progress bar (`设计 / 实现 / 验收`) tucked above a card's footer.
pub(crate) fn track_bar(
    stage: Stage,
    phase: Option<Phase>,
    waiting: bool,
    paused: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let colors = Colors::new(cx);
    let (done, active) = stage.track(phase);
    h_flex()
        .w_full()
        .gap(px(4.))
        .children((0..3).map(move |segment| {
            let fill = if segment < done {
                if stage == Stage::Done {
                    colors.green
                } else {
                    colors.blue
                }
            } else if segment == done {
                if paused {
                    colors.amber.opacity(0.75)
                } else if waiting {
                    colors.amber
                } else if stage == Stage::Failed {
                    colors.red
                } else if active {
                    colors.blue.opacity(0.48)
                } else {
                    colors.chip
                }
            } else {
                colors.chip
            };
            div().flex_1().h(px(2.5)).rounded(px(2.)).bg(fill)
        }))
}

/// Agent brand badge reusing the global Rex-style 6:5 `agent_icon` component
/// (with a matching-footprint folder badge when no agent is assigned yet).
/// Gently hops with spring timing when the task is waiting for a user decision.
pub(crate) fn brand_mark(
    agent: Option<CLIAgent>,
    waiting: bool,
    anim_id: &str,
    cx: &App,
) -> AnyElement {
    let colors = Colors::new(cx);
    let size = crate::ui::sidebar_panes::STACK_TILE;
    let badge = match agent {
        Some(agent) => crate::ui::sidebar_rows::agent_icon(
            agent,
            size,
            crate::ui::presets::surface_is_dark(colors.card),
        ),
        None => {
            let h = (size * crate::ui::sidebar_panes::STACK_ASPECT).round();
            div()
                .flex_shrink_0()
                .w(px(size))
                .h(px(h))
                .rounded(px(size * crate::ui::sidebar_panes::STACK_RADIUS))
                .bg(if waiting {
                    colors.amber_bg
                } else {
                    colors.chip
                })
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::empty()
                        .path("icons/folder.svg")
                        .size(px(12.))
                        .text_color(colors.faint),
                )
        }
    };

    if waiting && crate::ui::motion::enabled() && crate::ui::tab_strip::badge_motion_enabled() {
        badge
            .with_animation(
                SharedString::from(format!("todo-brand-hop-{anim_id}")),
                crate::ui::motion::animation(Duration::from_millis(2100)).repeat(),
                |el, delta| {
                    // Calm rest on [0.0, 0.55), playful double-hop on [0.55, 1.0).
                    let lift = if delta < 0.55 {
                        0.0
                    } else if delta < 0.77 {
                        let t = (delta - 0.55) / 0.22;
                        (t * std::f32::consts::PI).sin() * 4.5
                    } else if delta < 0.94 {
                        let t = (delta - 0.77) / 0.17;
                        (t * std::f32::consts::PI).sin() * 2.0
                    } else {
                        0.0
                    };
                    el.relative().top(px(-lift))
                },
            )
            .into_any_element()
    } else {
        badge.into_any_element()
    }
}

/// Compact `model | thinking` micro-pill for the card top-right.
pub(crate) fn model_thinking_pill(
    model: Option<&str>,
    thinking: Option<&str>,
    cx: &App,
) -> Option<AnyElement> {
    let model = model.map(str::trim).filter(|m| !m.is_empty())?;
    let thinking = thinking
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("off"));
    let colors = Colors::new(cx);
    let strong =
        thinking.is_some_and(|t| t.eq_ignore_ascii_case("xhigh") || t.eq_ignore_ascii_case("max"));
    Some(
        h_flex()
            .min_w_0()
            .max_w(px(164.))
            .h(px(19.))
            .px(px(6.))
            .gap(px(4.))
            .rounded(px(5.))
            .items_center()
            .bg(colors.chip)
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.sub)
            .child(div().min_w_0().truncate().child(model.to_string()))
            .when_some(thinking, |row, level| {
                row.child(div().w(px(1.)).h(px(9.)).flex_shrink_0().bg(colors.line))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(if strong { colors.amber } else { colors.faint })
                            .child(level.to_string()),
                    )
            })
            .into_any_element(),
    )
}

/// Editable task-type dropdown trigger pill (`• 优化 ▾`).
pub(crate) fn kind_dropdown_pill(
    id: impl Into<SharedString>,
    kind: IdeaKind,
    expanded: bool,
    cx: &App,
) -> gpui::Stateful<Div> {
    let ink = kind_ink(kind, cx);
    let bg = kind_bg(kind, cx);
    h_flex()
        .id(id.into())
        .flex_shrink_0()
        .h(px(20.))
        .px(px(6.5))
        .gap(px(4.5))
        .rounded(px(5.5))
        .items_center()
        .bg(bg)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .cursor_pointer()
        .hover(|p| p.opacity(0.88))
        .child(div().size(px(5.)).flex_shrink_0().rounded_full().bg(ink))
        .child(todo_kind_label(kind))
        .child(
            Icon::new(if expanded {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .size(px(10.))
            .text_color(ink.opacity(0.7)),
        )
}

pub(crate) fn kind_ink(kind: IdeaKind, cx: &App) -> Hsla {
    let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
    let (dark_ink, light_ink) = match kind {
        IdeaKind::Feature => (0x79c79a, 0x1f7a4c),
        IdeaKind::Bug => (0xff9aa2, 0xc23545),
        IdeaKind::Enhance => (0x8fb4ff, 0x2f5fd0),
        IdeaKind::Refactor => (0xc3a6f0, 0x7442c4),
        IdeaKind::Docs => (0xd6c184, 0x8a6d20),
    };
    gpui::rgb(if dark { dark_ink } else { light_ink }).into()
}

pub(crate) fn kind_bg(kind: IdeaKind, cx: &App) -> Hsla {
    let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
    kind_ink(kind, cx).opacity(if dark { 0.12 } else { 0.095 })
}

/// The board card's date, as a page of the calendar would print it.
pub(crate) fn day_label(then: u64) -> String {
    let days = (then / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{month}月{day}日")
}

pub(crate) fn relative_time(then: u64, now: u64) -> String {
    let seconds = now.saturating_sub(then);
    match seconds {
        0..60 => "刚刚".to_string(),
        60..3_600 => format!("{} 分钟前", seconds / 60),
        3_600..86_400 => format!("{} 小时前", seconds / 3_600),
        _ => format!("{} 天前", seconds / 86_400),
    }
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_time_steps_through_units() {
        assert_eq!(relative_time(100, 130), "刚刚");
        assert_eq!(relative_time(0, 600), "10 分钟前");
        assert_eq!(relative_time(0, 7_200), "2 小时前");
        assert_eq!(relative_time(0, 172_800), "2 天前");
        assert_eq!(relative_time(500, 100), "刚刚");
    }

    #[test]
    fn polish_failures_say_what_to_do() {
        use crate::core::pi_one_shot::Error;
        assert_eq!(polish_error_message(Error::TimedOut), "优化超时，请重试");
        assert_eq!(
            polish_error_message(Error::InvalidPrompt),
            "内容太长，先精简一下再优化"
        );
        assert_eq!(
            polish_error_message(Error::ProviderUnavailable),
            "Pi 模型未配置，先检查模型设置"
        );
        assert_eq!(
            polish_error_message(Error::IncompleteRoute),
            "Pi 模型未配置，先检查模型设置"
        );
        assert_eq!(
            polish_error_message(Error::RuntimeUnavailable),
            "找不到 Pi 运行时，先完成 Pi 安装"
        );
        assert_eq!(
            polish_error_message(Error::InvalidOutput),
            "没能优化出结果，请重试"
        );
        for error in [
            Error::Cancelled,
            Error::Disabled,
            Error::Setup,
            Error::Process,
        ] {
            assert_eq!(polish_error_message(error), "优化失败，请稍后再试");
        }
    }

    #[test]
    fn a_title_leads_the_original_note() {
        assert_eq!(
            composed_original(Some("统一侧栏间距"), "把窄窗口下的间距统一。"),
            "统一侧栏间距\n\n把窄窗口下的间距统一。"
        );
        assert_eq!(
            composed_original(Some("  "), "把窄窗口下的间距统一。"),
            "把窄窗口下的间距统一。"
        );
        assert_eq!(
            composed_original(None, "把窄窗口下的间距统一。"),
            "把窄窗口下的间距统一。"
        );
        assert_eq!(composed_original(Some("相同内容"), "相同内容"), "相同内容");
    }

    #[test]
    fn infer_kind_classifies_common_chinese_drafts() {
        assert_eq!(infer_idea_kind("修复窄窗口下按钮重叠的问题"), IdeaKind::Bug);
        assert_eq!(
            infer_idea_kind("补齐 worktree 清理说明文档"),
            IdeaKind::Docs
        );
        assert_eq!(infer_idea_kind("重构侧栏用量缓存逻辑"), IdeaKind::Refactor);
        assert_eq!(infer_idea_kind("优化卡片悬停动画与间距"), IdeaKind::Enhance);
        assert_eq!(infer_idea_kind("支持导出任务快照"), IdeaKind::Feature);
    }
}
