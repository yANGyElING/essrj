//! The Inbox's task model: an Emma idea plus what tty7 knows about the agent
//! run it was handed to.
//!
//! Three sources meet here. The idea file (`~/.emma/ideas/<id>.md`) is the
//! task itself. The tty7 index (`<config>/inbox.json`) remembers which agent a
//! task was handed to and for which phase. The Emma report
//! (`<home>/.emma/inbox/<id>.json`) is what the agent side writes as the
//! run advances — see `docs/inbox-emma-requirements.md` for that contract.
//!
//! Every agent runs in one home repo, whatever project a task belongs to.
//! Its README lists the projects; the task names its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ui::ideas::{IdeaEntry, IdeaStatus};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InboxAgent {
    #[default]
    Pi,
    Claude,
}

impl InboxAgent {
    pub(crate) const ALL: [Self; 2] = [Self::Pi, Self::Claude];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Pi => "Pi",
            Self::Claude => "Claude",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Design,
    Build,
}

impl Phase {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Build => "automate",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ViewMode {
    #[default]
    List,
    Board,
}

/// What tty7 remembers about the last hand-off of one task.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskRecord {
    pub(crate) phase: Phase,
    pub(crate) agent: InboxAgent,
    pub(crate) started_at: u64,
    /// Shared by tasks handed to the same automate agent.
    #[serde(default)]
    pub(crate) batch: Option<String>,
    /// Model snapshot when the task was handed off.
    #[serde(default)]
    pub(crate) model: Option<String>,
    /// Reasoning / thinking effort snapshot when the task was handed off.
    #[serde(default)]
    pub(crate) thinking: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InboxIndex {
    #[serde(default)]
    pub(crate) view: ViewMode,
    #[serde(default)]
    pub(crate) agent: InboxAgent,
    #[serde(default)]
    pub(crate) records: BTreeMap<String, TaskRecord>,
    /// When a task was last handed off or reopened, unix seconds. Reports
    /// written before that belong to a run that is over.
    #[serde(default, alias = "reopened")]
    pub(crate) since: BTreeMap<String, u64>,
    /// The home repo every agent is started in. Unset means `~/emma-home`.
    #[serde(default)]
    pub(crate) home: Option<String>,
}

impl InboxIndex {
    /// The one directory every Inbox agent runs in. Its README lists the
    /// projects; reports and PRDs live under its `.emma`.
    pub(crate) fn home_dir(&self) -> Option<PathBuf> {
        if let Some(home) = self.home.as_deref().filter(|home| !home.trim().is_empty()) {
            return Some(PathBuf::from(home));
        }
        let key = if cfg!(unix) { "HOME" } else { "USERPROFILE" };
        std::env::var_os(key).map(|user| PathBuf::from(user).join("emma-home"))
    }
}

fn index_path() -> Option<PathBuf> {
    tty7_core::core::config::config_path("inbox.json")
}

pub(crate) fn load_index() -> InboxIndex {
    index_path()
        .map(|path| load_index_from(&path))
        .unwrap_or_default()
}

fn load_index_from(path: &Path) -> InboxIndex {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(tty7_core::core::config::strip_bom(&text)).ok())
        .unwrap_or_default()
}

pub(crate) fn save_index(index: &InboxIndex) {
    if let Some(path) = index_path() {
        let _ = save_index_to(&path, index);
    }
}

fn save_index_to(path: &Path, index: &InboxIndex) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(index).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, path)
}

// ---------------------------------------------------------------------------
// The report Emma (or the Claude-side skill) writes while a task runs.

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReportStage {
    Design,
    Implement,
    Verify,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReportStatus {
    Running,
    Waiting,
    Done,
    Failed,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportVerify {
    #[serde(default)]
    pub(crate) passed: bool,
    #[serde(default)]
    pub(crate) summary: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportCommit {
    pub(crate) hash: String,
    #[serde(default)]
    pub(crate) message: String,
    #[serde(default)]
    pub(crate) time: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportPr {
    pub(crate) number: u64,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) branch: Option<String>,
    #[serde(default)]
    pub(crate) base: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
}

/// Unknown fields are tolerated on purpose: the report is Emma's file and may
/// grow without tty7 dropping the row.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskReport {
    pub(crate) stage: ReportStage,
    pub(crate) status: ReportStatus,
    #[serde(default)]
    pub(crate) agent: Option<String>,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) session_file: Option<String>,
    #[serde(default)]
    pub(crate) prd_path: Option<String>,
    #[serde(default)]
    pub(crate) verify: Option<ReportVerify>,
    #[serde(default)]
    pub(crate) commits: Vec<ReportCommit>,
    #[serde(default)]
    pub(crate) pr: Option<ReportPr>,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) updated_at: Option<String>,
}

pub(crate) fn report_path(home: &Path, idea_id: &str) -> PathBuf {
    home.join(".emma")
        .join("inbox")
        .join(format!("{idea_id}.json"))
}

/// The report and the moment it was written, unix seconds: its own
/// `updatedAt`, else the file's modification time.
fn read_report(home: &Path, idea_id: &str) -> Option<(TaskReport, u64)> {
    let path = report_path(home, idea_id);
    let text = std::fs::read_to_string(&path).ok()?;
    let report: TaskReport =
        serde_json::from_str(tty7_core::core::config::strip_bom(&text)).ok()?;
    let written = report
        .updated_at
        .as_deref()
        .and_then(crate::ui::recent_sessions::iso_unix_seconds_public)
        .or_else(|| {
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some(
                modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs(),
            )
        })
        .unwrap_or(0);
    Some((report, written))
}

// ---------------------------------------------------------------------------
// Stage: the one word the Inbox shows for a task.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    Todo,
    Designing,
    Designed,
    Building,
    Verifying,
    Done,
    Failed,
    Discarded,
}

impl Stage {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Todo => "待办",
            Self::Designing => "澄清中",
            Self::Designed => "已澄清",
            Self::Building => "执行中",
            Self::Verifying => "验收中",
            Self::Done => "已完成",
            Self::Failed => "需处理",
            Self::Discarded => "已舍弃",
        }
    }

    /// An agent is supposed to be working on it right now.
    pub(crate) fn running(self) -> bool {
        matches!(self, Self::Designing | Self::Building | Self::Verifying)
    }

    /// Open work: everything the header's "未完成" count includes.
    pub(crate) fn open(self) -> bool {
        !matches!(self, Self::Done | Self::Discarded)
    }

    /// How many of the three track segments (设计 / 实现 / 验收) are complete,
    /// and whether the next one is in flight.
    pub(crate) fn track(self, phase: Option<Phase>) -> (usize, bool) {
        match self {
            Self::Todo | Self::Discarded => (0, false),
            Self::Designing => (0, true),
            Self::Designed => (1, false),
            Self::Building => (1, true),
            Self::Verifying => (2, true),
            Self::Done => (3, false),
            Self::Failed => match phase {
                Some(Phase::Build) => (1, false),
                _ => (0, false),
            },
        }
    }
}

pub(crate) fn derive_stage(
    status: IdeaStatus,
    record: Option<&TaskRecord>,
    report: Option<&TaskReport>,
) -> Stage {
    match status {
        IdeaStatus::Discarded => return Stage::Discarded,
        IdeaStatus::Implemented => return Stage::Done,
        _ => {}
    }
    if let Some(report) = report {
        use ReportStage as S;
        use ReportStatus as T;
        // A record for a build newer than a finished design report means the
        // build was just handed off and Emma has not written yet.
        let build_pending = matches!(record, Some(r) if r.phase == Phase::Build);
        return match (report.stage, report.status) {
            (_, T::Failed) => Stage::Failed,
            (S::Design, T::Done) if build_pending => Stage::Building,
            (S::Design, T::Done) => Stage::Designed,
            (S::Design, _) => Stage::Designing,
            (S::Implement, T::Done) => Stage::Verifying,
            (S::Implement, _) => Stage::Building,
            (S::Verify, T::Done) => Stage::Done,
            (S::Verify, _) => Stage::Verifying,
        };
    }
    match (record.map(|r| r.phase), status) {
        (Some(Phase::Design), _) => Stage::Designing,
        (Some(Phase::Build), _) => Stage::Building,
        (None, IdeaStatus::Running) => Stage::Building,
        (None, IdeaStatus::Paused) => Stage::Failed,
        (None, _) => Stage::Todo,
    }
}

/// One Inbox row: the idea and everything derived for it.
#[derive(Clone, Debug)]
pub(crate) struct Task {
    pub(crate) idea: IdeaEntry,
    pub(crate) stage: Stage,
    pub(crate) record: Option<TaskRecord>,
    /// The current run's report. One written before the last hand-off is not
    /// kept here: it no longer says where the task stands.
    pub(crate) report: Option<TaskReport>,
    /// The PRD a report named, current or earlier.
    pub(crate) prd: Option<String>,
    /// Latest moment anything about the task changed, unix seconds.
    pub(crate) updated_at: u64,
}

impl Task {
    pub(crate) fn id(&self) -> &str {
        &self.idea.id
    }

    pub(crate) fn phase(&self) -> Option<Phase> {
        match self.report.as_ref().map(|r| r.stage) {
            Some(ReportStage::Design) => Some(Phase::Design),
            Some(_) => Some(Phase::Build),
            None => self.record.as_ref().map(|r| r.phase),
        }
    }

    /// The agent has asked something and is waiting for the user.
    pub(crate) fn waiting(&self) -> bool {
        self.stage.running()
            && self
                .report
                .as_ref()
                .is_some_and(|report| report.status == ReportStatus::Waiting)
    }

    pub(crate) fn agent_label(&self) -> Option<String> {
        self.report
            .as_ref()
            .and_then(|r| r.agent.clone())
            .or_else(|| self.record.as_ref().map(|r| r.agent.label().to_string()))
    }

    /// The CLI agent brand behind this task, if one has run or been recorded.
    pub(crate) fn agent_kind(&self) -> Option<crate::core::cli_agent::CLIAgent> {
        use crate::core::cli_agent::CLIAgent;
        if let Some(name) = self.report.as_ref().and_then(|r| r.agent.as_deref()) {
            let lower = name.trim().to_ascii_lowercase();
            if lower.contains("claude") {
                return Some(CLIAgent::Claude);
            }
            if lower.contains("codex") {
                return Some(CLIAgent::Codex);
            }
            if lower == "pi" || lower.contains("pi-") {
                return Some(CLIAgent::Pi);
            }
        }
        self.record.as_ref().map(|record| match record.agent {
            InboxAgent::Pi => CLIAgent::Pi,
            InboxAgent::Claude => CLIAgent::Claude,
        })
    }

    /// The project's leaf directory name (e.g. `essrj`), falling back to the
    /// stored display name when no path is recorded.
    pub(crate) fn project_dir(&self) -> Option<String> {
        self.idea
            .project_path
            .as_deref()
            .and_then(|path| Path::new(path).file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.trim().is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| self.idea.project_name.clone())
    }

    pub(crate) fn error(&self) -> Option<String> {
        if self.stage != Stage::Failed {
            return None;
        }
        let report = self.report.as_ref();
        report
            .and_then(|r| r.error.clone())
            .or_else(|| report.and_then(|r| r.verify.as_ref()?.summary.clone()))
            .or_else(|| Some("任务已暂停，等待处理".to_string()))
    }
}

/// Join the ideas with the index and the home repo's reports. Blocking file
/// reads — call it off the main thread.
pub(crate) fn build_tasks(ideas: Vec<IdeaEntry>, index: &InboxIndex) -> Vec<Task> {
    let home = index.home_dir();
    ideas
        .into_iter()
        .map(|idea| {
            let record = index.records.get(&idea.id).cloned();
            let found = home.as_deref().and_then(|home| read_report(home, &idea.id));
            let reported = found.as_ref().map_or(0, |(_, written)| *written);
            let prd = found
                .as_ref()
                .and_then(|(report, _)| report.prd_path.clone());
            let since = index.since.get(&idea.id).copied().unwrap_or(0);
            let report = found
                .filter(|(_, written)| *written >= since)
                .map(|(report, _)| report);
            let stage = derive_stage(idea.status, record.as_ref(), report.as_ref());
            let updated_at = idea
                .created_at
                .max(reported)
                .max(record.as_ref().map_or(0, |r| r.started_at));
            Task {
                idea,
                stage,
                record,
                report,
                prd,
                updated_at,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Prompts handed to the agent.

/// One task handed over for clarification. Emma's own orchestration decides
/// how; tty7 only says what the user asked for.
pub(crate) fn clarify_prompt(idea: &IdeaEntry) -> String {
    format!(
        "任务 {}\n{}\n需求：\n{}\n\n按 Emma 编排执行，澄清完成即结束。\n",
        idea.id,
        project_line(idea),
        idea.original.trim()
    )
}

/// The selected clarified tasks handed to one agent, to be run under Emma's
/// `automate` orchestration. Each task names its own project.
pub(crate) fn automate_prompt(home: &Path, tasks: &[&Task]) -> String {
    let mut prompt = String::from("按 Emma 的 automate 编排执行以下任务。\n");
    for task in tasks {
        prompt.push_str(&format!(
            "\n## 任务 {}\n{}需求：\n{}\n",
            task.id(),
            project_line(&task.idea),
            task.idea.original.trim()
        ));
        if let Some(prd) = &task.prd {
            prompt.push_str(&format!("PRD：{prd}\n"));
        }
        prompt.push_str(&format!(
            "状态文件：{}\n",
            report_path(home, task.id()).display()
        ));
    }
    prompt
}

/// `项目 <path>` and a newline, or nothing for a task filed without one.
fn project_line(idea: &IdeaEntry) -> String {
    idea.project_path
        .as_ref()
        .map(|path| format!("项目 {path}\n"))
        .unwrap_or_default()
}

/// Persist the full prompt where the agent can read it and return the file.
/// The command line carries only a one-line pointer: shells reject control
/// characters in arguments, and a prompt is many lines. Touches the disk:
/// call it off the main thread.
pub(crate) fn write_prompt_file(name: &str, prompt: &str) -> Result<PathBuf, String> {
    let dir = tty7_core::core::config::config_path("inbox")
        .ok_or_else(|| "找不到 tty7 配置目录".to_string())?
        .join("prompts");
    std::fs::create_dir_all(&dir).map_err(|error| format!("无法创建提示词目录: {error}"))?;
    let file = dir.join(format!("{name}.md"));
    std::fs::write(&file, prompt).map_err(|error| format!("无法写入提示词: {error}"))?;
    Ok(file)
}

pub(crate) fn pointer_prompt(file: &Path) -> String {
    format!("读取并执行任务说明：{}", file.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(stage: ReportStage, status: ReportStatus) -> TaskReport {
        TaskReport {
            stage,
            status,
            agent: None,
            session_id: None,
            session_file: None,
            prd_path: None,
            verify: None,
            commits: Vec::new(),
            pr: None,
            error: None,
            updated_at: None,
        }
    }

    fn record(phase: Phase) -> TaskRecord {
        TaskRecord {
            phase,
            agent: InboxAgent::Pi,
            started_at: 1,
            batch: None,
            model: None,
            thinking: None,
        }
    }

    #[test]
    fn idea_status_alone_decides_untracked_tasks() {
        assert_eq!(derive_stage(IdeaStatus::Pending, None, None), Stage::Todo);
        assert_eq!(
            derive_stage(IdeaStatus::Running, None, None),
            Stage::Building
        );
        assert_eq!(derive_stage(IdeaStatus::Paused, None, None), Stage::Failed);
        assert_eq!(
            derive_stage(IdeaStatus::Implemented, None, None),
            Stage::Done
        );
    }

    #[test]
    fn closed_ideas_win_over_any_report() {
        let running = report(ReportStage::Implement, ReportStatus::Running);
        assert_eq!(
            derive_stage(IdeaStatus::Discarded, None, Some(&running)),
            Stage::Discarded
        );
        assert_eq!(
            derive_stage(IdeaStatus::Implemented, None, Some(&running)),
            Stage::Done
        );
    }

    #[test]
    fn a_handoff_shows_running_before_the_first_report() {
        let design = record(Phase::Design);
        let build = record(Phase::Build);
        assert_eq!(
            derive_stage(IdeaStatus::Pending, Some(&design), None),
            Stage::Designing
        );
        let designed = report(ReportStage::Design, ReportStatus::Done);
        assert_eq!(
            derive_stage(IdeaStatus::Pending, Some(&design), Some(&designed)),
            Stage::Designed
        );
        assert_eq!(
            derive_stage(IdeaStatus::Pending, Some(&build), Some(&designed)),
            Stage::Building
        );
    }

    #[test]
    fn reports_walk_the_three_segments() {
        let stage = |s, t| derive_stage(IdeaStatus::Running, None, Some(&report(s, t)));
        assert_eq!(
            stage(ReportStage::Implement, ReportStatus::Waiting),
            Stage::Building
        );
        assert_eq!(
            stage(ReportStage::Implement, ReportStatus::Done),
            Stage::Verifying
        );
        assert_eq!(
            stage(ReportStage::Verify, ReportStatus::Running),
            Stage::Verifying
        );
        assert_eq!(stage(ReportStage::Verify, ReportStatus::Done), Stage::Done);
        assert_eq!(
            stage(ReportStage::Verify, ReportStatus::Failed),
            Stage::Failed
        );
    }

    #[test]
    fn a_retry_ignores_the_failed_report_it_replaces() {
        const WRITTEN: &str = "2026-01-01T00:00:00.000Z";
        let project = tempfile::tempdir().unwrap();
        let root = project.path().to_str().unwrap();
        let id = "0af1c2d3-4e5b-6789-abcd-ef0123456789";
        let file = report_path(project.path(), id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let body = serde_json::json!({
            "stage": "implement",
            "status": "failed",
            "prdPath": "D:/p/prd.md",
            "updatedAt": WRITTEN,
        });
        std::fs::write(&file, body.to_string()).unwrap();
        let failed_at = crate::ui::recent_sessions::iso_unix_seconds_public(WRITTEN).unwrap();
        let idea = IdeaEntry {
            id: id.into(),
            title: "t".into(),
            original: "t".into(),
            understanding: "t".into(),
            status: IdeaStatus::Pending,
            kind: None,
            priority: None,
            created_at: 1,
            project_path: Some(root.into()),
            project_name: Some("p".into()),
        };
        let task = |started_at: Option<u64>| {
            let mut index = InboxIndex {
                home: Some(root.into()),
                ..Default::default()
            };
            if let Some(started_at) = started_at {
                let mut run = record(Phase::Build);
                run.started_at = started_at;
                index.records.insert(id.into(), run);
                index.since.insert(id.into(), started_at);
            }
            build_tasks(vec![idea.clone()], &index).remove(0)
        };

        // The run that failed: its own report decides.
        assert_eq!(task(Some(failed_at - 10)).stage, Stage::Failed);
        // Handed off again afterwards: back in flight, PRD still known.
        let retried = task(Some(failed_at + 10));
        assert_eq!(retried.stage, Stage::Building);
        assert!(retried.report.is_none());
        assert_eq!(retried.prd.as_deref(), Some("D:/p/prd.md"));
        assert_eq!(retried.error(), None);
        // No hand-off on record: the report is all there is.
        assert_eq!(task(None).stage, Stage::Failed);
    }

    #[test]
    fn a_report_without_a_timestamp_is_dated_by_its_file() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let file = report_path(root, "a");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"stage":"design","status":"done"}"#).unwrap();
        let (_, written) = read_report(root, "a").unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(written.abs_diff(now) < 120);
    }

    #[test]
    fn a_report_parses_with_unknown_fields_and_sparse_bodies() {
        let text = r#"{"stage":"verify","status":"done","future":1,
            "commits":[{"hash":"abc1234"}],"pr":{"number":7},"verify":{"passed":true}}"#;
        let parsed: TaskReport = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.commits[0].hash, "abc1234");
        assert_eq!(parsed.pr.unwrap().number, 7);
        assert!(parsed.verify.unwrap().passed);
    }

    #[test]
    fn a_reopened_task_no_longer_reads_its_old_report() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let file = report_path(home, "a");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{"stage":"verify","status":"failed","updatedAt":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        let idea = || IdeaEntry {
            id: "a".into(),
            title: String::new(),
            original: "修好登录".into(),
            understanding: String::new(),
            status: IdeaStatus::Pending,
            kind: None,
            priority: None,
            created_at: 0,
            project_path: Some("D:/work/app".into()),
            project_name: None,
        };
        let mut index = InboxIndex {
            home: Some(home.display().to_string()),
            ..Default::default()
        };
        assert_eq!(build_tasks(vec![idea()], &index)[0].stage, Stage::Failed);
        index.since.insert("a".into(), u64::MAX);
        let tasks = build_tasks(vec![idea()], &index);
        assert_eq!(tasks[0].stage, Stage::Todo);

        let prompt = automate_prompt(home, &[&tasks[0]]);
        assert!(prompt.starts_with("按 Emma 的 automate 编排执行以下任务。"));
        assert!(prompt.contains("## 任务 a\n项目 D:/work/app\n需求：\n修好登录\n"));
        assert!(prompt.contains(&format!("状态文件：{}", file.display())));
    }

    #[test]
    fn the_index_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inbox.json");
        let mut index = InboxIndex {
            view: ViewMode::Board,
            agent: InboxAgent::Claude,
            ..Default::default()
        };
        index.records.insert("a".into(), record(Phase::Build));
        save_index_to(&path, &index).unwrap();
        assert_eq!(load_index_from(&path), index);
        assert_eq!(
            load_index_from(&dir.path().join("missing.json")),
            InboxIndex::default()
        );
    }
}
