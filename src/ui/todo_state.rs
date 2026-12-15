//! The Inbox workbench's state and the actions that change it: refresh,
//! hand-off to an agent, jump to the running pane, discard and reopen.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, Bounds, Context, Pixels, Point, Window};

use crate::core::config::Config;
use crate::ui::app::Tty7App;
use crate::ui::ideas::{IdeaKind, IdeaStatus};
use crate::ui::inbox_tasks::{self as inbox, InboxAgent, InboxIndex, Phase, Task, ViewMode};

const POLL: Duration = Duration::from_secs(2);
const TOAST: Duration = Duration::from_secs(6);

pub(crate) struct TodoToast {
    pub(crate) text: String,
    /// Ideas a click on 撤销 sets back to pending.
    pub(crate) undo: Vec<String>,
    serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StatusFilter {
    Pending,
    Running,
    Paused,
    Closed,
}

impl StatusFilter {
    pub(crate) const ALL: [(Self, &'static str); 4] = [
        (Self::Pending, "待办"),
        (Self::Running, "进行中"),
        (Self::Paused, "已暂停"),
        (Self::Closed, "已关闭"),
    ];

    pub(crate) fn matches(self, task: &Task) -> bool {
        use crate::ui::inbox_tasks::Stage;
        // Terminal reports take precedence over an idea's stale running flag;
        // an interruption alone does not mean the user paused the task.
        if matches!(task.stage, Stage::Done | Stage::Discarded) {
            return self == Self::Closed;
        }
        match self {
            Self::Closed => false,
            Self::Paused => task.idea.status == IdeaStatus::Paused,
            Self::Pending => {
                task.idea.status != IdeaStatus::Paused
                    && matches!(task.stage, Stage::Todo | Stage::Designed)
            }
            Self::Running => {
                task.idea.status != IdeaStatus::Paused
                    && !matches!(task.stage, Stage::Todo | Stage::Designed)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TodoMenuKind {
    TaskKind(String),
    ComposeKind,
    ComposeProject,
}

#[derive(Clone, Debug)]
pub(crate) struct TodoMenu {
    pub(crate) kind: TodoMenuKind,
    /// Window-space position where the trigger was clicked.
    pub(crate) position: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct TodoUi {
    pub(crate) index: InboxIndex,
    loaded: bool,
    polling: bool,
    pub(crate) tasks: Vec<Task>,
    pub(crate) selected: BTreeSet<String>,
    pub(crate) cursor: Option<String>,
    /// The task whose detail panel is open.
    pub(crate) panel: Option<String>,
    /// The project a new task is filed under: `(name, path)`.
    pub(crate) compose_project: Option<(String, String)>,
    /// Legacy alias kept in sync when the project picker menu opens.
    pub(crate) compose_project_open: bool,
    /// Single active floating dropdown (kind picker on a card/panel/composer or
    /// project picker inside the inline composer).
    pub(crate) menu: Option<TodoMenu>,
    /// Last painted window bounds of `todo-workbench`, used to place floating
    /// dropdown menus in workbench-local coordinates without scroll clipping.
    pub(crate) workbench_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Board columns the user explicitly collapsed into 44px vertical rails.
    pub(crate) collapsed_lanes: BTreeSet<StatusFilter>,
    /// Empty auto-collapsed lanes (`Paused`) the user explicitly expanded.
    pub(crate) expanded_empty_lanes: BTreeSet<StatusFilter>,
    pub(crate) filter_kind: Option<crate::ui::ideas::IdeaKind>,
    pub(crate) project_filter_expanded: bool,
    /// Bumped on every 列表/看板 switch so each swap gets its own fade
    /// instead of reusing the previous one's finished clock.
    pub(crate) view_gen: u64,
    /// Panes this window started for a task, for 跳转.
    panes: HashMap<String, gpui::EntityId>,
    /// Tasks whose prompt file is being written, on their way to an agent.
    handing: BTreeSet<String>,
    /// Counts refreshes started; only the latest one's result is applied.
    refresh_gen: u64,
    /// The refresh whose result is on screen.
    refresh_applied: u64,
    pub(crate) toast: Option<TodoToast>,
    toast_serial: u64,
}

impl TodoUi {
    pub(crate) fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id() == id)
    }

    /// Empty `已暂停` auto-folds into a narrow vertical rail unless expanded;
    /// any column folded by the user stays folded until clicked open.
    pub(crate) fn lane_collapsed(&self, lane: StatusFilter, count: usize) -> bool {
        if self.collapsed_lanes.contains(&lane) {
            return true;
        }
        lane == StatusFilter::Paused && count == 0 && !self.expanded_empty_lanes.contains(&lane)
    }

    pub(crate) fn collapse_lane(&mut self, lane: StatusFilter) {
        self.collapsed_lanes.insert(lane);
        self.expanded_empty_lanes.remove(&lane);
    }

    pub(crate) fn expand_lane(&mut self, lane: StatusFilter) {
        self.collapsed_lanes.remove(&lane);
        self.expanded_empty_lanes.insert(lane);
    }

    pub(crate) fn close_menu(&mut self) {
        self.menu = None;
        self.compose_project_open = false;
    }
}

/// One agent launch: a single task to clarify, or every selected clarified
/// task to run together.
struct Handoff {
    ids: Vec<String>,
    /// The projects the tasks belong to.
    projects: Vec<String>,
    /// The prompt file's name, without extension.
    name: String,
    prompt: String,
}

impl Tty7App {
    /// Re-read ideas, the index and every report. Called at startup, after
    /// each action, and by the poll loop while the workbench is showing.
    ///
    /// Each call is numbered. A result is applied only while its number is
    /// still the latest, so a slow read started before an action can never
    /// paint over what a later read found.
    pub(crate) fn todo_refresh(&mut self, cx: &mut Context<Self>) {
        self.todo_ui.refresh_gen += 1;
        let generation = self.todo_ui.refresh_gen;
        let index = self.todo_ui.loaded.then(|| self.todo_ui.index.clone());
        cx.spawn(async move |this, cx| {
            let (index, ideas, tasks) = cx
                .background_spawn(async move {
                    let index = index.unwrap_or_else(inbox::load_index);
                    let ideas = crate::ui::ideas::scan_ideas(None);
                    let tasks = inbox::build_tasks(ideas.clone(), &index);
                    (index, ideas, tasks)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.todo_ui.refresh_gen != generation {
                    return;
                }
                app.todo_ui.refresh_applied = generation;
                // The index is read from disk once; a superseded first read
                // leaves that to the next one.
                if !std::mem::replace(&mut app.todo_ui.loaded, true) {
                    app.todo_ui.index = index;
                }
                app.todo_ideas = ideas;
                let ui = &mut app.todo_ui;
                ui.tasks = tasks;
                let alive = |id: &String| ui.tasks.iter().any(|task| task.id() == id);
                ui.selected = ui.selected.iter().filter(|id| alive(id)).cloned().collect();
                if ui.panel.as_ref().is_some_and(|id| !alive(id)) {
                    ui.panel = None;
                }
                // A cursor on a task that is gone would leave Enter opening a
                // panel that cannot be drawn, and the first Escape eating the
                // key to dismiss it.
                if ui.cursor.as_ref().is_some_and(|id| !alive(id)) {
                    ui.cursor = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reports change on disk without tty7 hearing about it, so the open
    /// workbench re-reads them on a slow beat and stops when it closes.
    pub(crate) fn todo_start_polling(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.todo_ui.polling, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let open = this.update(cx, |app, cx| {
                    if app.todo_open {
                        // A beat never supersedes a read still in flight, or
                        // a disk slower than the beat would starve the list.
                        if app.todo_ui.refresh_applied == app.todo_ui.refresh_gen {
                            app.todo_refresh(cx);
                        }
                    } else {
                        app.todo_ui.polling = false;
                    }
                    app.todo_open
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn todo_set_view(&mut self, view: ViewMode, cx: &mut Context<Self>) {
        if self.todo_ui.index.view != view {
            self.todo_ui.view_gen += 1;
        }
        self.todo_ui.index.view = view;
        self.todo_save_index(cx);
        cx.notify();
    }

    pub(crate) fn todo_set_agent(&mut self, agent: InboxAgent, cx: &mut Context<Self>) {
        self.todo_ui.index.agent = agent;
        self.todo_save_index(cx);
        cx.notify();
    }

    fn todo_save_index(&self, cx: &mut Context<Self>) {
        let index = self.todo_ui.index.clone();
        cx.background_spawn(async move { inbox::save_index(&index) })
            .detach();
    }

    pub(crate) fn todo_toast(
        &mut self,
        text: impl Into<String>,
        undo: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.todo_ui.toast_serial += 1;
        let serial = self.todo_ui.toast_serial;
        self.todo_ui.toast = Some(TodoToast {
            text: text.into(),
            undo,
            serial,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .todo_ui
                    .toast
                    .as_ref()
                    .is_some_and(|t| t.serial == serial)
                {
                    app.todo_ui.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Hand tasks to an agent, always in the home repo. Clarifying opens one
    /// agent per task. Running opens a single agent and gives it every
    /// selected clarified task to carry through under Emma's `automate`
    /// orchestration; a task that was never clarified does not go. The
    /// prompt files are written off the main thread,
    /// then the agents launch.
    pub(crate) fn todo_handoff(
        &mut self,
        ids: Vec<String>,
        phase: Phase,
        agent: InboxAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(home) = self.todo_ui.index.home_dir() else {
            self.todo_toast("找不到 home 目录", Vec::new(), cx);
            return;
        };
        let mut ready: Vec<&Task> = Vec::new();
        let mut hint = None;
        for id in &ids {
            // A second click while the first is still writing.
            if self.todo_ui.handing.contains(id) {
                continue;
            }
            let Some(task) = self.todo_ui.task(id) else {
                continue;
            };
            if phase == Phase::Build && task.stage == inbox::Stage::Todo {
                hint = Some("先澄清任务");
                continue;
            }
            ready.push(task);
        }
        let projects = |tasks: &[&Task]| {
            let mut projects: Vec<String> = Vec::new();
            for path in tasks
                .iter()
                .filter_map(|task| task.idea.project_path.clone())
            {
                if !projects.contains(&path) {
                    projects.push(path);
                }
            }
            projects
        };
        let mut jobs: Vec<Handoff> = Vec::new();
        match phase {
            Phase::Design => {
                for task in &ready {
                    jobs.push(Handoff {
                        ids: vec![task.id().to_string()],
                        projects: projects(&[*task]),
                        name: format!("{}-design", task.id()),
                        prompt: inbox::clarify_prompt(&task.idea),
                    });
                }
            }
            Phase::Build if ready.is_empty() => {}
            Phase::Build => jobs.push(Handoff {
                ids: ready.iter().map(|task| task.id().to_string()).collect(),
                projects: projects(&ready),
                name: format!("automate-{}", uuid::Uuid::new_v4()),
                prompt: inbox::automate_prompt(&home, &ready),
            }),
        }
        cx.notify();
        if jobs.is_empty() {
            if let Some(hint) = hint {
                self.todo_toast(hint, Vec::new(), cx);
            }
            return;
        }
        for id in jobs.iter().flat_map(|job| &job.ids) {
            self.todo_ui.handing.insert(id.clone());
        }
        cx.spawn_in(window, async move |this, cx| {
            let ready_home = home.clone();
            let jobs = cx
                .background_spawn(async move {
                    let synced = std::fs::create_dir_all(&ready_home)
                        .map_err(|error| format!("无法创建 home 目录: {error}"));
                    jobs.into_iter()
                        .map(|job| {
                            let file = synced
                                .clone()
                                .and_then(|()| inbox::write_prompt_file(&job.name, &job.prompt));
                            (job, file)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.todo_launch(home, jobs, phase, agent, hint, window, cx)
            });
        })
        .detach();
    }

    /// The second half of a hand-off: prompts are on disk, open the agents
    /// and record what was started.
    fn todo_launch(
        &mut self,
        home: std::path::PathBuf,
        jobs: Vec<(Handoff, Result<std::path::PathBuf, String>)>,
        phase: Phase,
        agent: InboxAgent,
        hint: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for id in jobs.iter().flat_map(|(job, _)| &job.ids) {
            self.todo_ui.handing.remove(id);
        }
        let mut started = 0;
        let mut failure = None;
        for (job, file) in jobs {
            let Handoff {
                ids,
                projects,
                name,
                ..
            } = job;
            // Discarded or deleted while the prompt was being written.
            let ids: Vec<String> = ids
                .into_iter()
                .filter(|id| {
                    self.todo_ui
                        .task(id)
                        .is_some_and(|task| task.stage != inbox::Stage::Discarded)
                })
                .collect();
            if ids.is_empty() {
                continue;
            }
            let file = match file {
                Ok(file) => file,
                Err(error) => {
                    failure = Some(error);
                    continue;
                }
            };
            let pointer = inbox::pointer_prompt(&file);
            let mode = ["--emma-mode".to_string(), phase.key().to_string()];
            let args: Vec<String> = match (agent, phase) {
                // Claude only reaches outside its cwd where it is told to.
                (InboxAgent::Claude, _) => projects
                    .into_iter()
                    .flat_map(|project| ["--add-dir".to_string(), project])
                    .chain([pointer])
                    .collect(),
                (InboxAgent::Pi, _) => mode.into_iter().chain([pointer]).collect(),
            };
            let Some(pane) = self.launch_inbox_agent(home.clone(), agent, args, window, cx) else {
                failure = Some("无法打开 Agent 窗口".to_string());
                break;
            };
            let started_at = crate::ui::todo::unix_now();
            let config = cx.global::<Config>();
            let model = config.agent_model.clone();
            let thinking = config.agent_effort.clone();
            for id in ids {
                let record = inbox::TaskRecord {
                    phase,
                    agent,
                    started_at,
                    batch: (phase == Phase::Build).then(|| name.clone()),
                    model: model.clone(),
                    thinking: thinking.clone(),
                };
                self.todo_ui.index.since.insert(id.clone(), started_at);
                self.todo_ui.index.records.insert(id.clone(), record);
                self.todo_ui.panes.insert(id.clone(), pane);
                self.todo_ui.selected.remove(&id);
                started += 1;
            }
        }
        if started > 0 {
            self.todo_save_index(cx);
        }
        // The last tab opened is in front; the workbench stays one click
        // away and its rows now read 澄清中 / 执行中.
        self.todo_refresh(cx);
        let verb = match phase {
            Phase::Design => "澄清",
            Phase::Build => "执行",
        };
        let text = match (started, hint, failure) {
            (_, _, Some(error)) => error,
            (0, None, None) => return,
            (0, Some(hint), None) => hint.to_string(),
            (n, _, None) => format!("已交给 {} {verb} · {n} 项", agent.label()),
        };
        self.todo_toast(text, Vec::new(), cx);
    }

    /// The pane running `id`, if this window still has it: the one tty7
    /// started, else whichever pane's agent reports the task's session.
    pub(crate) fn todo_pane(&self, id: &str, cx: &gpui::App) -> Option<gpui::EntityId> {
        if let Some(pane) = self.todo_ui.panes.get(id).copied()
            && self.has_pane(pane)
        {
            return Some(pane);
        }
        let session = self.todo_ui.task(id)?.report.as_ref()?.session_id.clone()?;
        self.pane_for_agent_session(&session, cx)
    }

    /// In flight on paper, but no pane in this window is running it: the
    /// agent's tab was closed or tty7 restarted. Reads 已中断, sorts with
    /// what needs the user, and offers 继续.
    pub(crate) fn todo_interrupted(&self, task: &Task, cx: &gpui::App) -> bool {
        task.stage.running()
            && !self.todo_ui.handing.contains(task.id())
            && self.todo_pane(task.id(), cx).is_none()
    }

    /// The status word and its ink, as every view shows them.
    pub(crate) fn todo_status(&self, task: &Task, cx: &gpui::App) -> (&'static str, gpui::Hsla) {
        let colors = crate::ui::todo::Colors::new(cx);
        if task.idea.status == IdeaStatus::Paused {
            ("已暂停", colors.amber)
        } else if self.todo_interrupted(task, cx) {
            ("已中断", colors.red)
        } else if task.waiting() {
            ("待决策", colors.amber)
        } else {
            (
                task.stage.label(),
                crate::ui::todo::stage_ink(task.stage, cx),
            )
        }
    }

    /// Model and reasoning effort shown in a task's header: live session first,
    /// then the hand-off snapshot in `inbox.json`.
    pub(crate) fn todo_model_thinking(
        &self,
        task: &Task,
        cx: &gpui::App,
    ) -> (Option<String>, Option<String>) {
        if let Some(pane) = self.todo_pane(task.id(), cx) {
            let (live_model, live_thinking) = self.pane_agent_model_thinking(pane, cx);
            if live_model.is_some() || live_thinking.is_some() {
                return (
                    live_model.or_else(|| task.record.as_ref().and_then(|r| r.model.clone())),
                    live_thinking.or_else(|| task.record.as_ref().and_then(|r| r.thinking.clone())),
                );
            }
        }
        match &task.record {
            Some(record) => (record.model.clone(), record.thinking.clone()),
            None => (None, None),
        }
    }

    /// A task with a live pane has an agent working on it; discarding it
    /// would leave that agent running. Jump there and stop it first.
    pub(crate) fn todo_can_discard(&self, task: &Task, cx: &gpui::App) -> bool {
        task.stage != inbox::Stage::Discarded
            && !(task.stage.running() && self.todo_pane(task.id(), cx).is_some())
    }

    /// What the sidebar badge counts: failed and interrupted tasks.
    pub(crate) fn todo_attention(&self, cx: &gpui::App) -> usize {
        self.todo_ui
            .tasks
            .iter()
            .filter(|task| {
                task.stage == inbox::Stage::Failed
                    || task.waiting()
                    || self.todo_interrupted(task, cx)
            })
            .count()
    }

    /// Projects a task can be filed under, `(name, path)`: the window's
    /// workspace, then every project an idea already names.
    pub(crate) fn todo_known_projects(&self, cx: &gpui::App) -> Vec<(String, String)> {
        let workspace = self.recent_workspace_key(cx).map(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            (name, path.display().to_string())
        });
        let mut projects: Vec<(String, String)> = Vec::new();
        let known =
            self.todo_ui
                .compose_project
                .iter()
                .cloned()
                .chain(workspace)
                .chain(self.todo_ideas.iter().filter_map(|idea| {
                    Some((idea.project_name.clone()?, idea.project_path.clone()?))
                }));
        for project in known {
            if !projects.iter().any(|(_, path)| *path == project.1) {
                projects.push(project);
            }
        }
        projects
    }

    /// Bind a task filed without a project to one, so it can be handed off.
    pub(crate) fn todo_assign_project(
        &mut self,
        id: String,
        project: (String, String),
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    crate::ui::ideas::set_idea_project(&id, &project.0, &project.1)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Err(error) = result {
                    app.todo_toast(error, Vec::new(), cx);
                }
                app.todo_refresh(cx);
            });
        })
        .detach();
    }

    pub(crate) fn todo_jump(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let jumped = self
            .todo_pane(id, cx)
            .is_some_and(|pane| self.jump_to_pane(pane, window, cx));
        if !jumped {
            self.todo_toast("Agent 窗口已关闭", Vec::new(), cx);
        }
    }

    /// Pick a failed or orphaned task up again. While the agent that ran it
    /// is still open, that means going to its tab. Once it is gone, the
    /// phase runs again with the agent it had — and for a run, everything
    /// left unfinished from the same batch goes to one agent together.
    pub(crate) fn todo_retry(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.todo_pane(id, cx).is_some() {
            self.todo_jump(id, window, cx);
            return;
        }
        let Some(task) = self.todo_ui.task(id) else {
            return;
        };
        let phase = task.phase().unwrap_or(Phase::Build);
        let agent = task
            .record
            .as_ref()
            .map_or(self.todo_ui.index.agent, |record| record.agent);
        let batch = task
            .record
            .as_ref()
            .filter(|record| record.phase == Phase::Build)
            .and_then(|record| record.batch.clone());
        let mut ids = vec![id.to_string()];
        if let (Phase::Build, Some(batch)) = (phase, batch) {
            for other in &self.todo_ui.tasks {
                let same = other
                    .record
                    .as_ref()
                    .is_some_and(|r| r.phase == Phase::Build && r.batch.as_ref() == Some(&batch));
                let unfinished = other.stage == inbox::Stage::Failed || other.stage.running();
                if same
                    && unfinished
                    && other.id() != id
                    && self.todo_pane(other.id(), cx).is_none()
                {
                    ids.push(other.id().to_string());
                }
            }
        }
        self.todo_handoff(ids, phase, agent, window, cx);
    }

    pub(crate) fn todo_discard(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        // Checked again here: a pane may have come alive since the button
        // was drawn.
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| {
                self.todo_ui
                    .task(id)
                    .is_some_and(|task| self.todo_can_discard(task, cx))
            })
            .collect();
        let count = ids.len();
        if count == 0 {
            return;
        }
        for id in &ids {
            self.todo_ui.selected.remove(id);
        }
        self.todo_write_status(ids.clone(), IdeaStatus::Discarded, cx);
        self.todo_toast(format!("已舍弃 {count} 项"), ids, cx);
    }

    /// 撤销 on the discard toast: the status goes back and nothing else
    /// changes, so the task returns to exactly the stage it was in.
    pub(crate) fn todo_undo_discard(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        self.todo_ui.toast = None;
        self.todo_write_status(ids, IdeaStatus::Pending, cx);
    }

    /// 重开 on a discarded row: back to 待办. The hand-off record goes, and
    /// reports written before now stop counting.
    pub(crate) fn todo_reopen(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let now = crate::ui::todo::unix_now();
        for id in &ids {
            self.todo_ui.index.records.remove(id);
            self.todo_ui.index.since.insert(id.clone(), now);
        }
        self.todo_save_index(cx);
        self.todo_ui.toast = None;
        self.todo_write_status(ids, IdeaStatus::Pending, cx);
    }

    pub(crate) fn todo_write_status(
        &mut self,
        ids: Vec<String>,
        status: IdeaStatus,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let error = cx
                .background_spawn(async move {
                    ids.iter()
                        .find_map(|id| crate::ui::ideas::set_idea_status(id, status).err())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(error) = error {
                    app.todo_toast(error, Vec::new(), cx);
                }
                app.todo_refresh(cx);
            });
        })
        .detach();
    }

    /// Update an existing idea's `kind` frontmatter from the dropdown pill.
    pub(crate) fn todo_set_kind(&mut self, id: String, kind: IdeaKind, cx: &mut Context<Self>) {
        let prev = self.todo_ui.task(&id).and_then(|t| t.idea.kind);
        if prev == Some(kind) {
            return;
        }
        if let Some(task) = self.todo_ui.tasks.iter_mut().find(|t| t.id() == id) {
            task.idea.kind = Some(kind);
        }
        let label = crate::ui::todo::todo_kind_label(kind);
        self.todo_toast(format!("类型已改为「{label}」"), Vec::new(), cx);
        let id_bg = id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { crate::ui::ideas::set_idea_kind(&id_bg, kind) })
                .await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => app.todo_refresh(cx),
                Err(error) => {
                    if let Some(task) = app.todo_ui.tasks.iter_mut().find(|t| t.id() == id) {
                        task.idea.kind = prev;
                    }
                    app.todo_toast(error, Vec::new(), cx);
                }
            });
        })
        .detach();
    }

    /// Pause a task (moves it to `已暂停` and opens the lane if it was folded).
    pub(crate) fn todo_pause(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(task) = self.todo_ui.tasks.iter_mut().find(|t| t.id() == id) {
            task.idea.status = IdeaStatus::Paused;
        }
        self.todo_ui.expand_lane(StatusFilter::Paused);
        self.todo_write_status(vec![id], IdeaStatus::Paused, cx);
        self.todo_toast("已移至「已暂停」", Vec::new(), cx);
    }

    /// Drag-and-drop a board card onto another status column.
    pub(crate) fn todo_move_to_lane(
        &mut self,
        id: String,
        target: StatusFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.todo_ui.task(&id).cloned() else {
            return;
        };
        if target.matches(&task) {
            return;
        }
        self.todo_ui.expand_lane(target);
        match target {
            StatusFilter::Pending => {
                self.todo_reopen(vec![id], cx);
                self.todo_toast("已移至「待办」", Vec::new(), cx);
            }
            StatusFilter::Running => {
                let agent = self.todo_ui.index.agent;
                if task.idea.status == IdeaStatus::Paused {
                    self.todo_write_status(vec![id.clone()], IdeaStatus::Pending, cx);
                    self.todo_retry(&id, window, cx);
                } else if task.stage == inbox::Stage::Designed {
                    self.todo_handoff(vec![id], Phase::Build, agent, window, cx);
                } else {
                    self.todo_handoff(vec![id], Phase::Design, agent, window, cx);
                }
            }
            StatusFilter::Paused => {
                self.todo_pause(id, cx);
            }
            StatusFilter::Closed => {
                self.todo_write_status(vec![id], IdeaStatus::Implemented, cx);
                self.todo_toast("已移至「已关闭」", Vec::new(), cx);
            }
        }
    }

    pub(crate) fn todo_copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.todo_toast("已复制", Vec::new(), cx);
    }
}
