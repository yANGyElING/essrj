//! The Recent page's data: every conversation Pi and Claude Code left on this
//! machine, newest first.
//!
//! Both agents keep an append-only JSONL log per session, and both store those
//! logs under the user's home directory:
//!
//! * Pi: `~/.pi/agent/sessions/<encoded-cwd>/<ISO>_<session-id>.jsonl`
//! * Claude Code: `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`
//!
//! The stores are large (hundreds of files, tens of MB each), so the scan is
//! metadata-first: `read_dir` + `metadata` for every file, sort by mtime, and
//! only then read a bounded head of the newest rows to recover the workspace
//! and the first real prompt.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::Value;

use crate::core::cli_agent::CLIAgent;
use crate::core::session_titles;
use crate::ui::ideas::IdeaKind;

/// Rows the page renders. It has to hold a machine's real history — this one
/// has over six hundred logs — without turning the page into an archive: the
/// count is bounded so the scroll stays a few screens, and the bound is high
/// enough that the conversations a reader would look for are all on it.
pub(crate) const MAX_VISIBLE_ROWS: usize = 200;

pub(crate) const RECENT_CACHE_TTL: Duration = Duration::from_secs(60);

/// How much of a session log the scanner reads. Every record the scanner needs
/// (the session header, the workspace, the first user prompt) sits at the top;
/// the rest is transcript.
const MAX_HEAD_BYTES: u64 = 256 << 10;

/// The window the scanner starts with when it reads a log backwards for the
/// last thing said, and the ceiling it doubles up to. The last prompt is not
/// always near the end: a session that ran one long tool call can carry
/// hundreds of kilobytes of results after it, and a window that never grew
/// would leave that row's second line empty.
const TAIL_WINDOW_BYTES: u64 = 64 << 10;
const MAX_TAIL_BYTES: u64 = 2 << 20;

const MAX_TITLE_CHARS: usize = 120;

/// How much prose the preview card takes from a reply. Three lines are shown;
/// the rest of a long answer is cut here so one reply cannot pull a whole
/// transcript through the UI thread.
const MAX_REPLY_CHARS: usize = 600;

/// Replies already read, keyed by agent and session, stamped with the log's
/// mtime. Hovering the same row twice must not read the file twice; a running
/// session appends, so the stamp is what invalidates the entry.
/// A reply plus the time the agent wrote it. The timestamp is optional because
/// older logs and a few bridge writers do not put one on every record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReplyPreview {
    pub text: String,
    pub at_unix_secs: Option<u64>,
}

thread_local! {
    static REPLIES: RefCell<HashMap<(String, String), (u64, Option<ReplyPreview>)>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn cache_is_fresh(cached_at: Instant, now: Instant) -> bool {
    now.checked_duration_since(cached_at)
        .is_some_and(|age| age < RECENT_CACHE_TTL)
}

/// One historical conversation, identified by the agent that owns the log plus
/// the id that agent resumes with. Two agents may hand out the same session id,
/// so neither half of that pair identifies a row on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecentConversation {
    pub agent: CLIAgent,
    pub session_id: String,
    pub title: String,
    /// The last thing the user asked in the conversation, one line. The row's
    /// second line: it says what the session is about now, where the title says
    /// what it was opened for.
    pub preview: Option<String>,
    /// The kind of work the title helper read out of the first prompt, when the
    /// session was titled by a helper that names one. Older titles have none.
    pub kind: Option<IdeaKind>,
    /// The workspace the conversation was held in, read from the log itself.
    /// `None` when the log never recorded one, which also means the row cannot
    /// be resumed anywhere sensible.
    pub cwd: Option<PathBuf>,
    pub updated_at: u64,
}

impl RecentConversation {
    /// Stable row identity across rescans: the list is re-sorted every time.
    pub(crate) fn key(&self) -> String {
        format!("{}:{}", self.agent.slug(), self.session_id)
    }

    pub(crate) fn can_open(&self) -> bool {
        self.cwd.is_some() && valid_session_id(&self.session_id)
    }

    /// The workspace folder's name: what the row prints beside its prompt and
    /// what the project pills count. The folder, not the whole path — the log
    /// knows a path, not a display name, and two checkouts that share a folder
    /// name are one project as far as the filter row can tell.
    pub(crate) fn project_name(&self) -> Option<String> {
        self.cwd
            .as_ref()
            .and_then(|cwd| cwd.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    }
}

/// The platform home directory. The agent stores are user-level, not
/// workspace-level: a conversation held in another checkout is still history.
pub(crate) fn home_dir() -> Option<PathBuf> {
    let key = if cfg!(unix) { "HOME" } else { "USERPROFILE" };
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Every conversation this machine has, newest first.
pub(crate) fn scan_history() -> Vec<RecentConversation> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    scan_roots(
        &home.join(".pi").join("agent").join("sessions"),
        &home.join(".claude").join("projects"),
        session_titles::directory().as_deref(),
    )
}

/// A session log found on disk, before its head has been read.
struct Candidate {
    agent: CLIAgent,
    session_id: String,
    path: PathBuf,
    updated_at: u64,
}

/// The roots and the title store are passed in so tests can point the scanner
/// at a fixture tree instead of the developer's real history — a real sidecar
/// would otherwise rename a fixture's conversation from under its assertion.
pub(crate) fn scan_roots(
    pi_root: &Path,
    claude_root: &Path,
    titles: Option<&Path>,
) -> Vec<RecentConversation> {
    let mut candidates = Vec::new();
    collect_candidates(pi_root, CLIAgent::Pi, &mut candidates);
    collect_candidates(claude_root, CLIAgent::Claude, &mut candidates);
    // Newest first. The path breaks ties so two logs touched in the same
    // second keep a stable order between scans.
    candidates.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.path.cmp(&b.path))
    });
    candidates.truncate(MAX_VISIBLE_ROWS);

    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| {
            seen.insert(format!(
                "{}:{}",
                candidate.agent.slug(),
                candidate.session_id
            ))
        })
        .map(|candidate| conversation_from(candidate, titles))
        .collect()
}

fn collect_candidates(root: &Path, agent: CLIAgent, out: &mut Vec<Candidate>) {
    let Ok(projects) = fs::read_dir(root) else {
        return;
    };
    for project in projects.flatten() {
        // One directory per encoded workspace. Anything else is not a store.
        if !project.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(files) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            // Top-level `.jsonl` files only. A directory entry here is either a
            // Claude per-session `subagents/` tree — whose agent logs are parts
            // of their parent conversation, not conversations of their own — or
            // something else this page has no business listing.
            if !file.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(name) = file.file_name().into_string() else {
                continue;
            };
            let Some(session_id) = session_id_from_file_name(agent, &name) else {
                continue;
            };
            let Some(updated_at) = file_mtime(&file.path()) else {
                continue;
            };
            out.push(Candidate {
                agent,
                session_id,
                path: file.path(),
                updated_at,
            });
        }
    }
}

/// Pi names its files `<ISO stamp>_<session id>.jsonl`; Claude names them
/// `<session id>.jsonl`.
fn session_id_from_file_name(agent: CLIAgent, name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let id = match agent {
        CLIAgent::Pi => stem.split_once('_')?.1,
        CLIAgent::Claude => stem,
        _ => return None,
    };
    valid_session_id(id).then(|| id.to_owned())
}

fn conversation_from(candidate: Candidate, titles_dir: Option<&Path>) -> RecentConversation {
    let head = read_prefix(&candidate.path, MAX_HEAD_BYTES).ok();
    // A head shorter than the cap is the whole log, so the last thing said is
    // already in hand and the file is read once.
    let whole = head
        .as_ref()
        .filter(|bytes| (bytes.len() as u64) < MAX_HEAD_BYTES);
    let (cwd, prompt) = head
        .as_deref()
        .map(|bytes| head_info(candidate.agent, bytes))
        .unwrap_or((None, None));
    let preview = last_text_at(&candidate.path, candidate.agent, whole);

    // The title the agent's own UI shows is the one worth matching here: tty7
    // records it next to the session, so a conversation keeps the name the
    // user last saw instead of whatever its first prompt happened to be. The
    // same record carries the kind, when the helper named one.
    let stored = titles_dir.and_then(|dir| {
        session_titles::load_record_at(dir, candidate.agent, &candidate.session_id)
    });
    let kind = stored
        .as_ref()
        .and_then(|stored| stored.kind.as_deref())
        .and_then(IdeaKind::from_key);
    let title = stored
        .map(|stored| stored.title)
        .or(prompt)
        .or_else(|| {
            cwd.as_ref()
                .and_then(|cwd| cwd.file_name())
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| candidate.session_id.clone());

    RecentConversation {
        agent: candidate.agent,
        session_id: candidate.session_id,
        title,
        preview,
        kind,
        cwd,
        updated_at: candidate.updated_at,
    }
}

/// The last thing the user asked, read from the end of the log: the row's
/// second line is the prompt the conversation left off on, not whatever the
/// agent replied.
///
/// `complete` is the whole log when the head read already had all of it;
/// otherwise the end of the file is read in growing windows, and a record cut
/// in half by that read fails to parse and is skipped.
fn last_text_at(path: &Path, agent: CLIAgent, complete: Option<&Vec<u8>>) -> Option<String> {
    if let Some(bytes) = complete {
        return last_prompt_in(agent, &String::from_utf8_lossy(bytes));
    }
    // Grow the window until the last prompt falls inside it. One long tool run
    // can push the prompt far from the end, and the rows that read nothing are
    // exactly the ones whose second line would otherwise sit empty.
    let mut window = TAIL_WINDOW_BYTES;
    loop {
        let (bytes, truncated) = read_suffix(path, window).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        if let Some(prompt) = last_prompt_in(agent, &text) {
            return Some(prompt);
        }
        if !truncated || window >= MAX_TAIL_BYTES {
            return None;
        }
        window = (window * 2).min(MAX_TAIL_BYTES);
    }
}

/// The agent's last reply, read from the end of its session log.
///
/// The preview card's body is what the agent just said, so it takes the newest
/// assistant text rather than the newest prompt: same file, same backward
/// window, the other role.
///
/// The log is found by session id rather than by a remembered path, because a
/// tab that outlived a restart has no path to remember. The read happens on
/// the UI thread, so it is bounded (a reply, not a transcript) and cached
/// against the log's mtime.
pub(crate) fn last_reply(agent: CLIAgent, session_id: &str) -> Option<String> {
    last_reply_preview(agent, session_id).map(|reply| reply.text)
}

/// The newest assistant reply and its source timestamp. The cache is shared
/// with [`last_reply`] so opening a preview and rendering the recent page do
/// not read the same log twice.
pub(crate) fn last_reply_preview(agent: CLIAgent, session_id: &str) -> Option<ReplyPreview> {
    let path = session_log_path(agent, session_id)?;
    let stamp = fs::metadata(&path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    let key = (agent.slug().to_owned(), session_id.to_owned());
    if let Some(hit) = REPLIES.with(|cache| {
        cache
            .borrow()
            .get(&key)
            .filter(|(at, _)| *at == stamp)
            .map(|(_, reply)| reply.clone())
    }) {
        return hit;
    }
    let mut window = TAIL_WINDOW_BYTES;
    let reply = loop {
        let (bytes, truncated) = read_suffix(&path, window).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        if let Some(reply) = last_reply_preview_in(agent, &text) {
            break Some(reply);
        }
        if !truncated || window >= MAX_TAIL_BYTES {
            break None;
        }
        window = (window * 2).min(MAX_TAIL_BYTES);
    };
    REPLIES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, (stamp, reply.clone()));
    });
    reply
}

/// The one log belonging to `session_id`, under either store's root. Both
/// stores put logs one directory below the root, so this walks a level rather
/// than recursing: the stores hold hundreds of sessions and this runs while a
/// preview is opening.
fn session_log_path(agent: CLIAgent, session_id: &str) -> Option<PathBuf> {
    if !valid_session_id(session_id) {
        return None;
    }
    let home = home_dir()?;
    let (root, name) = match agent {
        CLIAgent::Pi => (
            home.join(".pi").join("agent").join("sessions"),
            format!("_{session_id}.jsonl"),
        ),
        CLIAgent::Claude => (
            home.join(".claude").join("projects"),
            format!("{session_id}.jsonl"),
        ),
        _ => return None,
    };
    for project in fs::read_dir(root).ok()?.flatten() {
        let Ok(files) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(candidate) = file.file_name().into_string() else {
                continue;
            };
            let found = match agent {
                CLIAgent::Pi => candidate.ends_with(&name),
                _ => candidate == name,
            };
            if found {
                return Some(file.path());
            }
        }
    }
    None
}

/// The last thing the agent said inside one window of a log. Records without
/// text — a tool call, a bookkeeping entry — are skipped the same way the
/// prompt reader skips them.
fn last_reply_in(agent: CLIAgent, text: &str) -> Option<String> {
    last_reply_preview_in(agent, text).map(|reply| reply.text)
}

fn last_reply_preview_in(agent: CLIAgent, text: &str) -> Option<ReplyPreview> {
    for line in text.lines().rev() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(reply) = reply_preview_from(agent, &record) {
            return Some(reply);
        }
    }
    None
}

fn reply_from(agent: CLIAgent, record: &Value) -> Option<String> {
    reply_preview_from(agent, record).map(|reply| reply.text)
}

fn reply_preview_from(agent: CLIAgent, record: &Value) -> Option<ReplyPreview> {
    let message = match agent {
        CLIAgent::Pi => {
            if record.get("type")?.as_str()? != "message" {
                return None;
            }
            record.get("message")?
        }
        CLIAgent::Claude => {
            if record.get("type")?.as_str()? != "assistant" {
                return None;
            }
            // A subagent's monologue belongs to that subagent, not to the
            // conversation the card stands for.
            if record.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            record.get("message")?
        }
        _ => return None,
    };
    if message.get("role")?.as_str()? != "assistant" {
        return None;
    }
    let raw = match message.get("content")? {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let at_unix_secs = record
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(iso_unix_seconds);
    Some(ReplyPreview {
        text: reply_prose(&raw)?,
        at_unix_secs,
    })
}

/// A reply as the card shows it: one paragraph of plain text. Markdown markers
/// are stripped and code blocks dropped — three lines cannot read a listing,
/// and markers only eat the width a sentence needs.
fn reply_prose(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut in_fence = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() {
            continue;
        }
        let line = strip_markup(line);
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&line);
    }
    let text = out.trim();
    (!text.is_empty()).then(|| text.chars().take(MAX_REPLY_CHARS).collect())
}

fn strip_markup(line: &str) -> String {
    let mut text = line.trim();
    for marker in ["#", ">", "|"] {
        if let Some(rest) = text.strip_prefix(marker) {
            text = rest.trim_start();
        }
    }
    for marker in ["- ", "* ", "+ ", "> "] {
        if let Some(rest) = text.strip_prefix(marker) {
            text = rest.trim_start();
            break;
        }
    }
    text.replace("**", "").replace('`', "").trim().to_owned()
}

/// The two things the head of a log can tell: where the conversation was held,
/// and what the user first asked. Both stop at the first record that answers
/// them, so the whole head is only walked for short or unusual logs.
fn head_info(agent: CLIAgent, bytes: &[u8]) -> (Option<PathBuf>, Option<String>) {
    let text = String::from_utf8_lossy(bytes);
    let mut cwd = None;
    let mut prompt = None;
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        // A truncated final line is normal for a log being appended to.
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = record
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|cwd| !cwd.trim().is_empty())
                .map(PathBuf::from);
        }
        if prompt.is_none() {
            prompt = prompt_from(agent, &record);
        }
        if cwd.is_some() && prompt.is_some() {
            break;
        }
    }
    (cwd, prompt)
}

fn prompt_from(agent: CLIAgent, record: &Value) -> Option<String> {
    match agent {
        CLIAgent::Pi => {
            if record.get("type")?.as_str()? != "message" {
                return None;
            }
            let message = record.get("message")?;
            if message.get("role")?.as_str()? != "user" {
                return None;
            }
            text_of(message.get("content")?)
        }
        CLIAgent::Claude => {
            if record.get("type")?.as_str()? != "user" {
                return None;
            }
            // Bookkeeping records: caveats, side chains, and tool results all
            // ride the `user` type without being anything the user typed.
            if record.get("isMeta").and_then(Value::as_bool) == Some(true)
                || record.get("isSidechain").and_then(Value::as_bool) == Some(true)
                || record.get("toolUseResult").is_some()
            {
                return None;
            }
            text_of(record.get("message")?.get("content")?)
        }
        _ => None,
    }
}

fn text_of(content: &Value) -> Option<String> {
    let raw = match content {
        Value::String(text) => text.as_str(),
        Value::Array(blocks) => blocks.iter().find_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
        })?,
        _ => return None,
    };
    let collapsed = collapse(raw)?;
    // `<command-name>`, `<local-command-caveat>`, `<bash-input>`: wrappers the
    // CLI writes around slash commands and shell escapes, not prompts.
    if collapsed.starts_with('<') {
        return None;
    }
    Some(collapsed)
}

/// The last user prompt inside one window of a log, read from its end. A window
/// cut out of the middle of a file can start inside a record: that fragment does
/// not parse on its own, so it is skipped like any line the scan cannot read.
fn last_prompt_in(agent: CLIAgent, text: &str) -> Option<String> {
    for line in text.lines().rev() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(prompt) = prompt_from(agent, &record) {
            return Some(prompt);
        }
    }
    None
}

/// One line, whitespace collapsed, capped. Titles are laid out, not wrapped.
fn collapse(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let joined = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        return None;
    }
    Some(joined.chars().take(MAX_TITLE_CHARS).collect())
}

fn read_prefix(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(file.metadata()?.len().min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The end of a file, and whether the read started short of its beginning.
fn read_suffix(path: &Path, max_bytes: u64) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > max_bytes;
    if truncated {
        file.seek(SeekFrom::Start(len - max_bytes))?;
    }
    let mut bytes = Vec::with_capacity(len.min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok((bytes, truncated))
}

/// Build only arguments, never a positional prompt. The identifier is
/// validated first; the caller supplies the executable and the actual pane
/// shell once the pane lands.
pub(crate) fn resume_arguments(conversation: &RecentConversation) -> Option<Vec<String>> {
    if !valid_session_id(&conversation.session_id) {
        return None;
    }
    match conversation.agent {
        CLIAgent::Pi => Some(vec!["--session".into(), conversation.session_id.clone()]),
        CLIAgent::Claude => Some(vec!["--resume".into(), conversation.session_id.clone()]),
        _ => None,
    }
}

pub(crate) fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Parses the `2026-09-29T10:21:05.623Z` shape both stores write. Kept local
/// so a relative timestamp does not need a date/time dependency.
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
        .map(|duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        tempfile::TempDir::new().unwrap()
    }

    fn pi_log(store: &Path, project: &str, stamp: &str, id: &str, body: &str) -> PathBuf {
        let dir = store.join(project);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{stamp}_{id}.jsonl"));
        fs::write(&path, body).unwrap();
        path
    }

    fn claude_log(store: &Path, project: &str, id: &str, body: &str) -> PathBuf {
        let dir = store.join(project);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}.jsonl"));
        fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn pi_heads_give_the_workspace_and_the_first_user_prompt() {
        let body = concat!(
            r#"{"type":"session","version":3,"id":"fixture-pi","timestamp":"2026-11-12T13:08:08.756Z","cwd":"D:\\Personal\\vibe-coding\\essrj"}"#,
            "\n",
            r#"{"type":"model_change","provider":"anthropic","modelId":"x"}"#,
            "\n",
            r##"{"type":"message","message":{"role":"system","content":[{"type":"text","text":"# Behavior Contract\nrules"}]}}"##,
            "\n",
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"  把 recent 改成历史对话\n第二行"}]}}"#,
            "\n",
        );
        let store = root();
        pi_log(
            store.path(),
            "--D--Personal-vibe-coding-essrj--",
            "2026-11-12T13-08-08-756Z",
            "fixture-pi-session",
            body,
        );
        let found = scan_roots(store.path(), &store.path().join("none"), None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].agent, CLIAgent::Pi);
        assert_eq!(found[0].session_id, "fixture-pi-session");
        assert_eq!(
            found[0].cwd.as_deref(),
            Some(Path::new(r"D:\Personal\vibe-coding\essrj"))
        );
        // The system preamble is not a prompt; the first user line is.
        assert_eq!(found[0].title, "把 recent 改成历史对话");
    }

    #[test]
    fn claude_heads_skip_bookkeeping_records() {
        let body = concat!(
            r#"{"type":"mode","mode":"normal","sessionId":"5e7885f0"}"#,
            "\n",
            r#"{"type":"file-history-snapshot","messageId":"m"}"#,
            "\n",
            r#"{"type":"user","isMeta":true,"isSidechain":false,"cwd":"D:\\Personal\\vibe-coding\\essrj","message":{"role":"user","content":"<local-command-caveat>run directly</local-command-caveat>"}}"#,
            "\n",
            r#"{"type":"user","isSidechain":false,"cwd":"D:\\Personal\\vibe-coding\\essrj","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
            "\n",
            r#"{"type":"user","isSidechain":true,"cwd":"D:\\Personal\\vibe-coding\\essrj","message":{"role":"user","content":"subagent errand"}}"#,
            "\n",
            r#"{"type":"user","isSidechain":false,"cwd":"D:\\Personal\\vibe-coding\\essrj","message":{"role":"user","content":[{"type":"text","text":"Ship the recent page"}]}}"#,
            "\n",
        );
        let store = root();
        claude_log(
            store.path(),
            "D--Personal-vibe-coding-essrj",
            "5e7885f0-1",
            body,
        );
        let found = scan_roots(&store.path().join("none"), store.path(), None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].agent, CLIAgent::Claude);
        assert_eq!(found[0].title, "Ship the recent page");
        assert_eq!(
            found[0].cwd.as_deref(),
            Some(Path::new(r"D:\Personal\vibe-coding\essrj"))
        );
    }

    #[test]
    fn both_stores_merge_newest_first_and_cap_the_list() {
        let store = root();
        let pi = store.path().join("pi");
        let claude = store.path().join("claude");
        for n in 0..3 {
            let path = pi_log(
                &pi,
                "--w--",
                &format!("2026-01-0{}T00-00-00-000Z", n + 1),
                &format!("pi-{n}"),
                &format!(r#"{{"type":"session","cwd":"/w","id":"pi-{n}"}}"#),
            );
            // Give each log a distinct, known mtime.
            filetime_set(&path, 1_000 + n);
        }
        let path = claude_log(
            &claude,
            "w",
            "claude-9",
            r#"{"type":"mode"}
{"type":"user","cwd":"/c","message":{"role":"user","content":"newest"}}"#,
        );
        filetime_set(&path, 2_000);

        let found = scan_roots(&pi, &claude, None);
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].agent, CLIAgent::Claude);
        assert_eq!(found[0].session_id, "claude-9");
        assert_eq!(found[1].session_id, "pi-2");
        assert_eq!(found[3].session_id, "pi-0");
    }

    #[test]
    fn subagent_trees_and_stray_files_are_not_conversations() {
        let store = root();
        let claude = store.path().join("claude");
        let project = claude.join("proj");
        // A Claude per-session subagent directory: its logs belong to the
        // parent conversation.
        let nested = project.join("session-a").join("subagents");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("agent-1.jsonl"), "{}").unwrap();
        fs::write(project.join("notes.txt"), "not a log").unwrap();
        fs::write(project.join("session-b.jsonl"), "{}").unwrap();
        let found = scan_roots(&store.path().join("none"), &claude, None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].session_id, "session-b");
    }

    #[test]
    fn recorded_titles_beat_the_first_prompt_and_prompts_never_start_with_markup() {
        let store = root();
        let titles = store.path().join("titles");
        let pi = store.path().join("pi");
        pi_log(
            &pi,
            "--w--",
            "2026-01-01T00-00-00-000Z",
            "titled-1",
            concat!(
                r#"{"type":"session","cwd":"/w","id":"titled-1"}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"original prompt"}]}}"#,
            ),
        );
        session_titles::save_at(&titles, CLIAgent::Pi, "titled-1", "Renamed").unwrap();

        // A log with no user prompt at all keeps its workspace's last segment.
        pi_log(
            &pi,
            "--w--",
            "2026-01-02T00-00-00-000Z",
            "bare-2",
            r#"{"type":"session","cwd":"/work/checkout","id":"bare-2"}"#,
        );

        let found = scan_roots(&pi, &store.path().join("none"), Some(&titles));
        let titled = found
            .iter()
            .find(|row| row.session_id == "titled-1")
            .unwrap();
        let bare = found.iter().find(|row| row.session_id == "bare-2").unwrap();
        // A title the reader gave the session outranks its own first line; a
        // conversation with nothing to say falls back to its workspace.
        assert_eq!(titled.title, "Renamed");
        assert_eq!(bare.title, "checkout");
        let sidecar = session_titles::load_at(&titles, CLIAgent::Pi, "titled-1");
        assert_eq!(sidecar.as_deref(), Some("Renamed"));
    }

    #[test]
    fn a_missing_workspace_leaves_the_row_visible_but_not_openable() {
        let store = root();
        claude_log(&store.path().join("claude"), "proj", "no-cwd", "{}");
        let found = scan_roots(
            &store.path().join("none"),
            &store.path().join("claude"),
            None,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].cwd, None);
        assert!(!found[0].can_open());
        assert!(resume_arguments(&found[0]).is_some(), "id is still valid");
        assert!(!found[0].can_open());
    }

    #[test]
    fn a_truncated_last_line_does_not_lose_the_head() {
        let store = root();
        pi_log(
            &store.path().join("pi"),
            "--w--",
            "2026-01-01T00-00-00-000Z",
            "cut-1",
            concat!(
                r#"{"type":"session","cwd":"/w","id":"cut-1"}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"do the thing"}]}}"#,
                "\n",
                r#"{"type":"mess"#,
            ),
        );
        let found = scan_roots(&store.path().join("pi"), &store.path().join("none"), None);
        assert_eq!(found[0].title, "do the thing");
    }

    #[test]
    fn the_second_line_is_the_last_prompt_the_user_typed() {
        let store = root();
        let pi = store.path().join("pi");
        pi_log(
            &pi,
            "--w--",
            "2026-01-01T00-00-00-000Z",
            "talk-1",
            concat!(
                r#"{"type":"session","cwd":"/w","id":"talk-1"}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"先看侧栏"}]}}"#,
                "\n",
                r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"看完了。"}]}}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"再顺手看下最近页的排序"}]}}"#,
                "\n",
                r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"排序是按修改时间倒序。"}]}}"#,
                "\n",
            ),
        );
        // Claude writes the assistant's tool calls and the results around the
        // words; none of that is something the user typed.
        claude_log(
            &store.path().join("claude"),
            "w",
            "talk-2",
            concat!(
                r#"{"type":"user","cwd":"/c","message":{"role":"user","content":"先看侧栏"}}"#,
                "\n",
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"我先读一下文件。"},{"type":"tool_use","name":"Read"}]}}"#,
                "\n",
                r#"{"type":"user","toolUseResult":{},"message":{"role":"user","content":[{"type":"tool_result","content":"..."}]}}"#,
                "\n",
                r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"那圆点呢？"}]}}"#,
                "\n",
                r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"子代理的独白"}]}}"#,
                "\n",
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"圆点是状态灯。"}]}}"#,
                "\n",
            ),
        );
        let found = scan_roots(&pi, &store.path().join("claude"), None);
        let talk = |id: &str| found.iter().find(|row| row.session_id == id).unwrap();
        assert_eq!(
            talk("talk-1").preview.as_deref(),
            Some("再顺手看下最近页的排序")
        );
        assert_eq!(talk("talk-2").preview.as_deref(), Some("那圆点呢？"));
    }

    #[test]
    fn a_long_log_is_read_from_its_end_for_the_last_words() {
        let store = root();
        let pi = store.path().join("pi");
        let mut body = String::from(r#"{"type":"session","cwd":"/w","id":"long-1"}"#);
        // Filler far past the tail window, so the last words are only reachable
        // by reading the end of the file.
        for n in 0..4_000 {
            body.push_str(&format!(
                "\n{{\"type\":\"note\",\"n\":{n},\"pad\":\"{}\"}}",
                "x".repeat(48)
            ));
        }
        body.push_str(
            "\n{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"最后一句在这里\"}]}}",
        );
        let path = pi_log(&pi, "--w--", "2026-01-01T00-00-00-000Z", "long-1", &body);
        // Longer than the head read, so the whole log is never in hand here.
        assert!(fs::metadata(&path).unwrap().len() > MAX_HEAD_BYTES);
        let found = scan_roots(&pi, &store.path().join("none"), None);
        assert_eq!(found[0].preview.as_deref(), Some("最后一句在这里"));
    }

    #[test]
    fn a_prompt_buried_under_a_long_tool_run_still_reaches_the_second_line() {
        let store = root();
        let pi = store.path().join("pi");
        let mut body = String::from(r#"{"type":"session","cwd":"/w","id":"buried-1"}"#);
        body.push('\n');
        body.push_str(
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"先看侧栏"}]}}"#,
        );
        // A second prompt, and the one the second line has to show: the title
        // above comes from the first, so the two can never be confused.
        body.push('\n');
        body.push_str(
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"最后一句埋在工具结果后面"}]}}"#,
        );
        // One tool run's worth of results: hundreds of kilobytes of records
        // that are not the user talking, all of them after the prompt.
        for n in 0..4_000 {
            body.push_str(&format!(
                "\n{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"n\":{n},\"content\":\"{}\"}}}}",
                "x".repeat(120)
            ));
        }
        body.push_str(
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"读完了。"}]}}"#,
        );
        let path = pi_log(&pi, "--w--", "2026-01-01T00-00-00-000Z", "buried-1", &body);
        assert!(fs::metadata(&path).unwrap().len() > MAX_HEAD_BYTES);
        let found = scan_roots(&pi, &store.path().join("none"), None);
        assert_eq!(found[0].title, "先看侧栏");
        assert_eq!(
            found[0].preview.as_deref(),
            Some("最后一句埋在工具结果后面")
        );
    }

    #[test]
    fn a_prompt_beyond_the_ceiling_shows_no_preview_instead_of_reading_the_log() {
        let store = root();
        let pi = store.path().join("pi");
        let mut body = String::from(r#"{"type":"session","cwd":"/w","id":"far-1"}"#);
        body.push('\n');
        body.push_str(
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"很早的一句"}]}}"#,
        );
        // Filler past the ceiling, so the prompt stays out of reach by design.
        for n in 0..(MAX_TAIL_BYTES / 64) {
            body.push_str(&format!(
                "\n{{\"type\":\"note\",\"n\":{n},\"pad\":\"{}\"}}",
                "x".repeat(48)
            ));
        }
        let path = pi_log(&pi, "--w--", "2026-01-01T00-00-00-000Z", "far-1", &body);
        assert!(fs::metadata(&path).unwrap().len() > MAX_TAIL_BYTES);
        let found = scan_roots(&pi, &store.path().join("none"), None);
        assert_eq!(found[0].preview, None);
        assert_eq!(found[0].title, "很早的一句");
    }

    #[test]
    fn a_prompt_that_starts_exactly_at_the_ceiling_is_still_found() {
        let store = root();
        let pi = store.path().join("pi");
        let header = r#"{"type":"session","cwd":"/w","id":"edge-1"}"#;
        let prompt = r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"恰在边界上的提问"}]}}"#;
        // The log ends exactly `MAX_TAIL_BYTES` past the prompt, so the widest
        // window begins on the prompt's own first byte and cuts nothing off it.
        let opener = r#"{"type":"message","message":{"role":"assistant","content":""#;
        let closer = r#""}}"#;
        let fill = MAX_TAIL_BYTES as usize - 1 - prompt.len() - opener.len() - closer.len();
        let mut body = String::from(header);
        body.push('\n');
        body.push_str(prompt);
        body.push('\n');
        body.push_str(opener);
        body.push_str(&"x".repeat(fill));
        body.push_str(closer);
        assert_eq!(
            body.len() - header.len() - 1,
            MAX_TAIL_BYTES as usize,
            "the window has to land on the prompt's first byte"
        );
        pi_log(&pi, "--w--", "2026-01-01T00-00-00-000Z", "edge-1", &body);
        let found = scan_roots(&pi, &store.path().join("none"), None);
        assert_eq!(found[0].preview.as_deref(), Some("恰在边界上的提问"));
    }

    #[test]
    fn the_sidecar_kind_rides_along_with_the_title() {
        let store = root();
        let titles = store.path().join("titles");
        let pi = store.path().join("pi");
        pi_log(
            &pi,
            "--w--",
            "2026-01-01T00-00-00-000Z",
            "typed-1",
            concat!(
                r#"{"type":"session","cwd":"/w","id":"typed-1"}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":"侧栏圆点不显示"}}"#,
                "\n",
            ),
        );
        pi_log(
            &pi,
            "--w--",
            "2026-01-02T00-00-00-000Z",
            "typed-2",
            r#"{"type":"session","cwd":"/w","id":"typed-2"}"#,
        );
        session_titles::save_titled_at(&titles, CLIAgent::Pi, "typed-1", "侧栏圆点", Some("bug"))
            .unwrap();
        let found = scan_roots(&pi, &store.path().join("none"), Some(&titles));
        let row = |id: &str| found.iter().find(|row| row.session_id == id).unwrap();
        assert_eq!(row("typed-1").title, "侧栏圆点");
        assert_eq!(row("typed-1").kind, Some(IdeaKind::Bug));
        // A conversation titled before kinds existed still has a title, and no
        // chip to show for it.
        assert_eq!(row("typed-2").kind, None);
    }

    #[test]
    fn resume_arguments_are_per_agent_and_validate_the_id() {
        let row = |agent, id: &str| RecentConversation {
            agent,
            session_id: id.into(),
            title: "Not a prompt; $(danger)".into(),
            preview: None,
            kind: None,
            cwd: Some(PathBuf::from("/workspace")),
            updated_at: 0,
        };
        assert_eq!(
            resume_arguments(&row(CLIAgent::Pi, "abc-123")),
            Some(vec!["--session".into(), "abc-123".into()])
        );
        assert_eq!(
            resume_arguments(&row(CLIAgent::Claude, "5e78-85f0")),
            Some(vec!["--resume".into(), "5e78-85f0".into()])
        );
        // Agents this page cannot resume get no arguments at all.
        assert_eq!(resume_arguments(&row(CLIAgent::Codex, "abc")), None);
        for unsafe_id in [
            "", "a b", "a'b", "a\"b", "a;b", "$(id)", "a&b", "%PATH%", "a`b", "a\nb", "a/b",
        ] {
            assert!(
                resume_arguments(&row(CLIAgent::Pi, unsafe_id)).is_none(),
                "{unsafe_id:?}"
            );
        }
        // The pane shell still quotes the flags it is handed.
        assert_eq!(
            crate::core::shell_quote::executable_command(
                "/bundled/tty7",
                &resume_arguments(&row(CLIAgent::Pi, "shared-123")).unwrap(),
                Some("/bin/bash")
            )
            .unwrap(),
            "'/bundled/tty7' '--session' 'shared-123'"
        );
    }

    #[test]
    fn row_keys_separate_agents_sharing_one_session_id() {
        let row = |agent| RecentConversation {
            agent,
            session_id: "same-id".into(),
            title: String::new(),
            preview: None,
            kind: None,
            cwd: None,
            updated_at: 0,
        };
        assert_ne!(row(CLIAgent::Pi).key(), row(CLIAgent::Claude).key());
        assert_eq!(row(CLIAgent::Pi).key(), "pi:same-id");
        assert_eq!(row(CLIAgent::Claude).key(), "claude:same-id");
    }

    #[test]
    fn file_names_yield_the_session_id_only_in_the_shape_its_agent_writes() {
        assert_eq!(
            session_id_from_file_name(CLIAgent::Pi, "2026-11-12T13-08-08-756Z_01a1cfdf-6db2.jsonl")
                .as_deref(),
            Some("01a1cfdf-6db2")
        );
        assert_eq!(
            session_id_from_file_name(CLIAgent::Claude, "5e7885f0-1b.jsonl").as_deref(),
            Some("5e7885f0-1b")
        );
        assert_eq!(
            session_id_from_file_name(CLIAgent::Pi, "no-underscore.jsonl"),
            None
        );
        assert_eq!(
            session_id_from_file_name(CLIAgent::Claude, "5e7885f0.json"),
            None
        );
        assert_eq!(
            session_id_from_file_name(CLIAgent::Claude, "a b; rm -rf /.jsonl"),
            None
        );
    }

    #[test]
    fn iso_parser_handles_the_shapes_both_stores_write() {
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
    fn titles_collapse_whitespace_and_cap_length() {
        let long = "a".repeat(300);
        assert_eq!(collapse(&long).unwrap().len(), MAX_TITLE_CHARS);
        assert_eq!(
            collapse("  first   line\n\nsecond").as_deref(),
            Some("first line")
        );
        assert_eq!(collapse(" \n "), None);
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

    /// Sets a file's mtime so ordering tests do not depend on write speed.
    fn filetime_set(path: &Path, seconds: u64) {
        let time = UNIX_EPOCH + Duration::from_secs(seconds);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn a_reply_is_the_last_assistant_text_in_the_log() {
        let log = [
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"看一下侧栏"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"读完了。"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"tool_use","name":"Read"}]}}"#,
        ]
        .join("\n");
        assert_eq!(
            last_reply_in(CLIAgent::Pi, &log).as_deref(),
            Some("读完了。")
        );
    }

    #[test]
    fn a_subagents_monologue_is_not_the_conversations_reply() {
        let log = [
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"圆点是状态灯。"}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"子代理的独白"}]}}"#,
        ]
        .join("\n");
        assert_eq!(
            last_reply_in(CLIAgent::Claude, &log).as_deref(),
            Some("圆点是状态灯。")
        );
    }

    #[test]
    fn a_reply_loses_its_markers_and_its_code_blocks() {
        let raw = "改好了。\n\n**看这行**\n\n```rust\nlet x = 1;\n```\n\n- 第一点\n- 第二点";
        assert_eq!(
            reply_prose(raw).as_deref(),
            Some("改好了。 看这行 第一点 第二点")
        );
    }

    #[test]
    fn a_log_without_an_answer_reads_as_nothing() {
        let log = r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"在吗"}]}}"#;
        assert!(last_reply_in(CLIAgent::Pi, log).is_none());
        assert!(reply_prose("```\ncode only\n```").is_none());
    }
}
