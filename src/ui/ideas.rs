//! View of Emma's user-level `~/.emma/ideas/<uuid>.md` store.
//! YAML metadata includes optional `kind` and `priority`; the Markdown body
//! carries the verbatim original and the clarified understanding. Malformed
//! metadata or missing text sections skip only that file.
//!
//! Reads never create or change anything. A new inbox entry is written through
//! [`create_idea`], which follows the runtime's own file format and takes the
//! same `.ideas.lock` so a running Emma process never writes the store concurrently.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

/// The idea statuses `ideas.cjs` validates, mapped onto the Recent list's two
/// tabs. "Implemented" and "discarded" both left the runway, so they land in
/// Closed the way completed sessions do.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdeaStatus {
    Pending,
    Running,
    Paused,
    Implemented,
    Discarded,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdeaKind {
    /// What a note that named no other kind is: something to build.
    #[default]
    Feature,
    Bug,
    Enhance,
    Refactor,
    Docs,
}

impl IdeaKind {
    pub(crate) const ALL: [Self; 5] = [
        Self::Feature,
        Self::Bug,
        Self::Enhance,
        Self::Refactor,
        Self::Docs,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Feature => "Feature",
            Self::Bug => "Bug",
            Self::Enhance => "Enhance",
            Self::Refactor => "Refactor",
            Self::Docs => "Docs",
        }
    }

    /// The kind behind a key, for one that arrived from outside the UI.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// The lowercase key Emma's runtime validates in frontmatter.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Bug => "bug",
            Self::Enhance => "enhance",
            Self::Refactor => "refactor",
            Self::Docs => "docs",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdeaPriority {
    High,
    Medium,
    Low,
}

impl IdeaPriority {
    /// The kind behind a key, for one that arrived from outside the UI.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// The lowercase key Emma's runtime validates in frontmatter.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub(crate) const ALL: [Self; 3] = [Self::High, Self::Medium, Self::Low];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdeaEntry {
    /// The file's `<uuid>` stem: the idea's identity for life.
    pub(crate) id: String,
    /// The raw original note's first line — the title the runtime's own
    /// browser shows. Ideas have no separate title field.
    pub(crate) title: String,
    pub(crate) original: String,
    pub(crate) understanding: String,
    pub(crate) status: IdeaStatus,
    pub(crate) kind: Option<IdeaKind>,
    pub(crate) priority: Option<IdeaPriority>,
    pub(crate) created_at: u64,
    /// `project.path` when the idea is bound to a project, compared
    /// case-insensitively on Windows the way `ideas.cjs` does.
    pub(crate) project_path: Option<String>,
    pub(crate) project_name: Option<String>,
}

/// Where Emma's user-level idea store lives. Independent of any project on
/// purpose: ideas follow the user, not the workspace.
pub(crate) fn ideas_dir() -> Option<PathBuf> {
    let key = if cfg!(unix) { "HOME" } else { "USERPROFILE" };
    std::env::var_os(key).map(|home| PathBuf::from(home).join(".emma").join("ideas"))
}

fn same_project(recorded: &str, workspace: &str) -> bool {
    if cfg!(windows) {
        std::path::Path::new(recorded)
            .to_path_buf()
            .to_string_lossy()
            .to_lowercase()
            == std::path::Path::new(workspace)
                .to_path_buf()
                .to_string_lossy()
                .to_lowercase()
    } else {
        recorded == workspace
    }
}

/// Reads every idea file the runtime could have written, newest first —
/// `createdAt` descending, the order the runtime's `list` sorts by. Entries are
/// filtered to `workspace` when one is given: a project idea belongs to that
/// project's sidebar, and unbound ideas belong to every sidebar.
pub(crate) fn scan_ideas(workspace: Option<&std::path::Path>) -> Vec<IdeaEntry> {
    let Some(dir) = ideas_dir() else {
        return Vec::new();
    };
    scan_ideas_in(&dir, workspace)
}

fn scan_ideas_in(dir: &Path, workspace: Option<&Path>) -> Vec<IdeaEntry> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ideas: Vec<IdeaEntry> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (entry.file_type().is_ok_and(|t| t.is_file()) && is_idea_file_name(&name))
                .then(|| parse_idea_file(&dir.join(&name), &name))
                .flatten()
        })
        .filter(|idea| match (&idea.project_path, workspace) {
            (Some(recorded), Some(workspace)) => {
                same_project(recorded, &workspace.to_string_lossy())
            }
            _ => true,
        })
        .collect();
    ideas.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    ideas
}

fn is_idea_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b'-' | b'_'))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdeaMetadata {
    project: Option<IdeaProject>,
    created_at: String,
    status: IdeaStatus,
    kind: Option<IdeaKind>,
    priority: Option<IdeaPriority>,
    implementation_sessions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdeaProject {
    name: String,
    path: String,
}

fn parse_idea_file(path: &Path, name: &str) -> Option<IdeaEntry> {
    // The workbench needs both sections, not just the first 16 KiB of a note.
    let contents = fs::read_to_string(path).ok()?;
    let (front, body) = split_frontmatter(&contents)?;
    let metadata: IdeaMetadata = serde_yaml::from_str(front).ok()?;
    let (original, understanding) = idea_sections(body)?;
    if original.trim().is_empty() || understanding.trim().is_empty() {
        return None;
    }
    if !metadata.implementation_sessions.is_empty() && metadata.project.is_none() {
        return None;
    }
    let created_at = crate::ui::recent_sessions::iso_unix_seconds_public(&metadata.created_at)
        .or_else(|| file_mtime(path))
        .unwrap_or(0);
    let (project_name, project_path) = match metadata.project {
        Some(project) => (Some(project.name), Some(project.path)),
        None => (None, None),
    };
    Some(IdeaEntry {
        id: name.strip_suffix(".md")?.to_owned(),
        title: idea_title(&original),
        original,
        understanding,
        status: metadata.status,
        kind: metadata.kind,
        priority: metadata.priority,
        created_at,
        project_path,
        project_name,
    })
}

fn split_frontmatter(contents: &str) -> Option<(&str, &str)> {
    let rest = contents
        .strip_prefix("---\r\n")
        .or_else(|| contents.strip_prefix("---\n"))?;
    let mut offset = 0;
    for raw in rest.split_inclusive('\n') {
        if raw.trim_end_matches(['\r', '\n']) == "---" {
            return Some((&rest[..offset], &rest[offset + raw.len()..]));
        }
        offset += raw.len();
    }
    None
}

fn markdown_fence(line: &str) -> Option<(u8, usize, &str)> {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return None;
    }
    let line = &line[indent..];
    let marker = *line.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let length = line.bytes().take_while(|b| *b == marker).count();
    (length >= 3).then(|| (marker, length, &line[length..]))
}

fn strip_newline(value: &str) -> Option<&str> {
    value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
}

fn section_start(value: &str) -> Option<&str> {
    value
        .strip_prefix("\n\r\n")
        .or_else(|| value.strip_prefix("\n\n"))
}

/// Match Emma's section boundaries outside fences. A quoted `## 原文` or
/// `## 梳理后的理解` inside the original is content, not another section.
fn idea_sections(body: &str) -> Option<(String, String)> {
    let mut fence = None;
    let mut headings = Vec::new();
    let mut offset = 0;
    for raw in body.split_inclusive('\n') {
        let raw_line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let code = markdown_fence(line);
        if let Some((marker, length)) = fence {
            if code.is_some_and(|(end, count, rest)| {
                end == marker && count >= length && rest.trim().is_empty()
            }) {
                fence = None;
            }
        } else if let Some((marker, length, _)) = code {
            fence = Some((marker, length));
        } else if matches!(line, "## 原文" | "## 梳理后的理解") {
            headings.push((line, offset, raw_line.len()));
            if headings.len() == 2 {
                break;
            }
        }
        offset += raw.len();
    }
    let (start, end) = (headings.first()?, headings.get(1)?);
    if start.0 != "## 原文" || end.0 != "## 梳理后的理解" {
        return None;
    }
    let original = section_start(&body[start.1 + start.2..end.1])?;
    let original = strip_newline(strip_newline(original)?)?;
    let understanding = section_start(&body[end.1 + end.2..])?;
    Some((
        decode_original(original).to_owned(),
        strip_newline(understanding)
            .unwrap_or(understanding)
            .to_owned(),
    ))
}

fn decode_original(original: &str) -> &str {
    let Some((opening, rest)) = original.split_once('\n') else {
        return original;
    };
    let line = opening.strip_suffix('\r').unwrap_or(opening);
    let Some(fence) = line.strip_suffix("text") else {
        return original;
    };
    if fence.len() < 3 || !fence.bytes().all(|b| b == b'`') {
        return original;
    }
    let newline = if opening.ends_with('\r') {
        "\r\n"
    } else {
        "\n"
    };
    rest.strip_suffix(&format!("{newline}{fence}"))
        .unwrap_or(original)
}

/// Keep the Recent row's existing title: the original's first non-blank line.
/// The Inbox workbench separately presents the clarified understanding.
fn idea_title(original: &str) -> String {
    original
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|line| line.chars().take(120).collect())
        .unwrap_or_else(|| "idea".to_owned())
}

fn file_mtime(path: &std::path::Path) -> Option<u64> {
    path.metadata()
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// Writes a new pending idea into the user-level store and returns the entry
/// the board can draw. This is the only writer in the module: it follows the
/// runtime's own format and takes `.ideas.lock` for the whole create, so a
/// running Emma process and tty7 never interleave.
///
/// `project` is `(name, absolute path)`; `None` leaves the idea unbound, which
/// is how Emma stores an idea that belongs to no project.
pub(crate) fn create_idea(
    original: &str,
    understanding: &str,
    kind: Option<IdeaKind>,
    priority: Option<IdeaPriority>,
    project: Option<(&str, &str)>,
) -> Result<IdeaEntry, String> {
    let dir = ideas_dir().ok_or_else(|| "Cannot find the user's home directory".to_string())?;
    create_idea_in(&dir, original, understanding, kind, priority, project)
}

fn create_idea_in(
    dir: &Path,
    original: &str,
    understanding: &str,
    kind: Option<IdeaKind>,
    priority: Option<IdeaPriority>,
    project: Option<(&str, &str)>,
) -> Result<IdeaEntry, String> {
    if original.trim().is_empty() {
        return Err("先写点内容，再添加".to_string());
    }
    if understanding.trim().is_empty() {
        return Err("先写点内容，再添加".to_string());
    }
    let project = match project {
        Some((name, path)) => {
            if name.trim().is_empty() || path.trim().is_empty() {
                return Err("项目信息不完整".to_string());
            }
            if !Path::new(path).is_absolute() {
                return Err("项目路径必须是绝对路径".to_string());
            }
            Some((name, path))
        }
        None => None,
    };

    let root = dir
        .parent()
        .ok_or_else(|| "Idea directory has no parent".to_string())?;
    fs::create_dir_all(dir).map_err(|error| format!("无法创建 idea 目录: {error}"))?;
    let _lock = IdeaLock::acquire(root)?;

    let id = uuid::Uuid::new_v4().to_string();
    let created = iso_now();
    let content = serialize_idea(&created, original, understanding, kind, priority, project);
    let file = dir.join(format!("{id}.md"));
    write_atomic(&file, &content)?;
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Idea file name is not UTF-8".to_string())?;
    parse_idea_file(&file, name).ok_or_else(|| "新条目写入后无法读取".to_string())
}

/// Rewrite one idea's `status:` line, leaving every other byte alone. The
/// Inbox uses it for discard and reopen — the two lifecycle moves no agent
/// session is involved in. Taken under the same lock Emma's writers use.
pub(crate) fn set_idea_status(id: &str, status: IdeaStatus) -> Result<(), String> {
    let dir = ideas_dir().ok_or_else(|| "Cannot find the user's home directory".to_string())?;
    set_idea_status_in(&dir, id, status)
}

fn set_idea_status_in(dir: &Path, id: &str, status: IdeaStatus) -> Result<(), String> {
    let name = format!("{id}.md");
    if !is_idea_file_name(&name) {
        return Err("无效的条目 id".to_string());
    }
    let root = dir
        .parent()
        .ok_or_else(|| "Idea directory has no parent".to_string())?;
    let _lock = IdeaLock::acquire(root)?;
    let file = dir.join(&name);
    let contents = fs::read_to_string(&file).map_err(|error| format!("无法读取条目: {error}"))?;
    let (front, _) =
        split_frontmatter(&contents).ok_or_else(|| "条目缺少 frontmatter".to_string())?;
    let word = match status {
        IdeaStatus::Pending => "pending",
        IdeaStatus::Running => "running",
        IdeaStatus::Paused => "paused",
        IdeaStatus::Implemented => "implemented",
        IdeaStatus::Discarded => "discarded",
    };
    let front_end = front.as_ptr() as usize - contents.as_ptr() as usize + front.len();
    let mut out = String::with_capacity(contents.len() + 8);
    let mut replaced = false;
    let mut offset = 0;
    for raw in contents.split_inclusive('\n') {
        let inside = offset < front_end && offset > 0;
        offset += raw.len();
        if inside && !replaced && raw.starts_with("status:") {
            let ending = if raw.ends_with("\r\n") { "\r\n" } else { "\n" };
            out.push_str(&format!("status: {word}{ending}"));
            replaced = true;
        } else {
            out.push_str(raw);
        }
    }
    if !replaced {
        return Err("条目缺少 status 字段".to_string());
    }
    write_atomic(&file, &out)
}

/// Rewrite or insert one idea's `kind:` line, leaving every other byte alone.
/// Placed immediately after `status:` when the idea had no kind yet, matching
/// Emma's frontmatter order.
pub(crate) fn set_idea_kind(id: &str, kind: IdeaKind) -> Result<(), String> {
    let dir = ideas_dir().ok_or_else(|| "Cannot find the user's home directory".to_string())?;
    set_idea_kind_in(&dir, id, kind)
}

fn set_idea_kind_in(dir: &Path, id: &str, kind: IdeaKind) -> Result<(), String> {
    let name = format!("{id}.md");
    if !is_idea_file_name(&name) {
        return Err("无效的条目 id".to_string());
    }
    let root = dir
        .parent()
        .ok_or_else(|| "Idea directory has no parent".to_string())?;
    let _lock = IdeaLock::acquire(root)?;
    let file = dir.join(&name);
    let contents = fs::read_to_string(&file).map_err(|error| format!("无法读取条目: {error}"))?;
    let (front, _) =
        split_frontmatter(&contents).ok_or_else(|| "条目缺少 frontmatter".to_string())?;
    let front_end = front.as_ptr() as usize - contents.as_ptr() as usize + front.len();
    let has_kind = front.lines().any(|line| line.starts_with("kind:"));
    let key = kind.key();
    let mut out = String::with_capacity(contents.len() + 16);
    let mut written = false;
    let mut offset = 0;
    for raw in contents.split_inclusive('\n') {
        let inside = offset < front_end && offset > 0;
        offset += raw.len();
        if inside && !written && has_kind && raw.starts_with("kind:") {
            let ending = if raw.ends_with("\r\n") { "\r\n" } else { "\n" };
            out.push_str(&format!("kind: {key}{ending}"));
            written = true;
        } else if inside && !written && !has_kind && raw.starts_with("status:") {
            let ending = if raw.ends_with("\r\n") { "\r\n" } else { "\n" };
            out.push_str(raw);
            out.push_str(&format!("kind: {key}{ending}"));
            written = true;
        } else {
            out.push_str(raw);
        }
    }
    if !written {
        return Err("条目缺少 status 字段".to_string());
    }
    write_atomic(&file, &out)
}

/// Bind an idea to a project by rewriting the `project` key of its
/// frontmatter, leaving every other byte alone. The Inbox uses it for a task
/// filed without a project: an agent needs one to run in.
pub(crate) fn set_idea_project(id: &str, name: &str, path: &str) -> Result<(), String> {
    let dir = ideas_dir().ok_or_else(|| "Cannot find the user's home directory".to_string())?;
    set_idea_project_in(&dir, id, name, path)
}

fn set_idea_project_in(dir: &Path, id: &str, name: &str, path: &str) -> Result<(), String> {
    let file_name = format!("{id}.md");
    if !is_idea_file_name(&file_name) {
        return Err("无效的条目 id".to_string());
    }
    if name.trim().is_empty() || path.trim().is_empty() {
        return Err("项目信息不完整".to_string());
    }
    if !Path::new(path).is_absolute() {
        return Err("项目路径必须是绝对路径".to_string());
    }
    let root = dir
        .parent()
        .ok_or_else(|| "Idea directory has no parent".to_string())?;
    let _lock = IdeaLock::acquire(root)?;
    let file = dir.join(&file_name);
    let contents = fs::read_to_string(&file).map_err(|error| format!("无法读取条目: {error}"))?;
    let (front, _) =
        split_frontmatter(&contents).ok_or_else(|| "条目缺少 frontmatter".to_string())?;
    let front_end = front.as_ptr() as usize - contents.as_ptr() as usize + front.len();
    let mut out = String::with_capacity(contents.len() + name.len() + path.len() + 24);
    let mut replaced = false;
    // True while walking the old value's indented continuation lines.
    let mut in_old_value = false;
    let mut offset = 0;
    for raw in contents.split_inclusive('\n') {
        let inside = offset < front_end && offset > 0;
        offset += raw.len();
        if inside && !replaced && raw.starts_with("project:") {
            let ending = if raw.ends_with("\r\n") { "\r\n" } else { "\n" };
            out.push_str(&project_front(Some((name, path))).replace('\n', ending));
            replaced = true;
            in_old_value = true;
        } else if in_old_value && inside && raw.starts_with([' ', '\t']) {
        } else {
            in_old_value = false;
            out.push_str(raw);
        }
    }
    if !replaced {
        return Err("条目缺少 project 字段".to_string());
    }
    write_atomic(&file, &out)
}

/// The `project` key as `ideas.cjs` writes it, newline-terminated.
fn project_front(project: Option<(&str, &str)>) -> String {
    match project {
        Some((name, path)) => format!(
            "project:\n  name: {}\n  path: {}\n",
            yaml_scalar(name),
            yaml_scalar(path)
        ),
        None => "project: null\n".to_string(),
    }
}

/// Serialize the same shape `ideas.cjs` writes. The original is fenced so a
/// user's own `## 原文` heading stays data rather than a section boundary.
fn serialize_idea(
    created_at: &str,
    original: &str,
    understanding: &str,
    kind: Option<IdeaKind>,
    priority: Option<IdeaPriority>,
    project: Option<(&str, &str)>,
) -> String {
    let mut front = project_front(project);
    front.push_str(&format!("createdAt: {created_at}\n"));
    front.push_str("status: pending\n");
    if let Some(kind) = kind {
        front.push_str(&format!("kind: {}\n", kind.key()));
    }
    if let Some(priority) = priority {
        front.push_str(&format!("priority: {}\n", priority.key()));
    }
    front.push_str("implementationSessions: []\n");

    let fence = "`".repeat(longest_backtick_run(original).saturating_add(1).max(3));
    format!(
        "---\n{front}---\n\n## 原文\n\n{fence}text\n{original}\n{fence}\n\n## 梳理后的理解\n\n{understanding}\n"
    )
}

fn longest_backtick_run(value: &str) -> usize {
    value.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// Quote only when a plain YAML scalar would not round-trip. Paths and names
/// are normally plain; a `: ` or a leading indicator character gets quotes.
fn yaml_scalar(value: &str) -> String {
    let plain = !value.is_empty()
        && !value.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.contains(['\n', '\r', '\t'])
        && !value.ends_with(':');
    if plain {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

/// UTC ISO-8601 with milliseconds, the shape the runtime writes.
fn iso_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    iso_from_unix(now.as_secs() as i64, now.subsec_millis())
}

fn iso_from_unix(secs: i64, millis: u32) -> String {
    let days = secs.div_euclid(86_400);
    let of_day = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = of_day / 3_600;
    let minute = (of_day % 3_600) / 60;
    let second = of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Days since 1970-01-01 to a Gregorian calendar date (Howard Hinnant's
/// `civil_from_days`, the inverse of the day count used in `todo.rs`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Same lock creation and cleanup as `ideas.cjs`: exclusive create, short
/// retry, and removal by the guard even if the write fails.
struct IdeaLock {
    path: PathBuf,
}

impl IdeaLock {
    fn acquire(root: &Path) -> Result<Self, String> {
        let path = root.join(".ideas.lock");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = write!(file, "{{\"pid\":{}}}", std::process::id());
                    return Ok(Self { path });
                }
                Err(error) => {
                    let contended = error.kind() == std::io::ErrorKind::AlreadyExists
                        || (cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied);
                    if !contended {
                        return Err(format!("无法锁定 idea 目录: {error}"));
                    }
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "Idea store busy. If no Emma writer is running, remove stale lock: {}",
                            path.display()
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }
}

impl Drop for IdeaLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Write beside the target, then rename — the runtime's atomic pattern. The
/// Windows retry exists because a reader or scanner may hold the destination
/// for a few milliseconds.
fn write_atomic(file: &Path, content: &str) -> Result<(), String> {
    let dir = file
        .parent()
        .ok_or_else(|| "Idea file has no parent".to_string())?;
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("idea.md");
    let temp = dir.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let write = options
        .open(&temp)
        .and_then(|mut file| file.write_all(content.as_bytes()));
    if let Err(error) = write {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法写入 idea: {error}"));
    }
    for attempt in 0..=10 {
        match fs::rename(&temp, file) {
            Ok(()) => return Ok(()),
            Err(error) if rename_is_retryable(&error) && attempt < 10 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存 idea: {error}"));
            }
        }
    }
    let _ = fs::remove_file(&temp);
    Err("无法保存 idea".to_string())
}

fn rename_is_retryable(error: &std::io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDEA: &str = "---\nproject:\n  name: essrj\n  path: D:/work/essrj\ncreatedAt: 2026-09-29T10:21:05.623Z\nstatus: pending\nimplementationSessions: []\n---\n\n## 原文\n\n在侧栏展示 Emma 的想法列表。\n\n## 梳理后的理解\n\n- 数据源是 ~/.emma/ideas\n";

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::TempDir::new().unwrap();
        let dir = home.path().join(".emma").join("ideas");
        fs::create_dir_all(&dir).unwrap();
        (home, dir)
    }

    fn write_idea(dir: &Path, id: &str, body: &str) {
        fs::write(dir.join(format!("{id}.md")), body).unwrap();
    }

    #[test]
    fn parses_frontmatter_sections_and_title_without_optional_metadata() {
        let (_home, dir) = fixture();
        write_idea(&dir, "0af1c2d3-4e5b-6789-abcd-ef0123456789", IDEA);
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        let idea = &ideas[0];
        assert_eq!(idea.id, "0af1c2d3-4e5b-6789-abcd-ef0123456789");
        assert_eq!(idea.title, "在侧栏展示 Emma 的想法列表。");
        assert_eq!(idea.original, "在侧栏展示 Emma 的想法列表。");
        assert_eq!(idea.understanding, "- 数据源是 ~/.emma/ideas");
        assert_eq!(idea.status, IdeaStatus::Pending);
        assert_eq!(idea.kind, None);
        assert_eq!(idea.priority, None);
        assert_eq!(idea.project_path.as_deref(), Some("D:/work/essrj"));
        assert_eq!(idea.project_name.as_deref(), Some("essrj"));
        assert!(idea.created_at > 0);
    }

    #[test]
    fn reads_optional_kind_priority_and_flow_style_project() {
        let (_home, dir) = fixture();
        let source = IDEA
            .replace(
                "project:\n  name: essrj\n  path: D:/work/essrj",
                "project: {name: 'essrj: UI', path: 'D:\\work\\essrj'}",
            )
            .replace(
                "status: pending\n",
                "status: pending\nkind: bug\npriority: high\n",
            );
        write_idea(&dir, "11111111-2222-3333-4444-555555555555", &source);
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].kind, Some(IdeaKind::Bug));
        assert_eq!(ideas[0].priority, Some(IdeaPriority::High));
        assert_eq!(ideas[0].project_name.as_deref(), Some("essrj: UI"));
        assert_eq!(ideas[0].project_path.as_deref(), Some("D:\\work\\essrj"));
    }

    #[test]
    fn fenced_original_preserves_embedded_headings_and_trailing_blank_lines() {
        let (_home, dir) = fixture();
        let original = "  带围栏的原始想法\n\n## 梳理后的理解\n```rust\nlet x = 1;\n```\n\n";
        let source = IDEA.replace(
            "在侧栏展示 Emma 的想法列表。",
            &format!("````text\n{original}\n````"),
        );
        write_idea(&dir, "11111111-2222-3333-4444-555555555555", &source);
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].title, "带围栏的原始想法");
        assert_eq!(ideas[0].original, original);
        assert_eq!(ideas[0].understanding, "- 数据源是 ~/.emma/ideas");
    }

    #[test]
    fn reads_crlf_without_rewriting_the_original() {
        let (_home, dir) = fixture();
        let source = IDEA
            .replace(
                "在侧栏展示 Emma 的想法列表。",
                "```text\n第一行\n第二行\n\n```",
            )
            .replace('\n', "\r\n");
        write_idea(&dir, "11111111-2222-3333-4444-555555555555", &source);
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].original, "第一行\r\n第二行\r\n");
        assert_eq!(ideas[0].understanding, "- 数据源是 ~/.emma/ideas");
    }

    #[test]
    fn reads_the_understanding_after_a_long_original() {
        let (_home, dir) = fixture();
        let original = "原文很长。".repeat(4_000);
        let source = IDEA.replace("在侧栏展示 Emma 的想法列表。", &original);
        write_idea(&dir, "11111111-2222-3333-4444-555555555555", &source);
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].original, original);
        assert_eq!(ideas[0].understanding, "- 数据源是 ~/.emma/ideas");
    }

    #[test]
    fn malformed_files_are_skipped_without_hiding_valid_ideas_or_writing() {
        let (_home, dir) = fixture();
        let broken = [
            IDEA.replace("status: pending", "status: future"),
            IDEA.replace("status: pending", "status: pending\nkind: chore"),
            IDEA.replace("status: pending", "status: pending\npriority: urgent"),
            IDEA.replace("status: pending", "status: pending\nextra: value"),
            IDEA.replace("status: pending", "status: pending\nstatus: running"),
            IDEA.replace("## 梳理后的理解", "## 别的段落"),
            "plain markdown, no metadata".to_owned(),
        ];
        for (index, source) in broken.iter().enumerate() {
            write_idea(
                &dir,
                &format!("aaaaaaaa-0000-0000-0000-{index:012}"),
                source,
            );
        }
        write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000001", IDEA);
        fs::write(dir.join("notes.txt"), "not an idea").unwrap();
        let ideas = scan_ideas_in(&dir, None);
        assert_eq!(ideas.len(), 1);
        for (index, source) in broken.iter().enumerate() {
            assert_eq!(
                fs::read_to_string(dir.join(format!("aaaaaaaa-0000-0000-0000-{index:012}.md")))
                    .unwrap(),
                *source
            );
        }
        assert!(!dir.parent().unwrap().join(".ideas.lock").exists());
        assert!(!dir.parent().unwrap().join("idea.md").exists());
    }

    #[test]
    fn filters_to_the_workspace_and_sorts_newest_first() {
        let (_home, dir) = fixture();
        let project_idea = IDEA
            .replace("essrj", "other")
            .replace("2026-09-29T10:21:05.623Z", "2026-10-03T00:00:00.000Z");
        write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000001", &project_idea);
        let unbound_old = IDEA
            .replace(
                "project:\n  name: essrj\n  path: D:/work/essrj",
                "project: null",
            )
            .replace("2026-09-29T10:21:05.623Z", "2026-10-01T00:00:00.000Z")
            .replace("status: pending", "status: implemented");
        write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000002", &unbound_old);
        let unbound_new = unbound_old
            .replace("2026-10-01", "2026-10-05")
            .replace("status: implemented", "status: discarded");
        write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000003", &unbound_new);
        let scoped = scan_ideas_in(&dir, Some(Path::new("D:/work/essrj")));
        assert_eq!(scoped.len(), 2);
        assert_eq!(scoped[0].status, IdeaStatus::Discarded);
        assert_eq!(scoped[1].status, IdeaStatus::Implemented);
        assert_eq!(scan_ideas_in(&dir, None).len(), 3);
    }

    #[test]
    fn missing_store_is_not_created_by_a_read() {
        let home = tempfile::TempDir::new().unwrap();
        let dir = home.path().join(".emma").join("ideas");
        assert!(scan_ideas_in(&dir, None).is_empty());
        assert!(!dir.exists());
    }

    #[test]
    fn same_project_compares_case_insensitively_on_windows() {
        let recorded = "D:/Personal/vibe-coding/essrj";
        if cfg!(windows) {
            assert!(same_project(recorded, "d:/personal/vibe-coding/essrj"));
        } else {
            assert!(same_project(recorded, recorded));
            assert!(!same_project(recorded, "d:/personal/vibe-coding/essrj"));
        }
    }

    #[test]
    fn creates_a_pending_idea_in_the_runtime_format() {
        let (home, dir) = fixture();
        let idea = create_idea_in(
            &dir,
            "先记一下\n第二行",
            "先记一下\n第二行",
            Some(IdeaKind::Bug),
            Some(IdeaPriority::High),
            Some(("essrj", "D:/work/essrj")),
        )
        .unwrap();

        assert_eq!(idea.title, "先记一下");
        assert_eq!(idea.original, "先记一下\n第二行");
        assert_eq!(idea.understanding, "先记一下\n第二行");
        assert_eq!(idea.status, IdeaStatus::Pending);
        assert_eq!(idea.kind, Some(IdeaKind::Bug));
        assert_eq!(idea.priority, Some(IdeaPriority::High));
        assert_eq!(idea.project_name.as_deref(), Some("essrj"));
        assert_eq!(idea.project_path.as_deref(), Some("D:/work/essrj"));
        assert!(idea.created_at > 0);

        let source = fs::read_to_string(dir.join(format!("{}.md", idea.id))).unwrap();
        assert!(source.starts_with("---\nproject:\n  name: essrj\n  path: D:/work/essrj\n"));
        assert!(source.contains("\nstatus: pending\nkind: bug\npriority: high\n"));
        assert!(source.contains("```text\n先记一下\n第二行\n```"));
        assert!(source.contains("## 梳理后的理解\n\n先记一下\n第二行\n"));
        assert!(!home.path().join(".emma/.ideas.lock").exists());
        assert_eq!(scan_ideas_in(&dir, None), vec![idea]);
    }

    #[test]
    fn creates_an_unbound_idea_without_optional_metadata() {
        let (_home, dir) = fixture();
        let idea = create_idea_in(&dir, "记个想法", "记个想法", None, None, None).unwrap();
        assert_eq!(idea.project_name, None);
        assert_eq!(idea.project_path, None);
        assert_eq!(idea.kind, None);
        assert_eq!(idea.priority, None);
        let source = fs::read_to_string(dir.join(format!("{}.md", idea.id))).unwrap();
        assert!(source.starts_with("---\nproject: null\ncreatedAt: "));
        assert!(!source.contains("kind:"));
        assert!(!source.contains("priority:"));
    }

    #[test]
    fn refuses_an_empty_idea_and_leaves_no_file_behind() {
        let (home, dir) = fixture();
        assert!(create_idea_in(&dir, "  ", "  ", None, None, None).is_err());
        assert!(!dir.join(".ideas.lock").exists());
        assert!(!home.path().join(".emma/.ideas.lock").exists());
        assert!(scan_ideas_in(&dir, None).is_empty());
    }

    #[test]
    fn status_rewrite_touches_only_the_status_line() {
        let (home, dir) = fixture();
        let idea = create_idea_in(
            &dir,
            "记个想法",
            "status: 正文里的这行不动",
            None,
            None,
            None,
        )
        .unwrap();
        let file = dir.join(format!("{}.md", idea.id));
        let before = fs::read_to_string(&file).unwrap();

        set_idea_status_in(&dir, &idea.id, IdeaStatus::Discarded).unwrap();
        let after = fs::read_to_string(&file).unwrap();
        assert_eq!(
            after,
            before.replacen("status: pending", "status: discarded", 1)
        );
        assert!(after.contains("status: 正文里的这行不动"));
        assert_eq!(scan_ideas_in(&dir, None)[0].status, IdeaStatus::Discarded);

        set_idea_status_in(&dir, &idea.id, IdeaStatus::Pending).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
        assert!(set_idea_status_in(&dir, "../escape", IdeaStatus::Pending).is_err());
        assert!(!home.path().join(".emma/.ideas.lock").exists());
    }

    #[test]
    fn project_rewrite_touches_only_the_project_key() {
        let (home, dir) = fixture();
        let path = if cfg!(windows) {
            "D:/work/essrj"
        } else {
            "/work/essrj"
        };
        let other = if cfg!(windows) {
            "D:/work/other"
        } else {
            "/work/other"
        };
        let idea = create_idea_in(
            &dir,
            "记个想法",
            "project: 正文里的这行不动",
            None,
            None,
            None,
        )
        .unwrap();
        let file = dir.join(format!("{}.md", idea.id));
        let before = fs::read_to_string(&file).unwrap();

        // Unbound → bound: the same bytes a create with that project writes.
        set_idea_project_in(&dir, &idea.id, "essrj", path).unwrap();
        let after = fs::read_to_string(&file).unwrap();
        let block = format!("project:\n  name: essrj\n  path: {path}\n");
        assert_eq!(after, before.replacen("project: null\n", &block, 1));
        assert!(after.contains("project: 正文里的这行不动"));
        let read = &scan_ideas_in(&dir, None)[0];
        assert_eq!(read.project_name.as_deref(), Some("essrj"));
        assert_eq!(read.project_path.as_deref(), Some(path));

        // Bound → another project: the old block's lines go with it.
        set_idea_project_in(&dir, &idea.id, "other: UI", other).unwrap();
        let again = fs::read_to_string(&file).unwrap();
        let block = format!("project:\n  name: 'other: UI'\n  path: {other}\n");
        assert_eq!(again, before.replacen("project: null\n", &block, 1));
        assert_eq!(
            scan_ideas_in(&dir, None)[0].project_name.as_deref(),
            Some("other: UI")
        );

        assert!(set_idea_project_in(&dir, &idea.id, "essrj", "relative/path").is_err());
        assert!(set_idea_project_in(&dir, &idea.id, " ", path).is_err());
        assert!(set_idea_project_in(&dir, "../escape", "essrj", path).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), again);
        assert!(!home.path().join(".emma/.ideas.lock").exists());
    }

    #[test]
    fn kind_rewrite_updates_or_inserts_after_status() {
        let (home, dir) = fixture();
        let idea =
            create_idea_in(&dir, "记个想法", "kind: 正文里的这行不动", None, None, None).unwrap();
        let file = dir.join(format!("{}.md", idea.id));

        // Absent → inserted right after status:.
        set_idea_kind_in(&dir, &idea.id, IdeaKind::Enhance).unwrap();
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("status: pending\nkind: enhance\n"));
        assert!(after.contains("kind: 正文里的这行不动"));
        assert_eq!(scan_ideas_in(&dir, None)[0].kind, Some(IdeaKind::Enhance));

        // Existing → replaced in place.
        set_idea_kind_in(&dir, &idea.id, IdeaKind::Bug).unwrap();
        let again = fs::read_to_string(&file).unwrap();
        assert!(again.contains("status: pending\nkind: bug\n"));
        assert!(!again.contains("kind: enhance"));
        assert_eq!(scan_ideas_in(&dir, None)[0].kind, Some(IdeaKind::Bug));

        assert!(set_idea_kind_in(&dir, "../escape", IdeaKind::Docs).is_err());
        assert!(!home.path().join(".emma/.ideas.lock").exists());
    }

    #[test]
    fn timestamps_are_utc_with_milliseconds() {
        assert_eq!(iso_from_unix(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_unix(1_709_164_800, 0), "2024-02-29T00:00:00.000Z");
        assert_eq!(iso_from_unix(1_700_000_000, 5), "2023-11-14T22:13:20.005Z");
    }
}
