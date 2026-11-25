//! The Inbox workbench: Emma ideas as tasks, handed to an agent for design
//! and then for implementation.
//!
//! This file is the shell — open/compose lifecycle, the frame, keyboard and
//! the helpers every part shares. The parts live beside it: `todo_chrome`
//! (header, project rail, composer), `todo_list`, `todo_board`, `todo_panel`.
//! State and actions are in `todo_state`; the model in `inbox_tasks`.

use gpui::{
    App, Context, Div, Focusable as _, FontWeight, Hsla, IntoElement, KeyDownEvent, ParentElement,
    Styled, Window, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::core::config::Config;
use crate::ui::{
    app::Tty7App,
    ideas::{IdeaKind, IdeaPriority},
    inbox_tasks::{Phase, Stage, Task, ViewMode},
    todo_board::BOARD_PAGE_WIDTH,
};

#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) board: Hsla,
    pub(crate) column: Hsla,
    pub(crate) card: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) chip: Hsla,
    pub(crate) line: Hsla,
    /// The quieter hairline inside columns and above the composer's actions.
    pub(crate) line_soft: Hsla,
    pub(crate) text: Hsla,
    pub(crate) sub: Hsla,
    /// Meta text that only needs to be found, not read: counts, group labels.
    pub(crate) faint: Hsla,
    /// Card hover edges and the composer's focus edge: a step above `line`.
    pub(crate) line_strong: Hsla,
    pub(crate) blue: Hsla,
    pub(crate) green: Hsla,
    pub(crate) red: Hsla,
}

impl Colors {
    pub(crate) fn new(cx: &App) -> Self {
        let dark = crate::ui::presets::surface_is_dark(cx.theme().background);
        let color =
            |dark_value, light_value| gpui::rgb(if dark { dark_value } else { light_value }).into();
        Self {
            board: color(0x0d0e12, 0xf6f6f8),
            column: color(0x15161b, 0xececf0),
            card: color(0x1b1c22, 0xffffff),
            hover: color(0x202128, 0xf0f0f3),
            chip: color(0x26272d, 0xe9e9ee),
            line: color(0x25262d, 0xe0e0e6),
            line_strong: color(0x343640, 0xd7d7de),
            line_soft: color(0x1e1f25, 0xeeeef2),
            text: color(0xe9eaef, 0x1c1c21),
            sub: color(0x8d8f9a, 0x6a6a74),
            faint: color(0x5d5f6a, 0x9a9aa4),
            blue: color(0x7aa2ff, 0x2563c9),
            green: color(0x45c48d, 0x16794b),
            red: color(0xff7a85, 0xc23535),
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
        self.remember_active_pane(window, cx);
        self.todo_open = true;
        self.recent_open = false;
        self.todo_focus.focus(window, cx);
        self.refresh_recent_ideas(cx);
        self.todo_start_polling(cx);
        cx.notify();
    }

    /// Unfolds the composer and puts the cursor in it. A draft survives a
    /// glance back at the terminal.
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
        self.todo_compose_open = true;
        self.todo_compose_error = None;
        self.todo_compose_title = None;
        self.todo_ui.compose_project_open = false;
        let handle = self.todo_compose.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn cancel_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_todo_polish();
        self.todo_compose_open = false;
        self.todo_compose_error = None;
        self.todo_compose_title = None;
        self.todo_ui.compose_project_open = false;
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

    /// Rewrites the draft through one isolated Pi call: the same note, said
    /// more clearly, with a short title for the idea's row. The answer only
    /// replaces text that still matches what the helper read.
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
        // The same route session titles use: an explicit title route, then the
        // user's default agent route, then Pi's own authenticated default.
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
        // The old name named the old draft; this call is replacing both.
        self.todo_compose_title = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // The helper blocks on a child process and its own poll
                    // loop; keep it off the executor's async workers.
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
                            // One surface: the rewrite takes the draft's place
                            // in the input, ready to be typed over.
                            app.todo_compose
                                .update(cx, |state, cx| state.set_value(polished.note, window, cx));
                            app.todo_compose_title = Some(polished.title.into());
                            // The type is Pi's to name; nobody picks it.
                            if let Some(kind) = polished
                                .kind
                                .as_deref()
                                .and_then(crate::ui::ideas::IdeaKind::from_key)
                            {
                                app.todo_compose_kind = Some(kind);
                            }
                            app.todo_compose_error = None;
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

    /// Writes the composer's text as a pending Emma idea. The store takes a
    /// lock and touches the disk, so the write runs in the background.
    pub(crate) fn submit_todo_compose(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_compose_busy {
            return;
        }
        self.invalidate_todo_polish();
        let note = self.todo_compose.read(cx).value().trim().to_string();
        if note.is_empty() {
            self.todo_compose_error = Some("先写点内容，再添加".into());
            cx.notify();
            return;
        }
        // The idea's row shows the first line of the original note, so the
        // title leads it; the understanding stays the note itself.
        let original = composed_original(self.todo_compose_title.as_deref(), &note);
        let project = self.todo_ui.compose_project.clone();
        // The kind is Pi's read of the note. A draft added without 优化 keeps
        // the badge honest rather than absent: a task is always one of five.
        let kind = Some(self.todo_compose_kind.unwrap_or_default());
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
                    crate::ui::ideas::create_idea(&original, &note, kind, priority, project)
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.todo_compose_busy = false;
                match result {
                    Ok(idea) => {
                        // Kind, priority and project stay: the next task is
                        // usually filed the same way.
                        app.todo_compose
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        app.todo_compose_title = None;
                        app.todo_compose_kind = None;
                        app.todo_ui.compose_project_open = false;
                        // A leftover filter or search would hide the new row.
                        if app.todo_project.is_some() && app.todo_project != idea.project_name {
                            app.todo_project = None;
                        }
                        app.todo_search
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        app.todo_ui.cursor = Some(idea.id);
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
                        || idea
                            .project_name
                            .as_ref()
                            .is_some_and(|name| name.to_lowercase().contains(&query)))
            })
            .collect()
    }

    /// Visible tasks of one board column, most urgent then most recent first.
    pub(crate) fn todo_group<'a>(&self, visible: &[&'a Task], stages: &[Stage]) -> Vec<&'a Task> {
        by_urgency(
            visible
                .iter()
                .copied()
                .filter(|task| stages.contains(&task.stage))
                .collect(),
        )
    }

    /// Visible tasks of one list group. An interrupted task needs the user
    /// as much as a failed one, so the list files it with them; the board
    /// keeps it in the column of the work it was doing.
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
            let ui = &mut self.todo_ui;
            if ui.panel.take().is_some() {
            } else if !ui.selected.is_empty() {
                ui.selected.clear();
            } else if self.todo_compose_open {
                self.cancel_todo_compose(window, cx);
            }
            window.focus(&self.todo_focus, cx);
            cx.notify();
            return;
        }
        // Letters are shortcuts only on the workbench itself; inside the
        // composer or the search box they are text.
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
            ViewMode::List => self.todo_list(&visible, cx).into_any_element(),
            ViewMode::Board => self.todo_board(&visible, cx).into_any_element(),
        };
        let panel = self
            .todo_ui
            .panel
            .as_deref()
            .and_then(|id| self.todo_ui.task(id));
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
            .child(self.todo_header(window, cx))
            .child(self.todo_filters(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        v_flex()
                            .id("todo-page")
                            .when(cfg!(test), |d| d.debug_selector(|| "todo-page".into()))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .min_h_0()
                            .when(matches!(self.todo_ui.index.view, ViewMode::Board), |page| {
                                // The board keeps four readable columns and
                                // leaves the extra window width as breathing
                                // room instead of stretching its cards.
                                page.w(px(BOARD_PAGE_WIDTH)).max_w_full().mx_auto()
                            })
                            .child(self.todo_composer(window, cx))
                            .child(content),
                    )
                    .when_some(panel, |row, task| row.child(self.todo_panel(task, cx))),
            )
            .child(self.todo_overlays(cx))
    }
}

// ---------------------------------------------------------------------------
// Shared pieces.

/// One short sentence for the composer. The raw reason goes to the log; the
/// note itself and the provider's stderr never reach the screen.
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

/// What Emma stores as the idea's original text: the title on its own line, so
/// the row's title is the title, then the note. Without a title the note is
/// the original, and the row falls back to showing the note itself.
fn composed_original(title: Option<&str>, note: &str) -> String {
    let title = title.map(str::trim).unwrap_or_default();
    if title.is_empty() {
        note.to_string()
    } else {
        format!("{title}\n\n{note}")
    }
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
        .rounded(px(13.))
        .items_center()
        .justify_center()
        .bg(fill)
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .cursor_pointer()
        .hover(|pill| pill.opacity(0.85))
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

/// 设计 / 实现 / 验收 as three short bars: filled when done, half-lit while
/// in flight, red where a run failed.
pub(crate) fn track(stage: Stage, phase: Option<Phase>, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::new(cx);
    let (done, active) = stage.track(phase);
    let ink = stage_ink(stage, cx);
    h_flex()
        .flex_shrink_0()
        .gap(px(3.))
        .children((0..3).map(move |segment| {
            let fill = if segment < done {
                if stage == Stage::Failed {
                    colors.sub
                } else {
                    ink
                }
            } else if segment == done && stage == Stage::Failed {
                colors.red
            } else if segment == done && active {
                ink.opacity(0.45)
            } else {
                colors.chip
            };
            div().w(px(14.)).h(px(4.)).rounded(px(2.)).bg(fill)
        }))
}

pub(crate) fn priority_bars(priority: IdeaPriority, ink: Hsla) -> impl IntoElement + use<> {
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

pub(crate) fn priority_label(priority: IdeaPriority) -> &'static str {
    match priority {
        IdeaPriority::High => "高",
        IdeaPriority::Medium => "中",
        IdeaPriority::Low => "低",
    }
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

/// The board card's date, as a page of the calendar would print it.
pub(crate) fn day_label(then: u64) -> String {
    // Civil date from days since the epoch, in UTC: the card only needs the
    // day, and a timestamp read from disk carries no zone to be wrong about.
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

/// Two letters of a project, for the board card's avatar.
pub(crate) fn project_mark(name: &str) -> String {
    let mut chars = name.chars();
    let first: String = chars.by_ref().take(2).collect();
    if first.is_empty() {
        "?".to_string()
    } else if first
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_uppercase())
    {
        first.to_uppercase()
    } else {
        first
    }
}

/// The avatar ink for a project: stable per name, so a project keeps its
/// colour across columns and sessions without a registry.
pub(crate) fn project_ink(name: &str, cx: &App) -> Hsla {
    let colors = Colors::new(cx);
    let palette = [
        colors.blue,
        kind_ink(IdeaKind::Feature, cx),
        kind_ink(IdeaKind::Docs, cx),
        kind_ink(IdeaKind::Refactor, cx),
        colors.red,
    ];
    let hash = name.bytes().fold(0u64, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u64)
    });
    palette[(hash % palette.len() as u64) as usize]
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

    /// Every 优化 failure leaves the draft alone and says what to do next, in
    /// one short Chinese sentence. Provider or runtime detail stays in the log.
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

    /// A title leads the stored original, because the row's title is its first
    /// line; the note follows on its own paragraph. Without a title the note
    /// stands alone.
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
    }
}
