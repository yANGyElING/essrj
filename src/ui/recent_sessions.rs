use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::Value;

/// Rows one tab shows at once. The tab's badge still counts every session in
/// it, so a longer history reads as a larger number rather than a silent cut.
pub(crate) const MAX_VISIBLE_PER_BUCKET: usize = 20;
/// Chips a row's second line shows before it collapses the rest into `+N`.
pub(crate) const MAX_TAGS: usize = 3;

pub(crate) const RECENT_CACHE_TTL: Duration = Duration::from_secs(60);

/// How far into a session directory the title fallback chain may read: the
/// prd's `# ` heading lives near the top, and the intent itself is capped at
/// MAX_INTENT_LENGTH by the runtime anyway.
const MAX_ARTIFACT_BYTES: u64 = 16 << 10;

pub(crate) fn cache_is_fresh(cached_at: Instant, now: Instant) -> bool {
    now.checked_duration_since(cached_at)
        .is_some_and(|age| age < RECENT_CACHE_TTL)
}

/// Emma's current stages (Shape, Build, Hunt), historical Plan / Direct,
/// and lifecycle records. Closed states override the retained command.
/// `Released` is retained for protocol parsing, but excluded from Recent:
/// leaving the workflow must not occupy a visible row or a tab's count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmmaStage {
    Shape,
    Plan,
    Build,
    Hunt,
    Direct,
    Stashed,
    Released,
    Completed,
}

impl EmmaStage {
    fn from_status(status: &str, command: Option<&str>) -> Option<Self> {
        // A retained command is required even for paused/closed history. Never
        // turn an unknown status or a mismatched active record into an active row.
        let command = command?;
        Self::from_command(command)?;
        match status {
            "stashed" => Some(Self::Stashed),
            "completed" => Some(Self::Completed),
            "released" => Some(Self::Released),
            _ if status == command => Self::from_command(status),
            _ => None,
        }
    }

    fn from_command(command: &str) -> Option<Self> {
        match command {
            "shape" => Some(EmmaStage::Shape),
            "plan" => Some(EmmaStage::Plan),
            "build" => Some(EmmaStage::Build),
            "hunt" => Some(EmmaStage::Hunt),
            "direct" => Some(EmmaStage::Direct),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecentBucket {
    Open,
    Closed,
}

impl EmmaStage {
    /// Which tab a row belongs to. `Released` belongs to neither: it left the
    /// workflow, and the scanner drops it before rows are built.
    pub(crate) fn bucket(self) -> Option<RecentBucket> {
        match self {
            EmmaStage::Completed => Some(RecentBucket::Closed),
            EmmaStage::Released => None,
            EmmaStage::Shape
            | EmmaStage::Plan
            | EmmaStage::Build
            | EmmaStage::Hunt
            | EmmaStage::Direct
            | EmmaStage::Stashed => Some(RecentBucket::Open),
        }
    }
}

/// What kind of task a session was opened for. Fixed English words: a chip is
/// read at a glance in every UI language, and translating it would make the
/// same task type a different width per locale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskTag {
    Bug,
    Feature,
    Perf,
    Refactor,
    Ui,
    Docs,
    Test,
    Chore,
}

impl TaskTag {
    pub(crate) fn label(self) -> &'static str {
        match self {
            TaskTag::Bug => "bug",
            TaskTag::Feature => "feature",
            TaskTag::Perf => "perf",
            TaskTag::Refactor => "refactor",
            TaskTag::Ui => "ui",
            TaskTag::Docs => "docs",
            TaskTag::Test => "test",
            TaskTag::Chore => "chore",
        }
    }
}

/// Keyword stems per task type, in priority order: the earlier tag wins when a
/// request reads as several kinds at once, so "fix the layout" is a bug rather
/// than a ui change. Intent is the only free text Emma records about a task.
const TAG_KEYWORDS: [(TaskTag, &[&str]); 8] = [
    (
        TaskTag::Bug,
        &[
            "修复",
            "报错",
            "异常",
            "崩溃",
            "失效",
            "不生效",
            "错位",
            "丢失",
            "卡住",
            "失败",
            "无法",
            "回归",
            "fix",
            "bug",
            "error",
            "crash",
            "broken",
            "regression",
            "stuck",
        ],
    ),
    (
        TaskTag::Feature,
        &[
            "新增",
            "添加",
            "增加",
            "支持",
            "实现",
            "引入",
            "接入",
            "扩展",
            "改成",
            "add",
            "support",
            "implement",
            "introduce",
            "feature",
        ],
    ),
    (
        TaskTag::Perf,
        &[
            "性能",
            "速度",
            "慢",
            "卡顿",
            "延迟",
            "耗时",
            "内存",
            "占用",
            "启动",
            "perf",
            "performance",
            "slow",
            "latency",
            "optimize",
            "memory",
        ],
    ),
    (
        TaskTag::Refactor,
        &[
            "重构", "整理", "梳理", "抽离", "提取", "拆分", "迁移", "统一", "简化", "refactor",
            "cleanup", "extract", "split", "migrate", "simplify", "rename",
        ],
    ),
    (
        TaskTag::Ui,
        &[
            "界面",
            "样式",
            "布局",
            "间距",
            "对齐",
            "颜色",
            "主题",
            "视觉",
            "图标",
            "徽章",
            "交互",
            "动画",
            "ui",
            "layout",
            "style",
            "spacing",
            "align",
            "theme",
            "icon",
            "badge",
            "animation",
            "visual",
        ],
    ),
    (
        TaskTag::Docs,
        &[
            "文档", "说明", "注释", "指南", "readme", "docs", "guide", "comment",
        ],
    ),
    (
        TaskTag::Test,
        &[
            "测试",
            "用例",
            "断言",
            "覆盖率",
            "单测",
            "test",
            "tests",
            "coverage",
            "spec",
        ],
    ),
    // Deliberately no "配置": it is a noun in half of this repo's UI work
    // (a settings page), not a signal that the task was dependency plumbing.
    (
        TaskTag::Chore,
        &[
            "依赖", "升级", "构建", "脚本", "发布", "deps", "upgrade", "build", "script",
            "release", "bump", "ci",
        ],
    ),
];

/// Whether an intent touches any of a type's stems.
///
/// Chinese stems match inside the text — the script has no word boundaries —
/// while ASCII stems must match a whole word. Substring matching there would let
/// `build` answer for `ui` and `address` for `add`, which is exactly the kind of
/// mistag a reader would have no way to explain.
fn intent_hits(intent: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|word| {
        if word.is_ascii() {
            intent
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|token| token.eq_ignore_ascii_case(word))
        } else {
            intent.contains(word)
        }
    })
}

/// The task's kind, from the two things a session records about itself: its
/// intent wording, and the artifacts it left behind. A `hunt` opens with an
/// `issue.md` because the thing was a defect, so the evidence outranks wording
/// — a bug report whose intent never says "fix" is still a bug. Every match is
/// returned in priority order; how many fit on the row is the row's business.
fn classify_tags(intent: &str, stage: EmmaStage, dir: &Path) -> Vec<TaskTag> {
    let intent = intent.to_lowercase();
    let mut tags: Vec<TaskTag> = TAG_KEYWORDS
        .iter()
        .filter(|(_, keywords)| intent_hits(&intent, keywords))
        .map(|(tag, _)| *tag)
        .collect();
    let defect_evidence = stage == EmmaStage::Hunt || dir.join("issue.md").is_file();
    if defect_evidence && !tags.contains(&TaskTag::Bug) {
        tags.insert(0, TaskTag::Bug);
    }
    tags
}

/// The rows one tab shows, plus how many sessions that tab holds in total.
/// The count ignores the visibility cap on purpose: a badge that shrank to the
/// visible rows would report the cap instead of the history.
pub(crate) fn bucket_rows<'a>(
    sessions: &'a [RecentSession],
    bucket: RecentBucket,
) -> (usize, Vec<&'a RecentSession>) {
    let mut visible: Vec<&RecentSession> = sessions
        .iter()
        .filter(|session| session.stage.bucket() == Some(bucket))
        .collect();
    let total = visible.len();
    visible.truncate(MAX_VISIBLE_PER_BUCKET);
    (total, visible)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentSession {
    /// The native Pi session id: everything after the directory's first `_`.
    /// Opening the conversation does not adopt or activate the Emma task.
    pub id: String,
    /// Full Emma task directory name. Multiple tasks may share one Pi id;
    /// this is the row identity and the explicit recovery target.
    pub task_dir: String,
    pub title: String,
    pub stage: EmmaStage,
    /// For stashed rows only: the stage the session was shelved from, shown
    /// in the tooltip ("Paused · Design & planning") the way the `continue` listing
    /// reports `command`.
    pub stashed_from: Option<EmmaStage>,
    pub updated_at: u64,
    /// Creation-order rank across every session directory on disk, oldest = 1.
    /// Directory names carry the creation stamp, so a session keeps its number
    /// for life and new sessions only ever take the next one.
    pub seq: u32,
    /// Task kinds judged from intent and artifacts; see `classify_tags`.
    pub tags: Vec<TaskTag>,
}

/// Scans `<workspace>/.emma/sessions` — Emma's own sessions, not Pi's raw
/// conversation history. One directory per session, named
/// `<14-digit UTC timestamp>_<pi-session-id>`. All lifecycle states are read
/// from `status.json`; old resume records must be migrated by the runtime.
pub(crate) fn scan_for_workspace(workspace_cwd: Option<&Path>) -> Vec<RecentSession> {
    let Some(workspace_cwd) = workspace_cwd else {
        return Vec::new();
    };
    let sessions_dir = workspace_cwd.join(".emma").join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            // Only Emma's own session directories; transient files and stray
            // directories are not sessions.
            (entry.file_type().is_ok_and(|t| t.is_dir()) && is_session_dir_name(&name))
                .then_some(name)
        })
        .collect();
    // The directory's own stamp is its creation time, so the sorted names rank
    // sessions by age — the number a row shows and keeps for life. Released
    // sessions take a number too: the gap it leaves reports a session that left
    // the workflow, and no surviving row renumbers because of it.
    names.sort();
    let mut sessions: Vec<RecentSession> = names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            let mut session = scan_session(&sessions_dir.join(name), name)?;
            session.seq = (index + 1) as u32;
            Some(session)
        })
        .collect();
    // Filter before the tabs cap their visible rows, so exited workflows
    // cannot displace active, paused or completed Emma history. Never alter
    // disk records.
    sessions.retain(|session| session.stage.bucket().is_some());
    // Newest session first: the list's order *is* the number it shows.
    sessions.sort_by(|a, b| b.seq.cmp(&a.seq));
    sessions
}

fn is_session_dir_name(name: &str) -> bool {
    let Some((stamp, pi_id)) = name.split_once('_') else {
        return false;
    };
    stamp.len() == 14 && stamp.bytes().all(|b| b.is_ascii_digit()) && valid_session_id(pi_id)
}

fn scan_session(dir: &Path, name: &str) -> Option<RecentSession> {
    // Any legacy residue means migration is incomplete, even when equivalent.
    if fs::symlink_metadata(dir.join("resume.json")).is_ok() {
        return None;
    }
    let pi_id = name.split_once('_')?.1.to_owned();
    // The third-tier time fallback: the directory's own 14-digit stamp.
    let dir_stamp = name
        .split_once('_')
        .and_then(|(stamp, _)| stamp.parse::<u64>().ok())
        .map(dir_stamp_to_unix);
    let status = read_json(dir.join("status.json"))?;
    let (stage, intent, updated_at, stashed_from, tags) = {
        let stage = EmmaStage::from_status(
            status.get("status").and_then(Value::as_str)?,
            status.get("command").and_then(Value::as_str),
        )?;
        let updated_at = status
            .get("updatedAt")
            .and_then(Value::as_str)
            .and_then(iso_unix_seconds)
            .or_else(|| file_mtime(&dir.join("status.json")))
            .or(dir_stamp)
            .unwrap_or(0);
        let intent = status
            .get("intent")
            .and_then(Value::as_str)
            .and_then(|text| first_line(text))
            .map(|text| text.chars().take(120).collect::<String>());
        let stashed_from = (stage == EmmaStage::Stashed)
            .then(|| EmmaStage::from_command(status.get("command")?.as_str()?))
            .flatten();
        let tags = classify_tags(
            status.get("intent").and_then(Value::as_str).unwrap_or(""),
            stage,
            dir,
        );
        (stage, intent, updated_at, stashed_from, tags)
    };

    // Emma's canonical title is the one the pane's tab shows; older
    // sessions have none and keep the intent / prd chain.
    let title = status
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| title_from(intent.as_deref(), &dir.join("prd.md"), stage));
    Some(RecentSession {
        id: pi_id,
        task_dir: name.to_owned(),
        title,
        stage,
        stashed_from,
        updated_at,
        seq: 0,
        tags,
    })
}

/// The same chain the runtime's `titleFromIntent` walks: the intent's first
/// line, collapsed to single spaces and capped at 120 characters; the prd's
/// `# ` heading when no intent was recorded; the stage name last.
fn title_from(intent: Option<&str>, prd: &Path, stage: EmmaStage) -> String {
    if let Some(text) = intent {
        // First non-blank line only — the demo's single-line rows — with
        // whitespace collapsed and the same 120-char cap every other title
        // source takes.
        let collapsed: String = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !collapsed.is_empty() {
            return collapsed.chars().take(120).collect();
        }
    }
    if let Some(prd_line) = read_prefix(prd, MAX_ARTIFACT_BYTES)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| {
            text.lines()
                .map(str::trim)
                .find(|line| line.starts_with("# "))
                .map(|line| line.trim_start_matches("# ").trim().to_owned())
        })
    {
        return prd_line.chars().take(120).collect();
    }
    stage.label_en().to_owned()
}

impl EmmaStage {
    pub fn label_en(self) -> &'static str {
        match self {
            EmmaStage::Shape => "Design & planning",
            EmmaStage::Plan => "Planning (legacy)",
            EmmaStage::Build => "Implementation & verification",
            EmmaStage::Hunt => "Investigation",
            EmmaStage::Direct => "Direct edit (legacy)",
            EmmaStage::Stashed => "Paused",
            EmmaStage::Released => "Regular session",
            EmmaStage::Completed => "Completed",
        }
    }
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(120).collect())
}

fn read_json(path: PathBuf) -> Option<Value> {
    read_prefix(&path, MAX_ARTIFACT_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn read_prefix(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(file.metadata()?.len().min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Parses the `2026-09-29T10:21:05.623Z` shape Emma writes into
/// `updatedAt`. Kept local for the same reason the Pi scanner's
/// parser was: a relative timestamp does not need a date/time dependency.
pub(crate) fn iso_unix_seconds_public(value: &str) -> Option<u64> {
    iso_unix_seconds(value)
}

fn iso_unix_seconds(value: &str) -> Option<u64> {
    let value = value.strip_suffix('Z')?;
    let (date, time) = value.split_once('T')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if date.next().is_some() {
        return None;
    }
    let mut time = time.split(':');
    let hour: u64 = time.next()?.parse().ok()?;
    let minute: u64 = time.next()?.parse().ok()?;
    let seconds = time.next()?;
    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if seconds.contains('.')
        && (fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let second: u64 = whole.parse().ok()?;
    if time.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second) as u64)
}

// Howard Hinnant's proleptic-Gregorian conversion.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<u64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    if !(1..=month_days).contains(&day) {
        return None;
    }
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * month + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days >= 0).then_some(days as u64)
}

fn file_mtime(path: &Path) -> Option<u64> {
    path.metadata()
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// A session directory's 14-digit UTC stamp (`YYYYMMDDhhmmss`) — a coarse
/// last-resort ordering key
/// that only has to rank sibling sessions, not match wall-clock truth.
fn dir_stamp_to_unix(stamp: u64) -> u64 {
    let (year, month, day, hour, minute, second) = (
        (stamp / 10000000000) as i64,
        ((stamp / 100000000) % 100) as i64,
        ((stamp / 1000000) % 100) as i64,
        ((stamp / 10000) % 100) as u64,
        ((stamp / 100) % 100) as u64,
        (stamp % 100) as u64,
    );
    let days = days_from_civil(year, month, day).unwrap_or(0);
    days * 86400 + hour * 3600 + minute * 60 + second
}

/// Build only arguments, never a positional prompt. Both identifiers are
/// validated before quoting, including the exact Pi suffix of the task target.
/// The caller supplies the bundled executable and actual pane shell only
/// after the pane lands; this function never creates a bare PATH command.
pub(crate) fn resume_arguments(session: &RecentSession) -> Option<Vec<String>> {
    if !valid_session_id(&session.id)
        || !is_session_dir_name(&session.task_dir)
        || session.task_dir.split_once('_')?.1 != session.id
    {
        return None;
    }
    Some(vec![
        "--session".into(),
        session.id.clone(),
        format!("--emma-resume={}", session.task_dir),
    ])
}

pub(crate) fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emma_workspace() -> tempfile::TempDir {
        tempfile::TempDir::new().unwrap()
    }

    fn session_dir(workspace: &Path, name: &str) -> PathBuf {
        let dir = workspace.join(".emma").join("sessions").join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_status(dir: &Path, body: serde_json::Value) {
        let mut merged = serde_json::Map::new();
        merged.insert("status".into(), serde_json::json!(""));
        // Fixtures default to a consistent retained stage; explicit commands
        // below can still exercise malformed combinations.
        merged.insert(
            "command".into(),
            body.get("status")
                .filter(|value| {
                    !matches!(value.as_str(), Some("stashed" | "completed" | "released"))
                })
                .cloned()
                .unwrap_or(serde_json::json!("build")),
        );
        merged.insert(
            "updatedAt".into(),
            serde_json::json!("2026-09-29T10:21:05.000Z"),
        );
        if let Some(extra) = body.as_object() {
            for (key, value) in extra {
                merged.insert(key.clone(), value.clone());
            }
        }
        fs::write(
            dir.join("status.json"),
            serde_json::to_string_pretty(&serde_json::Value::Object(merged)).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn scans_stages_intent_titles_and_ordering() {
        let workspace = emma_workspace();
        // Active sessions of each stage.
        let shape = session_dir(
            workspace.path(),
            "20260929054846_01a0ebb1-97d5-7551-8e41-02c0821274c8",
        );
        write_status(
            &shape,
            serde_json::json!({
                "status": "shape",
                "command": "shape",
                "intent": "shape 已确认：RECENT 改读 Emma sessions\n第二行不应出现",
                "updatedAt": "2026-09-29T10:21:05.000Z",
            }),
        );
        let done = session_dir(
            workspace.path(),
            "20260928065326_01a0e6c9-cd39-7234-848a-1fc7b5dca8b6",
        );
        write_status(
            &done,
            serde_json::json!({
                "status": "completed",
                "intent": "把 tab 活动徽章移到图标右下角",
                "updatedAt": "2026-09-28T08:00:00.000Z",
            }),
        );
        // A paused task retains its original command in the same status file.
        let stashed = session_dir(
            workspace.path(),
            "20260928144046_01a0e874-95db-7766-a61f-ea98e52728c7",
        );
        write_status(
            &stashed,
            serde_json::json!({
                "status": "stashed",
                "command": "direct",
                "title": "修复已批准问题",
                "intent": "执行 issue.md 已批准的修复",
                "updatedAt": "2026-09-28T23:58:01.000Z",
            }),
        );
        // No intent anywhere: falls back to the prd heading.
        let prd_only = session_dir(
            workspace.path(),
            "20260927120000_01a0d000-0000-0000-0000-000000000001",
        );
        write_status(
            &prd_only,
            serde_json::json!({
                "status": "build",
                "command": "build",
                "intent": "",
                "updatedAt": "2026-09-27T12:00:00.000Z",
            }),
        );
        fs::write(
            prd_only.join("prd.md"),
            "# Diff overlay over the terminal pane\n\nbody",
        )
        .unwrap();
        // No intent and no prd: falls back to the stage name.
        let bare = session_dir(
            workspace.path(),
            "20260926120000_01a0d000-0000-0000-0000-000000000002",
        );
        write_status(
            &bare,
            serde_json::json!({
                "status": "hunt",
                "command": "hunt",
                "intent": "",
                "updatedAt": "2026-09-26T12:00:00.000Z",
            }),
        );
        // Not a session directory: ignored.
        session_dir(workspace.path(), "run-child");
        fs::write(
            workspace
                .path()
                .join(".emma")
                .join("sessions")
                .join("notes.txt"),
            b"x",
        )
        .unwrap();
        // Neither file: skipped entirely.
        session_dir(
            workspace.path(),
            "20260925120000_01a0d000-0000-0000-0000-000000000003",
        );

        let found = scan_for_workspace(Some(workspace.path()));
        assert_eq!(found.len(), 5, "{found:#?}");
        // Newest first.
        assert_eq!(found[0].stage, EmmaStage::Shape);
        assert_eq!(found[0].title, "shape 已确认：RECENT 改读 Emma sessions");
        assert_eq!(found[1].stage, EmmaStage::Stashed);
        assert_eq!(found[1].stashed_from, Some(EmmaStage::Direct));
        // The canonical title wins over the intent.
        assert_eq!(found[1].title, "修复已批准问题");
        assert_eq!(found[2].stage, EmmaStage::Completed);
        assert_eq!(found[2].title, "把 tab 活动徽章移到图标右下角");
        assert_eq!(found[3].title, "Diff overlay over the terminal pane");
        assert_eq!(found[4].title, "Investigation");
        // The id is the pi session id, not the directory name.
        assert_eq!(found[0].id, "01a0ebb1-97d5-7551-8e41-02c0821274c8");
    }

    #[test]
    fn a_tab_shows_twenty_rows_but_counts_every_session() {
        let workspace = emma_workspace();
        for n in 0..25 {
            let dir = session_dir(
                workspace.path(),
                &format!("202601010000{:02}_01a0c000-0000-0000-0000-{:012x}", n, n),
            );
            write_status(
                &dir,
                serde_json::json!({
                    "status": "plan",
                    "command": "plan",
                    "intent": format!("Task {n}"),
                    "updatedAt": format!("2026-01-01T00:{:02}:00.000Z", n % 60),
                }),
            );
        }
        let scanned = scan_for_workspace(Some(workspace.path()));
        assert_eq!(scanned.len(), 25);
        let (total, visible) = bucket_rows(&scanned, RecentBucket::Open);
        assert_eq!(total, 25);
        assert_eq!(visible.len(), MAX_VISIBLE_PER_BUCKET);
        // Newest first: the highest number leads, the cap drops the oldest.
        assert_eq!(visible[0].seq, 25);
        assert_eq!(visible[MAX_VISIBLE_PER_BUCKET - 1].seq, 6);
        assert_eq!(bucket_rows(&scanned, RecentBucket::Closed).0, 0);
        // No .emma directory at all.
        let empty = emma_workspace();
        assert!(scan_for_workspace(Some(empty.path())).is_empty());
        assert!(scan_for_workspace(None).is_empty());
    }

    #[test]
    fn tags_follow_intent_wording_and_defect_evidence() {
        let dir = std::path::Path::new("/none");
        let tags = |intent: &str, stage: EmmaStage| classify_tags(intent, stage, dir);
        assert_eq!(
            tags(
                "定位并修复关闭 group 后仍逐个弹出确认的问题",
                EmmaStage::Shape
            ),
            [TaskTag::Bug]
        );
        assert_eq!(
            tags("把供应商配置页改成截图中的类型", EmmaStage::Shape),
            [TaskTag::Feature]
        );
        // Wording wins the earlier slot when a task reads as several kinds.
        assert_eq!(
            tags("重构 sidebar 并修复对齐问题", EmmaStage::Build),
            [TaskTag::Bug, TaskTag::Refactor, TaskTag::Ui]
        );
        // A hunt left an issue.md: evidence outranks wording and leads.
        assert_eq!(tags("看一下缓存", EmmaStage::Hunt), [TaskTag::Bug]);
        assert_eq!(tags("", EmmaStage::Build), []);
        // Every match comes back, in priority order; the row keeps three and
        // reports the rest as `+N` — so trimming here would hide that count.
        let crowded = tags(
            "重构并新增测试用例，同时优化性能、整理文档与依赖",
            EmmaStage::Build,
        );
        assert!(crowded.len() > MAX_TAGS, "{crowded:?}");
        assert_eq!(
            &crowded[..MAX_TAGS],
            [TaskTag::Feature, TaskTag::Perf, TaskTag::Refactor]
        );
    }

    #[test]
    fn english_stems_match_whole_words_only() {
        let dir = std::path::Path::new("/none");
        let tags = |intent: &str| classify_tags(intent, EmmaStage::Build, dir);
        assert_eq!(tags("fix the crash when merging"), [TaskTag::Bug]);
        assert_eq!(tags("add support for grouped tabs"), [TaskTag::Feature]);
        assert_eq!(tags("optimize the sidebar render path"), [TaskTag::Perf]);
        assert_eq!(tags("refactor the session scanner"), [TaskTag::Refactor]);
        // `build` must not answer for `ui`, nor `address` for `add`: a mistag a
        // reader could not explain is worse than no tag at all.
        assert_eq!(tags("build the release"), [TaskTag::Chore]);
        assert_eq!(tags("address the layout"), [TaskTag::Ui]);
        // Chinese still matches inside the text — no word breaks to respect.
        assert_eq!(tags("把供应商配置页改成截图中的类型"), [TaskTag::Feature]);
    }

    #[test]
    fn defect_artifacts_tag_a_row_without_keyword_evidence() {
        let workspace = emma_workspace();
        let dir = session_dir(workspace.path(), "20261001000000_issue-only");
        write_status(
            &dir,
            serde_json::json!({
                "status": "build", "command": "build", "intent": "看一下缓存",
            }),
        );
        fs::write(dir.join("issue.md"), "# bug").unwrap();
        let rows = scan_for_workspace(Some(workspace.path()));
        assert_eq!(rows[0].tags, [TaskTag::Bug]);
    }

    #[test]
    fn buckets_split_open_from_closed_and_drop_released_rows() {
        let workspace = emma_workspace();
        // A paused record keeps its retired command, so `stashed` cannot be its
        // own command — the pair below is what the runtime actually writes.
        for (index, (status, command)) in [
            ("shape", "shape"),
            ("hunt", "hunt"),
            ("build", "build"),
            ("plan", "plan"),
            ("direct", "direct"),
            ("stashed", "hunt"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = session_dir(
                workspace.path(),
                &format!("2026100100000{index}_open-{index}"),
            );
            write_status(
                &dir,
                serde_json::json!({ "status": status, "command": command, "intent": "x" }),
            );
        }
        for (index, status) in ["completed", "released"].into_iter().enumerate() {
            let dir = session_dir(
                workspace.path(),
                &format!("2026100200000{index}_closed-{index}"),
            );
            write_status(
                &dir,
                serde_json::json!({ "status": status, "command": "build", "intent": "x" }),
            );
        }
        let rows = scan_for_workspace(Some(workspace.path()));
        let (open, open_rows) = bucket_rows(&rows, RecentBucket::Open);
        let (closed, closed_rows) = bucket_rows(&rows, RecentBucket::Closed);
        assert_eq!(open, 6);
        assert_eq!(closed, 1);
        assert!(
            open_rows
                .iter()
                .all(|row| row.stage != EmmaStage::Completed)
        );
        assert_eq!(closed_rows[0].stage, EmmaStage::Completed);
        assert!(rows.iter().all(|row| row.stage != EmmaStage::Released));
        // Released took number 8 even though it renders nowhere.
        assert_eq!(closed_rows[0].seq, 7);
    }

    #[test]
    fn legacy_residue_is_hidden_until_migration_finishes() {
        let workspace = emma_workspace();
        let name = "20261013102000_conflict";
        let dir = session_dir(workspace.path(), name);
        write_status(
            &dir,
            serde_json::json!({ "status": "hunt", "command": "hunt", "intent": "Task" }),
        );
        assert_eq!(scan_for_workspace(Some(workspace.path())).len(), 1);
        for legacy in [
            r#"{"status":"stashed","lastCommand":"hunt"}"#,
            r#"{"status":"hunt","command":"hunt"}"#,
        ] {
            fs::write(dir.join("resume.json"), legacy).unwrap();
            assert!(scan_for_workspace(Some(workspace.path())).is_empty());
        }
        fs::remove_file(dir.join("resume.json")).unwrap();
        assert_eq!(scan_for_workspace(Some(workspace.path())).len(), 1);
    }

    #[test]
    fn released_records_are_hidden_before_the_cap_without_modifying_history() {
        let workspace = emma_workspace();
        let mut originals = Vec::new();
        for n in 0..25 {
            let dir = session_dir(workspace.path(), &format!("20261001000000_released-{n}"));
            write_status(
                &dir,
                serde_json::json!({
                    "status": "released", "command": "hunt", "intent": "Exited workflow",
                    "closedAt": "2026-10-01T00:00:00Z",
                }),
            );
            // Even stale handoff metadata must not revive an exited workflow.
            fs::write(
                dir.join("resume.json"),
                r#"{"status":"stashed","lastCommand":"build"}"#,
            )
            .unwrap();
            originals.push((
                dir.join("status.json"),
                fs::read(dir.join("status.json")).unwrap(),
            ));
            originals.push((
                dir.join("resume.json"),
                fs::read(dir.join("resume.json")).unwrap(),
            ));
        }
        assert!(scan_for_workspace(Some(workspace.path())).is_empty());
        for n in 0..20 {
            let dir = session_dir(workspace.path(), &format!("20260901000000_visible-{n}"));
            write_status(
                &dir,
                serde_json::json!({
                    "status": (["shape", "build", "hunt", "plan", "direct", "completed"][n % 6]),
                    "intent": format!("Visible {n}"), "updatedAt": "2026-09-01T00:00:00Z",
                }),
            );
        }
        let found = scan_for_workspace(Some(workspace.path()));
        assert_eq!(found.len(), 20);
        assert!(found.iter().all(|row| row.id.starts_with("visible-")));
        for (path, contents) in originals {
            assert_eq!(fs::read(path).unwrap(), contents);
        }
    }

    #[test]
    fn malformed_states_cannot_fall_back_to_a_supported_command() {
        let workspace = emma_workspace();
        let dir = session_dir(
            workspace.path(),
            "20260929140335_01a0ed61-560d-7551-8e41-02c2ce4e2d6b",
        );
        write_status(
            &dir,
            serde_json::json!({
                "status": "plan",
                "command": "build",
                "intent": "x",
                "updatedAt": "2026-09-29T14:03:35.000Z",
            }),
        );
        let found = scan_for_workspace(Some(workspace.path()));
        assert!(found.is_empty());
        for (status, command) in [
            ("future", Some("build")),
            ("build.ready", Some("build")),
            ("shape", Some("build")),
            ("build", None),
            ("stashed", None),
            ("completed", Some("future")),
            ("released", Some("future")),
            ("stashed", Some("stashed")),
        ] {
            assert_eq!(EmmaStage::from_status(status, command), None);
        }

        // A retired legacy stage (define) has no glyph: `from_status`
        // returns None rather than guessing, and the scan skips the row
        // until the runtime normalizes the file.
        assert!(EmmaStage::from_status("define", None).is_none());
        assert!(EmmaStage::from_status("completed", Some("build")) == Some(EmmaStage::Completed));
        assert!(EmmaStage::from_status("build.ready", None).is_none());
    }

    #[test]
    fn current_and_historical_stages_and_closed_states_are_distinct() {
        for (command, expected) in [
            ("shape", EmmaStage::Shape),
            ("build", EmmaStage::Build),
            ("hunt", EmmaStage::Hunt),
            ("plan", EmmaStage::Plan),
            ("direct", EmmaStage::Direct),
        ] {
            assert_eq!(
                EmmaStage::from_status(command, Some(command)),
                Some(expected)
            );
            assert_eq!(
                EmmaStage::from_status("completed", Some(command)),
                Some(EmmaStage::Completed)
            );
            assert_eq!(
                EmmaStage::from_status("released", Some(command)),
                Some(EmmaStage::Released)
            );
        }
        assert_eq!(EmmaStage::from_status("released", None), None);
        assert_eq!(EmmaStage::from_status("released", Some("future")), None);
        assert_eq!(EmmaStage::from_status("future", None), None);
    }

    #[test]
    fn creation_order_numbers_rows_and_outranks_updated_at() {
        let workspace = emma_workspace();
        for (id, status, updated, closed) in [
            (
                "released",
                "released",
                "2026-09-28T10:00:00Z",
                "2026-09-30T10:00:00Z",
            ),
            (
                "completed",
                "completed",
                "2026-09-29T10:00:00Z",
                "2026-09-25T10:00:00Z",
            ),
            (
                "active",
                "build",
                "2026-09-28T10:00:00Z",
                "2026-10-01T10:00:00Z",
            ),
            (
                "legacy-plan",
                "plan",
                "2026-09-27T10:00:00Z",
                "2026-09-30T99:00:00Z",
            ),
        ] {
            let dir = session_dir(workspace.path(), &format!("20260928000000_{id}"));
            write_status(
                &dir,
                serde_json::json!({
                    "status": status,
                    "command": (if status == "plan" { "plan" } else { "build" }),
                    "updatedAt": updated, "closedAt": closed,
                }),
            );
        }
        let found = scan_for_workspace(Some(workspace.path()));
        // Numbers follow creation, so `updatedAt` and the retired `closedAt`
        // field cannot reorder rows; `released` keeps its number without a row.
        assert_eq!(
            found.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            ["legacy-plan", "completed", "active"]
        );
        assert_eq!(
            found.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [3, 2, 1]
        );
        assert_eq!(found[0].stage, EmmaStage::Plan);
        assert_eq!(found[2].stage, EmmaStage::Build);
        // The time still rides along for the row's relative clock.
        assert_eq!(
            found[0].updated_at,
            iso_unix_seconds("2026-09-27T10:00:00Z").unwrap()
        );
    }

    #[test]
    fn displayed_numbers_are_unique_across_buckets_and_follow_creation_order() {
        let workspace = emma_workspace();
        // Creation order interleaves the two tabs, and hides history the way
        // the lifecycle and migration both do: a released session takes a
        // number without ever rendering, and a legacy-residue directory holds
        // its creation slot too.
        for (stamp, status, command, intent) in [
            ("20261001090000", "completed", "build", "first"),
            ("20261001100000", "shape", "shape", "second"),
            ("20261001110000", "released", "hunt", "fourth"),
            ("20261001120000", "build", "build", "fifth"),
            ("20261001130000", "completed", "build", "sixth"),
            ("20261001140000", "hunt", "hunt", "seventh"),
        ] {
            let dir = session_dir(workspace.path(), &format!("{stamp}_seq-{intent}"));
            write_status(
                &dir,
                serde_json::json!({ "status": status, "command": command, "intent": intent }),
            );
        }
        let residue = session_dir(workspace.path(), "20261001103000_seq-residue");
        write_status(
            &residue,
            serde_json::json!({ "status": "build", "command": "build", "intent": "residue" }),
        );
        fs::write(
            residue.join("resume.json"),
            r#"{"status":"stashed","lastCommand":"build"}"#,
        )
        .unwrap();

        let rows = scan_for_workspace(Some(workspace.path()));
        let (open_total, open_visible) = bucket_rows(&rows, RecentBucket::Open);
        let (closed_total, closed_visible) = bucket_rows(&rows, RecentBucket::Closed);
        assert_eq!(open_total, 3);
        assert_eq!(closed_total, 2);
        // Each tab reads newest first, and a row's number follows its
        // creation, not its tab or its visible position: "seventh" leads the
        // Open tab as #7 while "first" stays #1 at the bottom of the Closed
        // tab.
        assert_eq!(open_visible[0].title, "seventh");
        assert_eq!(open_visible[0].seq, 7);
        assert_eq!(closed_visible[1].title, "first");
        assert_eq!(closed_visible[1].seq, 1);
        assert_eq!(
            open_visible.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [7, 5, 2]
        );
        assert_eq!(
            closed_visible.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [6, 1]
        );
        // One numbering space over both tabs: the shown numbers are unique,
        // and the hidden residue (#3) and released (#4) sessions keep their
        // slots instead of making the shown history renumber.
        let mut shown: Vec<u32> = open_visible
            .iter()
            .chain(closed_visible.iter())
            .map(|row| row.seq)
            .collect();
        shown.sort_unstable();
        assert_eq!(shown, [1, 2, 5, 6, 7]);
        assert_eq!(shown.len(), open_total + closed_total);
    }

    #[test]
    fn paused_rows_retain_current_and_historical_origins() {
        let workspace = emma_workspace();
        for (command, expected) in [
            ("shape", Some(EmmaStage::Shape)),
            ("build", Some(EmmaStage::Build)),
            ("hunt", Some(EmmaStage::Hunt)),
            ("plan", Some(EmmaStage::Plan)),
            ("direct", Some(EmmaStage::Direct)),
        ] {
            let name = format!("20260928000000_{command}");
            let dir = session_dir(workspace.path(), &name);
            write_status(
                &dir,
                serde_json::json!({
                    "status": "stashed", "command": command, "updatedAt": "2026-09-29T10:00:00Z",
                    "lastCommand": "hunt",
                }),
            );
            let row = scan_session(&dir, &name).unwrap();
            assert_eq!(row.stage, EmmaStage::Stashed);
            assert_eq!(row.stashed_from, expected);
        }
    }

    #[test]
    fn missing_timestamps_use_file_mtime_instead_of_hiding_rows() {
        let workspace = emma_workspace();
        let name = "20260928000000_missing-time";
        let dir = session_dir(workspace.path(), name);
        fs::write(
            dir.join("status.json"),
            r#"{"status":"released","command":"shape"}"#,
        )
        .unwrap();
        let row = scan_session(&dir, name).unwrap();
        assert_eq!(
            row.updated_at,
            file_mtime(&dir.join("status.json")).unwrap()
        );
        fs::write(
            dir.join("status.json"),
            r#"{"status":"stashed","command":"hunt"}"#,
        )
        .unwrap();
        let row = scan_session(&dir, name).unwrap();
        assert_eq!(
            row.updated_at,
            file_mtime(&dir.join("status.json")).unwrap()
        );
        assert_eq!(row.stashed_from, Some(EmmaStage::Hunt));
    }

    #[test]
    fn resume_only_and_damaged_records_are_skipped_without_legacy_fallback() {
        let workspace = emma_workspace();
        for (index, status) in [
            None,
            Some("not json"),
            Some(r#"{"status":"future","command":"build"}"#),
            Some(r#"{"status":"stashed","lastCommand":"build"}"#),
            Some(r#"{"status":"build","command":42}"#),
            Some(r#"{"status":"completed"}"#),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("20261001000000_damaged-{index}");
            let dir = session_dir(workspace.path(), &name);
            fs::write(
                dir.join("resume.json"),
                r#"{"status":"stashed","lastCommand":"build"}"#,
            )
            .unwrap();
            if let Some(status) = status {
                fs::write(dir.join("status.json"), status).unwrap();
            }
            assert!(scan_session(&dir, &name).is_none());
        }
        assert!(scan_for_workspace(Some(workspace.path())).is_empty());
    }

    #[test]
    fn same_pi_tasks_keep_full_directory_identity_and_deterministic_sorting() {
        let workspace = emma_workspace();
        for (name, title, status) in [
            ("20261001000000_shared_pi", "Older paused task", "stashed"),
            ("20261002000000_shared_pi", "Newer closed task", "completed"),
        ] {
            write_status(
                &session_dir(workspace.path(), name),
                serde_json::json!({
                    "status": status, "command": "shape", "intent": title,
                    "updatedAt": "2026-10-02T00:00:00Z",
                }),
            );
        }
        let rows = scan_for_workspace(Some(workspace.path()));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "shared_pi");
        assert_eq!(rows[1].id, rows[0].id);
        assert_eq!(rows[0].task_dir, "20261002000000_shared_pi");
        assert_eq!(rows[1].task_dir, "20261001000000_shared_pi");
        assert_eq!(rows[0].seq, 2);
        assert_eq!(rows[1].seq, 1);
        assert_eq!(rows[1].stashed_from, Some(EmmaStage::Shape));
        assert_ne!(rows[0].title, rows[1].title);
    }

    #[test]
    fn resume_command_uses_only_flags_and_quotes_for_the_actual_pane_shell() {
        let row = RecentSession {
            id: "shared_pi-123".into(),
            task_dir: "20261001000000_shared_pi-123".into(),
            title: "Not a prompt; $(danger)".into(),
            stage: EmmaStage::Stashed,
            stashed_from: Some(EmmaStage::Build),
            updated_at: 0,
            seq: 1,
            tags: Vec::new(),
        };
        for shell in [
            "/bin/bash",
            "/bin/zsh",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            "powershell.exe",
        ] {
            assert_eq!(
                crate::core::shell_quote::executable_command(
                    "/bundled/tty7",
                    &resume_arguments(&row).unwrap(),
                    Some(shell)
                )
                .unwrap(),
                if shell.contains("powershell") || shell.contains("pwsh") {
                    "& '/bundled/tty7' '--session' 'shared_pi-123' '--emma-resume=20261001000000_shared_pi-123'"
                } else {
                    "'/bundled/tty7' '--session' 'shared_pi-123' '--emma-resume=20261001000000_shared_pi-123'"
                }
            );
        }
        assert_eq!(
            crate::core::shell_quote::executable_command(
                "C:/bundled/tty7.exe",
                &resume_arguments(&row).unwrap(),
                Some("CMD.EXE")
            )
            .unwrap(),
            "\"C:/bundled/tty7.exe\" \"--session\" \"shared_pi-123\" \"--emma-resume=20261001000000_shared_pi-123\""
        );
        for unsafe_id in [
            "", "a b", "a'b", "a\"b", "a;b", "$(id)", "a&b", "%PATH%", "a`b", "a\nb",
        ] {
            let unsafe_row = RecentSession {
                id: unsafe_id.into(),
                task_dir: format!("20261001000000_{unsafe_id}"),
                ..row.clone()
            };
            assert!(resume_arguments(&unsafe_row).is_none(), "{unsafe_id:?}");
        }
        for invalid_target in [
            "20261001000000_other_shared_pi-123",
            "../20261001000000_shared_pi-123",
            "shared_pi-123",
        ] {
            let invalid_row = RecentSession {
                task_dir: invalid_target.into(),
                ..row.clone()
            };
            assert!(resume_arguments(&invalid_row).is_none());
        }
    }

    #[test]
    fn iso_parser_handles_the_shapes_emma_writes() {
        assert_eq!(
            iso_unix_seconds("2026-09-29T10:21:05.123Z"),
            Some(1_790_677_265)
        );
        assert_eq!(
            iso_unix_seconds("2026-09-29T10:21:05Z"),
            Some(1_790_677_265)
        );
        assert_eq!(iso_unix_seconds("not-a-date"), None);
        assert_eq!(iso_unix_seconds("2026-13-01T00:00:00Z"), None);
        for invalid in [
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-09-30T99:00:00Z",
            "2026-09-30T00:60:00Z",
            "2026-09-30T00:00:60Z",
            "2026-09-30T00:00:00:00Z",
            "2026-09-30T00:00:00.badZ",
            "2026-09-30T00:00:00.Z",
            "2026-09-30-extraT00:00:00Z",
        ] {
            assert_eq!(iso_unix_seconds(invalid), None, "{invalid}");
        }
        assert!(iso_unix_seconds("2024-02-29T23:59:59.999Z").is_some());
    }

    #[test]
    fn title_chain_collapses_whitespace_and_caps_length() {
        let long = "a".repeat(300);
        assert_eq!(
            title_from(Some(&long), Path::new("/none"), EmmaStage::Plan).len(),
            120
        );
        assert_eq!(
            title_from(
                Some("  first   line\n\nsecond"),
                Path::new("/none"),
                EmmaStage::Plan
            ),
            "first line"
        );
        assert_eq!(
            title_from(Some(""), Path::new("/none"), EmmaStage::Hunt),
            "Investigation"
        );
        assert_eq!(
            title_from(Some(" \n "), Path::new("/none"), EmmaStage::Stashed),
            "Paused"
        );
        assert_eq!(
            title_from(None, Path::new("/none"), EmmaStage::Stashed),
            "Paused"
        );
        assert_eq!(
            title_from(None, Path::new("/none"), EmmaStage::Released),
            "Regular session"
        );
    }

    #[test]
    fn cache_expires_at_sixty_seconds() {
        let cached_at = Instant::now();
        assert!(cache_is_fresh(
            cached_at,
            cached_at + Duration::from_secs(59)
        ));
        assert!(!cache_is_fresh(
            cached_at,
            cached_at + Duration::from_secs(60)
        ));
    }

    #[test]
    fn session_directory_names_are_validated() {
        assert!(is_session_dir_name(
            "20260929140335_01a0ed61-560d-7551-8e41-02c2ce4e2d6b"
        ));
        assert!(!is_session_dir_name("20260929140335"));
        assert!(!is_session_dir_name("run-child"));
        assert!(!is_session_dir_name("2026092914035_extra; rm -rf /"));
        assert!(!valid_session_id("abc; rm -rf /"));
    }
}
