use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::Value;

pub(crate) const MAX_RECENT_SESSIONS: usize = 20;
pub(crate) const RECENT_CACHE_TTL: Duration = Duration::from_secs(60);

/// How far into a session directory the title fallback chain may read: the
/// prd's `# ` heading lives near the top, and the intent itself is capped at
/// MAX_INTENT_LENGTH by the runtime anyway.
const MAX_ARTIFACT_BYTES: u64 = 16 << 10;

pub(crate) fn cache_is_fresh(cached_at: Instant, now: Instant) -> bool {
    now.checked_duration_since(cached_at)
        .is_some_and(|age| age < RECENT_CACHE_TTL)
}

/// The stages an Emma session can be in, aligned with `.emma/runtime/workflow.cjs`:
/// the five in-progress stages from `status.json` (`command` first, `status`
/// as fallback), `stashed` from `resume.json`, and `completed` from a closed
/// `status.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmmaStage {
    Shape,
    Plan,
    Build,
    Hunt,
    Direct,
    Stashed,
    Completed,
}

impl EmmaStage {
    fn from_status(status: &str, command: Option<&str>) -> Option<Self> {
        if status == "completed" {
            return Some(EmmaStage::Completed);
        }
        let stage = command.unwrap_or(status);
        match stage {
            "shape" => Some(EmmaStage::Shape),
            "plan" => Some(EmmaStage::Plan),
            "build" => Some(EmmaStage::Build),
            "hunt" => Some(EmmaStage::Hunt),
            "direct" => Some(EmmaStage::Direct),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentSession {
    /// The pi session id — the `_` suffix of the Emma directory name. Double
    /// click resumes it with `pi --session <id>` and the Emma runtime
    /// rebinds the session on startup, which is the adopt entry point.
    pub id: String,
    pub title: String,
    pub stage: EmmaStage,
    /// For stashed rows only: the stage the session was shelved from, shown
    /// in the tooltip ("Stashed · Planning") the way the `continue` listing
    /// reports `lastCommand`.
    pub stashed_from: Option<EmmaStage>,
    pub updated_at: u64,
}

/// Scans `<workspace>/.emma/sessions` — Emma's own sessions, not Pi's raw
/// conversation history. One directory per session, named
/// `<14-digit timestamp>_<pi-session-id>`, with `status.json` while active
/// and `resume.json` once stashed.
pub(crate) fn scan_for_workspace(workspace_cwd: Option<&Path>) -> Vec<RecentSession> {
    let Some(workspace_cwd) = workspace_cwd else {
        return Vec::new();
    };
    let sessions_dir = workspace_cwd.join(".emma").join("sessions");
    let Ok(entries) = fs::read_dir(&sessions_dir) else {
        return Vec::new();
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        // Only Emma's own session directories; transient files and stray
        // directories are not sessions.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) || !is_session_dir_name(&name) {
            continue;
        }
        if let Some(session) = scan_session(&entry.path(), &name) {
            sessions.push(session);
        }
    }
    sessions.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    sessions.truncate(MAX_RECENT_SESSIONS);
    sessions
}

fn is_session_dir_name(name: &str) -> bool {
    let Some((stamp, pi_id)) = name.split_once('_') else {
        return false;
    };
    stamp.len() == 14 && stamp.bytes().all(|b| b.is_ascii_digit()) && valid_session_id(pi_id)
}

fn scan_session(dir: &Path, name: &str) -> Option<RecentSession> {
    let pi_id = name.split_once('_')?.1.to_owned();
    // The third-tier time fallback: the directory's own 14-digit stamp.
    let dir_stamp = name
        .split_once('_')
        .and_then(|(stamp, _)| stamp.parse::<u64>().ok())
        .map(dir_stamp_to_unix);
    let (stage, intent, updated_at, stashed_from) =
        if let Some(status) = read_json(dir.join("status.json")) {
            let stage = EmmaStage::from_status(
                status.get("status").and_then(Value::as_str)?,
                status.get("command").and_then(Value::as_str),
            )?;
            let updated_at = iso_unix_seconds(status.get("updatedAt").and_then(Value::as_str)?)
                .or_else(|| file_mtime(&dir.join("status.json")))
                .or(dir_stamp)
                .unwrap_or(0);
            let intent = status
                .get("intent")
                .and_then(Value::as_str)
                .and_then(|text| first_line(text))
                .map(|text| text.chars().take(120).collect::<String>());
            (stage, intent, updated_at, None)
        } else if let Some(resume) = read_json(dir.join("resume.json")) {
            let updated_at = iso_unix_seconds(resume.get("stashedAt").and_then(Value::as_str)?)
                .or_else(|| file_mtime(&dir.join("resume.json")))
                .or(dir_stamp)
                .unwrap_or(0);
            // A stashed row shows one archive glyph regardless of where it was
            // shelved from; the tooltip carries the `lastCommand` so the colour
            // does not have to.
            let stashed_from = resume
                .get("lastCommand")
                .and_then(Value::as_str)
                .and_then(|cmd| EmmaStage::from_status(cmd, None));
            let intent = resume
                .get("intent")
                .and_then(Value::as_str)
                .and_then(|text| first_line(text))
                .map(|text| text.chars().take(120).collect::<String>());
            (EmmaStage::Stashed, intent, updated_at, stashed_from)
        } else {
            // Neither file: the directory is mid-adoption or mid-migration —
            // skip it; the 60s cache refresh picks it up once it settles.
            return None;
        };

    let title = title_from(intent.as_deref(), &dir.join("prd.md"), stage);
    Some(RecentSession {
        id: pi_id,
        title,
        stage,
        stashed_from,
        updated_at,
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
            EmmaStage::Shape => "Shaping",
            EmmaStage::Plan => "Planning",
            EmmaStage::Build => "Building",
            EmmaStage::Hunt => "Hunting",
            EmmaStage::Direct => "Direct edit",
            EmmaStage::Stashed => "Stashed",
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
/// `updatedAt`/`stashedAt`. Kept local for the same reason the Pi scanner's
/// parser was: a relative timestamp does not need a date/time dependency.
fn iso_unix_seconds(value: &str) -> Option<u64> {
    let value = value.strip_suffix('Z')?;
    let (date, time) = value.split_once('T')?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    let mut time = time.split(':');
    let hour: u64 = time.next()?.parse().ok()?;
    let minute: u64 = time.next()?.parse().ok()?;
    let second: u64 = time.next()?.split('.').next()?.parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second) as u64)
}

// Howard Hinnant's proleptic-Gregorian conversion.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<u64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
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

/// A session directory's 14-digit stamp (`YYYYMMDDhhmmss`, local time when
/// Emma minted it) interpreted as UTC — a coarse last-resort ordering key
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
                "status": "plan",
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
        // A stashed session: no status.json, resume.json carries the shelved
        // stage in lastCommand.
        let stashed = session_dir(
            workspace.path(),
            "20260928144046_01a0e874-95db-7766-a61f-ea98e52728c7",
        );
        fs::write(
            stashed.join("resume.json"),
            serde_json::json!({
                "status": "stashed",
                "lastCommand": "direct",
                "intent": "执行 issue.md 已批准的修复",
                "stashedAt": "2026-09-28T23:58:01.000Z",
            })
            .to_string(),
        )
        .unwrap();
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
        assert_eq!(found[2].stage, EmmaStage::Completed);
        assert_eq!(found[2].title, "把 tab 活动徽章移到图标右下角");
        assert_eq!(found[3].title, "Diff overlay over the terminal pane");
        assert_eq!(found[4].title, "Hunting");
        // The id is the pi session id, not the directory name.
        assert_eq!(found[0].id, "01a0ebb1-97d5-7551-8e41-02c0821274c8");
    }

    #[test]
    fn caps_the_list_at_twenty_and_empty_workspaces_yield_nothing() {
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
        assert_eq!(scan_for_workspace(Some(workspace.path())).len(), 20);
        // No .emma directory at all.
        let empty = emma_workspace();
        assert!(scan_for_workspace(Some(empty.path())).is_empty());
        assert!(scan_for_workspace(None).is_empty());
    }

    #[test]
    fn command_beats_status_and_legacy_stage_names_are_mapped() {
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
        assert_eq!(found[0].stage, EmmaStage::Build);

        // A retired legacy stage (define) has no glyph: `from_status`
        // returns None rather than guessing, and the scan skips the row
        // until the runtime normalizes the file.
        assert!(EmmaStage::from_status("define", None).is_none());
        assert!(EmmaStage::from_status("completed", Some("build")) == Some(EmmaStage::Completed));
        assert!(EmmaStage::from_status("build.ready", None).is_none());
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
            "Hunting"
        );
        assert_eq!(
            title_from(Some(" \n "), Path::new("/none"), EmmaStage::Stashed),
            "Stashed"
        );
        assert_eq!(
            title_from(None, Path::new("/none"), EmmaStage::Stashed),
            "Stashed"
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
