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

use crate::ui::{
    app::Tty7App,
    ideas::{IdeaKind, IdeaPriority},
    inbox_tasks::{Phase, Stage, Task, ViewMode},
};

#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub(crate) board: Hsla,
    pub(crate) column: Hsla,
    pub(crate) card: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) chip: Hsla,
    pub(crate) line: Hsla,
    pub(crate) text: Hsla,
    pub(crate) sub: Hsla,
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
            board: color(0x17181c, 0xf6f6f8),
            column: color(0x1e1f24, 0xececf0),
            card: color(0x26272d, 0xffffff),
            hover: color(0x2b2c33, 0xf0f0f3),
            chip: color(0x31323a, 0xe9e9ee),
            line: color(0x2a2b31, 0xe0e0e6),
            text: color(0xececf0, 0x1c1c21),
            sub: color(0xa3a4ad, 0x6a6a74),
            blue: color(0x6aa6f8, 0x2563c9),
            green: color(0x45c48d, 0x16794b),
            red: color(0xf47c7c, 0xc23535),
        }
    }
}

/// List order: what needs the user first, finished work last.
pub(crate) const GROUPS: [(&str, &[Stage]); 6] = [
    ("需处理", &[Stage::Failed]),
    ("进行中", &[Stage::Designing, Stage::Building, Stage::Verifying]),
    ("已澄清", &[Stage::Designed]),
    ("待办", &[Stage::Todo]),
    ("已完成", &[Stage::Done]),
    ("已舍弃", &[Stage::Discarded]),
];

impl Tty7App {
    pub(crate) fn open_todo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_active_pane(window, cx);
        self.todo_open = true;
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
        let handle = self.todo_compose.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn cancel_todo_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.todo_compose_open = false;
        self.todo_compose_error = None;
        window.focus(&self.todo_focus, cx);
        cx.notify();
    }

    /// Writes the composer's text as a pending Emma idea. The store takes a
    /// lock and touches the disk, so the write runs in the background.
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
        let project = self.todo_ui.compose_project.clone();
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
                    Ok(idea) => {
                        // Kind, priority and project stay: the next task is
                        // usually filed the same way.
                        app.todo_compose
                            .update(cx, |state, cx| state.set_value("", window, cx));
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

    /// Ids in the order the list shows them, skipping folded groups: what
    /// J / K walk.
    fn todo_order(&self, cx: &App) -> Vec<String> {
        let visible = self.todo_visible(cx);
        GROUPS
            .iter()
            .filter(|(_, stages)| match stages[0] {
                Stage::Done => self.todo_ui.show_done,
                Stage::Discarded => self.todo_ui.show_discarded,
                _ => true,
            })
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

    pub(crate) fn render_todo(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.todo_key(ev, window, cx)
            }))
            .font_family(crate::ui::theme::stock_ui_font(cx))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(colors.board)
            .text_color(colors.text)
            .child(self.todo_header(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.todo_rail(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .min_h_0()
                            .child(self.todo_composer(cx))
                            .child(content),
                    )
                    .when_some(panel, |row, task| row.child(self.todo_panel(task, cx))),
            )
            .child(self.todo_overlays(cx))
    }
}

// ---------------------------------------------------------------------------
// Shared pieces.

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
                if stage == Stage::Failed { colors.sub } else { ink }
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
        IdeaKind::Feature => (0x6aa6f8, 0x2563c9),
        IdeaKind::Bug => (0xf47c7c, 0xc23535),
        IdeaKind::Enhance => (0x45c48d, 0x16794b),
        IdeaKind::Refactor => (0xbd93f7, 0x7442c4),
        IdeaKind::Docs => return Colors::new(cx).sub,
    };
    gpui::rgb(if dark { dark_ink } else { light_ink }).into()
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
}
