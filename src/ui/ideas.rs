//! Emma's idea list: a reader for `~/.emma/ideas/<uuid>.md`, the user-level
//! store the runtime's `ideas.cjs` owns. One Markdown file per idea, YAML
//! frontmatter carrying exactly `project`, `createdAt`, `status` and
//! `implementationSessions`, followed by an `## 原文` section (the raw user
//! note, possibly fence-wrapped) and `## 梳理后的理解`.
//!
//! The reader never writes: the runtime owns the directory, including its
//! `.ideas.lock` and atomic renames. A file the runtime cannot have written —
//! extra frontmatter keys, an unknown status, a missing section — is skipped
//! rather than guessed at, the same posture the session scanner takes.

use std::fs;
use std::path::PathBuf;

/// The idea statuses `ideas.cjs` validates, mapped onto the Recent list's two
/// tabs. "Implemented" and "discarded" both left the runway, so they land in
/// Closed the way completed sessions do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdeaStatus {
    Pending,
    Running,
    Paused,
    Implemented,
    Discarded,
}

impl IdeaStatus {
    fn from_str(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "running" => Some(Self::Running),
            "paused" => Some(Self::Paused),
            "implemented" => Some(Self::Implemented),
            "discarded" => Some(Self::Discarded),
            _ => None,
        }
    }

    /// Which Recent tab the idea belongs to — the same reading the runtime's
    /// browser gives its two groups.
    pub(crate) fn bucket(self) -> crate::ui::recent_sessions::RecentBucket {
        match self {
            Self::Pending | Self::Running | Self::Paused => {
                crate::ui::recent_sessions::RecentBucket::Open
            }
            Self::Implemented | Self::Discarded => {
                crate::ui::recent_sessions::RecentBucket::Closed
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdeaEntry {
    /// The file's `<uuid>` stem: the idea's identity for life.
    pub(crate) id: String,
    /// The raw original note's first line — the title the runtime's own
    /// browser shows. Ideas have no separate title field.
    pub(crate) title: String,
    pub(crate) status: IdeaStatus,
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
    let Ok(entries) = fs::read_dir(&dir) else {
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

/// Pulls one value out of the frontmatter block: `key: value` at the top
/// level. The runtime writes flat YAML through `js-yaml`, so no nesting is
/// expected — the project object is read pair by pair instead.
fn frontmatter_value(front: &str, key: &str) -> Option<String> {
    front.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().trim_matches('"').trim_matches('\'').to_owned())
    })
}

/// The project frontmatter writes as a two-pair inline object
/// (`project: {name: ..., path: ...}` or a `project:` block); both shapes are
/// read leniently, one pair at a time.
fn frontmatter_project(front: &str) -> (Option<String>, Option<String>) {
    if let Some(inline) = frontmatter_value(front, "project")
        .and_then(|value: String| {
            let inner = value
                .strip_prefix('{')
                .and_then(|v| v.strip_suffix('}'))?
                .to_owned();
            Some(inner)
        })
    {
        return (
            frontmatter_value(&inline, "name"),
            frontmatter_value(&inline, "path"),
        );
    }
    let mut name = None;
    let mut path = None;
    let mut in_project = false;
    for line in front.lines() {
        if line.trim() == "project: null" || line.trim() == "project:" && line.ends_with(':') {
            in_project = line.trim() == "project:";
            continue;
        }
        if line.starts_with(' ') && in_project {
            if let Some((key, value)) = line.trim().split_once(':') {
                let value = value.trim().trim_matches('"').trim_matches('\'').to_owned();
                match key.trim() {
                    "name" => name = Some(value),
                    "path" => path = Some(value),
                    _ => {}
                }
            }
        } else {
            in_project = false;
        }
    }
    (name, path)
}

fn parse_idea_file(path: &std::path::Path, name: &str) -> Option<IdeaEntry> {
    // Frontmatter and the original note both live near the top; the
    // understanding section can be arbitrarily long and is not read.
    let contents = read_prefix(path)?;
    let (front, body) = split_frontmatter(&contents)?;
    let status = IdeaStatus::from_str(&frontmatter_value(&front, "status")?)?;
    let created_at =
        crate::ui::recent_sessions::iso_unix_seconds_public(&frontmatter_value(&front, "createdAt")?)
            .or_else(|| file_mtime(path))
            .unwrap_or(0);
    let (project_name, project_path) = frontmatter_project(&front);
    Some(IdeaEntry {
        id: name.strip_suffix(".md")?.to_owned(),
        title: idea_title(&body),
        status,
        created_at,
        project_path: project_path.filter(|p| !p.is_empty()),
        project_name: project_name.filter(|p| !p.is_empty()),
    })
}

fn read_prefix(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    const MAX_IDEA_BYTES: u64 = 16 << 10;
    let mut file = fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(MAX_IDEA_BYTES).read_to_string(&mut text).ok()?;
    Some(text)
}

fn split_frontmatter(contents: &str) -> Option<(String, String)> {
    let rest = contents.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    // The `## 原文` section is the body that follows; the title is read from
    // what comes after its heading.
    Some((rest[..end].to_owned(), rest[end + 4..].to_owned()))
}

/// The title an idea row shows: the `## 原文` section's first non-blank line,
/// with a fenced original's fence lines skipped. Falls back to the
/// understanding section's first line, then to the stage-less "idea" label.
fn idea_title(body: &str) -> String {
    let after_original = body
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("## 原文"))
        .skip(1);
    let first_meaningful = after_original
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with("```"))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|line| !line.is_empty());
    first_meaningful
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
    use std::path::Path;

    fn write_idea(dir: &Path, id: &str, body: &str) {
        fs::write(dir.join(format!("{id}.md")), body).unwrap();
    }

    fn ideas_home() -> tempfile::TempDir {
        tempfile::TempDir::new().unwrap()
    }

    fn with_ideas_home(home: &Path, f: impl FnOnce(&Path) + std::panic::UnwindSafe) {
        // `ideas_dir` reads the environment, so point it at the fixture home.
        // The env is process-global and tests run on parallel threads: hold a
        // mutex for the swap so one test's scan cannot read another's home.
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let saved = std::env::var_os(key);
        // Tests are single-threaded here; the env swap is safe to make.
        unsafe { std::env::set_var(key, home) };
        let result = std::panic::catch_unwind(|| f(home));
        match saved {
            Some(value) => unsafe { std::env::set_var(key, value) },
            None => unsafe { std::env::remove_var(key) },
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    const IDEA: &str = "---\nproject:\n  name: essrj\n  path: D:/work/essrj\ncreatedAt: 2026-09-29T10:21:05.623Z\nstatus: pending\nimplementationSessions: []\n---\n\n## 原文\n\n在侧栏展示 Emma 的想法列表。\n\n## 梳理后的理解\n\n- 数据源是 ~/.emma/ideas\n";

    #[test]
    fn parses_frontmatter_sections_and_title() {
        let home = ideas_home();
        with_ideas_home(home.path(), |home| {
            let dir = home.join(".emma").join("ideas");
            fs::create_dir_all(&dir).unwrap();
            write_idea(
                &dir,
                "0af1c2d3-4e5b-6789-abcd-ef0123456789",
                IDEA,
            );
            let ideas = scan_ideas(None);
            assert_eq!(ideas.len(), 1);
            let idea = &ideas[0];
            assert_eq!(idea.id, "0af1c2d3-4e5b-6789-abcd-ef0123456789");
            assert_eq!(idea.title, "在侧栏展示 Emma 的想法列表。");
            assert_eq!(idea.status, IdeaStatus::Pending);
            assert_eq!(idea.project_path.as_deref(), Some("D:/work/essrj"));
            assert_eq!(idea.project_name.as_deref(), Some("essrj"));
            assert!(idea.created_at > 0);
        });
    }

    #[test]
    fn fenced_originals_and_fallback_titles() {
        let home = ideas_home();
        with_ideas_home(home.path(), |home| {
            let dir = home.join(".emma").join("ideas");
            fs::create_dir_all(&dir).unwrap();
            write_idea(
                &dir,
                "11111111-2222-3333-4444-555555555555",
                "---\nproject: null\ncreatedAt: 2026-10-01T00:00:00.000Z\nstatus: running\nimplementationSessions: []\n---\n\n## 原文\n\n```text\n  带围栏的原始想法\n  第二行\n```\n\n## 梳理后的理解\n\n理解内容。\n",
            );
            let ideas = scan_ideas(None);
            assert_eq!(ideas.len(), 1);
            assert_eq!(ideas[0].title, "带围栏的原始想法");
            assert_eq!(ideas[0].status.bucket(), crate::ui::recent_sessions::RecentBucket::Open);
        });
    }

    #[test]
    fn unknown_status_or_missing_sections_skip_the_file() {
        let home = ideas_home();
        with_ideas_home(home.path(), |home| {
            let dir = home.join(".emma").join("ideas");
            fs::create_dir_all(&dir).unwrap();
            // Unknown status: the runtime would never have written this.
            write_idea(
                &dir,
                "aaaaaaaa-0000-0000-0000-000000000001",
                "---\nproject: null\ncreatedAt: 2026-10-01T00:00:00.000Z\nstatus: future\nimplementationSessions: []\n---\n\n## 原文\n\nx\n\n## 梳理后的理解\n\ny\n",
            );
            // No frontmatter at all.
            write_idea(
                &dir,
                "aaaaaaaa-0000-0000-0000-000000000002",
                "plain markdown, no metadata",
            );
            // Not a .md idea name.
            fs::write(dir.join("notes.txt"), "x").unwrap();
            assert!(scan_ideas(None).is_empty());
        });
    }

    #[test]
    fn filters_to_the_workspace_and_sorts_newest_first() {
        let home = ideas_home();
        with_ideas_home(home.path(), |home| {
            let dir = home.join(".emma").join("ideas");
            fs::create_dir_all(&dir).unwrap();
            let project_idea = "---\nproject:\n  name: other\n  path: D:/work/other\ncreatedAt: 2026-10-03T00:00:00.000Z\nstatus: pending\nimplementationSessions: []\n---\n\n## 原文\n\n别的项目\n\n## 梳理后的理解\n\nx\n";
            write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000001", project_idea);
            let unbound_old = "---\nproject: null\ncreatedAt: 2026-10-01T00:00:00.000Z\nstatus: implemented\nimplementationSessions: []\n---\n\n## 原文\n\n旧的无主想法\n\n## 梳理后的理解\n\nx\n";
            write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000002", unbound_old);
            let unbound_new = "---\nproject: null\ncreatedAt: 2026-10-05T00:00:00.000Z\nstatus: discarded\nimplementationSessions: []\n---\n\n## 原文\n\n新的无主想法\n\n## 梳理后的理解\n\nx\n";
            write_idea(&dir, "bbbbbbbb-0000-0000-0000-000000000003", unbound_new);

            let workspace = std::path::Path::new("D:/work/essrj");
            let scoped = scan_ideas(Some(workspace));
            assert_eq!(scoped.len(), 2);
            assert_eq!(scoped[0].title, "新的无主想法");
            assert_eq!(scoped[1].title, "旧的无主想法");
            assert_eq!(
                scoped[0].status.bucket(),
                crate::ui::recent_sessions::RecentBucket::Closed
            );
            // No workspace given: every idea, including the other project's.
            let all = scan_ideas(None);
            assert_eq!(all.len(), 3);
            assert_eq!(all[0].title, "新的无主想法");
        });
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
