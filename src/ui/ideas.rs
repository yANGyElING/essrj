//! Read-only view of Emma's user-level `~/.emma/ideas/<uuid>.md` store.
//! YAML metadata includes optional `kind` and `priority`; the Markdown body
//! carries the verbatim original and the clarified understanding. Malformed
//! metadata or missing text sections skip only that file. This reader never
//! creates the directory, takes a write lock, or changes an idea.

use std::fs;
use std::path::{Path, PathBuf};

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

impl IdeaStatus {
    /// Which Recent tab the idea belongs to — the same reading the runtime's
    /// browser gives its two groups.
    pub(crate) fn bucket(self) -> crate::ui::recent_sessions::RecentBucket {
        match self {
            Self::Pending | Self::Running | Self::Paused => {
                crate::ui::recent_sessions::RecentBucket::Open
            }
            Self::Implemented | Self::Discarded => crate::ui::recent_sessions::RecentBucket::Closed,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdeaKind {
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
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum IdeaPriority {
    High,
    Medium,
    Low,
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
/// The Todo workbench separately presents the clarified understanding.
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
        assert_eq!(
            scoped[0].status.bucket(),
            crate::ui::recent_sessions::RecentBucket::Closed
        );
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
}
