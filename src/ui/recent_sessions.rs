use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub(crate) const MAX_RECENT_SESSIONS: usize = 20;
pub(crate) const RECENT_CACHE_TTL: Duration = Duration::from_secs(60);
pub(crate) const SESSION_EDGE_BYTES: u64 = 64 << 10;
const MAX_SCAN_DEPTH: usize = 3;
const MAX_SCAN_ENTRIES: usize = 8192;
const MAX_SESSION_PROBES: usize = 512;

pub(crate) fn cache_is_fresh(cached_at: Instant, now: Instant) -> bool {
    now.checked_duration_since(cached_at)
        .is_some_and(|age| age < RECENT_CACHE_TTL)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentSession {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub updated_at: u64,
}

pub(crate) fn scan_for_workspace(workspace_cwd: Option<&Path>) -> Vec<RecentSession> {
    let Some(workspace_cwd) = workspace_cwd else {
        return Vec::new();
    };
    let Some(root) = home_dir().map(|home| home.join(".pi").join("agent").join("sessions")) else {
        return Vec::new();
    };
    scan_in_dir(&root, workspace_cwd)
}

fn scan_in_dir(root: &Path, workspace_cwd: &Path) -> Vec<RecentSession> {
    let workspace_cwd = normalized_path(workspace_cwd);
    let workspace_dir = root.join(pi_session_folder(&workspace_cwd));
    if !workspace_dir.is_dir() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut visited = 0;
    // Pi stores sessions by cwd. Constrain both enumeration and probe limits
    // to that directory so other projects cannot crowd out this workspace.
    collect_files(
        &workspace_dir,
        0,
        &mut visited,
        MAX_SCAN_ENTRIES,
        &mut candidates,
    );
    candidates.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    let mut sessions = Vec::with_capacity(MAX_RECENT_SESSIONS);
    for candidate in candidates.into_iter().take(MAX_SESSION_PROBES) {
        let Ok(head) = read_prefix(&candidate.path, SESSION_EDGE_BYTES) else {
            continue;
        };
        if parse_session(&head, &workspace_cwd, candidate.updated_at).is_none() {
            continue;
        }
        let bytes = read_session_edges(&candidate.path, head).unwrap_or_default();
        if let Some(session) = parse_session(&bytes, &workspace_cwd, candidate.updated_at) {
            sessions.push(session);
            if sessions.len() == MAX_RECENT_SESSIONS {
                break;
            }
        }
    }
    sessions.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    sessions
}

fn pi_session_folder(cwd: &Path) -> String {
    let path = cwd.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let slug: String = path
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '-' })
        .collect();
    format!("--{}--", slug.trim_matches('-'))
}

struct Candidate {
    path: PathBuf,
    updated_at: Option<u64>,
}

fn collect_files(
    root: &Path,
    depth: usize,
    visited: &mut usize,
    max_entries: usize,
    out: &mut Vec<Candidate>,
) {
    if *visited >= max_entries {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if *visited >= max_entries {
            break;
        }
        *visited += 1;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            // Never follow links, including a cycle back into the sessions root.
            // Pi's normal layout is one workspace directory under this root.
            if depth >= MAX_SCAN_DEPTH
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("run-"))
            {
                continue;
            }
            collect_files(&path, depth + 1, visited, max_entries, out);
            continue;
        }
        if !file_type.is_file() || path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let updated_at = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(unix_seconds);
        out.push(Candidate { path, updated_at });
    }
}

pub(crate) fn read_prefix(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(file.metadata()?.len().min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn read_session_edges(path: &Path, head: Vec<u8>) -> std::io::Result<Vec<u8>> {
    read_session_edges_from(&mut fs::File::open(path)?, head)
}

fn read_session_edges_from(
    file: &mut (impl std::io::Read + std::io::Seek),
    mut head: Vec<u8>,
) -> std::io::Result<Vec<u8>> {
    let len = file.seek(std::io::SeekFrom::End(0))?;
    if len <= SESSION_EDGE_BYTES {
        return Ok(head);
    }
    if len <= SESSION_EDGE_BYTES * 2 {
        file.seek(std::io::SeekFrom::Start(head.len() as u64))?;
        file.take(SESSION_EDGE_BYTES * 2 - head.len() as u64)
            .read_to_end(&mut head)?;
        return Ok(head);
    }

    let start = len - SESSION_EDGE_BYTES;
    let read_start = start.saturating_sub(1);
    file.seek(std::io::SeekFrom::Start(read_start))?;
    let mut tail = Vec::with_capacity((len - read_start) as usize);
    file.take(SESSION_EDGE_BYTES + 1).read_to_end(&mut tail)?;
    let cut = if tail.first() == Some(&b'\n') {
        1
    } else {
        tail.iter()
            .position(|byte| *byte == b'\n')
            .map_or(tail.len(), |at| at + 1)
    };
    tail.drain(..cut);
    head.push(b'\n');
    head.extend(tail);
    Ok(head)
}

fn parse_session(
    bytes: &[u8],
    workspace_cwd: &Path,
    fallback_time: Option<u64>,
) -> Option<RecentSession> {
    let mut root: Option<Value> = None;
    let mut name: Option<String> = None;
    let mut first_user_line: Option<String> = None;
    let mut updated_at = None;

    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if updated_at.is_none() {
            updated_at = value.get("timestamp").and_then(timestamp_value);
        } else if let Some(timestamp) = value.get("timestamp").and_then(timestamp_value) {
            updated_at = updated_at.max(Some(timestamp));
        }
        match value.get("type").and_then(Value::as_str) {
            Some("session") if root.is_none() => root = Some(value),
            Some("session_info") => {
                name = value
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
            }
            Some("message") if first_user_line.is_none() => {
                let is_user = value
                    .get("message")
                    .and_then(|message| message.get("role"))
                    .and_then(Value::as_str)
                    == Some("user");
                if is_user {
                    first_user_line = message_text(&value).and_then(first_line);
                }
            }
            _ => {}
        }
    }

    let root = root?;
    let id = root.get("id").and_then(Value::as_str)?.trim();
    if !valid_session_id(id) {
        return None;
    }
    let cwd = PathBuf::from(root.get("cwd").and_then(Value::as_str)?.trim());
    if cwd.as_os_str().is_empty() || normalized_path(&cwd) != *workspace_cwd {
        return None;
    }
    let title = name.or(first_user_line).unwrap_or_else(|| id.to_owned());
    Some(RecentSession {
        id: id.to_owned(),
        title,
        cwd,
        updated_at: updated_at.or(fallback_time).unwrap_or(0),
    })
}

fn message_text(value: &Value) -> Option<String> {
    let content = value.get("message")?.get("content")?;
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    content.as_array()?.iter().find_map(|part| {
        (part.get("type").and_then(Value::as_str) == Some("text"))
            .then(|| part.get("text").and_then(Value::as_str))
            .flatten()
            .map(ToOwned::to_owned)
    })
}

fn first_line(text: String) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

fn timestamp_value(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .map(|millis| millis / 1000)
        .or_else(|| value.as_str().and_then(parse_iso_timestamp))
}

fn parse_iso_timestamp(value: &str) -> Option<u64> {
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

// Howard Hinnant's proleptic-Gregorian conversion, kept local so this feature
// does not need a date/time dependency just to render a relative timestamp.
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

fn unix_seconds(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn normalized_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        PathBuf::from(
            path.to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase(),
        )
    })
}

pub(crate) fn workspace_key(path: &Path) -> PathBuf {
    normalized_path(path)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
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

    fn sample(extra: &str) -> Vec<u8> {
        format!(
            "{{\"type\":\"session\",\"id\":\"abc-123\",\"timestamp\":\"2026-08-28T05:23:19.000Z\",\"cwd\":\"/work/tty7\"}}\n{{\"type\":\"message\",\"timestamp\":1787894600000,\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"  Fix Recent sidebar\\nsecond line\"}}]}}}}\n{extra}\n"
        )
        .into_bytes()
    }

    #[test]
    fn scanner_finds_only_user_sessions_in_the_current_workspace() {
        let workspace = tempfile::TempDir::new().unwrap();
        let sessions = tempfile::TempDir::new().unwrap();
        let local = sessions.path().join(pi_session_folder(workspace.path()));
        let child = local.join("run-child");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&child).unwrap();
        let root = |id: &str, cwd: &Path| {
            serde_json::json!({
                "type": "session",
                "id": id,
                "cwd": cwd.display().to_string(),
                "timestamp": "2026-09-24T18:00:00.000Z"
            })
            .to_string()
        };
        let title = serde_json::json!({
            "type": "session_info",
            "name": "Sidebar migration check"
        });
        std::fs::write(
            local.join("current.jsonl"),
            format!("{}\n{title}\n", root("current-1", workspace.path())),
        )
        .unwrap();
        std::fs::write(
            local.join("foreign.jsonl"),
            format!("{}\n", root("foreign-1", sessions.path())),
        )
        .unwrap();
        std::fs::write(
            child.join("session.jsonl"),
            format!("{}\n", root("child-1", workspace.path())),
        )
        .unwrap();

        let result = scan_in_dir(sessions.path(), workspace.path());
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "current-1");
        assert_eq!(result[0].title, "Sidebar migration check");
    }

    #[test]
    fn newer_foreign_sessions_do_not_exhaust_the_current_workspaces_probe_budget() {
        let workspace = tempfile::TempDir::new().unwrap();
        let sessions = tempfile::TempDir::new().unwrap();
        let current = sessions.path().join(pi_session_folder(workspace.path()));
        let foreign = sessions.path().join("other-workspace");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        let record = |id: &str, cwd: &Path| {
            serde_json::json!({ "type": "session", "id": id, "cwd": cwd }).to_string()
        };
        std::fs::write(
            current.join("mine.jsonl"),
            format!("{}\n", record("mine", workspace.path())),
        )
        .unwrap();
        for n in 0..(MAX_SESSION_PROBES + 1) {
            std::fs::write(
                foreign.join(format!("{n}.jsonl")),
                format!("{}\n", record(&format!("foreign-{n}"), sessions.path())),
            )
            .unwrap();
        }
        let found = scan_in_dir(sessions.path(), workspace.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "mine");
    }

    #[test]
    fn pi_folder_name_matches_windows_cwd_with_or_without_verbatim_prefix() {
        let path = r"D:\Personal\vibe-coding\tty-fork\tty7";
        let expected = "--D--Personal-vibe-coding-tty-fork-tty7--";
        assert_eq!(pi_session_folder(Path::new(path)), expected);
        assert_eq!(
            pi_session_folder(Path::new(&format!(r"\\?\{path}"))),
            expected
        );
    }

    #[test]
    fn scanner_bounds_directory_depth_and_entries() {
        let tree = tempfile::TempDir::new().unwrap();
        let one = tree.path().join("one");
        let deep = one.join("two").join("three").join("four");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(one.join("visible.jsonl"), b"{}\n").unwrap();
        std::fs::write(deep.join("too-deep.jsonl"), b"{}\n").unwrap();
        let mut visited = 0;
        let mut candidates = Vec::new();
        collect_files(tree.path(), 0, &mut visited, 32, &mut candidates);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].path, one.join("visible.jsonl"));

        let crowded = tempfile::TempDir::new().unwrap();
        for n in 0..5 {
            std::fs::write(crowded.path().join(format!("{n}.jsonl")), b"{}\n").unwrap();
        }
        visited = 0;
        candidates.clear();
        collect_files(crowded.path(), 0, &mut visited, 3, &mut candidates);
        assert_eq!(visited, 3);
        assert_eq!(candidates.len(), 3);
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
    fn bounded_reader_combines_only_the_session_edges() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut content = sample("");
        for _ in 0..SESSION_EDGE_BYTES {
            content.extend_from_slice(b"{}\n");
        }
        content.extend_from_slice(br#"{"type":"session_info","name":"Latest name"}"#);
        content.push(b'\n');
        std::fs::write(&path, content).unwrap();

        let head = read_prefix(&path, SESSION_EDGE_BYTES).unwrap();
        let edges = read_session_edges(&path, head).unwrap();
        assert!(edges.len() <= (SESSION_EDGE_BYTES * 2 + 1) as usize);
        let parsed = parse_session(&edges, Path::new("/work/tty7"), None).unwrap();
        assert_eq!(parsed.title, "Latest name");
    }

    #[test]
    fn overlapping_edge_windows_read_a_small_session_once() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut content = sample("");
        content.resize(SESSION_EDGE_BYTES as usize + 1, b' ');
        std::fs::write(&path, &content).unwrap();

        let head = read_prefix(&path, SESSION_EDGE_BYTES).unwrap();
        assert_eq!(read_session_edges(&path, head).unwrap(), content);
    }

    #[test]
    fn edge_reader_limits_actual_io_at_every_size_boundary() {
        struct Counted {
            data: std::io::Cursor<Vec<u8>>,
            read: usize,
        }
        impl std::io::Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.data.read(buf)?;
                self.read += n;
                Ok(n)
            }
        }
        impl std::io::Seek for Counted {
            fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
                self.data.seek(pos)
            }
        }
        let edge = SESSION_EDGE_BYTES as usize;
        for len in [edge - 1, edge, edge + 1, 2 * edge, 2 * edge + 1, 16 * edge] {
            let mut file = Counted {
                data: std::io::Cursor::new(vec![b'\n'; len]),
                read: 0,
            };
            let mut head = Vec::new();
            (&mut file)
                .take(SESSION_EDGE_BYTES)
                .read_to_end(&mut head)
                .unwrap();
            let bytes = read_session_edges_from(&mut file, head).unwrap();
            assert!(file.read <= 2 * edge + 1, "read {} of {len}", file.read);
            if len <= 2 * edge {
                assert_eq!(file.read, len);
                assert_eq!(bytes.len(), len);
            } else {
                assert_eq!(file.read, 2 * edge + 1);
                assert_eq!(bytes.len(), 2 * edge + 1);
            }
        }
    }

    #[test]
    fn extracts_name_before_user_message_and_falls_back_to_id() {
        let named = parse_session(
            &sample(r#"{"type":"session_info","name":"Named session"}"#),
            Path::new("/work/tty7"),
            None,
        )
        .unwrap();
        assert_eq!(named.title, "Named session");

        let message = parse_session(&sample(""), Path::new("/work/tty7"), None).unwrap();
        assert_eq!(message.title, "Fix Recent sidebar");

        let no_message = parse_session(
            br#"{"type":"session","id":"abc_123","cwd":"/work/tty7"}"#,
            Path::new("/work/tty7"),
            None,
        )
        .unwrap();
        assert_eq!(no_message.title, "abc_123");
    }

    #[test]
    fn rejects_bad_records_and_foreign_workspaces() {
        assert!(parse_session(br#"not json"#, Path::new("/work/tty7"), None).is_none());
        assert!(
            parse_session(
                br#"{"type":"session","id":"abc","cwd":"/work/other"}"#,
                Path::new("/work/tty7"),
                None,
            )
            .is_none()
        );
        assert!(!valid_session_id("abc; rm -rf /"));
    }

    #[test]
    fn latest_timestamp_wins_and_millis_are_converted() {
        let parsed = parse_session(&sample(""), Path::new("/work/tty7"), Some(1)).unwrap();
        assert_eq!(parsed.updated_at, 1_787_894_600);
    }
}
