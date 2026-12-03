use std::io;
use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};

use crate::core::cli_agent::{AGENT_EVENT_SENTINEL, CLIAgent, bounded_title_prompt};
use crate::host::Host;

pub const TTY7_ENV_MARKER: &str = "TTY7";

const GROK_HOOK_ENV: &str = "GROK_HOOK_EVENT";

const MAX_STDIN: u64 = 64 * 1024;

pub fn run_agent_hook(agent: &str, event: &str) {
    // Resolve the stdout handle while the console is still attached. A Windows
    // hook writes its decision to the pipe Claude gave it; caching the handle
    // first keeps that write valid after `FreeConsole`.
    prime_stdout();
    detach_console();
    if std::env::var_os(TTY7_ENV_MARKER).is_none() {
        return;
    }
    let agent = effective_agent(agent, std::env::var_os(GROK_HOOK_ENV).is_some());
    let mut input = String::new();
    if !std::io::stdin().is_terminal() {
        let limit = if event == "subagents" {
            crate::core::subagents::MAX_BYTES as u64 + 1
        } else {
            MAX_STDIN
        };
        let _ = std::io::stdin().take(limit).read_to_string(&mut input);
    }
    if event == "subagents" {
        if let Some(sequence) = crate::core::subagents::encode_snapshot(&input) {
            write_to_controlling_tty(&sequence);
        }
        return;
    }
    // A blocking ask: write the request, light the amber wait, and answer the
    // agent from the popup instead of the terminal. Handled before the event
    // table because it blocks and prints a hook decision on stdout.
    if event == "ask-block" {
        run_ask_block(agent, &input);
        return;
    }
    let Some(event) = effective_event(agent, event, &input) else {
        return;
    };
    write_to_controlling_tty(&build_hook_sequence(agent, event, &input));
}

/// How long a blocking ask waits for the popup before handing back to the
/// agent's own terminal prompt. Sits under Claude's 600 s default hook timeout
/// so the hook returns before Claude kills it and drops the output.
const ASK_BLOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(590);
const ASK_BLOCK_POLL: std::time::Duration = std::time::Duration::from_millis(150);
/// How long a blocking ask waits for the UI to claim it before giving up.
const ASK_BLOCK_CLAIM: std::time::Duration = std::time::Duration::from_secs(5);

/// Emit one hook event as OSC 777 without touching the status pipeline's
/// stdin handling.
fn emit_hook_event(agent: &str, event: &str, session_id: &str, tool_call_id: &str, message: &str) {
    let payload = serde_json::json!({
        "v": 1,
        "agent": agent,
        "event": event,
        "session_id": session_id,
        "tool_call_id": tool_call_id,
        "message": message,
    })
    .to_string();
    write_to_controlling_tty(&build_hook_sequence(agent, event, &payload));
}

/// Print a hook decision to stdout and flush it. Claude reads this as the
/// hook's verdict; without the flush a piped stdout can sit in the buffer past
/// the process exit.
/// The plain `question-asked` report, so a setup that cannot run the blocking
/// ask still lights the amber wait exactly as the old non-blocking hook did.
fn fallback_status(agent: &str, input: &str) {
    let sequence = build_hook_sequence(agent, "question-asked", input);
    if !sequence.is_empty() {
        write_to_controlling_tty(&sequence);
    }
}

/// A pending request whose lease the UI stopped refreshing means the window is
/// gone. Bail rather than block the hook timeout on a dead card.
fn request_touched_recently(request_id: &str) -> bool {
    let Ok(path) = crate::core::ask_protocol::request_path(request_id) else {
        return false;
    };
    let Ok(modified) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
        return false;
    };
    modified
        .elapsed()
        .map(|age| age.as_secs() < 15)
        .unwrap_or(true)
}

fn prime_stdout() {
    use std::io::Write as _;
    let mut out = std::io::stdout();
    let _ = out.flush();
}

/// Write the hook decision and report whether it landed. A failed write is
/// recorded next to the ask files so a person can see why the agent fell back
/// to its own prompt; the caller also re-lights the wait for that fallback.
fn emit_decision(decision: &serde_json::Value, request_id: &str) -> bool {
    use std::io::Write as _;
    let mut out = std::io::stdout();
    if writeln!(out, "{decision}")
        .and_then(|()| out.flush())
        .is_ok()
    {
        return true;
    }
    if let Ok(dir) = crate::core::managed_pi::control_dir() {
        let _ = std::fs::write(
            dir.join(format!("ask-decision-failed-{request_id}.txt")),
            decision.to_string(),
        );
    }
    false
}

/// Translate Claude's `AskUserQuestion` input into the v1 request shape.
fn claude_questions(
    tool_input: &serde_json::Value,
) -> Vec<crate::core::managed_pi::EmmaAskQuestion> {
    use crate::core::managed_pi::{EmmaAskOption, EmmaAskQuestion};
    tool_input
        .get("questions")
        .and_then(|q| q.as_array())
        .map(|questions| {
            questions
                .iter()
                .enumerate()
                .map(|(index, q)| EmmaAskQuestion {
                    index,
                    header: q
                        .get("header")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    title: String::new(),
                    question: q
                        .get("question")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    preview: String::new(),
                    multi_select: q
                        .get("multiSelect")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    options: q
                        .get("options")
                        .and_then(|o| o.as_array())
                        .map(|options| {
                            options
                                .iter()
                                .enumerate()
                                .map(|(index, o)| EmmaAskOption {
                                    index,
                                    label: o
                                        .get("label")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    description: o
                                        .get("description")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    preview: String::new(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Build Claude's `updatedInput.answers` object: keyed by the exact question
/// text, valued by the chosen label(s) or the typed text.
fn claude_answers(
    request: &crate::core::ask_protocol::AskRequest,
    answer: &crate::core::ask_protocol::AskAnswer,
) -> Option<serde_json::Value> {
    let mut answers = serde_json::Map::new();
    for entry in &answer.answers {
        let Some(question) = request
            .questions
            .iter()
            .find(|q| q.index == entry.question_index)
        else {
            continue;
        };
        let key = if !question.question.is_empty() {
            question.question.clone()
        } else if !question.header.is_empty() {
            question.header.clone()
        } else {
            question.title.clone()
        };
        if key.is_empty() {
            continue;
        }
        let labels = entry
            .option_indexes
            .iter()
            .filter_map(|i| {
                question
                    .options
                    .iter()
                    .find(|o| o.index == *i)
                    .map(|o| o.label.clone())
            })
            .collect::<Vec<_>>()
            .join(", ");
        let typed = entry.text.as_ref().filter(|t| !t.trim().is_empty());
        // A multi-select may carry both picked labels and a typed "other"; the
        // model must see both, not have one silently dropped.
        let value = match (labels.is_empty(), typed) {
            (false, Some(text)) => format!("{labels}, {text}"),
            (false, None) => labels,
            (true, Some(text)) => text.clone(),
            (true, None) => String::new(),
        };
        // Claude keys answers by the question text. Two questions that read
        // the same would collide and silently drop one, so refuse rather than
        // send an answer the model would misread.
        if answers.contains_key(&key) {
            return None;
        }
        answers.insert(key, serde_json::Value::String(value));
    }
    Some(serde_json::Value::Object(answers))
}

/// The blocking half of `tty7-ask/v1` for Claude: read the tool input, publish
/// the ask, wait for the popup's answer, and hand back a hook decision.
fn run_ask_block(agent: &str, input: &str) {
    use crate::core::ask_protocol::{AskAnswer, AskRequest};
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(input) else {
        // The hook still owes the pane a status report, even when its input is
        // too large to parse in full.
        fallback_status(agent, input);
        return;
    };
    // The installed entry is already matched to AskUserQuestion, but a hand-
    // edited matcher must not turn every tool call into a question.
    if let Some(name) = payload.get("tool_name").and_then(|v| v.as_str())
        && name != "AskUserQuestion"
    {
        return;
    }
    let pane = std::env::var("TTY7_PANE")
        .ok()
        .map(|p| p.trim_start_matches('%').to_string())
        .filter(|p| !p.is_empty());
    let Some(pane) = pane else {
        fallback_status(agent, input);
        return;
    };
    let session_id = payload
        .get("session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let tool_call_id = payload
        .get("tool_use_id")
        .or_else(|| payload.get("tool_call_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let tool_input = payload.get("tool_input").cloned().unwrap_or_default();
    let questions = claude_questions(&tool_input);
    if questions.is_empty() {
        fallback_status(agent, input);
        return;
    }
    let request_id = crate::core::ask_protocol::short_id();
    let request = AskRequest {
        pane_id: pane.clone(),
        request_id: request_id.clone(),
        tool_call_id: tool_call_id.clone(),
        title: questions
            .first()
            .map(|q| {
                if !q.header.is_empty() {
                    q.header.clone()
                } else {
                    q.question.clone()
                }
            })
            .unwrap_or_default(),
        questions: questions.clone(),
        presentation: None,
        permission: None,
        expires_at: Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as u64)
                .unwrap_or(0)
                + ASK_BLOCK_TIMEOUT.as_millis() as u64,
        ),
    };
    if request.write().is_err() {
        fallback_status(agent, input);
        return;
    }
    // Light the amber wait and point the pane at the request. If the notice
    // cannot reach a terminal, no card can answer it: clean up and let the
    // agent show its own prompt rather than block for nothing.
    let note = crate::core::ask_protocol::notice(&pane, &request_id);
    let notice_payload = serde_json::json!({
        "v": 1, "agent": agent, "event": "question-asked",
        "session_id": session_id, "tool_call_id": tool_call_id, "message": note,
    })
    .to_string();
    let sequence = build_hook_sequence(agent, "question-asked", &notice_payload);
    if sequence.is_empty() || !write_to_controlling_tty(&sequence) {
        let _ = request.remove();
        fallback_status(agent, input);
        return;
    }

    // Claude's status rides the 777 question-asked / tool-complete pair, not
    // OSC 7501: tty7 only adopts `app=pi` records, and an ask record that
    // outlived a killed hook would otherwise pin the pane to `waiting`.
    let deadline = std::time::Instant::now() + ASK_BLOCK_TIMEOUT;
    // Wait briefly for a UI to claim the ask. No claim means no popup is
    // showing it (the GUI is closed or never attached), so blocking would
    // hang the agent for nothing; return and let the native prompt appear.
    let claim_deadline = std::time::Instant::now() + ASK_BLOCK_CLAIM;
    while std::time::Instant::now() < claim_deadline {
        if AskRequest::is_claimed(&request_id) {
            break;
        }
        std::thread::sleep(ASK_BLOCK_POLL);
    }
    if !AskRequest::is_claimed(&request_id) {
        let _ = request.remove();
        return;
    }
    let mut answered: Option<AskAnswer> = None;
    let mut abandoned = false;
    while std::time::Instant::now() < deadline {
        match AskAnswer::read(&request_id) {
            Ok(None) => {}
            Ok(Some(answer)) => {
                let identity = answer.pane_id == pane
                    && answer.request_id == request_id
                    && answer.tool_call_id == tool_call_id;
                if identity && (answer.cancel || answer.validate(&request).is_ok()) {
                    answered = Some(answer);
                    break;
                }
                // A malformed or misrouted answer is a bug, not the user
                // thinking longer: stop waiting and let the native prompt
                // take over.
                abandoned = true;
                break;
            }
            Err(_) => {
                // A file that exists but does not parse must not be retried
                // every 150 ms until the deadline.
                abandoned = true;
                break;
            }
        }
        // A UI that stopped refreshing the request lease is gone; stop waiting
        // instead of blocking the whole hook timeout on a dead window.
        if !request_touched_recently(&request_id) {
            abandoned = true;
            break;
        }
        std::thread::sleep(ASK_BLOCK_POLL);
    }
    if abandoned {
        let _ = request.remove();
        fallback_status(agent, input);
        return;
    }

    // Every path here has settled the wait: a validated answer or the answer
    // deadline. Consume the request transaction so neither the answer nor the
    // claim can be read again.
    let _ = request.remove();
    match answered {
        Some(answer) if answer.cancel => {
            emit_hook_event(agent, "tool-complete", &session_id, &tool_call_id, "");
            let decision = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": "The user dismissed the question in tty7.",
                }
            });
            if !emit_decision(&decision, &request_id) {
                fallback_status(agent, input);
            }
        }
        Some(answer) => {
            let Some(answers) = claude_answers(&request, &answer) else {
                // Duplicate question text: no unambiguous answer to hand back.
                fallback_status(agent, input);
                return;
            };
            emit_hook_event(agent, "tool-complete", &session_id, &tool_call_id, "");
            let mut updated = tool_input.clone();
            if let Some(obj) = updated.as_object_mut() {
                obj.insert("answers".into(), answers);
            }
            let decision = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                    "updatedInput": updated,
                }
            });
            if !emit_decision(&decision, &request_id) {
                fallback_status(agent, input);
            }
        }
        None => {
            // Timed out: leave the wait for the agent's own PostToolUse to end
            // once its native prompt is answered; returning nothing shows it.
        }
    }
}

#[cfg(not(unix))]
fn detach_console() {
    use windows_sys::Win32::System::Console::FreeConsole;
    unsafe {
        FreeConsole();
    }
}

#[cfg(unix)]
fn detach_console() {}

fn effective_agent(agent: &str, ran_by_grok: bool) -> &str {
    if ran_by_grok { "grok" } else { agent }
}

fn effective_event<'a>(agent: &str, event: &'a str, stdin_json: &str) -> Option<&'a str> {
    // Antigravity has no turn-start event, only `PreInvocation` before every
    // model call. The first call of a turn starts it; later ones are the same
    // turn still working, and must not count as new prompts. `Stop` with
    // `fullyIdle: false` ends one execution loop while more are queued.
    if agent == "antigravity"
        && let Ok(payload) = serde_json::from_str::<serde_json::Value>(stdin_json)
    {
        if event == "prompt-submit"
            && payload
                .get("invocationNum")
                .and_then(|n| n.as_u64())
                .unwrap_or(0)
                > 0
        {
            return Some("tool-complete");
        }
        if event == "stop" && payload.get("fullyIdle").and_then(|v| v.as_bool()) == Some(false) {
            return None;
        }
    }
    // Qoder and CodeBuddy also emit SessionStart after compacting the active
    // turn. Preserve its status until a real turn or session boundary arrives.
    if matches!(agent, "qodercli" | "codebuddy")
        && event == "session-start"
        && let Ok(payload) = serde_json::from_str::<serde_json::Value>(stdin_json)
        && payload.get("source").and_then(|value| value.as_str()) == Some("compact")
    {
        return None;
    }
    if matches!(agent, "copilot" | "grok" | "droid" | "gemini") && event == "notification" {
        let blocks = stdin_json.contains("elicitation_dialog")
            || (matches!(agent, "copilot" | "droid") && stdin_json.contains("permission_prompt"))
            // Gemini's only notification kind so far, but naming it keeps a
            // future non-blocking one from being read as a block.
            || (agent == "gemini" && stdin_json.contains("ToolPermission"));
        return blocks.then_some("permission-request");
    }
    Some(event)
}

fn build_hook_sequence(agent: &str, event: &str, stdin_json: &str) -> Vec<u8> {
    let payload: serde_json::Value =
        serde_json::from_str(stdin_json).unwrap_or(serde_json::json!({}));
    let mut body = serde_json::json!({
        "v": 1,
        "agent": agent,
        "event": event,
    });
    for (key, alias) in [
        ("session_id", "sessionId"),
        // Cursor names it after the conversation; only its `sessionStart`
        // repeats the same id as `session_id`.
        ("session_id", "conversation_id"),
        // Claude's tool hooks name the call `tool_use_id`; other agents use
        // `tool_call_id`. Both travel to the daemon so it can tell which
        // `ToolComplete` closes which `QuestionAsked`.
        ("tool_call_id", "tool_use_id"),
        ("message", "message"),
        ("cwd", "cwd"),
        // Goose spells the working directory its own way.
        ("cwd", "working_dir"),
        ("model", "model"),
        ("provider", "provider"),
        ("thinking_level", "thinking_level"),
    ] {
        if let Some(v) = payload
            .get(key)
            .or_else(|| payload.get(alias))
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
        {
            body[key] = serde_json::Value::String(v.to_string());
        }
    }
    // Antigravity names the session after the conversation, in camelCase.
    // Scoped to it: the alias table is last-write-wins, and another agent's
    // unrelated `conversationId` must not replace its real session id.
    if agent == "antigravity"
        && body.get("session_id").is_none()
        && let Some(id) = payload
            .get("conversationId")
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
    {
        body["session_id"] = serde_json::Value::String(id.to_string());
    }
    // Cursor puts `cwd` only on its tool events; the rest carry the workspace
    // roots instead, and the first of those is where the session runs.
    // Antigravity's `workspacePaths` is the same list under its own name.
    if body.get("cwd").is_none()
        && let Some(root) = payload
            .get("workspace_roots")
            .or_else(|| payload.get("workspacePaths"))
            .and_then(|r| r.as_array())
            .and_then(|r| r.first())
            .and_then(|r| r.as_str())
            .filter(|r| !r.is_empty())
    {
        body["cwd"] = serde_json::Value::String(root.to_string());
    }
    let prompt = ["prompt", "userPrompt", "user_prompt"]
        .iter()
        .find_map(|k| payload.get(*k))
        .and_then(|v| v.as_str());
    if let Some(label) = prompt.and_then(prompt_label) {
        body["prompt"] = serde_json::Value::String(label);
    }
    // Claude states the question inside the tool call rather than in a field
    // of its own. The `AskUserQuestion` hook is the only one that sees it, and
    // what reads this — a row and a desktop card — has room for one line.
    if agent == "claude"
        && event == "question-asked"
        && body.get("message").is_none()
        && let Some(question) = payload
            .pointer("/tool_input/questions")
            .and_then(|questions| questions.as_array())
            .and_then(|questions| questions.first())
            .and_then(|question| question.get("question"))
            .and_then(|question| question.as_str())
            .and_then(prompt_label)
    {
        body["message"] = serde_json::Value::String(question);
    }
    let prefix = format!("\x1b]777;notify;{AGENT_EVENT_SENTINEL};");
    let budget = MAX_HOOK_OSC_BYTES - prefix.len() - 1;
    // Preserve session identity and the outline label. Oversized optional details
    // may be dropped, but truncating an id/cwd would name a different session.
    while body.to_string().len() > budget {
        let Some(key) = body
            .as_object()
            .unwrap()
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "message" | "model" | "provider" | "thinking_level"
                )
            })
            .max_by_key(|(_, value)| value.to_string().len())
            .map(|(key, _)| key.clone())
        else {
            // Refuse an oversized identity rather than misidentify it or send
            // an OSC the tokenizer would abandon.
            return Vec::new();
        };
        body.as_object_mut().unwrap().remove(&key);
    }
    if event == "prompt-submit"
        && let Some(text) = prompt
    {
        // Include the key and string quotes in the serialized budget, too.
        body["title_prompt"] = serde_json::Value::String(String::new());
        let remaining = budget.saturating_sub(body.to_string().len());
        let text = bounded_title_prompt(text, remaining);
        if text.trim().is_empty() {
            body.as_object_mut().unwrap().remove("title_prompt");
        } else {
            body["title_prompt"] = serde_json::Value::String(text);
        }
    }
    format!("{prefix}{body}\x07").into_bytes()
}

const MAX_HOOK_OSC_BYTES: usize = 8 * 1024;

/// How much of a prompt rides back to the terminal.
///
/// Two reasons it is short. The payload goes out as an OSC, and the tokenizer
/// reading it *abandons* anything past 8 KiB rather than truncating — a pasted
/// file would silently cost the whole event, not just its tail. And what the
/// client does with this is label one row of a list and look for that text in
/// the scrollback, neither of which can use more than a line.
const PROMPT_LABEL_MAX: usize = 200;

/// The first line of what the user typed, which is both the label an outline
/// row shows and the needle that finds the turn again in the scrollback.
///
/// A line rather than the whole prompt because the terminal wrapped it across
/// rows: a needle spanning a line break matches no single row, so the later
/// lines would only make the search fail.
fn prompt_label(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let end = line
        .char_indices()
        .nth(PROMPT_LABEL_MAX)
        .map_or(line.len(), |(i, _)| i);
    Some(line[..end].to_string())
}

#[cfg(unix)]
fn write_to_controlling_tty(bytes: &[u8]) -> bool {
    if write_dev(std::path::Path::new("/dev/tty"), bytes) {
        return true;
    }
    if let Some(dev) = ancestor_tty_device() {
        return write_dev(&dev, bytes);
    }
    false
}

#[cfg(unix)]
fn write_dev(path: &std::path::Path, bytes: &[u8]) -> bool {
    use std::io::Write as _;
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(mut tty) => tty.write_all(bytes).and_then(|_| tty.flush()).is_ok(),
        Err(_) => false,
    }
}

#[cfg(unix)]
fn ancestor_tty_device() -> Option<std::path::PathBuf> {
    use std::process::Command;
    let mut pid = unsafe { libc::getppid() };
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        let out = Command::new("ps")
            .args(["-o", "tty=", "-o", "ppid=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&out.stdout);
        let mut fields = line.split_whitespace();
        let tty = fields.next().unwrap_or("");
        let ppid: i32 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        if !tty.is_empty() && tty != "??" && tty != "?" {
            return Some(std::path::PathBuf::from(format!("/dev/{tty}")));
        }
        pid = ppid;
    }
    None
}

#[cfg(not(unix))]
fn write_to_controlling_tty(bytes: &[u8]) -> bool {
    let procs = crate::daemon::winproc::snapshot();
    let ancestors = ancestor_pids(&procs);

    let name_of = |pid: u32| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.name.to_ascii_lowercase())
    };
    let shell = ancestors.iter().copied().find(|&pid| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| name_of(p.parent))
            .is_some_and(|n| is_tty7_host_exe(&n))
    });

    if let Some(pid) = shell {
        if attach_and_write(pid, bytes) {
            return true;
        }
    }

    let mut any = false;
    for pid in ancestors {
        any |= attach_and_write(pid, bytes);
    }
    any
}

#[cfg(any(not(unix), test))]
fn is_tty7_host_exe(name: &str) -> bool {
    matches!(name, "tty7-app.exe" | "tty7-server.exe" | "tty7.exe")
}

#[cfg(not(unix))]
fn attach_and_write(pid: u32, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::Console::{AttachConsole, FreeConsole};
    unsafe {
        FreeConsole();
        if AttachConsole(pid) == 0 {
            return false;
        }
    }
    let ok = write_conout(bytes);
    unsafe {
        FreeConsole();
    }
    ok
}

/// The event payload, as the console has to receive it.
///
/// A console decodes bytes written with `WriteFile` through its *output code
/// page*, and a pane's console is only UTF-8 when the program in that pane made
/// it so: Claude Code sets 65001, a managed Pi leaves the localized default
/// (936 here), and anything non-ASCII written as UTF-8 bytes then arrives as
/// mojibake — `提交任务` became `鎻愪氦浠诲姟` in a stored title. `WriteConsoleW` takes
/// UTF-16, so the payload crosses that boundary as text instead of as bytes.
#[cfg(any(not(unix), test))]
fn console_text(bytes: &[u8]) -> Option<Vec<u16>> {
    std::str::from_utf8(bytes)
        .ok()
        .map(|text| text.encode_utf16().collect())
}

#[cfg(not(unix))]
fn write_conout(bytes: &[u8]) -> bool {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::System::Console::WriteConsoleW;

    let Some(wide) = console_text(bytes) else {
        return false;
    };
    let Ok(out) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONOUT$")
    else {
        return false;
    };
    // A console write may take only part of the buffer. Retry the rest here:
    // once a prefix has reached the console it cannot be unsent, and reporting
    // failure would let `write_to_controlling_tty` attach to another ancestor
    // and print the whole payload a second time.
    let handle = out.as_raw_handle();
    let mut offset = 0_usize;
    while offset < wide.len() {
        let mut written = 0_u32;
        let ok = unsafe {
            WriteConsoleW(
                handle,
                wide[offset..].as_ptr(),
                (wide.len() - offset) as u32,
                &mut written,
                std::ptr::null(),
            )
        } != 0;
        offset += written as usize;
        if !ok || written == 0 {
            // Whatever landed stays landed; say so instead of letting the
            // caller write it again.
            return offset > 0;
        }
    }
    true
}

#[cfg(not(unix))]
fn ancestor_pids(procs: &[crate::daemon::winproc::Proc]) -> Vec<u32> {
    let parent_of = |pid: u32| procs.iter().find(|p| p.pid == pid).map(|p| p.parent);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = std::process::id();
    seen.insert(cur);
    for _ in 0..16 {
        match parent_of(cur) {
            Some(parent) if parent != 0 && seen.insert(parent) => {
                out.push(parent);
                cur = parent;
            }
            _ => break,
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookAgent {
    Claude,
    Codex,
    TraeCode,
    Copilot,
    OpenCode,
    Pi,
    Grok,
    OhMyPi,
    Gemini,
    Droid,
    Qwen,
    Goose,
    Kimi,
    QoderCLI,
    Crush,
    CodeBuddy,
    Cursor,
    PrimeAgent,
    Antigravity,
}

impl HookAgent {
    pub const ALL: [HookAgent; 19] = [
        HookAgent::Claude,
        HookAgent::Codex,
        HookAgent::TraeCode,
        HookAgent::Copilot,
        HookAgent::OpenCode,
        HookAgent::Pi,
        HookAgent::Grok,
        HookAgent::OhMyPi,
        HookAgent::Gemini,
        HookAgent::Droid,
        HookAgent::Qwen,
        HookAgent::Goose,
        HookAgent::Kimi,
        HookAgent::QoderCLI,
        HookAgent::Crush,
        HookAgent::CodeBuddy,
        HookAgent::Cursor,
        HookAgent::PrimeAgent,
        HookAgent::Antigravity,
    ];

    /// The hooks behind a detected agent process, if it has any.
    ///
    /// Process detection knows far more agents than hooks do — the ones with no
    /// arm here report status some other way, or not at all. The match is
    /// exhaustive on purpose: a newly detected agent has to say which it is.
    pub fn of_detected(agent: CLIAgent) -> Option<HookAgent> {
        match agent {
            CLIAgent::Claude => Some(HookAgent::Claude),
            CLIAgent::Codex => Some(HookAgent::Codex),
            CLIAgent::TraeCode => Some(HookAgent::TraeCode),
            CLIAgent::Copilot => Some(HookAgent::Copilot),
            CLIAgent::OpenCode => Some(HookAgent::OpenCode),
            CLIAgent::Pi => Some(HookAgent::Pi),
            CLIAgent::Grok => Some(HookAgent::Grok),
            CLIAgent::OhMyPi => Some(HookAgent::OhMyPi),
            CLIAgent::PrimeAgent => Some(HookAgent::PrimeAgent),
            CLIAgent::Antigravity => Some(HookAgent::Antigravity),
            CLIAgent::Gemini => Some(HookAgent::Gemini),
            CLIAgent::Droid => Some(HookAgent::Droid),
            CLIAgent::Qwen => Some(HookAgent::Qwen),
            CLIAgent::Goose => Some(HookAgent::Goose),
            CLIAgent::Kimi => Some(HookAgent::Kimi),
            CLIAgent::QoderCLI => Some(HookAgent::QoderCLI),
            CLIAgent::Crush => Some(HookAgent::Crush),
            CLIAgent::CodeBuddy => Some(HookAgent::CodeBuddy),
            CLIAgent::Cursor => Some(HookAgent::Cursor),
            CLIAgent::Aider
            | CLIAgent::Amp
            | CLIAgent::Auggie
            | CLIAgent::Hermes
            | CLIAgent::Vibe
            | CLIAgent::Empryo => None,
        }
    }

    /// The events this agent's hooks merge into a shared JSON config, if that
    /// is how it takes them. `None` means the agent owns a generated file
    /// instead — see [`owned_file_content`].
    fn hook_map_events(self) -> Option<&'static [(&'static str, &'static str)]> {
        match self {
            HookAgent::Claude => Some(CLAUDE_HOOK_EVENTS),
            HookAgent::Codex => Some(CODEX_HOOK_EVENTS),
            HookAgent::TraeCode => Some(TRAE_CODE_HOOK_EVENTS),
            HookAgent::Gemini => Some(GEMINI_HOOK_EVENTS),
            HookAgent::Droid => Some(DROID_HOOK_EVENTS),
            HookAgent::Qwen => Some(QWEN_HOOK_EVENTS),
            HookAgent::QoderCLI => Some(QODER_HOOK_EVENTS),
            HookAgent::Crush => Some(CRUSH_HOOK_EVENTS),
            HookAgent::CodeBuddy => Some(CODEBUDDY_HOOK_EVENTS),
            HookAgent::Cursor => Some(CURSOR_HOOK_EVENTS),
            HookAgent::Copilot
            | HookAgent::OpenCode
            | HookAgent::Pi
            | HookAgent::Grok
            | HookAgent::OhMyPi
            | HookAgent::PrimeAgent
            | HookAgent::Antigravity
            | HookAgent::Goose
            | HookAgent::Kimi => None,
        }
    }

    /// The events this agent's hooks merge into a shared TOML config, if that
    /// is how it takes them — the third strategy, for the agents whose hooks
    /// live as `[[hooks]]` entries in a config file the user also hand-edits.
    fn toml_hook_events(self) -> Option<&'static [(&'static str, &'static str)]> {
        match self {
            HookAgent::Kimi => Some(KIMI_HOOK_EVENTS),
            _ => None,
        }
    }

    /// The `matcher` an install has to write beside this event, for the event
    /// that fires all session long but only sometimes means a wait on the user.
    /// Only Claude's `PreToolUse` needs one.
    fn hook_event_matcher(self, hook_event: &str) -> Option<&'static str> {
        match (self, hook_event) {
            (HookAgent::Claude, "PreToolUse") => Some(CLAUDE_ASK_MATCHER),
            _ => None,
        }
    }

    /// Whether this agent's hook-map entries carry `command` and `matcher` at
    /// the top level rather than nesting a `hooks` array of `{type, command}`
    /// objects inside the matcher. Claude's shape is the latter; Crush flattened
    /// it, and still calls itself Claude-Code-compatible on the wire. Cursor's
    /// `hooks.json` was flat from the start.
    fn flat_hook_map(self) -> bool {
        matches!(self, HookAgent::Crush | HookAgent::Cursor)
    }

    /// The schema version a hook map has to declare at its root, if the agent
    /// demands one. Cursor ignores a `hooks.json` without `"version": 1`, so a
    /// file tty7 creates — or finds without one — gets it; one the user already
    /// versioned is left alone.
    fn hook_map_version(self) -> Option<u64> {
        match self {
            HookAgent::Cursor => Some(1),
            _ => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            HookAgent::Claude => "claude",
            HookAgent::Codex => "codex",
            HookAgent::TraeCode => "traecli",
            HookAgent::Copilot => "copilot",
            HookAgent::OpenCode => "opencode",
            HookAgent::Pi => "pi",
            HookAgent::Grok => "grok",
            HookAgent::OhMyPi => "omp",
            HookAgent::PrimeAgent => "prime-agent",
            HookAgent::Antigravity => "antigravity",
            HookAgent::Gemini => "gemini",
            HookAgent::Droid => "droid",
            HookAgent::Qwen => "qwen",
            HookAgent::Goose => "goose",
            HookAgent::Kimi => "kimi",
            HookAgent::QoderCLI => "qodercli",
            HookAgent::Crush => "crush",
            HookAgent::CodeBuddy => "codebuddy",
            HookAgent::Cursor => "cursor",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            HookAgent::Claude => "Claude Code",
            HookAgent::Codex => "Codex",
            HookAgent::TraeCode => "TraeCode",
            HookAgent::Copilot => "Copilot CLI",
            HookAgent::OpenCode => "OpenCode",
            HookAgent::Pi => "Pi",
            HookAgent::Grok => "Grok Build",
            HookAgent::OhMyPi => "Oh My Pi",
            HookAgent::PrimeAgent => "Prime Agent",
            HookAgent::Antigravity => "Antigravity",
            HookAgent::Gemini => "Gemini",
            HookAgent::Droid => "Droid",
            HookAgent::Qwen => "Qwen Code",
            HookAgent::Goose => "Goose",
            HookAgent::Kimi => "Kimi Code",
            HookAgent::QoderCLI => "Qoder CLI",
            HookAgent::Crush => "Crush",
            HookAgent::CodeBuddy => "CodeBuddy",
            HookAgent::Cursor => "Cursor CLI",
        }
    }

    pub fn target_display(self, target: &HookTarget) -> String {
        target.abbreviate_home(&self.target_path(target))
    }

    fn target_path(self, target: &HookTarget) -> PathBuf {
        match self {
            HookAgent::Claude => target.claude_settings_path(),
            HookAgent::Codex => target.under_home(&[".codex", "hooks.json"]),
            HookAgent::TraeCode => target.traecli_hooks_path(),
            HookAgent::Copilot => target.under_home(&[".copilot", "hooks", OWNED_FILE_STEM_JSON]),
            HookAgent::OpenCode => target.under(
                &target.xdg_config_dir(),
                &["opencode", "plugins", OWNED_FILE_STEM_JS],
            ),
            HookAgent::Pi => target.under_home(&[".pi", "agent", "extensions", "tty7", "index.ts"]),
            HookAgent::PrimeAgent => {
                target.under_home(&[".prime", "agent", "extensions", "tty7", "index.ts"])
            }
            HookAgent::Antigravity => target.under_home(&[".gemini", "config", "hooks.json"]),
            HookAgent::Grok => target.under_home(&[".grok", "hooks", OWNED_FILE_STEM_JSON]),
            HookAgent::OhMyPi => {
                target.under_home(&[".omp", "agent", "extensions", "tty7", "index.ts"])
            }
            HookAgent::Gemini => target.under_home(&[".gemini", "settings.json"]),
            HookAgent::Droid => target.under_home(&[".factory", "settings.json"]),
            HookAgent::Qwen => target.under_home(&[".qwen", "settings.json"]),
            // The Open Plugins layout, which Goose implements rather than
            // inventing its own: any `.agents/plugins/<name>/hooks/hooks.json`
            // is picked up at startup.
            HookAgent::Goose => {
                target.under_home(&[".agents", "plugins", "tty7", "hooks", "hooks.json"])
            }
            HookAgent::Kimi => target.kimi_config_path(),
            HookAgent::QoderCLI => target.qoder_settings_path(),
            HookAgent::Crush => target.crush_settings_path(),
            HookAgent::CodeBuddy => target.codebuddy_settings_path(),
            // The user-level file; Cursor merges it under any project one.
            HookAgent::Cursor => target.under_home(&[".cursor", "hooks.json"]),
        }
    }

    fn marker(self) -> String {
        format!("agent-hook {}", self.slug())
    }
}

const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

pub struct HookTarget<'a> {
    host: &'a dyn Host,
    home: PathBuf,
    exe: PathBuf,
}

impl<'a> HookTarget<'a> {
    pub fn local(host: &'a dyn Host) -> Option<HookTarget<'a>> {
        Self::local_for_exe(host, std::env::current_exe().ok()?)
    }

    /// Build a local target for a known tty7 hook runner.
    ///
    /// Most callers use [`Self::local`]. The standalone CLI is the exception:
    /// it diagnoses hooks but never executes them, so it supplies the
    /// `tty7-app` it would launch instead of comparing configs to `tty7`.
    pub fn local_for_exe(host: &'a dyn Host, exe: PathBuf) -> Option<HookTarget<'a>> {
        Some(HookTarget {
            host,
            home: home_dir()?,
            exe,
        })
    }

    pub fn remote(host: &'a dyn Host, home: PathBuf) -> HookTarget<'a> {
        let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
        let binary = crate::daemon::install::asset::remote_paths(
            &home.to_string_lossy(),
            dialect.control,
            dialect.protocol,
        )
        .binary;
        HookTarget {
            host,
            home,
            exe: PathBuf::from(binary),
        }
    }

    fn is_local(&self) -> bool {
        self.host.id().is_local()
    }

    fn under(&self, base: &Path, parts: &[&str]) -> PathBuf {
        let mut p = base.to_path_buf();
        for part in parts {
            p = self.host.join(&p, part);
        }
        p
    }

    fn under_home(&self, parts: &[&str]) -> PathBuf {
        self.under(&self.home, parts)
    }

    fn claude_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".claude", "settings.json"])
    }

    fn xdg_config_dir(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir);
        }
        self.under_home(&[".config"])
    }

    fn kimi_config_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("KIMI_CODE_HOME").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("config.toml");
        }
        self.under_home(&[".kimi-code", "config.toml"])
    }

    fn qoder_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("QODER_CONFIG_DIR").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".qoder", "settings.json"])
    }

    /// The global `crush.json`. Crush resolves it through `CRUSH_GLOBAL_CONFIG`
    /// when set, otherwise `$XDG_CONFIG_HOME/crush/crush.json` (and `~/.config`
    /// when that is unset) — which is exactly what [`Self::xdg_config_dir`]
    /// answers. The override is local-only: a local env var must not redirect a
    /// remote machine's hooks.
    fn crush_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("CRUSH_GLOBAL_CONFIG").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("crush.json");
        }
        self.under(&self.xdg_config_dir(), &["crush", "crush.json"])
    }

    /// CodeBuddy moves its whole home, `settings.json` included, to
    /// `CODEBUDDY_CONFIG_DIR` when that is set and not blank. Local-only, like
    /// the other overrides.
    fn codebuddy_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("CODEBUDDY_CONFIG_DIR")
                .filter(|d| !d.to_string_lossy().trim().is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".codebuddy", "settings.json"])
    }

    fn traecli_hooks_path(&self) -> PathBuf {
        if self.is_local() {
            if let Some(dir) = std::env::var_os("TRAECLI_HOME").filter(|d| !d.is_empty()) {
                return PathBuf::from(dir).join("hooks.json");
            }
            if let Some(dir) = std::env::var_os("TRAE_HOME").filter(|d| !d.is_empty()) {
                return PathBuf::from(dir).join("cli").join("hooks.json");
            }
        }
        self.under_home(&[".trae", "cli", "hooks.json"])
    }

    fn hook_command(&self, agent: HookAgent, event: &str) -> String {
        if let Some(exe) = self.hook_command_exe() {
            return format!("{exe} agent-hook {} {event}", agent.slug());
        }
        format!(
            "\"{}\" agent-hook {} {event}",
            self.exe.display(),
            agent.slug()
        )
    }

    /// A shell-safe executable path for generated hook commands.
    ///
    /// On Windows, Codex runs hook commands through the session's shell, which
    /// is frequently PowerShell. `pwsh -Command` drops the quotes around a
    /// path containing spaces, so the usual `"C:\Program Files\..."` form is
    /// parsed as `C:\Program` and fails — and even a quoted path without
    /// spaces is a syntax error in PowerShell (invoking a quoted path requires
    /// the `&` call operator). When the executable resolves by its bare file
    /// name from PATH, we can emit the name without any quoting, which every
    /// shell (`cmd.exe`, PowerShell, bash) executes correctly.
    ///
    /// Returns `None` when the executable is not resolvable by name from PATH,
    /// or when the first PATH match is a different binary; callers then fall
    /// back to the quoted full path.
    fn hook_command_exe(&self) -> Option<String> {
        #[cfg(windows)]
        if self.is_local() {
            if let Some(name) = path_resolvable_name(&self.exe) {
                return Some(name);
            }
        }
        None
    }

    fn read(&self, p: &Path) -> io::Result<String> {
        let bytes = self.host.read_file(p, MAX_CONFIG_BYTES)?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn write(&self, p: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        if let Some(parent) = p.parent() {
            self.host.create_dir(parent, true)?;
        }
        if self.is_local() {
            crate::core::config::write_atomic(p, bytes)?;
        } else {
            self.host.write_file(p, bytes)?;
        }
        Ok(())
    }

    fn abbreviate_home(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HooksState {
    NotInstalled,
    Installed,
    Outdated,
}

pub fn hooks_state(target: &HookTarget, agent: HookAgent) -> HooksState {
    let path = agent.target_path(target);
    if agent == HookAgent::Antigravity {
        return named_hook_set_state(target, &path, &antigravity_hook_set(target));
    }
    if let Some(events) = agent.toml_hook_events() {
        return toml_hooks_state(target, &path, agent, events);
    }
    if let Some(events) = agent.hook_map_events() {
        return hook_map_state(target, &path, agent, events);
    }
    let Some(expected) = owned_file_content(target, agent) else {
        return HooksState::NotInstalled;
    };
    owned_file_state(target, &path, &expected, &agent.marker())
}

/// What an install or uninstall actually did.
///
/// These land in a note the user reads in Settings, and this crate cannot
/// reach `src/ui/i18n`, which owns every user-visible string. Returning a
/// sentence from here meant a Chinese or Japanese UI reported "Installed" in
/// English; returning the outcome lets the caller word it in the user's
/// language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Installed,
    /// Installed on a remote, where `codex features enable hooks` still has to
    /// be run once by hand.
    InstalledEnableCodexThere,
    /// Installed, but running `codex features enable hooks` here failed.
    InstalledCodexEnableFailed(String),
    Removed,
    /// The agent has no config file at all.
    NothingInstalled,
    /// The config is there, but holds no tty7 hooks.
    NoTty7Hooks,
}

pub fn install_hooks(target: &HookTarget, agent: HookAgent) -> anyhow::Result<HookOutcome> {
    let path = agent.target_path(target);
    if agent == HookAgent::Antigravity {
        named_hook_set_install(target, &path, antigravity_hook_set(target))?;
        return Ok(HookOutcome::Installed);
    }
    if let Some(events) = agent.toml_hook_events() {
        toml_hooks_install(target, &path, agent, events)?;
        return Ok(HookOutcome::Installed);
    }
    if let Some(events) = agent.hook_map_events() {
        hook_map_install(target, &path, agent, events)?;
        if agent != HookAgent::Codex {
            return Ok(HookOutcome::Installed);
        }
        if !target.is_local() {
            return Ok(HookOutcome::InstalledEnableCodexThere);
        }
        return Ok(match enable_codex_hooks_feature() {
            Ok(()) => HookOutcome::Installed,
            Err(e) => HookOutcome::InstalledCodexEnableFailed(e.to_string()),
        });
    }
    let content = owned_file_content(target, agent)
        .ok_or_else(|| anyhow::anyhow!("{agent:?} has no owned file"))?;
    owned_file_install(target, &path, &content, &agent.marker())?;
    Ok(HookOutcome::Installed)
}

pub fn uninstall_hooks(target: &HookTarget, agent: HookAgent) -> anyhow::Result<HookOutcome> {
    let path = agent.target_path(target);
    if agent == HookAgent::Antigravity {
        return named_hook_set_uninstall(target, &path);
    }
    if agent.toml_hook_events().is_some() {
        return toml_hooks_uninstall(target, &path, agent);
    }
    match agent.hook_map_events() {
        Some(_) => hook_map_uninstall(target, &path, agent),
        None => owned_file_uninstall(target, &path, &agent.marker()),
    }
}

pub fn refresh_hooks(target: &HookTarget) -> usize {
    let mut refreshed = 0;
    for agent in HookAgent::ALL {
        if hooks_state(target, agent) != HooksState::Outdated {
            continue;
        }
        match install_hooks(target, agent) {
            Ok(summary) => {
                refreshed += 1;
                log::info!(
                    "refreshed stale {} hooks at {}: {summary:?}",
                    agent.display_name(),
                    agent.target_display(target)
                );
            }
            Err(e) => log::warn!(
                "could not refresh stale {} hooks: {e}",
                agent.display_name()
            ),
        }
    }
    refreshed
}

pub fn refresh_remote_hooks(host: &dyn Host, home: PathBuf) -> usize {
    if home_dir().is_some_and(|ours| ours == home) {
        return 0;
    }
    refresh_hooks(&HookTarget::remote(host, home))
}

pub fn refresh_hooks_at_launch() -> usize {
    if cfg!(debug_assertions) {
        return 0;
    }
    let host = crate::host::local::LocalHost::new();
    let Some(target) = HookTarget::local(&*host) else {
        return 0;
    };
    refresh_hooks(&target)
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
}

pub fn prewrite_pane_selection(pane: u64) {
    if cfg!(test) {
        return;
    }
    let (config, outcome) = crate::core::config::Config::load_with_outcome();
    if outcome.failed() {
        return;
    }
    let Ok(dir) = crate::core::managed_pi::control_dir() else {
        return;
    };
    if let Err(error) = crate::core::managed_pi::initialize_pane_at(&config, pane, &dir) {
        log::warn!("could not initialize Pi pane selection: {error:#}");
    }
}

const OWNED_FILE_STEM_JSON: &str = "tty7.json";
const OWNED_FILE_STEM_JS: &str = "tty7.js";

const CLAUDE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("Notification", "notification"),
    // Matched, because Claude fires `PreToolUse` for every call and only this
    // one tool waits on the user. See `CLAUDE_ASK_MATCHER`. The command blocks
    // on the tty7 popup and prints the hook decision, so `ask-block` also
    // lights the amber wait the plain `question-asked` report used to.
    ("PreToolUse", "ask-block"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// The tool Claude's `PreToolUse` entry matches.
///
/// Claude asks the user a multiple-choice question through this tool and has no
/// notification of its own for it — `Notification` covers permission prompts
/// and idle time, not questions — so this hook is the only report that the turn
/// is waiting on a person.
const CLAUDE_ASK_MATCHER: &str = "AskUserQuestion";

const CODEX_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("Stop", "stop"),
];

const TRAE_CODE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// Gemini names the turn boundaries after the agent rather than the user, and
/// omitting `matcher` matches everything (`hookPlanner.ts`, `!entry.matcher`),
/// so the bare entries [`hook_map_install`] already writes are enough.
const GEMINI_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("BeforeAgent", "prompt-submit"),
    ("Notification", "notification"),
    ("AfterTool", "tool-complete"),
    ("AfterAgent", "stop"),
    ("SessionEnd", "session-end"),
];

const DROID_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("Notification", "notification"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// Qwen is the only agent here with a first-class permission event, so it needs
/// none of the notification sniffing in [`effective_event`] — and it gets no
/// `Notification` hook at all, which would only muddy a status the dedicated
/// event already reports precisely.
const QWEN_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// Kimi Code's hooks live as `[[hooks]]` entries in its main `config.toml` —
/// the same file that holds the user's providers and models — so they go
/// through the TOML merge strategy rather than a JSON map or an owned file.
/// Like Qwen it has a first-class permission event, so it needs no
/// `Notification` hook and none of the sniffing in [`effective_event`].
///
/// `Stop` alone does not cover every way a turn ends here: Kimi's own event
/// reference says `Stop` "does not fire on interrupts, so this event fires
/// instead" of `Interrupt`, and a turn that dies on an error reports
/// `StopFailure`. Without those two an <kbd>Esc</kbd> or a failed turn would
/// leave the pane on "working" forever and `tty7 wait` would only ever time
/// out, so both report the same end-of-turn as `Stop` does. All three are
/// observation-only events, and a doubled `stop` is idempotent.
const KIMI_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("Interrupt", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

const GROK_HOOK_TIMEOUT_SECS: u32 = 10;

const GROK_HOOK_EVENTS: &[(&str, &str, Option<&str>)] = &[
    ("SessionStart", "session-start", None),
    ("UserPromptSubmit", "prompt-submit", None),
    ("Notification", "notification", Some("elicitation_dialog")),
    ("PostToolUse", "tool-complete", None),
    ("Stop", "stop", None),
    ("SessionEnd", "session-end", None),
];

const QODER_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    // An authorized MCP tool can still pause for user input mid-call.
    ("Elicitation", "question-asked"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

/// CodeBuddy's hooks are Claude Code's, file layout and event names alike, but
/// like Qoder it has a first-class `PermissionRequest`, so it takes Qoder's
/// table rather than Claude's `Notification` sniffing. A turn that dies on an
/// API error reports `StopFailure` instead of `Stop`; without it the pane
/// would stay on working.
const CODEBUDDY_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    // An authorized MCP tool can still pause for user input mid-call.
    ("Elicitation", "question-asked"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

/// Crush currently fires exactly one hook, `PreToolUse`, before every
/// top-level tool call and before its permission check. Its payload still
/// carries `session_id` and `cwd`, which is what resume needs.
///
/// It maps to `tool-complete`, not `prompt-submit`: with no `Stop` to follow,
/// a turn started here would never end, and a pane stuck on working asks
/// before every close and holds the tray and `tty7 wait` on a turn long over.
/// `tool-complete` records the session and bumps the activity counter while
/// leaving the status alone. When Crush ships `UserPromptSubmit`/`Stop` and
/// friends, they slot in here.
const CRUSH_HOOK_EVENTS: &[(&str, &str)] = &[("PreToolUse", "tool-complete")];

/// Cursor's `hooks.json` events, camel-cased and flat (see
/// [`HookAgent::flat_hook_map`]). The payloads name the session
/// `conversation_id`, which [`build_hook_sequence`] reads as the session id.
///
/// The interactive `cursor-agent` TUI — what runs in a tty7 pane — fires the
/// editor's turn hooks: `beforeSubmitPrompt` opens a turn and `stop` closes
/// it, with a status of `completed`, `aborted` or `error`. `postToolUse` is
/// plain tool activity. Print mode (`cursor-agent -p`) sends neither
/// `beforeSubmitPrompt` nor `stop` (a known gap per Cursor staff, 2026-08),
/// so a `-p` run records its session but shows no status.
///
/// None of these are Cursor's permission hooks, which would block the agent
/// on the empty stdout `tty7 agent-hook` prints.
const CURSOR_HOOK_EVENTS: &[(&str, &str)] = &[
    ("sessionStart", "session-start"),
    ("beforeSubmitPrompt", "prompt-submit"),
    ("postToolUse", "tool-complete"),
    ("stop", "stop"),
    ("sessionEnd", "session-end"),
];

fn hook_map_state(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> HooksState {
    let Ok(text) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return HooksState::NotInstalled;
    };
    let marker = agent.marker();
    let (mut any, mut complete) = (false, true);
    // A file without the version Cursor demands is ignored by it, hooks and
    // all. Only a missing one counts: install never overwrites the user's.
    if agent.hook_map_version().is_some() && root.get("version").is_none() {
        complete = false;
    }
    for (hook_event, tty7_event) in events {
        let ours = root
            .get("hooks")
            .and_then(|h| h.get(hook_event))
            .and_then(|e| e.as_array())
            .and_then(|list| list.iter().find(|m| marker_command(m, &marker).is_some()));
        match ours {
            Some(entry) => {
                any = true;
                let command = target.hook_command(agent, tty7_event);
                // An entry this version's install would replace but that is
                // already on disk is a rewrite, not a fresh install: the
                // matcher is the half an older entry is missing, and without
                // it the hook fires on every tool.
                let matcher_ok = agent
                    .hook_event_matcher(hook_event)
                    .is_none_or(|want| entry.get("matcher").and_then(|m| m.as_str()) == Some(want));
                if marker_command(entry, &marker) != Some(command.as_str()) || !matcher_ok {
                    complete = false;
                }
            }
            None => complete = false,
        }
    }
    match (any, complete) {
        (false, _) => HooksState::NotInstalled,
        (true, true) => HooksState::Installed,
        (true, false) => HooksState::Outdated,
    }
}

fn hook_map_install(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> anyhow::Result<()> {
    let mut root: serde_json::Value = match target.read(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            anyhow::anyhow!(
                "{} is not valid JSON ({e}); not touching it",
                path.display()
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    if !root.is_object() {
        return Err(anyhow::anyhow!(
            "{} is not a JSON object; not touching it",
            path.display()
        ));
    }

    if let Some(version) = agent.hook_map_version() {
        root.as_object_mut()
            .unwrap()
            .entry("version")
            .or_insert_with(|| serde_json::json!(version));
    }

    let hooks = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}));
    if !hooks.is_object() {
        return Err(anyhow::anyhow!(
            "\"hooks\" in {} is not an object; not touching it",
            path.display()
        ));
    }

    let marker = agent.marker();
    for (hook_event, tty7_event) in events {
        let command = target.hook_command(agent, tty7_event);
        let entries = hooks
            .as_object_mut()
            .unwrap()
            .entry(*hook_event)
            .or_insert_with(|| serde_json::json!([]));
        let Some(list) = entries.as_array_mut() else {
            continue;
        };
        list.retain(|entry| marker_command(entry, &marker).is_none());
        if agent.flat_hook_map() {
            list.push(serde_json::json!({ "command": command }));
        } else {
            let mut entry = serde_json::Map::new();
            if let Some(matcher) = agent.hook_event_matcher(hook_event) {
                entry.insert("matcher".to_string(), serde_json::json!(matcher));
            }
            // The blocking ask owns the hook for up to 590 s; give it room
            // past that so Claude does not kill it and drop the decision.
            let command_entry = if *tty7_event == "ask-block" {
                serde_json::json!({ "type": "command", "command": command, "timeout": 660 })
            } else {
                serde_json::json!({ "type": "command", "command": command })
            };
            entry.insert("hooks".to_string(), serde_json::json!([command_entry]));
            list.push(serde_json::Value::Object(entry));
        }
    }

    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())
}

fn hook_map_uninstall(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
) -> anyhow::Result<HookOutcome> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    let mut root: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON ({e}); not touching it",
            path.display()
        )
    })?;

    let marker = agent.marker();
    let mut removed = 0;
    if let Some(hooks) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for entries in hooks.values_mut() {
            if let Some(list) = entries.as_array_mut() {
                let before = list.len();
                list.retain(|matcher| marker_command(matcher, &marker).is_none());
                removed += before - list.len();
            }
        }
        hooks.retain(|_, entries| entries.as_array().is_none_or(|list| !list.is_empty()));
    }
    if removed == 0 {
        return Ok(HookOutcome::NoTty7Hooks);
    }
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())?;
    Ok(HookOutcome::Removed)
}

/// The tty7 command an entry in a hook map carries, if it is one of ours.
///
/// Two shapes reach here. Claude and its imitators nest it at
/// `entry.hooks[].command`; Crush lifts `command` to the entry itself, the
/// same level as its `matcher`. Both are one list under `hooks.<Event>`, so
/// the state reader, the installer and the uninstaller all stay shared.
fn marker_command<'a>(entry: &'a serde_json::Value, marker: &str) -> Option<&'a str> {
    if let Some(command) = entry
        .get("command")
        .and_then(|c| c.as_str())
        .filter(|c| c.contains(marker))
    {
        return Some(command);
    }
    entry
        .get("hooks")
        .and_then(|h| h.as_array())?
        .iter()
        .find_map(|h| {
            h.get("command")
                .and_then(|c| c.as_str())
                .filter(|c| c.contains(marker))
        })
}

fn toml_hooks_state(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> HooksState {
    let Ok(text) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return HooksState::NotInstalled;
    };
    let marker = agent.marker();
    let marked: Vec<&toml_edit::Table> = doc
        .get("hooks")
        .and_then(|h| h.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter(|entry| toml_command_is_marked(entry, &marker))
        .collect();
    if marked.is_empty() {
        return HooksState::NotInstalled;
    }
    // Every marked entry counts towards the total, `event` or no `event`: a
    // hand-edit that drops the key leaves an entry that is ours and is broken,
    // which is exactly what Outdated means. Reporting NotInstalled instead
    // would hide it from `refresh_hooks`, which only ever revisits Outdated.
    let complete = marked.len() == events.len()
        && events.iter().all(|(hook_event, tty7_event)| {
            let command = target.hook_command(agent, tty7_event);
            marked.iter().any(|entry| {
                entry.get("event").and_then(|e| e.as_str()) == Some(*hook_event)
                    && entry.get("command").and_then(|c| c.as_str()) == Some(command.as_str())
            })
        });
    if complete {
        HooksState::Installed
    } else {
        HooksState::Outdated
    }
}

fn toml_hooks_install(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> anyhow::Result<()> {
    let mut doc: toml_edit::DocumentMut = match target.read(path) {
        Ok(text) => text.parse().map_err(|e| {
            anyhow::anyhow!(
                "{} is not valid TOML ({e}); not touching it",
                path.display()
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => toml_edit::DocumentMut::new(),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };

    // `hooks = []` and no `hooks` key at all say the same thing, but toml_edit
    // keeps an empty inline array and an array of tables apart. Promote the
    // one to the other rather than refusing over a difference that carries no
    // configuration and that the user cannot see.
    if doc
        .get("hooks")
        .and_then(|h| h.as_array())
        .is_some_and(|a| a.is_empty())
    {
        doc.remove("hooks");
    }

    let hooks = doc.entry("hooks").or_insert(toml_edit::Item::ArrayOfTables(
        toml_edit::ArrayOfTables::new(),
    ));
    let Some(list) = hooks.as_array_of_tables_mut() else {
        return Err(anyhow::anyhow!(
            "\"hooks\" in {} is not an array of tables; not touching it",
            path.display()
        ));
    };

    let marker = agent.marker();
    list.retain(|entry| !toml_command_is_marked(entry, &marker));
    for (hook_event, tty7_event) in events {
        let mut entry = toml_edit::Table::new();
        entry["event"] = toml_edit::value(*hook_event);
        entry["command"] = toml_edit::value(target.hook_command(agent, tty7_event));
        list.push(entry);
    }

    target.write(path, doc.to_string().as_bytes())
}

fn toml_hooks_uninstall(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
) -> anyhow::Result<HookOutcome> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid TOML ({e}); not touching it",
            path.display()
        )
    })?;

    let marker = agent.marker();
    let mut removed = 0;
    if let Some(list) = doc
        .get_mut("hooks")
        .and_then(|h| h.as_array_of_tables_mut())
    {
        let before = list.len();
        list.retain(|entry| !toml_command_is_marked(entry, &marker));
        removed = before - list.len();
        if list.is_empty() {
            doc.remove("hooks");
        }
    }
    if removed == 0 {
        return Ok(HookOutcome::NoTty7Hooks);
    }
    target.write(path, doc.to_string().as_bytes())?;
    Ok(HookOutcome::Removed)
}

fn toml_command_is_marked(entry: &toml_edit::Table, marker: &str) -> bool {
    entry
        .get("command")
        .and_then(|c| c.as_str())
        .is_some_and(|c| c.contains(marker))
}

/// Returns the bare file name of `exe` when resolving that name from PATH
/// yields the same binary. Returns `None` when the name does not resolve, or
/// when an earlier PATH entry contains a different file with the same name
/// (a bare-name command would then invoke the wrong binary).
#[cfg(windows)]
fn path_resolvable_name(exe: &Path) -> Option<String> {
    let name = exe.file_name()?.to_str()?;
    let path_var = std::env::var_os("PATH")?;
    let exe_canonical = std::fs::canonicalize(exe).ok()?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        let Ok(candidate_canonical) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if same_windows_path(&candidate_canonical, &exe_canonical) {
            return Some(name.to_string());
        }
        return None;
    }
    None
}

#[cfg(windows)]
fn same_windows_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn enable_codex_hooks_feature() -> Result<(), String> {
    let candidates = [
        PathBuf::from("/opt/homebrew/bin/codex"),
        PathBuf::from("/usr/local/bin/codex"),
    ]
    .into_iter()
    .chain(home_dir().map(|h| h.join(".local/bin/codex")))
    .find(|p| p.exists());
    let program = candidates.unwrap_or_else(|| PathBuf::from("codex"));
    let mut cmd = std::process::Command::new(&program);
    cmd.args(["features", "enable", "hooks"]);
    match crate::core::proc::hide_console(&mut cmd).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "codex exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!("{}: {e}", program.display())),
    }
}

/// The key tty7's entry lives under in Antigravity's `hooks.json`.
///
/// Antigravity names every hook set at the root of the file —
/// `{"<name>": {"<Event>": [...]}}` — rather than grouping handlers under a
/// shared `hooks` object the way Claude does, so tty7 owns one named set and
/// never has to pick its commands out of the user's lists.
const ANTIGRAVITY_HOOK_SET: &str = "tty7";

/// Antigravity CLI's lifecycle events, mapped onto tty7's.
///
/// It has no session-start or session-end event. `PreInvocation` fires before
/// every model call of a turn, so `effective_event` keeps only the first one
/// as the turn start; `Stop` fires when the execution loop ends. The
/// `PreToolUse` gate is left alone: it must answer with a `decision`, and an
/// empty reply from a status hook has no business deciding anything.
fn antigravity_hook_set(target: &HookTarget) -> serde_json::Value {
    let handler = |event: &str| {
        serde_json::json!({
            "type": "command",
            "command": target.hook_command(HookAgent::Antigravity, event),
            "timeout": 5,
        })
    };
    serde_json::json!({
        "PreInvocation": [handler("prompt-submit")],
        "PostToolUse": [{ "matcher": "*", "hooks": [handler("tool-complete")] }],
        "Stop": [handler("stop")],
    })
}

fn read_json_object(target: &HookTarget, path: &Path) -> anyhow::Result<Option<serde_json::Value>> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Some(serde_json::json!({})));
    }
    let root: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON ({e}); not touching it",
            path.display()
        )
    })?;
    if !root.is_object() {
        return Err(anyhow::anyhow!(
            "{} is not a JSON object; not touching it",
            path.display()
        ));
    }
    Ok(Some(root))
}

fn named_hook_set_state(
    target: &HookTarget,
    path: &Path,
    expected: &serde_json::Value,
) -> HooksState {
    match read_json_object(target, path) {
        Ok(Some(root)) => match root.get(ANTIGRAVITY_HOOK_SET) {
            None => HooksState::NotInstalled,
            Some(set) if set == expected => HooksState::Installed,
            Some(_) => HooksState::Outdated,
        },
        _ => HooksState::NotInstalled,
    }
}

fn named_hook_set_install(
    target: &HookTarget,
    path: &Path,
    set: serde_json::Value,
) -> anyhow::Result<()> {
    let mut root = read_json_object(target, path)?.unwrap_or_else(|| serde_json::json!({}));
    root.as_object_mut()
        .unwrap()
        .insert(ANTIGRAVITY_HOOK_SET.to_string(), set);
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())
}

fn named_hook_set_uninstall(target: &HookTarget, path: &Path) -> anyhow::Result<HookOutcome> {
    let Some(mut root) = read_json_object(target, path)? else {
        return Ok(HookOutcome::NothingInstalled);
    };
    if root
        .as_object_mut()
        .unwrap()
        .remove(ANTIGRAVITY_HOOK_SET)
        .is_none()
    {
        return Ok(HookOutcome::NoTty7Hooks);
    }
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())?;
    Ok(HookOutcome::Removed)
}

fn owned_file_content(target: &HookTarget, agent: HookAgent) -> Option<String> {
    match agent {
        HookAgent::Copilot => copilot_hooks_json(target),
        HookAgent::OpenCode => opencode_plugin_js(target),
        HookAgent::Pi | HookAgent::OhMyPi | HookAgent::PrimeAgent => pi_extension_ts(target, agent),
        HookAgent::Grok => grok_hooks_json(target),
        HookAgent::Goose => goose_hooks_json(target),
        HookAgent::Claude
        | HookAgent::Codex
        | HookAgent::TraeCode
        | HookAgent::Gemini
        | HookAgent::Droid
        | HookAgent::Qwen
        | HookAgent::QoderCLI
        | HookAgent::Crush
        | HookAgent::CodeBuddy
        | HookAgent::Cursor
        | HookAgent::Antigravity
        | HookAgent::Kimi => None,
    }
}

fn owned_file_state(target: &HookTarget, path: &Path, expected: &str, marker: &str) -> HooksState {
    let Ok(contents) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    if contents == expected {
        HooksState::Installed
    } else if contents.contains(marker) {
        HooksState::Outdated
    } else {
        HooksState::NotInstalled
    }
}

fn owned_file_install(
    target: &HookTarget,
    path: &Path,
    content: &str,
    marker: &str,
) -> anyhow::Result<()> {
    if let Ok(existing) = target.read(path)
        && !existing.contains(marker)
    {
        return Err(anyhow::anyhow!(
            "{} exists but wasn't written by tty7; not touching it",
            path.display()
        ));
    }
    target.write(path, content.as_bytes())
}

fn owned_file_uninstall(
    target: &HookTarget,
    path: &Path,
    marker: &str,
) -> anyhow::Result<HookOutcome> {
    let contents = match target.read(path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    if !contents.contains(marker) {
        return Err(anyhow::anyhow!(
            "{} wasn't written by tty7; not touching it",
            path.display()
        ));
    }
    target.host.remove(path, false)?;
    // Take the directories tty7 generated with it, innermost first, stopping at
    // the one named after tty7. `remove` is not recursive, so a directory still
    // holding someone else's file simply survives the attempt. Goose nests one
    // level deeper than the rest (`.../tty7/hooks/hooks.json`), which is why
    // this walks rather than checking a single parent.
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.file_name().is_some_and(|n| n == "tty7") {
            let _ = target.host.remove(d, false);
            break;
        }
        if !d
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "tty7")
        {
            break;
        }
        let _ = target.host.remove(d, false);
        dir = d.parent();
    }
    Ok(HookOutcome::Removed)
}

fn copilot_hooks_json(target: &HookTarget) -> Option<String> {
    let hook = |event: &str, timeout: u32| {
        serde_json::json!([{
            "type": "command",
            "bash": target.hook_command(HookAgent::Copilot, event),
            "timeoutSec": timeout,
        }])
    };
    let root = serde_json::json!({
        "version": 1,
        "hooks": {
            "sessionStart": hook("session-start", 5),
            "userPromptSubmitted": hook("prompt-submit", 5),
            "agentStop": hook("stop", 10),
            "sessionEnd": hook("session-end", 5),
            "notification": hook("notification", 5),
        }
    });
    serde_json::to_string_pretty(&root).ok()
}

fn grok_hooks_json(target: &HookTarget) -> Option<String> {
    let mut hooks = serde_json::Map::new();
    for (event, sentinel, matcher) in GROK_HOOK_EVENTS {
        let mut group = serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": target.hook_command(HookAgent::Grok, sentinel),
                "timeout": GROK_HOOK_TIMEOUT_SECS,
            }]
        });
        if let Some(matcher) = matcher {
            group["matcher"] = serde_json::Value::String((*matcher).to_string());
        }
        hooks.insert((*event).to_string(), serde_json::json!([group]));
    }
    serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).ok()
}

/// Goose has no permission hook — `PreToolUse` fires on every call, approved or
/// not, so there is nothing here that could report a blocked turn. The four
/// events it does have still carry the pane from idle to working to done.
const GOOSE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

fn goose_hooks_json(target: &HookTarget) -> Option<String> {
    let mut hooks = serde_json::Map::new();
    for (event, sentinel) in GOOSE_HOOK_EVENTS {
        hooks.insert(
            (*event).to_string(),
            serde_json::json!([{
                "hooks": [{
                    "type": "command",
                    "command": target.hook_command(HookAgent::Goose, sentinel),
                }]
            }]),
        );
    }
    serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).ok()
}

/// The OpenCode plugin bridge — one file that both plugin loaders accept.
///
/// OpenCode 1.x (since 1.3.4) takes a default export `{ id, server }`, and
/// OpenCode 2.x takes `{ id, setup }` (or `{ id, effect }`) and rejects
/// anything else with "Plugin must export a default definition with an id
/// and an effect or setup function" (#999). Each loader ignores the key the
/// other one reads, so a default export carrying all three loads on both.
/// The named `Tty7Presence` export is the same 1.x factory, for 1.x builds
/// older than 1.3.4 that call every export; newer loaders never look at it.
///
/// The two majors differ in more than the export: 2.x hands `setup` no Bun
/// `$` and no `event` hook — events come from `ctx.event.subscribe()`, with
/// their fields under `data` rather than `properties`, and permission prompts
/// arrive as `permission.asked`. Both feed one tracker, so the session-id,
/// subagent and busy/idle rules are written once.
///
/// The emitter is spawned directly (no shell): `sh` is not there on Windows,
/// and 2.x may run on Node rather than Bun.
fn opencode_plugin_js(target: &HookTarget) -> Option<String> {
    let exe = serde_json::to_string(&target.exe.display().to_string()).ok()?;
    Some(
        r#"// tty7 agent-hook opencode bridge — generated by tty7, do not edit.
// Bridges OpenCode plugin events onto `tty7 agent-hook opencode <event>`,
// which is inert outside tty7 (gated on the TTY7 env var).
// Loads on OpenCode 1.x (default `{ id, server }`) and 2.x (`{ id, setup }`).
import { spawn } from "node:child_process"

const EXE = __EXE__

// Spawned directly, not through a shell: there is no `sh` on Windows.
function run(event, sessionId) {
  return new Promise((resolve) => {
    try {
      const payload = sessionId ? JSON.stringify({ session_id: sessionId }) : ""
      const child = spawn(EXE, ["agent-hook", "opencode", event], {
        stdio: [payload ? "pipe" : "ignore", "ignore", "ignore"],
        windowsHide: true,
      })
      child.on("error", () => resolve())
      child.on("close", () => resolve())
      if (payload) {
        child.stdin.on("error", () => {})
        child.stdin.end(payload)
      }
    } catch {
      resolve()
    }
  })
}

// One pane's view of the event stream, shared by both plugin APIs.
function presence() {
  let sessionId = ""
  let announced = ""
  // A subagent runs in a child session on the *same* event stream, and its
  // status events are indistinguishable from the pane's own — only session
  // creation names a parent. Remember the children, so a task tool cannot
  // hand the pane the wrong session to resume, nor call the pane done when
  // only the subagent is.
  const children = new Set()
  // Every event carries the session id, so a pane that restarts can resume
  // the same session with `opencode --session`.
  const emit = (event) => run(event, sessionId)
  // The session id is only known once opencode creates the session; the
  // session-start report rides on the first event that names one, so a
  // restored pane can reattach to it.
  const capture = async (id) => {
    if (id && !children.has(id)) sessionId = id
    if (sessionId && sessionId !== announced) {
      announced = sessionId
      await emit("session-start")
    }
  }
  const ACTION = {
    "session.status.busy": "prompt-submit",
    "session.status.idle": "stop",
    "session.idle": "stop",
    "permission.asked": "permission-request",
    "permission.replied": "prompt-submit",
  }
  // `fields` is 1.x's `event.properties` or 2.x's `event.data`.
  const observe = async (type, fields) => {
    const info = fields.info
    // 1.x: `session.created`/`session.updated` carry the whole session.
    if (info?.id && info.parentID) children.add(info.id)
    // 2.x: `session.created` names the session and its parent directly.
    if (type === "session.created" && fields.sessionID && fields.parentID) children.add(fields.sessionID)
    if (fields.sessionID && children.has(fields.sessionID)) return
    await capture(fields.sessionID)
    const key = type === "session.status" ? `session.status.${fields.status?.type}` : type
    const action = ACTION[key]
    if (action) await emit(action)
  }
  return { emit, capture, observe }
}

// OpenCode 1.x: a factory returning hooks, run in the TUI's own process.
const server = async () => {
  if (!process.env["TTY7"]) return {}
  const pane = presence()
  return {
    dispose: async () => {
      await pane.emit("session-end")
    },
    "tool.execute.before": async (input) => {
      await pane.capture(input?.sessionID)
      await pane.emit("prompt-submit")
    },
    "permission.ask": async (input) => {
      await pane.capture(input?.sessionID)
      await pane.emit("permission-request")
    },
    event: async ({ event }) => {
      await pane.observe(event.type, event.properties ?? {})
    },
  }
}

// OpenCode 2.x: `setup` subscribes to the event stream and returns cleanup.
const setup = async (ctx) => {
  if (!process.env["TTY7"]) return
  // By default 2.x runs plugins in one background service shared by every
  // opencode on the machine: its sessions are not this pane's, and the
  // emitter it spawns has no way back to the pane's terminal. Only a server
  // the TUI started for itself (`--standalone`, or `opencode serve` run in
  // the pane) belongs to one pane.
  if (process.argv.includes("--service")) return
  if (typeof ctx?.event?.subscribe !== "function") return
  const pane = presence()
  const abort = new AbortController()
  // Not awaited: setup has to return for the plugin to finish loading.
  ;(async () => {
    try {
      for await (const event of ctx.event.subscribe({ signal: abort.signal })) {
        if (event?.type) await pane.observe(event.type, event.data ?? {})
      }
    } catch {}
  })()
  return async () => {
    abort.abort()
    await pane.emit("session-end")
  }
}

export const Tty7Presence = server

export default { id: "tty7", server, setup }
"#
        .replace("__EXE__", &exe),
    )
}

/// The Pi extension bridge, shared with Oh My Pi.
///
/// Oh My Pi is a fork of Pi and kept the extension contract intact — same
/// default-exported factory, lifecycle and input contract, and
/// `ctx.sessionManager.getSessionId()`. Only the package it is imported from
/// and the slug the emitter is called with differ, so one template serves both
/// rather than two copies drifting apart.
fn pi_extension_ts(target: &HookTarget, agent: HookAgent) -> Option<String> {
    let (slug, package) = match agent {
        HookAgent::Pi => ("pi", "@mariozechner/pi-coding-agent"),
        HookAgent::OhMyPi => ("omp", "@oh-my-pi/pi-coding-agent"),
        HookAgent::PrimeAgent => ("prime-agent", "@earendil-works/pi-coding-agent"),
        _ => return None,
    };
    let exe = serde_json::to_string(&target.exe.display().to_string()).ok()?;
    let subagent_sender = include_str!("subagent_sender.mjs").replace(
        "export function createSubagentSender",
        "function createSubagentSender",
    );
    let subagent_bridge = include_str!("subagent_bridge.mjs").replace(
        "export function installSubagentBridge",
        "function installSubagentBridge",
    );
    let ask_ui_bridge = include_str!("ask_ui_bridge.mjs")
        .lines()
        .filter(|line| !line.starts_with("import "))
        .map(|line| line.strip_prefix("export ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let factory_async = if agent == HookAgent::Pi { "async " } else { "" };
    let legacy_watchers = agent != HookAgent::Pi;
    let no_session_guard = if legacy_watchers {
        " || process.argv.includes(\"--no-session\")"
    } else {
        ""
    };
    let native_modules = if agent == HookAgent::Pi {
        [
            include_str!("managed_pi/control.mjs"),
            include_str!("managed_pi/thinking.mjs"),
            include_str!("managed_pi/dispatch.mjs"),
            include_str!("native_pi_modules.mjs"),
            include_str!("native_pi_control.mjs"),
            include_str!("native_pi_provider.mjs"),
            include_str!("native_pi_bridge.mjs"),
        ]
        .iter()
        .map(|source| {
            source
                .lines()
                .filter(|line| !line.starts_with("import "))
                .map(|line| line.strip_prefix("export ").unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
    } else {
        String::new()
    };
    let native_setup = if agent == HookAgent::Pi {
        r#"let nativeBridge;
  if (process.env["TTY7_MANAGED_PI"] !== "1" && /^\d+$/.test(PANE)
      && process.stdin.isTTY && process.stdout.isTTY && !process.argv.some(arg => ["--print", "-p", "--mode", "--mode=rpc", "--mode=json"].includes(arg))) {
    let control;
    try {
      const nativeAI = await import("@earendil-works/pi-ai/compat");
      const { estimateContextTokens } = await loadNativePiEstimate(specifier => import(specifier));
      if (!["getApiProvider", "lazyStream", "clampThinkingLevel", "getProviders", "getModels"].every(name => typeof nativeAI[name] === "function")
          || typeof estimateContextTokens !== "function" || typeof pi.setModel !== "function") return;
      control = new NativeControl({ directory: __DIR, paneId: PANE }).start();
      const ai = { ...nativeAI, estimateContextTokens, thinkingCatalog: Object.fromEntries(
        nativeAI.getProviders().map(provider => [provider, Object.fromEntries(nativeAI.getModels(provider).map(model => [model.id, model]))])) };
      const providers = createNativeProviders(pi, control, ai);
      try { providers.refresh(); } catch {} // Native providers still work without a published tty7 snapshot.
      nativeBridge = installNativePiBridge(pi, control, { refreshProviders: providers.refresh });
    } catch { try { control?.close(); } catch {} /* Unsupported control must not block native Pi. */ }
  }"#
    } else {
        "let nativeBridge;"
    };
    Some(format!(
        r#"/* tty7 agent-hook {slug} bridge — generated by tty7, do not edit. */
import type {{ ExtensionAPI, InputEvent }} from "{package}";
import {{ spawnSync }} from "node:child_process";
import {{ readFileSync, existsSync, statSync, lstatSync, mkdirSync, renameSync, rmSync, writeFileSync }} from "node:fs";
import {{ randomUUID, createHash, randomBytes }} from "node:crypto";
import {{ fileURLToPath }} from "node:url";
import {{ join }} from "node:path";
import {{ randomUUID as nativeUUID }} from "node:crypto";
import {{ resolve, dirname }} from "node:path";
import {{ pathToFileURL }} from "node:url";
import {{ lstatSync as nativeStat, mkdirSync as nativeMkdir, readFileSync as nativeRead, renameSync as nativeRename, rmSync as nativeRemove, writeFileSync as nativeWrite }} from "node:fs";
import {{ join as nativeJoin }} from "node:path";
{native_modules}

{subagent_sender}
{subagent_bridge}
const installAskUiBridge = (() => {{
{ask_ui_bridge}
return installAskUiBridge;
}})();
const EXE = {exe};
const __DIR = fileURLToPath(new URL(".", import.meta.url));
const PANE = process.env["TTY7_PANE"]?.trim() ?? "";
const EFFORT_FILE = join(__DIR, PANE ? `effort-${{PANE}}` : "effort");
const MODEL_FILE = join(__DIR, PANE ? `model-${{PANE}}` : "model");

/** The slice of Pi's handler context we read — structural, so this bridge does
 *  not depend on the context type staying exported. */
type SessionCtx = {{ sessionManager?: {{ getSessionId?(): string | undefined }} }};
type StateDetails = {{ model?: string; provider?: string; thinking_level?: string; message?: string; prompt?: string; tool_call_id?: string }};

function emitHost(event: string, ctx?: SessionCtx, details: StateDetails = {{}}): void {{
  try {{
    const body: Record<string, string> = {{}};
    for (const [key, value] of Object.entries(details)) {{
      if (value) body[key] = value;
    }}
    try {{
      const id = ctx?.sessionManager?.getSessionId?.();
      if (id) body.session_id = id;
    }} catch {{}}
    const payload = Object.keys(body).length ? JSON.stringify(body) : "";
    const args = ["agent-hook", "{slug}", event];
    if (payload) {{
      spawnSync(EXE, args, {{ input: payload, stdio: ["pipe", "ignore", "ignore"] }});
    }} else {{
      spawnSync(EXE, args, {{ stdio: ["ignore", "ignore", "ignore"] }});
    }}
  }} catch {{}}
}}

/** The last effort id forwarded to Pi, shared by the poller and the
 *  confirmed-level handler so a write-back never re-sends the same level. */
let effortCurrent: string | undefined;
let effortConsumed: string | undefined;
let effortStarted = false;

/** Poll tty7's effort file and forward changes to the running Pi session.
 *  This is how the sidebar thinking-strength pill controls the agent in
 *  real time — the tick is cheap (one stat and, only after a command, one
 *  small read), and the file is 0-6 bytes so it stays in the OS page cache. */
function watchEffort(pi: ExtensionAPI): (() => void) | undefined {{
  if (process.env["TTY7_MANAGED_PI"] === "1") return;
  let startup = !effortStarted;
  const apply = () => {{
    try {{
      const raw = readFileSync(EFFORT_FILE, "utf8").trim();
      if (raw === effortConsumed) return;
      let level = startup ? raw : "";
      try {{
        const command = JSON.parse(raw);
        if (command?.v !== 3 || String(command.paneId) !== PANE || command.instanceId != null
            || typeof command.revision !== "string" || !startup) return;
        level = command.level;
      }} catch {{}}
      if (!["off", "minimal", "low", "medium", "high", "xhigh", "max"].includes(level)) return;
      pi.setThinkingLevel(level);
      const effective = pi.getThinkingLevel?.();
      if (!effective) return;
      effortCurrent = effective;
      effortConsumed = raw;
      effortStarted = true;
      startup = false;
    }} catch {{}}
  }};
  apply();
  const timer = setInterval(apply, 250);
  return () => clearInterval(timer);
}}

/** The last model id this bridge knows the session is on — stamped by every
 *  confirmation Pi sends (model_select, session_start), and by a switch this
 *  poller lands. It dedups the legacy bare-id path: re-picking the model the
 *  pane already runs is a no-op, while a pick that failed (unknown id, no
 *  key) stays unstamped and is retried when tty7 writes the file again. The
 *  v2 route re-applies on every write instead — a re-pick must be able to
 *  move a pane that drifted to some other model via Pi's own controls. */
let modelCurrent: string | undefined;

/** Poll tty7's model file and switch the running Pi session to it — the
 *  sidebar's model menu, live. Two shapes:
 *  - v2 (JSON) is the whole route: provider id, endpoint, key, wire shape.
 *    Register it inside this pane to keep the sidebar's choice authoritative,
 *    even when a stale provider with that id remains in Pi's global catalog.
 *  - A bare id is the legacy shape: tty7's providers are its own taxonomy
 *    and do not name Pi's, so Pi resolves the id against the models it can
 *    actually authenticate; the same id under two live providers is refused
 *    rather than guessed.
 *  Either way, a switch that lands is confirmed by Pi's own model_select,
 *  which the handler below forwards as state-changed, so the sidebar
 *  follows the confirmation, not the request. */
function watchModel(pi: ExtensionAPI): (() => void) | undefined {{
  if (process.env["TTY7_MANAGED_PI"] === "1") return;
  let modified = 0;
  const apply = () => {{
    if (!existsSync(MODEL_FILE)) return;
    try {{
      const nextModified = statSync(MODEL_FILE).mtimeMs;
      if (nextModified <= modified) return;
      const raw = readFileSync(MODEL_FILE, "utf8").trim();
      if (!raw) {{
        modified = nextModified;
        return;
      }}
      // The registry rides the session context, which does not exist before
      // the first session_start — leave the mtime unconsumed and let the
      // next tick try again once it does.
      const registry = sessionCtx?.modelRegistry;
      if (!registry?.getAvailable) return;
      modified = nextModified;
      let spec: any;
      try {{
        spec = JSON.parse(raw);
      }} catch {{
        spec = undefined;
      }}
      if (spec?.v === 3) {{
        sessionCtx?.ui?.notify?.("tty7: this pane uses managed provider settings; reopen Pi with `tty7 pi`", "warning");
        return;
      }}
      if (
        spec &&
        spec.v === 2 &&
        typeof spec.provider === "string" &&
        typeof spec.id === "string"
      ) {{
        applyRoute(pi, registry, spec);
        return;
      }}
      if (raw === modelCurrent) return;
      const hits = registry.getAvailable().filter((m: any) => m?.id === raw);
      if (hits.length !== 1) {{
        sessionCtx?.ui?.notify?.(`tty7: no available model "${{raw}}"`, "warning");
        return;
      }}
      pi.setModel(hits[0]).then(
        (ok: boolean) => {{
          if (ok) modelCurrent = raw;
          else sessionCtx?.ui?.notify?.(`tty7: no API key for "${{raw}}"`, "warning");
        }},
        () => {{}},
      );
    }} catch {{}}
  }};
  // Apply a value written before Pi loaded, then keep following pane-local writes.
  apply();
  const timer = setInterval(apply, 250);
  return () => clearInterval(timer);
}}

/** Register the v2 route in this Pi process only. Never trust a model
 *  already found in the global registry: its endpoint or key may belong to
 *  another application or to an earlier sidebar selection. */
function applyRoute(pi: ExtensionAPI, registry: any, spec: any): void {{
  const provider = String(spec.provider);
  const id = String(spec.id);
  const contextWindow = Number(spec.contextWindow) || 200000;
  try {{
    pi.registerProvider(provider, {{
      baseUrl: String(spec.baseUrl ?? ""),
      apiKey: String(spec.apiKey ?? ""),
      api: String(spec.api ?? "openai-completions"),
      models: [
        {{
          id,
          name: String(spec.name ?? id),
          reasoning: true,
          input: ["text", "image"],
          cost: {{ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }},
          contextWindow,
          maxTokens: Math.min(64000, contextWindow),
        }},
      ],
    }});
  }} catch (e) {{
    sessionCtx?.ui?.notify?.(
      `tty7: cannot register "${{provider}}" (${{String(e)}})`,
      "warning",
    );
    return;
  }}
  const hits = registry
    .getAvailable()
    .filter((m: any) => m?.id === id && m?.provider === provider);
  if (hits.length !== 1) {{
    sessionCtx?.ui?.notify?.(`tty7: no available model "${{id}}"`, "warning");
    return;
  }}
  pi.setModel(hits[0]).then(
    (ok: boolean) => {{
      if (ok) modelCurrent = id;
      else sessionCtx?.ui?.notify?.(`tty7: no API key for "${{id}}"`, "warning");
    }},
    () => {{}},
  );
}}

/** The session context used by the model poller for its registry and optional
 *  UI notifications. Parked on session_start; a tick before then is a no-op. */
let sessionCtx: any | undefined;

export default {factory_async}function (pi: ExtensionAPI) {{
  if (!process.env["TTY7"]{no_session_guard}) return;
  {native_setup}
  const hostBridgeAllowed = () => {{
    const owner = (globalThis as any)[Symbol.for("tty7:host-event-bus")];
    return !owner || owner === pi.events;
  }};
  if (!hostBridgeAllowed()) return;
  const emit = (event: string, ctx?: SessionCtx, details: StateDetails = {{}}) => {{
    if (hostBridgeAllowed()) emitHost(event, ctx, details);
  }};
  const sender = createSubagentSender(EXE, "{slug}");
  const observations = installSubagentBridge(pi, snapshot => sender.send(snapshot));
  let disposeAskUi: (() => void) | undefined;
  let observedSession: string | undefined;
  let pluginReady = false;
  const bindObservations = () => {{
    if (pluginReady && observedSession && hostBridgeAllowed()) observations.start(observedSession);
  }};
  const stopReady = pi.events?.on?.("subagents:ready", () => {{
    if (!hostBridgeAllowed()) return;
    pluginReady = true;
    (globalThis as any)[Symbol.for("tty7:host-event-bus")] = pi.events;
    bindObservations();
  }});
  // A prompt typed into the pane's subagent page while the run is still live:
  // tty7 writes one JSON slot and this poll hands it to that running subagent,
  // so the message reaches the run itself instead of starting another one.
  const SUBAGENT_MESSAGE_FILE = PANE ? join(__DIR, "subagent-message-" + PANE.replace(/^%/, "") + ".json") : "";
  let lastSubagentMessage = "";
  let subagentMessagePoll: ReturnType<typeof setInterval> | undefined;
  const runningSubagents = new Set<string>();
  const stopSubagentMessagePoll = () => {{
    if (!subagentMessagePoll) return;
    clearInterval(subagentMessagePoll);
    subagentMessagePoll = undefined;
  }};
  // Only polled while a subagent is running: a settled run is reopened as its
  // own Pi terminal, so there is nothing to hand it through this slot.
  const ensureSubagentMessagePoll = () => {{
    if (subagentMessagePoll || !SUBAGENT_MESSAGE_FILE) return;
    subagentMessagePoll = setInterval(() => {{
      let raw: string;
      try {{ raw = readFileSync(SUBAGENT_MESSAGE_FILE, "utf8"); }} catch {{ return; }}
      if (raw === lastSubagentMessage) return;
      lastSubagentMessage = raw;
      try {{ rmSync(SUBAGENT_MESSAGE_FILE, {{ force: true }}); }} catch {{}}
      let command: any;
      try {{ command = JSON.parse(raw); }} catch {{ return; }}
      const agentId = typeof command?.agentId === "string" ? command.agentId : "";
      const message = typeof command?.message === "string" ? command.message : "";
      if (!agentId || !message) return;
      try {{
        pi.events?.emit?.("subagents:rpc:steer", {{ requestId: "tty7-" + Date.now(), agentId, message }});
      }} catch {{}}
    }}, 400);
    subagentMessagePoll.unref?.();
  }};
  const stopSubagentStart = pi.events?.on?.("subagents:started", (data: any) => {{
    if (typeof data?.id !== "string" || !data.id) return;
    runningSubagents.add(data.id);
    ensureSubagentMessagePoll();
  }});
  const settleSubagent = (data: any) => {{
    runningSubagents.delete(data?.id);
    if (!runningSubagents.size) stopSubagentMessagePoll();
  }};
  const stopSubagentDone = pi.events?.on?.("subagents:completed", settleSubagent);
  const stopSubagentFailed = pi.events?.on?.("subagents:failed", settleSubagent);
  let stopEffort: (() => void) | undefined;
  let stopModel: (() => void) | undefined;
  // Both managed and standalone Pi persist session names through the SDK;
  // this is independent of model/effort control routing. Never overwrite a
  // user-provided name or store prompt text.
  const safeNativeTitle = (title: unknown): title is string =>
    typeof title === "string" && !!title.trim() && [...title].length <= 15
    && !/[\x00-\x1f\x7f-\x9f]/u.test(title)
    && ![...title].some(ch => [0x2028, 0x2029].includes(ch.codePointAt(0)!));
  const syncNativeTitle = (ctx: SessionCtx) => {{
    if ("{slug}" !== "pi" || typeof pi.getSessionName !== "function") return;
    try {{
      const title = pi.getSessionName();
      // Long manual names are preserved, never truncated into a task title.
      if (safeNativeTitle(title)) emit("task-title", ctx, {{ message: title }});
    }} catch {{ /* A session-name lookup must not interfere with startup. */ }}
  }};
  let titleTimer: ReturnType<typeof setInterval> | undefined;
  const stopNativeTitle = () => {{
    if (titleTimer !== undefined) clearInterval(titleTimer);
    titleTimer = undefined;
  }};
  const watchNativeTitle = (ctx: SessionCtx) => {{
    stopNativeTitle();
    if ("{slug}" !== "pi"
        || typeof pi.getSessionName !== "function" || typeof pi.setSessionName !== "function") return;
    try {{
      const id = ctx?.sessionManager?.getSessionId?.();
      if (!id) return;
      const hash = createHash("sha256").update("{slug}\0" + id).digest("hex");
      const file = join(__DIR, "session-titles", hash + ".json");
      const deadline = Date.now() + 60000;
      const apply = () => {{
        if (Date.now() >= deadline || !hostBridgeAllowed()) {{
          stopNativeTitle(); return true;
        }}
        try {{
          if (ctx?.sessionManager?.getSessionId?.() !== id || pi.getSessionName()) {{
            stopNativeTitle(); return true;
          }}
          if (statSync(file).size > 4096) return false;
          const record = JSON.parse(readFileSync(file, "utf8"));
          const title = record?.title;
          if (record?.agent !== "{slug}" || record?.session_id !== id
              || !safeNativeTitle(title)) return false;
          pi.setSessionName(title);
          stopNativeTitle(); return true;
        }} catch {{ return false; }}
      }};
      if (!apply()) titleTimer = setInterval(apply, 250);
    }} catch {{ /* Native title write-through must not interfere with input. */ }}
  }};
  // Workflow titles from Emma take precedence over daemon prompt summaries.
  const syncTitle = (ctx: any) => {{
    // Before session start there is no session to pin a title to.
    if (!ctx) return;
    const request: any = {{ cwd: ctx?.cwd, piSessionId: ctx?.sessionManager?.getSessionId?.() }};
    try {{ pi.events?.emit?.("emma:status.v1", request); }} catch {{}}
    const title = request.result?.title;
    if (typeof title === "string" && title) emit("task-title", ctx, {{ message: title }});
  }};
  const stopTitle = pi.events?.on?.("emma:workflow_changed.v1", () => syncTitle(sessionCtx));
  // Emma's questionnaire is an overlay, and Pi cannot report one as blocked:
  // `ui.custom`'s `blocked` applies to inline dialogs only. Emma now emits a
  // synchronous presentation request with a first-wins `claim()` callback. This
  // bridge claims every well-formed ask it can render (plain single/multi/input,
  // multi-question questionnaires, and the three stage gates). If this bridge is
  // not subscribed, or another listener claims first, no request file is written
  // and Emma's own terminal questionnaire keeps the prompt.
  //
  // The full prompt is written to a private per-pane/per-request file. The
  // bounded OSC/status path only carries `TTY7_GATE_V1|<pane>|<request>`; the
  // card reads the file when it opens. A click writes one per-pane answer slot;
  // this bridge polls that slot, emits `emma:ask-user:answer`, and removes the
  // slot only after `emma:ask-user:answer-result` acknowledges it. Rejections
  // and a missing ack fall back to a cancel, so a closed/disconnected card can
  // never leave the questionnaire waiting forever.
  const GATE_LABEL = /^(?:⚡|🏁|⏸) (?:Continue|Fix|Stash|Finish)$/;
  const GATE_LEASE_MS = 30000;
  const GATE_PANE = PANE.replace(/^%/, "");
  const GATE_ANSWER_FILE = GATE_PANE ? join(__DIR, "gate-answer-" + GATE_PANE + ".json") : "";
  type PendingGate = {{ toolCallId: string; requestId: string; file: string; sent?: string; timer?: ReturnType<typeof setTimeout> }};
  const gatePending = new Map<string, PendingGate>();
  let gatePoll: ReturnType<typeof setInterval> | undefined;
  const removeGateFile = (path: string) => {{ try {{ rmSync(path, {{ force: true }}); }} catch {{}} }};
  const finishGate = (pending: PendingGate) => {{
    if (pending.timer) clearTimeout(pending.timer);
    gatePending.delete(pending.requestId);
    removeGateFile(join(__DIR, "ask-answer-" + pending.requestId + ".txt"));
    removeGateFile(join(__DIR, "ask-claim-" + pending.requestId + ".txt"));
    removeGateFile(GATE_ANSWER_FILE);
    removeGateFile(pending.file);
    try {{ process.stdout.write("\x1b]7501;state=clear:id=ask-" + pending.requestId + "\x1b\\"); }} catch {{}}
    // A claimed gate never reaches the generic `emma:user-input` wait, so it
    // never produced the `tool-complete` that would end the amber hook wait.
    // Report it here, named with the same tool call, so the pane can release
    // the wait on answer, cancel, stale lease, ack failure or shutdown alike.
    if (sessionCtx && pending.toolCallId) {{
      emit("tool-complete", sessionCtx, {{ tool_call_id: pending.toolCallId }});
    }}
    if (!gatePending.size && gatePoll) {{ clearInterval(gatePoll); gatePoll = undefined; }}
  }};
  const gateAction = (label: string): string =>
    /Stash/.test(label) ? "stash" : /Fix/.test(label) ? "fix" : /Finish/.test(label) ? "finish" : "continue";
  const pollGateAnswer = () => {{
    if (!GATE_PANE || !gatePending.size) {{ if (GATE_PANE) removeGateFile(GATE_ANSWER_FILE); return; }}
    // The card refreshes the request file's mtime while it is on screen. A hard
    // tty7 exit therefore leaves a stale lease, and the gate must not hang even
    // when no answer slot was ever written.
    for (const pending of [...gatePending.values()]) {{
      let stale = false;
      try {{ stale = Date.now() - statSync(pending.file).mtimeMs > GATE_LEASE_MS; }} catch {{ stale = true; }}
      if (!stale) continue;
      try {{ pi.events?.emit?.("emma:ask-user:answer", {{ toolCallId: pending.toolCallId, requestId: pending.requestId, cancel: true }}); }} catch {{}}
      finishGate(pending);
    }}
    if (!gatePending.size) return;
    let raw = "";
    let command: any;
    let answerFile = "";
    for (const item of gatePending.values()) {{
      const candidate = join(__DIR, "ask-answer-" + item.requestId + ".txt");
      try {{
        raw = readFileSync(candidate, "utf8");
        const fields = Object.fromEntries(raw.split(":").map(pair => {{ const at = pair.indexOf("="); return [pair.slice(0, at), pair.slice(at + 1)]; }}));
        const decode = (value: string) => Buffer.from(value || "", "base64").toString("utf8");
        if (fields.v !== "1") {{ removeGateFile(candidate); continue; }}
        command = {{ paneId: fields.pane, requestId: fields.req, toolCallId: decode(fields.tool), cancel: fields.cancel === "1", answers: fields.cancel === "1" ? undefined : JSON.parse(decode(fields.ans)) }};
        answerFile = candidate;
        break;
      }} catch {{ removeGateFile(candidate); continue; }}
    }}
    if (!command) return;
    // One read consumes the answer: a malformed or forged one must not be
    // re-read every poll until the ask times out.
    removeGateFile(answerFile);
    const pending = [...gatePending.values()].find(item => item.requestId === command?.requestId);
    if (!pending || command?.paneId !== GATE_PANE || command?.toolCallId !== pending.toolCallId) {{
      return;
    }}
    if (pending.sent === raw) return;
    pending.sent = raw;
    const answer: any = {{ toolCallId: pending.toolCallId, requestId: pending.requestId }};
    if (command.cancel === true) answer.cancel = true;
    else if (Array.isArray(command.answers)) answer.answers = command.answers;
    else {{ removeGateFile(GATE_ANSWER_FILE); return; }}
    try {{ pi.events?.emit?.("emma:ask-user:answer", answer); }} catch {{}}
    if (pending.timer) clearTimeout(pending.timer);
    // If Emma never acknowledges, decline the same request so the gate cannot
    // hold the turn forever. First-answer-wins makes the late duplicate harmless.
    pending.timer = setTimeout(() => {{
      const still = gatePending.get(pending.requestId);
      if (!still) return;
      try {{ pi.events?.emit?.("emma:ask-user:answer", {{ toolCallId: still.toolCallId, requestId: still.requestId, cancel: true }}); }} catch {{}}
      finishGate(still);
    }}, 10000);
  }};
  const ensureGatePoller = () => {{
    if (gatePoll || !GATE_PANE) return;
    gatePoll = setInterval(pollGateAnswer, 250);
  }};
  const stopGateResult = pi.events?.on?.("emma:ask-user:answer-result", (result: any) => {{
    const requestId = typeof result?.requestId === "string" ? result.requestId : "";
    const pending = requestId ? gatePending.get(requestId) : undefined;
    if (!pending) return;
    if (result?.ok === true || result?.code === "not_found" || result?.code === "invalid_answer" || result?.code === "invalid_payload") {{
      finishGate(pending);
    }}
  }});
  const stopAskPrompt = pi.events?.on?.("emma:ask-user:prompt", (payload: any) => {{
    if (!hostBridgeAllowed() || !GATE_PANE) return;
    if (typeof payload?.claim !== "function") return;
    const questions = Array.isArray(payload?.questions) ? payload.questions : [];
    // A single text-only question is answerable by the input row; multi-question
    // asks need options on every step because that view intentionally has no input.
    if (!questions.length || !questions.every((q: any) => Array.isArray(q?.options))) return;
    if (questions.length > 1 && !questions.every((q: any) => q.options.length > 0)) return;
    const toolCallId = typeof payload.toolCallId === "string" ? payload.toolCallId : "";
    if (!toolCallId) return;
    const first = questions[0];
    const firstOptions = first.options;
    const gateLabels = firstOptions.map((option: any) => String(option?.label ?? ""));
    const isGate = questions.length === 1 && !first?.multiSelect
      && gateLabels.length > 0 && gateLabels.every((label: string) => GATE_LABEL.test(label));
    const kind = isGate ? "gate" : "ask";
    const header = (q: any) => (typeof q?.header === "string" && q.header.trim())
      || (typeof q?.title === "string" && q.title.trim())
      || String(q?.question ?? "").slice(0, 24)
      || "Emma · Ask";
    const title = isGate ? "Emma · Next step"
      : questions.length === 1 ? header(first)
      : questions.map(header).join(" / ").slice(0, 48);
    const stage = isGate
      ? (gateLabels.some((label: string) => label.includes("Fix")) ? "Hunt Align"
        : gateLabels.some((label: string) => label.includes("Finish")) ? "Build Gate" : "Shape Align")
      : "Ask";
    const mappedQuestions = questions.map((q: any, questionIndex: number) => ({{
      index: questionIndex,
      header: String(q?.header ?? ""),
      title: String(q?.title ?? ""),
      question: String(q?.question ?? ""),
      preview: String(q?.preview ?? ""),
      multiSelect: q?.multiSelect === true,
      options: q.options.map((option: any, index: number) => ({{
        index,
        label: String(option?.label ?? ""),
        description: String(option?.description ?? ""),
        preview: String(option?.preview ?? ""),
      }})),
    }}));
    const requestId = randomUUID().replace(/-/g, "").slice(0, 16);
    const file = join(__DIR, "ask-request-" + requestId + ".txt");
    const request = {{
      paneId: GATE_PANE,
      requestId,
      toolCallId,
      kind,
      stage,
      title,
      question: String(first.question ?? ""),
      preview: String(first.preview ?? ""),
      options: firstOptions.map((option: any, index: number) => ({{
        index,
        label: String(option?.label ?? ""),
        action: gateAction(String(option?.label ?? "")),
        description: String(option?.description ?? ""),
        preview: String(option?.preview ?? ""),
      }})),
      questions: mappedQuestions,
    }};
    try {{
      const temp = file + ".tmp";
      const encode = (value: string) => Buffer.from(value, "utf8").toString("base64");
      const body = "v=1:pane=" + GATE_PANE + ":req=" + requestId + ":tool=" + encode(toolCallId) + ":q=" + encode(title) + ":opts=" + encode(JSON.stringify(mappedQuestions)) + ":view=" + encode(JSON.stringify(request)) + ":expires=" + (Date.now() + 1800000); // 30 min: a gate has no hard timeout, but a killed Pi must not pin the card forever.
      writeFileSync(temp, body, {{ mode: 0o600 }});
      renameSync(temp, file);
    }} catch {{ return; }}
    const won = payload.claim(true);
    if (won === false) {{ removeGateFile(file); return; }} // another listener held it first
    const pending = {{ toolCallId, requestId, file }};
    gatePending.set(requestId, pending);
    ensureGatePoller();
    try {{
      emit("question-asked", sessionCtx, {{ message: "TTY7_ASK_V1|" + GATE_PANE + "|" + requestId, tool_call_id: toolCallId }});
      process.stdout.write("\x1b]7501;state=blocked:kind=question:app=pi:id=ask-" + requestId + "\x1b\\");
    }} catch {{
      // No pane heard about this gate, so no card can ever answer it. Decline it
      // now instead of leaving Emma to wait out the lease.
      try {{ pi.events?.emit?.("emma:ask-user:answer", {{ toolCallId, requestId, cancel: true }}); }} catch {{}}
      finishGate(pending);
    }}
  }});
  const stopAsk = pi.events?.on?.("emma:user-input", (event: any) => {{
    if (!hostBridgeAllowed()) return;
    const waiting = event?.waiting === true;
    // The structured ask already drew the card; the generic "waiting for
    // input" message would clobber its body. `gatePending` is per request, so
    // two gates open at once do not clear each other's flag.
    if (waiting && gatePending.size) return;
    const message = typeof event?.message === "string" && event.message ? event.message : undefined;
    emit(waiting ? "question-asked" : "tool-complete", sessionCtx, message ? {{ message }} : {{}});
  }});
  // A UI prompt may interrupt either a live turn or an idle session.
  let turn = "session-start";
  // The prompt that opened the current UI dialog, so its close can end the
  // same wait. Mirrors the PreToolUse/PostToolUse pairing Claude gets for free.
  let uiPromptToolCall = "";
  let uiPromptSeq = 0;
  pi.on("input", (event: InputEvent, ctx) => {{
    // SDK sources are interactive, rpc, or extension. Extension-injected
    // follow-ups are not a new user task to summarize, and slash commands
    // (/new, /model, …) are UI actions, not task text: /new used to reach the
    // title generator and name the fresh session after the command itself.
    if (event.source !== "extension") {{
      const command = event.text.trimStart().startsWith("/");
      emit((turn = "prompt-submit"), ctx, command ? {{}} : {{ prompt: event.text }});
      if (!command) watchNativeTitle(ctx);
    }}
    return {{ action: "continue" }};
  }});
  pi.on("agent_start", (_event, ctx) => emit((turn = "prompt-submit"), ctx));
  pi.on("agent_end", (event: any, ctx) => {{
    const last = event?.messages?.at?.(-1);
    const failed = last?.role === "assistant" && last?.stopReason === "error";
    turn = failed ? "stop-failure" : "stop";
    emit(turn, ctx, failed ? {{ message: String(last?.errorMessage ?? "") }} : {{}});
  }});
  pi.on("session_shutdown", (_event, ctx) => {{
    stopNativeTitle();
    // The UI wrapper owns in-flight promises: restore it before any guard can
    // return, or a taken-over host bus leaves asks waiting forever.
    disposeAskUi?.(); disposeAskUi = undefined;
    if (!hostBridgeAllowed()) return;
    stopEffort?.(); stopModel?.(); sessionCtx = undefined;
    if (gatePoll) clearInterval(gatePoll);
    gatePoll = undefined;
    for (const pending of gatePending.values()) {{
      if (pending.timer) clearTimeout(pending.timer);
      try {{ pi.events?.emit?.("emma:ask-user:answer", {{ toolCallId: pending.toolCallId, requestId: pending.requestId, cancel: true }}); }} catch {{}}
      removeGateFile(pending.file);
    }}
    gatePending.clear();
    removeGateFile(GATE_ANSWER_FILE);
    stopGateResult?.();
    observations.dispose(); sender.dispose(); stopReady?.(); stopTitle?.(); stopAsk?.(); stopAskPrompt?.();
    stopSubagentStart?.(); stopSubagentDone?.(); stopSubagentFailed?.(); stopSubagentMessagePoll(); runningSubagents.clear();
    if ((globalThis as any)[Symbol.for("tty7:host-event-bus")] === pi.events) {{
      delete (globalThis as any)[Symbol.for("tty7:host-event-bus")];
    }}
    emit("session-end", ctx);
  }});
  try {{
    pi.on("session_start", (_event, ctx: any) => {{
      if (!hostBridgeAllowed()) return;
      const nextSession = ctx?.sessionManager?.getSessionId?.();
      if (observedSession && observedSession !== nextSession) observations.stop();
      observedSession = nextSession;
      bindObservations();
      sessionCtx = ctx;
      disposeAskUi?.();
      disposeAskUi = installAskUiBridge(ctx.ui, {{ directory: __DIR, pane: PANE.replace(/^%/, ""), emit: (event: string, details: any) => {{
        emit(event, ctx, details);
        const id = details?.message?.startsWith("TTY7_ASK_V1|") ? details.message.split("|")[2] : details?.tool_call_id;
        if (/^[a-f0-9]{{16}}$/.test(id || "")) {{
          const report = event === "tool-complete" ? "state=clear" : "state=blocked:kind=" + (event === "permission-request" ? "permission" : "question");
          process.stdout.write("\\x1b]7501;" + report + ":id=ask-" + id + ":app=pi\\x1b\\\\");
        }}
      }} }});
      watchNativeTitle(ctx);
      stopEffort?.(); stopModel?.();
      stopEffort = {legacy_watchers} ? watchEffort(pi) : undefined;
      stopModel = {legacy_watchers} ? watchModel(pi) : undefined;
      emit("session-start", ctx);
      // Restore a safe native manual name before any new input can request a
      // daemon summary. Workflow titles synchronized below still take priority.
      syncNativeTitle(ctx);
      const model = ctx?.model;
      const id = String(model?.id ?? "").trim();
      if (id) modelCurrent = id;
      emit("state-changed", ctx, {{
        model: id,
        provider: String(model?.provider ?? "").trim(),
        thinking_level: String(ctx?.thinkingLevel ?? pi.getThinkingLevel?.()).trim().toLowerCase(),
      }});
      syncTitle(ctx);
    }});
  }} catch {{}}
  // Preserve the interrupted turn; closing /model while idle must not
  // leave the sidebar claiming an agent is still working.
  try {{
    pi.on("ui_prompt_start", (event, ctx) => {{
      uiPromptToolCall = "ui-prompt:" + (++uiPromptSeq);
      emit(event.kind === "confirm" ? "permission-request" : "question-asked", ctx, {{ tool_call_id: uiPromptToolCall }});
    }});
  }} catch {{}}
  try {{
    pi.on("ui_prompt_end", (_event, ctx) => {{
      // End the amber wait this dialog opened, then restore the turn status.
      // Both are needed: the completion releases the wait, `turn` keeps the
      // pre-prompt boundary (closing /model while idle must not read working).
      if (uiPromptToolCall) emit("tool-complete", ctx, {{ tool_call_id: uiPromptToolCall }});
      uiPromptToolCall = "";
      emit(turn, ctx);
    }});
  }} catch {{}}
  try {{
    pi.on("thinking_level_select", (event: any, ctx) => {{
      const level = String(event?.level ?? "").trim().toLowerCase();
      if (level) {{
        effortCurrent = level;
        emit("state-changed", ctx, {{ thinking_level: level }});
      }}
    }});
  }} catch {{}}
  try {{
    (pi as any).on("model_select", (event: any, ctx: SessionCtx) => {{
      const model = event?.model;
      const id = String(model?.id ?? "").trim();
      if (id) modelCurrent = id;
      emit("state-changed", ctx, {{
        model: id,
        provider: String(model?.provider ?? "").trim(),
      }});
    }});
  }} catch {{}}
}}
"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::cli_agent::TITLE_PROMPT_MAX_BYTES;

    /// The exhaustive match keeps every detected agent mapped; this keeps the
    /// other direction honest, so a hooked agent cannot become unreachable
    /// from detection and silently stop being diagnosed.
    #[test]
    fn every_hooked_agent_is_reachable_from_detection() {
        for hooked in HookAgent::ALL {
            assert!(
                CLIAgent::ALL
                    .into_iter()
                    .any(|detected| HookAgent::of_detected(detected) == Some(hooked)),
                "{hooked:?} has hooks but no detected agent maps to it"
            );
        }
    }

    #[test]
    fn every_tty7_daemon_host_takes_the_console_fast_path() {
        for name in ["tty7-app.exe", "tty7-server.exe", "tty7.exe"] {
            assert!(is_tty7_host_exe(name), "{name} hosts tty7 shells");
        }
        for name in ["explorer.exe", "cmd.exe", "tty7", "tty7-app", "wt.exe"] {
            assert!(!is_tty7_host_exe(name), "{name} is not a tty7 host process");
        }
    }

    /// A Chinese Windows console decodes `WriteFile` bytes through code page
    /// 936, which is what wrote `鎻愪氦浠诲姟` into a session-title sidecar instead
    /// of `提交任务`. The payload must reach the console as UTF-16 so no code
    /// page is involved, and invalid UTF-8 must not be sent at all.
    #[test]
    fn console_text_carries_non_ascii_without_a_code_page() {
        let utf16 = |text: &str| Some(text.encode_utf16().collect::<Vec<u16>>());
        assert_eq!(console_text("提交任务".as_bytes()), utf16("提交任务"));
        for text in [
            "记忆插件机制对比",
            "\u{1b}]777;notify;tty7;{\"message\":\"对齐确认\"}\u{7}",
            "",
        ] {
            assert_eq!(console_text(text.as_bytes()), utf16(text), "{text:?}");
        }
        assert_eq!(console_text(&[0xff, 0xfe]), None);
    }

    #[test]
    fn hook_sequence_round_trips_through_the_daemon_parser() {
        use crate::core::cli_agent::{AgentEventKind, CLIAgent, parse_agent_event};

        let seq = build_hook_sequence(
            "claude",
            "notification",
            r#"{"session_id":"abc-123","message":"Claude needs your permission","cwd":"/w"}"#,
        );
        let payload = &seq[2..seq.len() - 1];
        let ev = parse_agent_event(payload).expect("daemon parses the emitted event");
        assert_eq!(ev.agent, Some(CLIAgent::Claude));
        assert_eq!(ev.kind, AgentEventKind::Notification);
        assert_eq!(ev.session_id.as_deref(), Some("abc-123"));
        assert!(ev.message.as_deref().unwrap().contains("permission"));
        assert_eq!(ev.cwd.as_deref(), Some(std::path::Path::new("/w")));

        let seq = build_hook_sequence("claude", "stop", "not json at all");
        let ev = parse_agent_event(&seq[2..seq.len() - 1]).expect("bare event still parses");
        assert_eq!(ev.kind, AgentEventKind::Stop);
        assert_eq!(ev.session_id, None);

        let seq = build_hook_sequence(
            "grok",
            "session-start",
            r#"{"hookEventName":"session_start","sessionId":"g-42","cwd":"/w"}"#,
        );
        let ev = parse_agent_event(&seq[2..seq.len() - 1]).expect("daemon parses the grok event");
        assert_eq!(ev.agent, Some(CLIAgent::Grok));
        assert_eq!(ev.session_id.as_deref(), Some("g-42"));
        assert_eq!(ev.cwd.as_deref(), Some(std::path::Path::new("/w")));
    }

    /// Parses a built sequence back the way the terminal's scanner does.
    fn round_trip(
        agent: &str,
        event: &str,
        stdin_json: &str,
    ) -> crate::core::cli_agent::AgentEvent {
        let seq = build_hook_sequence(agent, event, stdin_json);
        crate::core::cli_agent::parse_agent_event(&seq[2..seq.len() - 1]).expect("parses")
    }

    #[test]
    fn claude_question_rides_back_as_the_waits_label() {
        let ev = round_trip(
            "claude",
            "question-asked",
            r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database should this use?\n  and why","options":[]}]}}"#,
        );
        assert_eq!(ev.agent, Some(crate::core::cli_agent::CLIAgent::Claude));
        assert_eq!(
            ev.kind,
            crate::core::cli_agent::AgentEventKind::QuestionAsked
        );
        assert_eq!(
            ev.message.as_deref(),
            Some("Which database should this use?")
        );

        // Nothing to name: the hook still reports the wait.
        let ev = round_trip("claude", "question-asked", "{}");
        assert_eq!(ev.message, None);
        assert_eq!(
            ev.kind,
            crate::core::cli_agent::AgentEventKind::QuestionAsked
        );
    }

    #[test]
    fn claude_ask_input_maps_to_v1_questions() {
        let input = serde_json::json!({
            "questions": [{
                "question": "Which database?",
                "header": "DB",
                "multiSelect": false,
                "options": [
                    {"label": "Postgres", "description": "relational"},
                    {"label": "SQLite"}
                ]
            }]
        });
        let questions = claude_questions(&input);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].index, 0);
        assert_eq!(questions[0].header, "DB");
        assert_eq!(questions[0].question, "Which database?");
        assert!(!questions[0].multi_select);
        assert_eq!(questions[0].options[0].label, "Postgres");
        assert_eq!(questions[0].options[0].description, "relational");
        assert_eq!(questions[0].options[1].label, "SQLite");
    }

    #[test]
    fn claude_answers_key_by_question_text_and_join_multi_select() {
        use crate::core::ask_protocol::{AskAnswer, AskRequest};
        use crate::core::managed_pi::{AskAnswerEntry, EmmaAskOption, EmmaAskQuestion};
        let request = AskRequest {
            pane_id: "42".into(),
            request_id: "abc".into(),
            tool_call_id: "t".into(),
            title: "DB".into(),
            presentation: None,
            permission: None,
            expires_at: None,
            questions: vec![EmmaAskQuestion {
                index: 0,
                question: "Which databases?".into(),
                multi_select: true,
                options: vec![
                    EmmaAskOption {
                        index: 0,
                        label: "Postgres".into(),
                        description: String::new(),
                        preview: String::new(),
                    },
                    EmmaAskOption {
                        index: 1,
                        label: "SQLite".into(),
                        description: String::new(),
                        preview: String::new(),
                    },
                ],
                ..Default::default()
            }],
        };
        let answer = AskAnswer {
            pane_id: "42".into(),
            request_id: "abc".into(),
            tool_call_id: "t".into(),
            cancel: false,
            answers: vec![AskAnswerEntry {
                question_index: 0,
                option_indexes: vec![0, 1],
                text: None,
                notes: None,
            }],
            global_note: None,
        };
        let answers = claude_answers(&request, &answer).unwrap();
        assert_eq!(answers["Which databases?"], "Postgres, SQLite");
    }

    #[test]
    fn duplicate_claude_questions_are_rejected_before_completion_is_emitted() {
        use crate::core::ask_protocol::{AskAnswer, AskRequest};
        use crate::core::managed_pi::{AskAnswerEntry, EmmaAskQuestion};
        let question = EmmaAskQuestion {
            index: 0,
            question: "Choose".into(),
            options: vec![],
            ..Default::default()
        };
        let request = AskRequest {
            pane_id: "42".into(),
            request_id: "abc".into(),
            tool_call_id: "t".into(),
            title: "Choose".into(),
            questions: vec![
                question.clone(),
                EmmaAskQuestion {
                    index: 1,
                    ..question
                },
            ],
            ..Default::default()
        };
        let answer = AskAnswer {
            pane_id: "42".into(),
            request_id: "abc".into(),
            tool_call_id: "t".into(),
            answers: vec![
                AskAnswerEntry {
                    question_index: 0,
                    option_indexes: vec![],
                    text: Some("a".into()),
                    notes: None,
                },
                AskAnswerEntry {
                    question_index: 1,
                    option_indexes: vec![],
                    text: Some("b".into()),
                    notes: None,
                },
            ],
            ..Default::default()
        };
        assert!(claude_answers(&request, &answer).is_none());
    }

    #[test]
    fn a_submitted_prompt_rides_back_as_the_turns_label() {
        let ev = round_trip(
            "claude",
            "prompt-submit",
            r#"{"prompt":"restore the outline","session_id":"s-1"}"#,
        );
        assert_eq!(ev.prompt.as_deref(), Some("restore the outline"));
        assert_eq!(
            ev.message, None,
            "a prompt is not a message; the turn starts with nothing said back"
        );
    }

    #[test]
    fn title_prompt_keeps_multiline_text_without_controls_only_on_submit() {
        let input = serde_json::json!({"prompt": "first\n\tsecond\r\u{1b}\u{7}\u{85}last", "session_id": "pi-session"}).to_string();
        let ev = round_trip("pi", "prompt-submit", &input);
        assert_eq!(ev.prompt.as_deref(), Some("first"));
        assert_eq!(ev.title_prompt.as_deref(), Some("first\n\tsecondlast"));
        assert_eq!(ev.session_id.as_deref(), Some("pi-session"));
        assert_eq!(round_trip("pi", "stop", &input).title_prompt, None);
        assert_eq!(round_trip("pi", "prompt-submit", "{}").title_prompt, None);
    }

    #[test]
    fn title_prompt_obeys_utf8_and_serialized_osc_budgets() {
        for prompt in ["界🙂".repeat(2000), "\"\\\n\t".repeat(4000)] {
            for message in [String::new(), "\\".repeat(3500), "x".repeat(16000)] {
                let seq = build_hook_sequence(
                    "pi",
                    "prompt-submit",
                    &serde_json::json!({
                        "prompt": prompt, "message": message, "session_id": "session"
                    })
                    .to_string(),
                );
                assert!(seq.len() <= MAX_HOOK_OSC_BYTES, "{} bytes", seq.len());
                let ev = crate::core::cli_agent::parse_agent_event(&seq[2..seq.len() - 1]).unwrap();
                if let Some(text) = ev.title_prompt {
                    assert!(text.len() <= TITLE_PROMPT_MAX_BYTES);
                    assert!(prompt.starts_with(&text));
                }
                assert_eq!(ev.prompt, prompt_label(&prompt));
            }
        }
    }

    #[test]
    fn hook_budget_never_truncates_session_identity() {
        let id = "s".repeat(7500);
        let prompt = "\"\\".repeat(4000);
        let seq = build_hook_sequence("pi", "prompt-submit", &serde_json::json!({
            "prompt": prompt, "session_id": id, "cwd": "/workspace", "message": "x".repeat(16000)
        }).to_string());
        assert!(seq.len() <= MAX_HOOK_OSC_BYTES);
        let ev = crate::core::cli_agent::parse_agent_event(&seq[2..seq.len() - 1]).unwrap();
        assert_eq!(ev.session_id.as_deref(), Some(id.as_str()));
        assert_eq!(ev.cwd.as_deref(), Some(Path::new("/workspace")));
        assert_eq!(
            ev.message, None,
            "oversized optional details can be dropped"
        );
        assert!(
            ev.title_prompt
                .as_ref()
                .is_none_or(|text| text.len() < TITLE_PROMPT_MAX_BYTES)
        );
        let oversized = build_hook_sequence("pi", "prompt-submit", &serde_json::json!({
            "session_id": "s".repeat(MAX_HOOK_OSC_BYTES), "cwd": "/workspace", "prompt": "keep identity"
        }).to_string());
        assert!(
            oversized.is_empty(),
            "refuse an identity that cannot fit rather than changing it"
        );
    }

    #[test]
    fn a_prompt_is_cut_to_its_first_line() {
        let ev = round_trip(
            "claude",
            "prompt-submit",
            r#"{"prompt":"\n\n  what did we decide  \nand then some more\nand more"}"#,
        );
        assert_eq!(
            ev.prompt.as_deref(),
            Some("what did we decide"),
            "later lines wrapped when they were drawn and would only fail the search"
        );
    }

    #[test]
    fn a_pasted_file_cannot_cost_the_whole_event() {
        let prompt = "x".repeat(64 * 1024);
        let ev = round_trip(
            "claude",
            "prompt-submit",
            &serde_json::json!({ "prompt": prompt }).to_string(),
        );
        assert_eq!(
            ev.prompt.map(|p| p.chars().count()),
            Some(PROMPT_LABEL_MAX),
            "the tokenizer abandons an oversized payload rather than truncating it"
        );
    }

    #[test]
    fn a_prompt_of_wide_characters_is_cut_on_a_character_boundary() {
        let prompt = "把大纲恢复一下".repeat(100);
        let ev = round_trip(
            "claude",
            "prompt-submit",
            &serde_json::json!({ "prompt": prompt }).to_string(),
        );
        assert_eq!(ev.prompt.map(|p| p.chars().count()), Some(PROMPT_LABEL_MAX));
    }

    #[test]
    fn an_agent_that_reports_no_prompt_carries_none() {
        assert_eq!(round_trip("codex", "stop", "{}").prompt, None);
        assert_eq!(
            round_trip("claude", "prompt-submit", r#"{"prompt":"   "}"#).prompt,
            None,
            "whitespace is not a label"
        );
    }

    #[test]
    fn grok_run_hooks_are_relabeled_to_grok() {
        assert_eq!(effective_agent("claude", true), "grok");
        assert_eq!(effective_agent("grok", true), "grok");
        assert_eq!(effective_agent("claude", false), "claude");
        assert_eq!(effective_agent("grok", false), "grok");
    }

    #[test]
    fn every_installed_event_parses_as_a_sentinel_kind() {
        use crate::core::cli_agent::parse_agent_event;

        let mut events: Vec<&str> = CLAUDE_HOOK_EVENTS
            .iter()
            .chain(CODEX_HOOK_EVENTS)
            .chain(TRAE_CODE_HOOK_EVENTS)
            .chain(GEMINI_HOOK_EVENTS)
            .chain(DROID_HOOK_EVENTS)
            .chain(QODER_HOOK_EVENTS)
            .chain(QWEN_HOOK_EVENTS)
            .chain(GOOSE_HOOK_EVENTS)
            .chain(KIMI_HOOK_EVENTS)
            .chain(CRUSH_HOOK_EVENTS)
            .chain(CODEBUDDY_HOOK_EVENTS)
            .chain(CURSOR_HOOK_EVENTS)
            .map(|(_, e)| *e)
            .chain(GROK_HOOK_EVENTS.iter().map(|(_, e, _)| *e))
            .filter(|event| *event != "ask-block")
            .collect();
        events.extend([
            "prompt-submit",
            "permission-request",
            "stop",
            "session-end",
            "session-start",
        ]);
        for event in events {
            let seq = build_hook_sequence("codex", event, "{}");
            let ev = parse_agent_event(&seq[2..seq.len() - 1])
                .unwrap_or_else(|| panic!("event {event:?} must parse"));
            let kind_json = serde_json::to_value(ev.kind).unwrap();
            assert_eq!(kind_json, serde_json::Value::String(event.to_string()));
        }
    }

    #[test]
    fn the_new_hook_agents_target_the_paths_their_clis_read() {
        let host = FakeRemote::shared();
        let t = HookTarget::remote(&*host, PathBuf::from("/home/me"));

        for (agent, want) in [
            (HookAgent::Gemini, "/home/me/.gemini/settings.json"),
            (HookAgent::Droid, "/home/me/.factory/settings.json"),
            (HookAgent::Qwen, "/home/me/.qwen/settings.json"),
            (HookAgent::TraeCode, "/home/me/.trae/cli/hooks.json"),
            (
                HookAgent::Goose,
                "/home/me/.agents/plugins/tty7/hooks/hooks.json",
            ),
            (HookAgent::Kimi, "/home/me/.kimi-code/config.toml"),
            (HookAgent::QoderCLI, "/home/me/.qoder/settings.json"),
            (HookAgent::Crush, "/home/me/.config/crush/crush.json"),
            (HookAgent::CodeBuddy, "/home/me/.codebuddy/settings.json"),
            (HookAgent::Cursor, "/home/me/.cursor/hooks.json"),
            (
                HookAgent::PrimeAgent,
                "/home/me/.prime/agent/extensions/tty7/index.ts",
            ),
        ] {
            assert_eq!(
                agent.target_path(&t),
                PathBuf::from(want),
                "{} writes somewhere its CLI does not read",
                agent.slug()
            );
        }

        let dir = std::env::temp_dir().join(format!("tty7-new-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let real = HookTarget::remote(&*host, dir.clone());

        for agent in [
            HookAgent::Gemini,
            HookAgent::Droid,
            HookAgent::Qwen,
            HookAgent::Goose,
            HookAgent::Kimi,
            HookAgent::QoderCLI,
            HookAgent::Crush,
            HookAgent::CodeBuddy,
            HookAgent::Cursor,
        ] {
            assert_eq!(hooks_state(&real, agent), HooksState::NotInstalled);
            install_hooks(&real, agent).unwrap_or_else(|e| panic!("{}: {e}", agent.slug()));
            assert_eq!(
                hooks_state(&real, agent),
                HooksState::Installed,
                "{} does not read back what it wrote",
                agent.slug()
            );
            let written = std::fs::read_to_string(agent.target_path(&real)).unwrap();
            assert!(
                written.contains(&format!("agent-hook {}", agent.slug())),
                "{} wrote a config without its own emitter",
                agent.slug()
            );
            uninstall_hooks(&real, agent).unwrap_or_else(|e| panic!("{}: {e}", agent.slug()));
            assert_eq!(hooks_state(&real, agent), HooksState::NotInstalled);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qoder_compaction_preserves_the_active_turn() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let mut state = AgentSessionState::default();
        state.apply_event(&round_trip(
            "qodercli",
            "prompt-submit",
            r#"{"session_id":"q-1","cwd":"/repo","prompt":"Continue the task"}"#,
        ));
        let before = state.clone();
        let compact = r#"{"session_id":"q-1","cwd":"/repo","source":"compact"}"#;
        if let Some(event) = effective_event("qodercli", "session-start", compact) {
            state.apply_event(&round_trip("qodercli", event, compact));
        }
        assert_eq!(state, before, "compaction must preserve the active turn");

        state.apply_event(&round_trip("qodercli", "tool-complete", "{}"));
        assert_eq!(state.status, AgentStatus::Working);
        state.apply_event(&round_trip("qodercli", "stop", "{}"));
        assert_eq!(state.status, AgentStatus::Done);

        for input in [
            r#"{"source":"startup","message":"compact"}"#,
            r#"{"source":"resume"}"#,
            r#"{"source":"clear"}"#,
            "{}",
            "not JSON",
        ] {
            let event = effective_event("qodercli", "session-start", input)
                .expect("ordinary session starts still reach the state machine");
            let mut session = before.clone();
            session.apply_event(&round_trip("qodercli", event, input));
            assert_eq!(session.status, AgentStatus::Idle, "{input}");
        }
        assert_eq!(
            effective_event("claude", "session-start", compact),
            Some("session-start"),
            "the filter is specific to Qoder"
        );
        assert_eq!(
            effective_event("qodercli", "prompt-submit", compact),
            Some("prompt-submit")
        );
    }

    #[test]
    fn qoder_mcp_elicitation_waits_for_user_input() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = HookAgent::QoderCLI
                .hook_map_events()
                .unwrap()
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .and_then(|event| effective_event("qodercli", event, input));
            if let Some(event) = event {
                state.apply_event(&round_trip("qodercli", event, input));
            }
        };
        let mut state = AgentSessionState::default();
        apply_hook(
            &mut state,
            "UserPromptSubmit",
            r#"{"session_id":"q-1","prompt":"Look up my tickets"}"#,
        );
        assert_eq!(state.status, AgentStatus::Working);
        // Qoder says outright when it is blocked — `PermissionRequest` and
        // `Elicitation` — so it must not also carry `Notification`, which
        // fires for non-blocking alerts and would strand the pane on
        // "waiting". Asserting the map has no seat for it is the check; a
        // `Notification` payload put through `apply_hook` would be dropped
        // for want of one and prove nothing.
        assert!(
            !HookAgent::QoderCLI
                .hook_map_events()
                .unwrap()
                .iter()
                .any(|(hook, _)| *hook == "Notification"),
            "an unblocking alert must not read as a question"
        );

        // The MCP tool is already authorized, so no PermissionRequest precedes
        // its request for more information from the user.
        apply_hook(
            &mut state,
            "Elicitation",
            r#"{
                "session_id":"q-1",
                "hook_event_name":"Elicitation",
                "mcp_server_name":"tickets",
                "message":"Choose a project",
                "mode":"form"
            }"#,
        );
        assert_eq!(state.status, AgentStatus::Waiting);
        assert_eq!(state.message.as_deref(), Some("Choose a project"));
        assert_eq!(state.session_id.as_deref(), Some("q-1"));

        apply_hook(&mut state, "PostToolUse", r#"{"session_id":"q-1"}"#);
        assert_eq!(state.status, AgentStatus::Working);
        assert_eq!(state.message, None);
        apply_hook(&mut state, "Stop", r#"{"session_id":"q-1"}"#);
        assert_eq!(state.status, AgentStatus::Done);
    }

    /// CodeBuddy reuses Claude Code's hook shape and payload, so a turn walks
    /// the same way — but it fires `SessionStart` with `source: "compact"`
    /// in the middle of a turn, which must not reset the pane to idle.
    #[test]
    fn codebuddy_turns_survive_compaction_and_record_the_session() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = HookAgent::CodeBuddy
                .hook_map_events()
                .unwrap()
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .unwrap_or_else(|| panic!("CodeBuddy installs no {hook} hook"));
            if let Some(event) = effective_event("codebuddy", event, input) {
                let ev = round_trip("codebuddy", event, input);
                assert_eq!(ev.agent, Some(CLIAgent::CodeBuddy));
                state.apply_event(&ev);
            }
        };
        let mut state = AgentSessionState::default();
        apply_hook(
            &mut state,
            "SessionStart",
            r#"{"session_id":"cb-1","cwd":"/repo","source":"startup"}"#,
        );
        assert_eq!(state.status, AgentStatus::Idle);
        apply_hook(
            &mut state,
            "UserPromptSubmit",
            r#"{"session_id":"cb-1","cwd":"/repo","prompt":"Fix the build"}"#,
        );
        assert_eq!(state.status, AgentStatus::Working);

        let before = state.clone();
        apply_hook(
            &mut state,
            "SessionStart",
            r#"{"session_id":"cb-1","cwd":"/repo","source":"compact"}"#,
        );
        assert_eq!(state, before, "compaction must preserve the active turn");

        apply_hook(
            &mut state,
            "PermissionRequest",
            r#"{"session_id":"cb-1","tool_name":"Bash"}"#,
        );
        assert_eq!(state.status, AgentStatus::Waiting);
        apply_hook(&mut state, "PostToolUse", r#"{"session_id":"cb-1"}"#);
        assert_eq!(state.status, AgentStatus::Working);
        apply_hook(&mut state, "StopFailure", r#"{"session_id":"cb-1"}"#);
        assert_eq!(state.status, AgentStatus::Done, "a failed turn still ends");
        assert_eq!(state.session_id.as_deref(), Some("cb-1"));
        assert_eq!(state.cwd.as_deref(), Some(Path::new("/repo")));

        assert!(
            !HookAgent::CodeBuddy
                .hook_map_events()
                .unwrap()
                .iter()
                .any(|(hook, _)| *hook == "Notification"),
            "PermissionRequest reports the block; Notification would only muddy it"
        );
    }

    /// Cursor calls the session a conversation, and only its tool events say
    /// where they ran. Both still have to reach the pane, or Copy Session ID
    /// and resume stay dark.
    #[test]
    fn cursor_payloads_name_the_session_and_its_workspace() {
        let ev = round_trip(
            "cursor",
            "stop",
            r#"{"conversation_id":"cur-1","generation_id":"g-1","status":"completed",
                "workspace_roots":["/repo","/other"],"hook_event_name":"stop"}"#,
        );
        assert_eq!(ev.agent, Some(CLIAgent::Cursor));
        assert_eq!(ev.session_id.as_deref(), Some("cur-1"));
        assert_eq!(ev.cwd.as_deref(), Some(Path::new("/repo")));

        let ev = round_trip(
            "cursor",
            "prompt-submit",
            r#"{"conversation_id":"cur-1","cwd":"/repo/sub","workspace_roots":["/repo"],
                "tool_name":"Shell"}"#,
        );
        assert_eq!(
            ev.cwd.as_deref(),
            Some(Path::new("/repo/sub")),
            "a real cwd beats the workspace root"
        );

        let ev = round_trip(
            "cursor",
            "session-start",
            r#"{"session_id":"cur-2","conversation_id":"cur-2","workspace_roots":[]}"#,
        );
        assert_eq!(ev.session_id.as_deref(), Some("cur-2"));
        assert_eq!(ev.cwd, None, "an empty root list names no directory");
    }

    /// A `cursor-agent` turn opens on `beforeSubmitPrompt` and closes on
    /// `stop`; tool calls in between only move the activity counter.
    #[test]
    fn cursor_cli_turns_open_on_submit_and_close_on_stop() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = HookAgent::Cursor
                .hook_map_events()
                .unwrap()
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .unwrap_or_else(|| panic!("Cursor installs no {hook} hook"));
            let event = effective_event("cursor", event, input).unwrap();
            state.apply_event(&round_trip("cursor", event, input));
        };
        let mut state = AgentSessionState::default();
        apply_hook(
            &mut state,
            "sessionStart",
            r#"{"session_id":"cur-1","conversation_id":"cur-1","workspace_roots":["/repo"]}"#,
        );
        assert_eq!(state.status, AgentStatus::Idle);
        assert_eq!(state.session_id.as_deref(), Some("cur-1"));

        for turn in 1..=2 {
            apply_hook(
                &mut state,
                "beforeSubmitPrompt",
                r#"{"conversation_id":"cur-1","prompt":"Fix the build"}"#,
            );
            assert_eq!(state.status, AgentStatus::Working, "turn {turn}");
            let before = state.activity;
            apply_hook(
                &mut state,
                "postToolUse",
                r#"{"conversation_id":"cur-1","tool_name":"Shell","cwd":"/repo"}"#,
            );
            assert_eq!(state.status, AgentStatus::Working, "turn {turn}");
            assert_eq!(state.activity, before + 1, "a tool call is activity");
            apply_hook(
                &mut state,
                "stop",
                r#"{"conversation_id":"cur-1","status":"completed"}"#,
            );
            assert_eq!(state.status, AgentStatus::Done, "turn {turn}");
            assert_eq!(state.turns, turn, "each turn is counted once");
        }

        // A turn that answers without a tool still shows as working.
        apply_hook(
            &mut state,
            "beforeSubmitPrompt",
            r#"{"conversation_id":"cur-1","prompt":"Explain this"}"#,
        );
        assert_eq!(state.status, AgentStatus::Working);
        apply_hook(
            &mut state,
            "stop",
            r#"{"conversation_id":"cur-1","status":"aborted"}"#,
        );
        assert_eq!(state.status, AgentStatus::Done);

        apply_hook(
            &mut state,
            "sessionEnd",
            r#"{"session_id":"cur-1","conversation_id":"cur-1","reason":"user_close"}"#,
        );
        assert_eq!(state.status, AgentStatus::Idle);
        assert_eq!(state.session_id.as_deref(), Some("cur-1"));
    }

    /// Cursor's `hooks.json` is flat like Crush's, but it is also ignored
    /// outright without `"version": 1` at the root — so a file tty7 creates
    /// has to carry one, and a user's own file keeps whatever it declares.
    #[test]
    fn cursor_hooks_file_is_versioned_flat_and_preserves_user_entries() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("tty7-cursor-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let target = HookTarget::remote(&*host, base.clone());
        let config = HookAgent::Cursor.target_path(&target);
        let read = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap()
        };

        // From nothing: tty7 creates the file, so it declares the version.
        install_hooks(&target, HookAgent::Cursor).expect("install succeeds");
        assert_eq!(
            hooks_state(&target, HookAgent::Cursor),
            HooksState::Installed
        );
        let created = read();
        assert_eq!(created["version"], 1);
        for (hook, event) in CURSOR_HOOK_EVENTS {
            let entries = created["hooks"][*hook].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{hook}");
            assert_eq!(
                entries[0],
                serde_json::json!({ "command": target.hook_command(HookAgent::Cursor, event) }),
                "{hook} is one flat entry naming its emitter"
            );
        }
        uninstall_hooks(&target, HookAgent::Cursor).unwrap();
        assert_eq!(
            hooks_state(&target, HookAgent::Cursor),
            HooksState::NotInstalled
        );

        // A user's file with hooks of their own and a version already set.
        let user_config = serde_json::json!({
            "version": 1,
            "hooks": {
                "stop": [{ "command": "./audit.sh", "timeout": 5 }],
                "beforeShellExecution": [{ "command": "./guard.sh", "matcher": "rm" }]
            }
        });
        std::fs::write(&config, user_config.to_string()).unwrap();
        install_hooks(&target, HookAgent::Cursor).unwrap();
        install_hooks(&target, HookAgent::Cursor).expect("re-install succeeds");
        let merged = read();
        let stop = merged["hooks"]["stop"].as_array().unwrap();
        assert_eq!(
            stop.len(),
            2,
            "one tty7 entry beside the user's after two installs"
        );
        assert_eq!(stop[0], user_config["hooks"]["stop"][0]);
        assert_eq!(
            merged["hooks"]["beforeShellExecution"], user_config["hooks"]["beforeShellExecution"],
            "a permission hook tty7 does not install is left alone"
        );
        assert_eq!(
            uninstall_hooks(&target, HookAgent::Cursor).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(read(), user_config, "uninstall restores the user's file");

        // Hooks written into a file Cursor would ignore are not installed yet.
        let mut unversioned = serde_json::json!({ "hooks": {} });
        for (hook, event) in CURSOR_HOOK_EVENTS {
            unversioned["hooks"][*hook] = serde_json::json!([
                { "command": target.hook_command(HookAgent::Cursor, event) }
            ]);
        }
        std::fs::write(&config, unversioned.to_string()).unwrap();
        assert_eq!(
            hooks_state(&target, HookAgent::Cursor),
            HooksState::Outdated
        );
        assert_eq!(refresh_hooks(&target), 1);
        assert_eq!(read()["version"], 1);
        assert_eq!(
            hooks_state(&target, HookAgent::Cursor),
            HooksState::Installed
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Crush's lone `PreToolUse` has no `Stop` to close a turn behind it, so it
    /// must not open one: the pane would read as busy until Crush exits.
    #[test]
    fn crush_tool_calls_record_the_session_without_starting_a_turn() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let mut state = AgentSessionState::default();
        for (hook, event) in HookAgent::Crush.hook_map_events().unwrap() {
            assert_eq!(*hook, "PreToolUse");
            let input =
                r#"{"event":"PreToolUse","session_id":"c-1","cwd":"/repo","tool_name":"bash"}"#;
            let event = effective_event("crush", event, input).unwrap();
            state.apply_event(&round_trip("crush", event, input));
        }
        assert_eq!(state.status, AgentStatus::Idle);
        assert_eq!(state.session_id.as_deref(), Some("c-1"));
        assert_eq!(state.cwd.as_deref(), Some(Path::new("/repo")));
        assert_eq!(state.activity, 1);
    }

    /// Qwen is the one agent that reports a blocked turn outright, so it must
    /// not also carry the `Notification` hook the others need — that event fires
    /// for non-blocking alerts too and would strand the pane on "waiting".
    #[test]
    fn qwen_reports_permission_requests_natively() {
        assert!(
            QWEN_HOOK_EVENTS
                .iter()
                .any(|(hook, tty7)| *hook == "PermissionRequest" && *tty7 == "permission-request")
        );
        assert!(
            !QWEN_HOOK_EVENTS
                .iter()
                .any(|(hook, _)| *hook == "Notification")
        );
        assert_eq!(
            effective_event("qwen", "permission-request", "{}"),
            Some("permission-request")
        );
    }

    #[test]
    fn gemini_and_droid_notifications_filter_to_permission_requests() {
        assert_eq!(
            effective_event(
                "gemini",
                "notification",
                r#"{"notification_type":"ToolPermission"}"#
            ),
            Some("permission-request")
        );
        assert_eq!(
            effective_event(
                "droid",
                "notification",
                r#"{"notification_type":"permission_prompt"}"#
            ),
            Some("permission-request")
        );
        // A non-blocking alert must not strand the pane on "waiting".
        for agent in ["gemini", "droid"] {
            assert_eq!(
                effective_event(
                    agent,
                    "notification",
                    r#"{"notification_type":"auth_success"}"#
                ),
                None,
                "{agent} reported an idle notification as a block"
            );
        }
    }

    #[test]
    fn uninstalling_goose_takes_its_generated_plugin_dirs_with_it() {
        let root = std::env::temp_dir().join(format!("tty7-goose-test-{}", std::process::id()));
        let plugins = root.join("plugins");
        let plugin = plugins.join("tty7");
        let hooks_dir = plugin.join("hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        let path = hooks_dir.join("hooks.json");

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let content = goose_hooks_json(&t).expect("goose content builds");
        assert!(content.contains("agent-hook goose"));
        let marker = "agent-hook goose";

        owned_file_install(&t, &path, &content, marker).expect("install");
        owned_file_uninstall(&t, &path, marker).expect("uninstall");

        assert!(!path.exists());
        assert!(!hooks_dir.exists(), "the generated hooks/ dir goes too");
        assert!(!plugin.exists(), "and the tty7 plugin dir above it");
        assert!(plugins.exists(), "but never the shared plugins/ dir");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copilot_notifications_filter_to_permission_requests() {
        assert_eq!(
            effective_event("copilot", "notification", r#"{"type":"permission_prompt"}"#),
            Some("permission-request")
        );
        assert_eq!(
            effective_event(
                "copilot",
                "notification",
                r#"{"type":"elicitation_dialog"}"#
            ),
            Some("permission-request")
        );
        assert_eq!(
            effective_event("copilot", "notification", r#"{"type":"turn_summary"}"#),
            None
        );
        assert_eq!(
            effective_event(
                "grok",
                "notification",
                r#"{"notificationType":"elicitation_dialog","message":"User question requested"}"#
            ),
            Some("permission-request")
        );
        for noisy in ["permission_prompt", "task_complete", "agent_error"] {
            assert_eq!(
                effective_event(
                    "grok",
                    "notification",
                    &format!(r#"{{"notificationType":"{noisy}"}}"#)
                ),
                None,
                "grok {noisy} is not a block"
            );
        }
        assert_eq!(
            effective_event("claude", "notification", "{}"),
            Some("notification")
        );
        assert_eq!(effective_event("copilot", "stop", "{}"), Some("stop"));
        assert_eq!(effective_event("grok", "stop", "{}"), Some("stop"));
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_tty_device_is_none_or_a_dev_path() {
        match ancestor_tty_device() {
            None => {}
            Some(dev) => assert!(
                dev.starts_with("/dev/"),
                "a resolved tty must be an openable device path, got {dev:?}"
            ),
        }
    }

    #[test]
    fn marker_detection_matches_our_entries_only() {
        let ours = serde_json::json!({
            "hooks": [{ "type": "command", "command": "\"/x/tty7\" agent-hook claude stop" }]
        });
        assert!(marker_command(&ours, "agent-hook claude").is_some());
        assert!(marker_command(&ours, "agent-hook codex").is_none());
        let theirs = serde_json::json!({
            "hooks": [{ "type": "command", "command": "afplay /System/Library/Sounds/Glass.aiff" }]
        });
        assert!(marker_command(&theirs, "agent-hook claude").is_none());
        assert!(marker_command(&serde_json::json!({}), "agent-hook claude").is_none());

        // Crush flattens the same entry: `command` sits beside `matcher` rather
        // than inside a nested `hooks` array, and the reader has to see it.
        let flat = serde_json::json!({
            "matcher": "^bash$",
            "command": "\"/x/tty7\" agent-hook crush prompt-submit"
        });
        assert_eq!(
            marker_command(&flat, "agent-hook crush"),
            Some("\"/x/tty7\" agent-hook crush prompt-submit")
        );
        assert!(marker_command(&flat, "agent-hook claude").is_none());
    }

    fn local_host() -> crate::host::SharedHost {
        crate::host::local::LocalHost::new()
    }

    struct FakeRemote(crate::host::SharedHost);

    impl FakeRemote {
        fn shared() -> crate::host::SharedHost {
            std::sync::Arc::new(FakeRemote(local_host()))
        }
    }

    impl Host for FakeRemote {
        fn id(&self) -> crate::host::HostId {
            crate::host::HostId::from_connection_key("ssh-direct:me@box:22")
        }
        fn separator(&self) -> char {
            '/'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            p.to_string_lossy().starts_with('/')
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<crate::host::Entry>> {
            self.0.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<crate::host::Meta> {
            self.0.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.0.read_file(p, max_bytes)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.0.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<crate::host::SearchHit>> {
            self.0.search(roots, query, limit, max_dirs, show_hidden)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<crate::host::Meta> {
            self.0.write_file(p, bytes)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.0.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.0.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.0.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.0.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.0.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<crate::host::Output> {
            self.0.git(cwd, args)
        }
        fn shells(&self) -> io::Result<crate::host::ShellInventory> {
            self.0.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<crate::host::WatchSub> {
            self.0.watch(dirs)
        }
    }

    #[test]
    fn hook_command_quotes_the_exe_path() {
        let host = local_host();
        let target = HookTarget::local(&*host).expect("home resolves in tests");
        let cmd = target.hook_command(HookAgent::Claude, "stop");
        // On Windows the executable may be emitted as a bare PATH-resolvable
        // name: PowerShell cannot invoke a quoted path without the `&` call
        // operator, so quoting is avoided whenever possible.
        #[cfg(not(windows))]
        assert!(cmd.starts_with('"'));
        assert!(cmd.ends_with("agent-hook claude stop"));
    }

    #[test]
    fn remote_paths_are_built_in_the_remote_machine_s_spelling() {
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, PathBuf::from("/home/me"));

        for (agent, expected) in [
            (HookAgent::Claude, "/home/me/.claude/settings.json"),
            (HookAgent::Codex, "/home/me/.codex/hooks.json"),
            (HookAgent::TraeCode, "/home/me/.trae/cli/hooks.json"),
            (HookAgent::Copilot, "/home/me/.copilot/hooks/tty7.json"),
            (
                HookAgent::OpenCode,
                "/home/me/.config/opencode/plugins/tty7.js",
            ),
            (HookAgent::Pi, "/home/me/.pi/agent/extensions/tty7/index.ts"),
            (HookAgent::Grok, "/home/me/.grok/hooks/tty7.json"),
            (
                HookAgent::OhMyPi,
                "/home/me/.omp/agent/extensions/tty7/index.ts",
            ),
            (HookAgent::Kimi, "/home/me/.kimi-code/config.toml"),
            (HookAgent::QoderCLI, "/home/me/.qoder/settings.json"),
            (HookAgent::Crush, "/home/me/.config/crush/crush.json"),
            (HookAgent::CodeBuddy, "/home/me/.codebuddy/settings.json"),
            (HookAgent::Cursor, "/home/me/.cursor/hooks.json"),
        ] {
            assert_eq!(
                agent.target_path(&target),
                PathBuf::from(expected),
                "{agent:?} target path"
            );
            assert_eq!(
                agent.target_display(&target),
                expected.replacen("/home/me/", "~/", 1),
                "{agent:?} display path"
            );
        }
    }

    #[test]
    fn the_hook_command_names_the_binary_on_that_machine() {
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, PathBuf::from("/home/me"));
        let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
        let name = format!("tty7-server-c{}p{}", dialect.control, dialect.protocol);
        assert_eq!(
            target.hook_command(HookAgent::Claude, "stop"),
            format!("\"/home/me/.local/share/tty7/bin/{name}\" agent-hook claude stop")
        );

        let local = local_host();
        let here = HookTarget::local(&*local).expect("home resolves in tests");
        let exe = std::env::current_exe().unwrap();
        let command_exe = here
            .hook_command_exe()
            .unwrap_or_else(|| format!("\"{}\"", exe.display()));
        assert_eq!(
            here.hook_command(HookAgent::Claude, "stop"),
            format!("{command_exe} agent-hook claude stop")
        );
    }

    #[test]
    fn antigravity_owns_a_named_hook_set_beside_the_users() {
        let dir = std::env::temp_dir().join(format!("tty7-agy-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, dir.clone());
        let path = HookAgent::Antigravity.target_path(&target);
        assert_eq!(path, dir.join(".gemini/config/hooks.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let theirs = serde_json::json!({
            "my-linter-hook": {
                "PostToolUse": [{ "matcher": "run_command", "hooks": [{ "command": "./lint.sh" }] }]
            }
        });
        std::fs::write(&path, theirs.to_string()).unwrap();

        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::NotInstalled
        );
        install_hooks(&target, HookAgent::Antigravity).expect("install succeeds");
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Installed
        );
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            root["my-linter-hook"], theirs["my-linter-hook"],
            "the user's set survives"
        );
        let set = &root[ANTIGRAVITY_HOOK_SET];
        assert!(
            set["PreInvocation"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("agent-hook antigravity prompt-submit")
        );
        assert_eq!(set["PostToolUse"][0]["matcher"], "*");
        assert!(
            set["Stop"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("agent-hook antigravity stop")
        );
        assert!(
            set.get("PreToolUse").is_none(),
            "a status hook must not gate tools"
        );

        root_set_to(&path, serde_json::json!({ "Stop": [] }), &root);
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Outdated
        );
        install_hooks(&target, HookAgent::Antigravity).expect("reinstall succeeds");
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Installed
        );

        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).expect("uninstall succeeds"),
            HookOutcome::Removed
        );
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            root, theirs,
            "uninstall leaves exactly what was there before"
        );
        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).expect("second uninstall"),
            HookOutcome::NoTty7Hooks
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn root_set_to(path: &Path, set: serde_json::Value, root: &serde_json::Value) {
        let mut root = root.clone();
        root[ANTIGRAVITY_HOOK_SET] = set;
        std::fs::write(path, root.to_string()).unwrap();
    }

    #[test]
    fn antigravity_payloads_map_onto_turns() {
        let first = r#"{"conversationId":"c-1","invocationNum":0,"workspacePaths":["/repo"]}"#;
        let later = r#"{"conversationId":"c-1","invocationNum":2,"workspacePaths":["/repo"]}"#;
        assert_eq!(
            effective_event("antigravity", "prompt-submit", first),
            Some("prompt-submit")
        );
        assert_eq!(
            effective_event("antigravity", "prompt-submit", later),
            Some("tool-complete")
        );
        assert_eq!(
            effective_event(
                "antigravity",
                "stop",
                r#"{"conversationId":"c-1","fullyIdle":true}"#
            ),
            Some("stop")
        );
        assert_eq!(
            effective_event(
                "antigravity",
                "stop",
                r#"{"conversationId":"c-1","fullyIdle":false}"#
            ),
            None
        );
        let ev = round_trip("antigravity", "prompt-submit", first);
        assert_eq!(ev.session_id.as_deref(), Some("c-1"));
        assert_eq!(ev.cwd.as_deref(), Some(Path::new("/repo")));
        assert_eq!(
            ev.agent,
            Some(crate::core::cli_agent::CLIAgent::Antigravity)
        );
    }

    #[test]
    fn a_remote_install_round_trips_through_the_host() {
        let dir = std::env::temp_dir().join(format!("tty7-remote-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, dir.clone());

        for agent in [HookAgent::Claude, HookAgent::Grok, HookAgent::OhMyPi] {
            assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
            install_hooks(&target, agent).expect("install succeeds");
            assert_eq!(hooks_state(&target, agent), HooksState::Installed);
            let path = agent.target_path(&target);
            let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
            assert!(std::fs::read_to_string(&path).unwrap().contains(&format!(
                "tty7-server-c{}p{}",
                dialect.control, dialect.protocol
            )));
            uninstall_hooks(&target, agent).expect("uninstall succeeds");
            assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        }

        let summary = install_hooks(&target, HookAgent::Codex).expect("codex install succeeds");
        assert_eq!(
            summary,
            HookOutcome::InstalledEnableCodexThere,
            "a remote codex install has to hand the leftover step back to the caller"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn owned_file_contents_carry_marker_and_exe() {
        let exe_raw = std::env::current_exe().unwrap().display().to_string();
        let exe_json = serde_json::to_string(&exe_raw).unwrap();
        let exe = exe_json.trim_matches('"').to_string();
        let host = local_host();
        let target = HookTarget::local(&*host).expect("home resolves in tests");
        let hook_exe_raw = target.hook_command_exe().unwrap_or_else(|| exe_raw.clone());
        let hook_exe_json = serde_json::to_string(&hook_exe_raw).unwrap();
        let hook_exe = hook_exe_json.trim_matches('"');

        let copilot = copilot_hooks_json(&target).expect("copilot content builds");
        let parsed: serde_json::Value = serde_json::from_str(&copilot).expect("valid JSON");
        for event in [
            "sessionStart",
            "userPromptSubmitted",
            "agentStop",
            "sessionEnd",
            "notification",
        ] {
            assert!(
                parsed["hooks"][event][0]["bash"]
                    .as_str()
                    .is_some_and(|c| c.contains("agent-hook copilot")),
                "copilot {event} carries the emitter"
            );
        }
        assert!(copilot.contains(hook_exe));

        let opencode = opencode_plugin_js(&target).expect("opencode content builds");
        assert!(opencode.contains("agent-hook opencode"));
        assert!(opencode.contains(&format!("const EXE = {exe_json}")));
        assert!(opencode.contains(r#"process.env["TTY7"]"#));
        for (needle, message) in [
            (
                r#"export default { id: "tty7", server, setup }"#,
                "opencode default-exports one definition both plugin loaders accept (#999)",
            ),
            (
                "export const Tty7Presence = server",
                "opencode keeps the named factory for 1.x loaders that call every export",
            ),
            (
                r#"spawn(EXE, ["agent-hook", "opencode", event]"#,
                "opencode spawns the emitter without a shell, which Windows lacks",
            ),
            (
                "event.properties ?? {}",
                "opencode 1.x reads event fields from properties",
            ),
            (
                "ctx.event.subscribe(",
                "opencode 2.x reads events from the subscribe stream",
            ),
            (
                "event.data ?? {}",
                "opencode 2.x reads event fields from data",
            ),
            (
                r#"process.argv.includes("--service")"#,
                "opencode 2.x stays inert in the machine-wide background service",
            ),
            (
                r#"session_id: sessionId"#,
                "opencode forwards the session id to the emitter",
            ),
            (
                r#""session.status.busy": "prompt-submit""#,
                "opencode maps session.status busy to prompt-submit",
            ),
            (
                r#""session.status.idle": "stop""#,
                "opencode maps session.status idle to stop",
            ),
            (
                r#""session.idle": "stop""#,
                "opencode still maps the session.idle event to stop",
            ),
            (
                r#""permission.asked": "permission-request""#,
                "opencode 2.x reports its permission.asked event as a permission request",
            ),
            (
                r#""permission.ask": async"#,
                "opencode 1.x keeps the permission.ask hook",
            ),
            (
                "info.parentID",
                "opencode 1.x tells a subagent's child session apart from the pane's own",
            ),
            (
                "fields.parentID",
                "opencode 2.x tells a subagent's child session apart from the pane's own",
            ),
            (
                "children.has(fields.sessionID)",
                "opencode lets a child session's events pass without touching the pane",
            ),
        ] {
            assert!(opencode.contains(needle), "{message}");
        }
        assert!(
            !opencode.contains("sh -c"),
            "opencode no longer routes the emitter through sh"
        );

        for (agent, slug, package) in [
            (HookAgent::Pi, "pi", "@mariozechner/pi-coding-agent"),
            (HookAgent::OhMyPi, "omp", "@oh-my-pi/pi-coding-agent"),
            (
                HookAgent::PrimeAgent,
                "prime-agent",
                "@earendil-works/pi-coding-agent",
            ),
        ] {
            let bridge =
                pi_extension_ts(&target, agent).unwrap_or_else(|| panic!("{slug} content builds"));
            assert!(bridge.contains(&format!("agent-hook {slug}")));
            assert!(bridge.contains(&format!(r#"["agent-hook", "{slug}", event]"#)));
            assert!(bridge.contains(&format!(r#"from "{package}""#)));
            assert!(bridge.contains(&exe));
            assert!(bridge.contains(r#"process.env["TTY7"]"#));
            assert!(bridge.contains("getSessionId"));
            assert!(bridge.contains("session_id"));
            assert!(bridge.contains(r#"`model-${PANE}`"#));
            assert!(bridge.contains(r#"`effort-${PANE}`"#));
            assert!(bridge.contains("spec.v === 2"));
            assert!(bridge.contains("pi.registerProvider("));
            let route = bridge
                .split("function applyRoute(")
                .nth(1)
                .expect("v2 route");
            assert!(
                route.find("pi.registerProvider(").unwrap()
                    < route.find(".getAvailable()").unwrap(),
                "the pane route must override a stale global provider before lookup"
            );
            assert!(bridge.contains(r#"(pi as any).on("model_select""#));
            assert!(bridge.contains(r#"pi.on("thinking_level_select""#));
            assert!(bridge.contains("state-changed"));
            assert!(bridge.contains("stop-failure"));
            assert!(bridge.contains(r#"stdio: ["pipe", "ignore", "ignore"]"#));
            for event in [
                "session_start",
                "agent_start",
                "agent_end",
                "session_shutdown",
                "ui_prompt_start",
                "ui_prompt_end",
            ] {
                assert!(
                    bridge.contains(&format!(r#"pi.on("{event}""#)),
                    "{slug} bridge subscribes to {event}"
                );
            }
            assert!(
                bridge.contains(r#"pi.on("ui_prompt_end", (_event, ctx) => {"#)
                    && bridge.contains(
                        r#"emit("tool-complete", ctx, { tool_call_id: uiPromptToolCall });"#
                    )
                    && bridge.contains(r#"emit(turn, ctx);"#),
                "{slug} closes the paired wait then restores the pre-prompt status"
            );
            // The questionnaire is an overlay, so Pi's own reporter cannot mark
            // it blocked; this bridge is the only report of that wait.
            assert!(
                bridge.contains(r#"pi.events?.on?.("emma:user-input""#),
                "{slug} bridge hears the questionnaire's wait"
            );
            assert!(
                bridge.contains(r#"pi.events?.on?.("emma:ask-user:prompt""#),
                "{slug} bridge hears the structured ask before the generic wait"
            );
            assert!(
                bridge.contains(
                    r#"const GATE_LABEL = /^(?:⚡|🏁|⏸) (?:Continue|Fix|Stash|Finish)$/"#
                ),
                "{slug} bridge still classifies stage gates by their action labels"
            );
            assert!(
                bridge.contains(
                    r#"questions.length > 1 && !questions.every((q: any) => q.options.length > 0)"#
                ),
                "{slug} bridge claims single text-only asks and option-backed multi-asks"
            );
            assert!(
                bridge.contains("const won = payload.claim(true);"),
                "{slug} bridge claims the ask before opening its card"
            );
            assert!(
                bridge.contains("v=1:pane=")
                    && bridge.contains(":opts=")
                    && bridge.contains(":view="),
                "{slug} bridge writes the full ask prompt as a tty7-ask/v1 file"
            );
            assert!(
                bridge.contains("questions: mappedQuestions,"),
                "{slug} bridge writes every question for a multi-question ask"
            );
            assert!(
                bridge.contains(r#"message: "TTY7_ASK_V1|" + GATE_PANE + "|" + requestId"#),
                "{slug} bridge folds only the request coordinates into the status message"
            );
            assert!(
                bridge.contains(r#""emma:ask-user:answer-result""#),
                "{slug} bridge waits for Emma's answer acknowledgement"
            );
            assert!(
                bridge.contains("const GATE_LEASE_MS = 30000;"),
                "{slug} bridge cancels a gate whose tty7 card stopped refreshing its lease"
            );
            assert!(
                bridge.contains("if (waiting && gatePending.size) return;"),
                "{slug} bridge keeps the rich ask body over the generic wait message"
            );
            assert!(
                bridge.contains(r#"emit(waiting ? "question-asked" : "tool-complete""#),
                "{slug} bridge reports both halves of the wait"
            );
        }
        assert!(
            pi_extension_ts(&target, HookAgent::Claude).is_none(),
            "only the two Pi-shaped agents get this bridge"
        );

        let grok = grok_hooks_json(&target).expect("grok content builds");
        let parsed: serde_json::Value = serde_json::from_str(&grok).expect("valid JSON");
        for (event, sentinel, matcher) in GROK_HOOK_EVENTS {
            let group = &parsed["hooks"][*event][0];
            let cmd = group["hooks"][0]["command"]
                .as_str()
                .unwrap_or_else(|| panic!("grok {event} carries a command"));
            assert!(
                cmd.ends_with(&format!("agent-hook grok {sentinel}")),
                "grok {event} runs the emitter with {sentinel}, got {cmd}"
            );
            assert_eq!(
                group.get("matcher").and_then(|m| m.as_str()),
                *matcher,
                "grok {event} matcher"
            );
        }
        assert!(grok.contains(hook_exe));
    }

    #[test]
    fn generated_pi_bridge_is_valid_typescript_on_recent_node() {
        let Ok(version) = std::process::Command::new("node").arg("--version").output() else {
            return;
        };
        let version = String::from_utf8_lossy(&version.stdout);
        let mut parts = version.trim().trim_start_matches('v').split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if major < 22 || (major == 22 && minor < 18) {
            return;
        }

        let host = local_host();
        let target = HookTarget::local(&*host).expect("local hook target");
        let bridge = pi_extension_ts(&target, HookAgent::Pi).expect("Pi bridge");
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("index.ts");
        std::fs::write(&file, bridge).unwrap();
        let result = std::process::Command::new("node")
            .arg("--check")
            .arg(&file)
            .output()
            .expect("check generated TypeScript");
        assert!(
            result.status.success(),
            "generated Pi bridge has invalid syntax: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn generated_pi_bridge_confirm_writes_permission_description() {
        let host = local_host();
        let target = HookTarget::local(&*host).expect("local hook target");
        let bridge = pi_extension_ts(&target, HookAgent::Pi)
            .expect("Pi bridge")
            .replace(
                "import { spawnSync } from \"node:child_process\";",
                "const spawnSync = (...args: any[]) => { (globalThis as any).emitted.push(args); };",
            );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.ts"), bridge).unwrap();
        std::fs::write(dir.path().join("test.mjs"), r#"
import assert from 'node:assert/strict';
import { copyFileSync, readdirSync, writeFileSync } from 'node:fs';
process.env.TTY7 = '1';
process.env.TTY7_PANE = '42';
delete process.env.TTY7_MANAGED_PI;
globalThis.emitted = [];
globalThis.setInterval = () => 0;
globalThis.clearInterval = () => {};
const { default: factory } = await import('./index.ts');
const handlers = new Map();
const on = (name, handler) => handlers.set(name, handler);
await factory({ on, events: { on, emit: () => {} } });
const ctx = {
  sessionManager: { getSessionId: () => 'test-session' },
  ui: { confirm: () => assert.fail('claimed confirm must not fall back') },
};
handlers.get('session_start')({}, ctx);
for (const [fixture, detail] of [['regular', 'Save to build: ✓'], ['at-limit', '界'.repeat(65429)]]) {
  emitted.length = 0;
  const pending = ctx.ui.confirm('Write report?', detail);
  const opened = emitted.filter(([, args]) => args.at(-1) === 'permission-request');
  assert.equal(opened.length, 1);
  const { message, tool_call_id: id } = JSON.parse(opened[0][2].input);
  assert.equal(message, `TTY7_ASK_V1|42|${id}`);
  copyFileSync(`ask-request-${id}.txt`, `${fixture}-request.txt`);
  writeFileSync(`ask-claim-${id}.txt`, '1');
  const b64 = value => Buffer.from(value).toString('base64');
  writeFileSync(`ask-answer-${id}.txt`,
    `v=1:pane=42:req=${id}:tool=${b64(id)}:cancel=0:ans=${b64('[{"questionIndex":0,"optionIndexes":[0]}]')}`);
  assert.equal(await pending, true);
  const completed = emitted.filter(([, args]) => args.at(-1) === 'tool-complete');
  assert.equal(completed.length, 1);
  assert.equal(JSON.parse(completed[0][2].input).tool_call_id, id);
  assert.equal(readdirSync('.').filter(name => name.startsWith('ask-')).length, 0);
}
"#).unwrap();
        let output = std::process::Command::new("node")
            .arg(dir.path().join("test.mjs"))
            .current_dir(dir.path())
            .output()
            .expect("run generated bridge with Node 22.18+");
        assert!(
            output.status.success(),
            "generated Pi confirm failed: {}
{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        for fixture in ["regular", "at-limit"] {
            let wire = std::fs::read(dir.path().join(format!("{fixture}-request.txt"))).unwrap();
            let ask = crate::core::ask_protocol::AskRequest::parse(&wire).unwrap();
            assert_eq!(ask.pane_id, "42");
            assert_eq!(ask.tool_call_id, ask.request_id);
            assert!(ask.expires_at.is_some());
            assert_eq!(ask.title, "Write report?");
            assert_eq!(
                ask.questions[0]
                    .options
                    .iter()
                    .map(|o| (o.index, o.label.as_str()))
                    .collect::<Vec<_>>(),
                [(0, "Yes"), (1, "No")]
            );
            if fixture == "regular" {
                let description = ask.permission.unwrap();
                assert_eq!(description.tool, None);
                assert_eq!(description.summary, "Write report?");
                assert_eq!(description.detail.as_deref(), Some("Save to build: ✓"));
                assert_eq!(ask.questions[0].question, "Save to build: ✓");
            } else {
                // This legacy body has only three bytes to spare, including expires.
                assert_eq!(wire.len(), 256 * 1024 - 3);
                assert!(ask.permission.is_none());
                assert!(ask.questions[0].question == "界".repeat(65429));
            }
        }
    }

    #[test]
    fn generated_pi_bridge_claims_single_text_only_ask() {
        let Ok(version) = std::process::Command::new("node").arg("--version").output() else {
            return;
        };
        let version = String::from_utf8_lossy(&version.stdout);
        let mut parts = version.trim().trim_start_matches('v').split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if major < 22 || (major == 22 && minor < 18) {
            return;
        }

        let host = local_host();
        let target = HookTarget::local(&*host).expect("local hook target");
        let bridge = pi_extension_ts(&target, HookAgent::Pi)
            .expect("Pi bridge")
            .replace(
                "import { spawnSync } from \"node:child_process\";",
                "const spawnSync = () => ({ status: 0, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) });",
            );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.ts"), bridge).unwrap();
        std::fs::write(
            dir.path().join("test.mjs"),
            r#"
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
process.env.TTY7 = '1';
process.env.TTY7_PANE = '7';
delete process.env.TTY7_MANAGED_PI;
globalThis.setInterval = () => 0;
globalThis.clearInterval = () => {};
const { default: factory } = await import('./index.ts');
const handlers = new Map();
const on = (name, handler) => handlers.set(name, handler);
await factory({ on, events: { on, emit: () => {} },
  getSessionName: () => undefined, setSessionName: () => {} });
const ctx = { sessionManager: { getSessionId: () => 'session-1' } };
const prompt = handlers.get('emma:ask-user:prompt');
assert.ok(prompt, 'bridge installs the structured ask handler');
let claimed = 0;
prompt({ claim: () => { claimed++; return true; }, questions: [{ question: 'Explain', options: [] }], toolCallId: 'tool-1' }, ctx);
assert.equal(claimed, 1, 'single text-only ask is claimed');
const files = readdirSync('.').filter(name => name.startsWith('ask-request-'));
assert.equal(files.length, 1, 'claimed request is written');
const pairs = Object.fromEntries(readFileSync(files[0], 'utf8').split(':').map(pair => { const i = pair.indexOf('='); return [pair.slice(0,i), pair.slice(i+1)]; }));
const request = JSON.parse(Buffer.from(pairs.view, 'base64').toString('utf8'));
assert.equal(request.kind, 'ask');
assert.deepEqual(request.questions[0].options, []);
prompt({ claim: () => { claimed++; return true; }, questions: [{ question: 'A', options: [] }, { question: 'B', options: [] }], toolCallId: 'tool-2' }, ctx);
assert.equal(claimed, 1, 'multi text-only asks stay in Emma');
assert.equal(readdirSync('.').filter(name => name.startsWith('ask-request-')).length, 1);
"#,
        )
        .unwrap();
        let output = std::process::Command::new("node")
            .arg(dir.path().join("test.mjs"))
            .current_dir(dir.path())
            .output()
            .expect("run generated Pi bridge behavior test");
        assert!(
            output.status.success(),
            "generated Pi bridge failed text-only claim behavior: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn generated_pi_input_emits_user_text_before_agent_start() {
        let host = local_host();
        let target = HookTarget::local(&*host).unwrap();
        let bridge = pi_extension_ts(&target, HookAgent::Pi).unwrap().replace(
            "import { spawnSync } from \"node:child_process\";",
            "const spawnSync = (...args: any[]) => { (globalThis as any).emitted.push(args); };",
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.ts"), bridge).unwrap();
        std::fs::write(dir.path().join("test.mjs"), r#"
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
process.env.TTY7 = '1'; delete process.env.TTY7_PANE;
const managed = process.argv[2] === 'managed';
if (managed) process.env.TTY7_MANAGED_PI = '1'; else delete process.env.TTY7_MANAGED_PI;
const timers = new Set();
globalThis.setInterval = callback => { timers.add(callback); return callback; };
globalThis.clearInterval = timer => timers.delete(timer);
globalThis.emitted = [];
const { default: factory } = await import('./index.ts');
const handlers = new Map();
const initialId = managed ? 'managed-session-42' : 'session-42';
let name, id = initialId;
const names = [];
await factory({ on: (name, handler) => handlers.set(name, handler),
  getSessionName: () => name, setSessionName: value => { name = value; names.push(value); } });
const ctx = { sessionManager: { getSessionId: () => id } };
for (const source of ['interactive', 'rpc']) {
  assert.deepEqual(handlers.get('input')({ source, text: 'first\nsecond' }, ctx), { action: 'continue' });
  handlers.get('agent_start')({}, ctx);
}
handlers.get('input')({ source: 'extension', text: 'internal' }, ctx);
assert.equal(emitted.length, 4);
for (let i = 0; i < 4; i += 2) {
  assert.equal(emitted[i][1].at(-1), 'prompt-submit');
  assert.deepEqual(JSON.parse(emitted[i][2].input), { prompt: 'first\nsecond', session_id: initialId });
  assert.deepEqual(JSON.parse(emitted[i + 1][2].input), { session_id: initialId });
}
assert.equal(timers.size, 1, 'input polling never duplicates timers');
mkdirSync(new URL('./session-titles', import.meta.url), { recursive: true });
const record = (session, title, agent = 'pi') => {
 const hash = createHash('sha256').update('pi\0' + session).digest('hex');
 writeFileSync(new URL('./session-titles/' + hash + '.json', import.meta.url), JSON.stringify({ agent, session_id: session, title }));
};
record(id, 'wrong', 'claude');
for (const tick of timers) tick();
assert.equal(name, undefined);
record(id, 'bad\nline');
for (const tick of timers) tick();
assert.equal(name, undefined, 'multiline sidecar titles are rejected');
record(id, 'Task title');
for (const tick of timers) tick();
assert.equal(name, 'Task title'); assert.equal(timers.size, 0);
name = 'Manual title';
const beforeRestore = emitted.length;
handlers.get('session_start')({}, ctx);
assert.equal(name, 'Manual title'); assert.deepEqual(names, ['Task title']);
const restored = emitted.slice(beforeRestore);
assert.equal(restored[0][1].at(-1), 'session-start');
assert.equal(restored[1][1].at(-1), 'task-title');
assert.deepEqual(JSON.parse(restored[1][2].input), { message: 'Manual title', session_id: initialId });
for (const manual of ['A manual session name longer than fifteen', 'bad\nline',
    'bad' + String.fromCodePoint(0x2028) + 'line', 'bad' + String.fromCodePoint(0x2029) + 'line']) {
  name = manual;
  const before = emitted.length;
  handlers.get('session_start')({}, ctx);
  assert.equal(name, manual, 'native manual names are never overwritten or truncated');
  assert.equal(timers.size, 0);
  assert.equal(emitted.slice(before).some(event => event[1].at(-1) === 'task-title'), false,
    'long or unsafe native names are not emitted as task titles');
}
name = undefined; id = 'other';
handlers.get('session_start')({}, ctx);
assert.equal(timers.size, 1);
id = 'changed';
for (const tick of timers) tick();
assert.equal(timers.size, 0, 'session changes cancel polling');
handlers.get('input')({ source: 'interactive', text: 'next' }, ctx);
assert.equal(timers.size, 1);
handlers.get('session_shutdown')({}, ctx);
assert.equal(timers.size, 0);
const originalNow = Date.now;
let clock = originalNow(); Date.now = () => clock;
handlers.get('input')({ source: 'interactive', text: 'timeout' }, ctx);
assert.equal(timers.size, 1);
clock += 60001;
for (const tick of timers) tick();
assert.equal(timers.size, 0, 'polling stops after a bounded interval');
Date.now = originalNow;
"#).unwrap();
        for mode in ["native", "managed"] {
            let result = std::process::Command::new("node")
                .arg(dir.path().join("test.mjs"))
                .arg(mode)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{mode}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }

    #[test]
    fn generated_pi_effort_waits_for_binding_retries_and_disposes_without_managed_watchers() {
        let host = local_host();
        let dir = tempfile::tempdir().unwrap();
        let target =
            HookTarget::local_for_exe(&*host, dir.path().join("nonexistent-hook-executable"))
                .unwrap();
        // The forks retain the legacy watcher; native Pi now has a separate
        // capability/instance channel covered by native_pi_control.test.mjs.
        let bridge = pi_extension_ts(&target, HookAgent::OhMyPi).unwrap();
        std::fs::write(dir.path().join("index.ts"), bridge).unwrap();
        let runner = r#"
import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
process.env.TTY7 = '1'; process.env.TTY7_PANE = '1';
delete process.env.TTY7_MANAGED_PI;
const timers = new Set();
globalThis.setInterval = callback => { timers.add(callback); return callback; };
globalThis.clearInterval = timer => timers.delete(timer);
const { default: factory } = await import('./index.ts');
const handlers = new Map();
let fail = true, calls = 0, level;
const pi = {
 on: (name, callback) => handlers.set(name, callback),
 setThinkingLevel: next => { calls++; if (fail) { fail = false; throw Error('not yet bound'); } level = next; },
 getThinkingLevel: () => level,
};
factory(pi);
assert.equal(timers.size, 0);
writeFileSync(new URL('./effort-1', import.meta.url), 'high');
handlers.get('session_start')({}, {});
assert.equal(calls, 1);
for (const tick of timers) tick();
assert.equal(calls, 2); assert.equal(level, 'high');
for (const tick of timers) tick();
assert.equal(calls, 2);
handlers.get('session_shutdown')({}, {});
assert.equal(timers.size, 0);
process.env.TTY7_MANAGED_PI = '1';
factory(pi); handlers.get('session_start')({}, {});
assert.equal(timers.size, 0); assert.equal(calls, 2);
handlers.get('session_shutdown')({}, {});
"#;
        let path = dir.path().join("runner.mjs");
        std::fs::write(&path, runner).unwrap();
        let result = std::process::Command::new("node")
            .arg(path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn owned_file_round_trip_and_ownership_guard() {
        let dir = std::env::temp_dir().join(format!("tty7-owned-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tty7.json");
        let marker = "agent-hook copilot";
        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let content = copilot_hooks_json(&t).unwrap();

        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::NotInstalled
        );
        owned_file_install(&t, &path, &content, marker).expect("fresh install succeeds");
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Installed
        );

        std::fs::write(&path, content.replace(marker, "agent-hook copilot --old")).unwrap();
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Outdated
        );
        owned_file_install(&t, &path, &content, marker).expect("reinstall over our own file");
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Installed
        );

        std::fs::write(&path, "// my own hooks, hands off").unwrap();
        assert!(owned_file_install(&t, &path, &content, marker).is_err());
        assert!(owned_file_uninstall(&t, &path, marker).is_err());

        std::fs::write(&path, &content).unwrap();
        owned_file_uninstall(&t, &path, marker).expect("uninstall succeeds");
        assert!(!path.exists());
        owned_file_uninstall(&t, &path, marker).expect("uninstall is idempotent");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qoder_config_dir_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "TTY7_TEST_QODER_CONFIG_CASE";
        const ROOT_ENV: &str = "TTY7_TEST_QODER_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            // Each case gets its own environment, without changing the one
            // shared by the other tests or touching the user's settings.
            for case in ["override", "empty", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::qoder_config_dir_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path());
                match case {
                    "override" => {
                        child.env("QODER_CONFIG_DIR", sandbox.path().join("custom config"))
                    }
                    "empty" => child.env("QODER_CONFIG_DIR", ""),
                    _ => child.env_remove("QODER_CONFIG_DIR"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated Qoder hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_settings = target.home.join(".qoder").join("settings.json");
        let custom_settings = root.join("custom config").join("settings.json");
        let (settings, untouched) = if case == "override" {
            (&custom_settings, &default_settings)
        } else {
            (&default_settings, &custom_settings)
        };
        let user_config = serde_json::json!({
            "model": "qoder-test",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }]
            }
        });
        for path in [settings, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, user_config.to_string()).unwrap();
        }

        let agent = HookAgent::QoderCLI;
        assert_eq!(agent.target_path(&target), *settings);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.qoder/settings.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(settings)
                .unwrap()
                .contains("agent-hook qodercli")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [settings, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    #[test]
    fn codebuddy_config_dir_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "TTY7_TEST_CODEBUDDY_CONFIG_CASE";
        const ROOT_ENV: &str = "TTY7_TEST_CODEBUDDY_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            // Each case gets its own environment, without changing the one
            // shared by the other tests or touching the user's settings.
            for case in ["override", "blank", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::codebuddy_config_dir_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path());
                match case {
                    "override" => {
                        child.env("CODEBUDDY_CONFIG_DIR", sandbox.path().join("custom config"))
                    }
                    // CodeBuddy trims the value, so whitespace is as unset as empty.
                    "blank" => child.env("CODEBUDDY_CONFIG_DIR", "  "),
                    _ => child.env_remove("CODEBUDDY_CONFIG_DIR"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated CodeBuddy hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_settings = target.home.join(".codebuddy").join("settings.json");
        let custom_settings = root.join("custom config").join("settings.json");
        let (settings, untouched) = if case == "override" {
            (&custom_settings, &default_settings)
        } else {
            (&default_settings, &custom_settings)
        };
        let user_config = serde_json::json!({
            "model": "codebuddy-test",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }]
            }
        });
        for path in [settings, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, user_config.to_string()).unwrap();
        }

        let agent = HookAgent::CodeBuddy;
        assert_eq!(agent.target_path(&target), *settings);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.codebuddy/settings.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(settings)
                .unwrap()
                .contains("agent-hook codebuddy")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [settings, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    /// Crush's hook map is one list under `hooks.PreToolUse` like Claude's, but
    /// each entry carries `command` and `matcher` directly instead of wrapping
    /// them in a nested `hooks` array. The merge has to write the flat shape and
    /// still leave a user's own hooks and the rest of `crush.json` alone.
    #[test]
    fn crush_installs_a_flat_hook_and_preserves_user_entries() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("tty7-crush-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let target = HookTarget::remote(&*host, base.clone());
        let config = HookAgent::Crush.target_path(&target);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let user_config = serde_json::json!({
            "model": "crush-test",
            "hooks": {
                "PreToolUse": [
                    { "matcher": "^bash$", "command": "echo user-hook", "timeout": 5 }
                ]
            }
        });
        std::fs::write(&config, serde_json::to_string_pretty(&user_config).unwrap()).unwrap();

        assert_eq!(
            hooks_state(&target, HookAgent::Crush),
            HooksState::NotInstalled
        );
        install_hooks(&target, HookAgent::Crush).expect("install succeeds");
        assert_eq!(
            hooks_state(&target, HookAgent::Crush),
            HooksState::Installed
        );
        install_hooks(&target, HookAgent::Crush).expect("re-install succeeds");

        let merged: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(merged["model"], "crush-test");
        let entries = merged["hooks"]["PreToolUse"].as_array().unwrap();
        let ours: Vec<&serde_json::Value> = entries
            .iter()
            .filter(|e| {
                e.get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|c| c.contains("agent-hook crush"))
            })
            .collect();
        assert_eq!(ours.len(), 1, "exactly one tty7 entry after two installs");
        assert_eq!(
            ours[0]["command"].as_str(),
            Some(
                target
                    .hook_command(HookAgent::Crush, "tool-complete")
                    .as_str()
            ),
            "the entry is flat and names the tool-complete emitter"
        );
        assert!(
            ours[0].get("hooks").is_none(),
            "Crush does not nest a hooks array inside the entry"
        );
        assert!(
            entries.iter().any(|e| e
                .get("command")
                .and_then(|c| c.as_str())
                .is_some_and(|c| c.contains("user-hook"))),
            "the user's own PreToolUse hook survives"
        );

        assert_eq!(
            uninstall_hooks(&target, HookAgent::Crush).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(
            hooks_state(&target, HookAgent::Crush),
            HooksState::NotInstalled
        );
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(
            after, user_config,
            "uninstall restores the user's file exactly"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn crush_global_config_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "TTY7_TEST_CRUSH_CONFIG_CASE";
        const ROOT_ENV: &str = "TTY7_TEST_CRUSH_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            // Each case gets its own environment, without changing the one
            // shared by the other tests or touching the user's settings.
            for case in ["override", "empty", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::crush_global_config_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path())
                    // `crush_settings_path` falls back to `$XDG_CONFIG_HOME`
                    // before the sandbox home, and CI exports it. Neutralise it
                    // so the default lands under the home this test owns.
                    .env_remove("XDG_CONFIG_HOME");
                match case {
                    "override" => {
                        child.env("CRUSH_GLOBAL_CONFIG", sandbox.path().join("custom config"))
                    }
                    "empty" => child.env("CRUSH_GLOBAL_CONFIG", ""),
                    _ => child.env_remove("CRUSH_GLOBAL_CONFIG"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated Crush hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_config = target.home.join(".config").join("crush").join("crush.json");
        let custom_config = root.join("custom config").join("crush.json");
        let (config, untouched) = if case == "override" {
            (&custom_config, &default_config)
        } else {
            (&default_config, &custom_config)
        };
        let user_config = serde_json::json!({
            "model": "crush-test",
            "hooks": {
                "PreToolUse": [
                    { "command": "echo user-hook" }
                ]
            }
        });
        for path in [config, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, serde_json::to_string(&user_config).unwrap()).unwrap();
        }

        let agent = HookAgent::Crush;
        assert_eq!(agent.target_path(&target), *config);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.config/crush/crush.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(config)
                .unwrap()
                .contains("agent-hook crush")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [config, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    #[test]
    fn install_is_idempotent_and_preserves_user_hooks() {
        let dir = std::env::temp_dir().join(format!("tty7-hooks-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(
            &settings,
            serde_json::json!({
                "model": "opus",
                "hooks": {
                    "Stop": [{ "hooks": [{ "type": "command", "command": "afplay ding.aiff" }] }]
                }
            })
            .to_string(),
        )
        .unwrap();
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            HookAgent::Claude.target_path(&remote),
            PathBuf::from("/home/me/.claude/settings.json")
        );

        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::NotInstalled);
        install_hooks(&t, HookAgent::Claude).expect("install succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Installed);

        install_hooks(&t, HookAgent::Claude).expect("re-install succeeds");
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["model"], "opus");
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(
            stop.iter()
                .filter(|m| marker_command(m, "agent-hook claude").is_some())
                .count(),
            1,
            "exactly one tty7 entry after two installs"
        );
        assert!(
            stop.iter()
                .any(|m| m.to_string().contains("afplay ding.aiff")),
            "the user's own Stop hook survives"
        );
        for (event, _) in CLAUDE_HOOK_EVENTS {
            assert!(
                root["hooks"][*event]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| marker_command(m, "agent-hook claude").is_some()),
                "{event} carries the tty7 hook"
            );
        }
        // The question hook is matched, so it fires on `AskUserQuestion` alone
        // rather than on every tool call.
        let pre = root["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| marker_command(entry, "agent-hook claude").is_some())
            .expect("PreToolUse carries a tty7 entry")
            .clone();
        assert_eq!(pre["matcher"], CLAUDE_ASK_MATCHER);
        assert!(
            pre.to_string().contains("agent-hook claude ask-block"),
            "the entry blocks on the popup and reports the question: {pre}"
        );
        assert!(
            pre.to_string().contains("\"timeout\"") && pre.to_string().contains("660"),
            "the blocking ask is given room past its 590 s wait: {pre}"
        );

        let healthy = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(
            &settings,
            healthy.replace("agent-hook claude stop", "agent-hook claude stop --stale"),
        )
        .unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Outdated);
        install_hooks(&t, HookAgent::Claude).expect("reinstall over an outdated entry succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Installed);

        // An entry written before the matcher existed fires on every tool, so
        // it has to read as stale and let the launch-time refresh rewrite it.
        let mut root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        for entry in root["hooks"]["PreToolUse"].as_array_mut().unwrap() {
            if marker_command(entry, "agent-hook claude").is_some() {
                entry.as_object_mut().unwrap().remove("matcher");
            }
        }
        std::fs::write(&settings, root.to_string()).unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Outdated);
        install_hooks(&t, HookAgent::Claude).expect("reinstall restores the matcher");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Installed);

        uninstall_hooks(&t, HookAgent::Claude).expect("uninstall succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::NotInstalled);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["model"], "opus");
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        assert!(
            stop.iter()
                .any(|m| m.to_string().contains("afplay ding.aiff")),
            "the user's own Stop hook survives uninstall"
        );
        assert!(
            root["hooks"].get("SessionStart").is_none(),
            "an event list that held only the tty7 hook is dropped"
        );
        uninstall_hooks(&t, HookAgent::Claude).expect("uninstall is idempotent");

        unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Kimi's hooks share `config.toml` with the user's providers and models,
    /// so the merge must leave everything that is not ours — including
    /// comments and formatting — byte-for-byte alone.
    #[test]
    fn kimi_install_preserves_the_user_s_config_toml() {
        let dir = std::env::temp_dir().join(format!("tty7-kimi-hooks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.toml");
        let user_half = concat!(
            "# my providers\n",
            "default_model = \"kimi-k2\"\n",
            "\n",
            "[[hooks]]\n",
            "event = \"Stop\"\n",
            "command = \"afplay ding.aiff\"\n",
        );
        std::fs::write(&config, user_half).unwrap();
        unsafe { std::env::set_var("KIMI_CODE_HOME", &dir) };

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        assert_eq!(HookAgent::Kimi.target_path(&t), config);

        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        install_hooks(&t, HookAgent::Kimi).expect("install succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        install_hooks(&t, HookAgent::Kimi).expect("re-install succeeds");

        let written = std::fs::read_to_string(&config).unwrap();
        assert!(
            written.starts_with(user_half),
            "the user's half of config.toml — comment included — survives untouched"
        );
        let doc: toml_edit::DocumentMut = written.parse().expect("still valid TOML");
        let hooks = doc["hooks"].as_array_of_tables().unwrap();
        assert_eq!(
            hooks
                .iter()
                .filter(|e| toml_command_is_marked(e, "agent-hook kimi"))
                .count(),
            KIMI_HOOK_EVENTS.len(),
            "exactly one tty7 entry per event after two installs"
        );
        for (event, _) in KIMI_HOOK_EVENTS {
            assert!(
                hooks.iter().any(|e| {
                    toml_command_is_marked(e, "agent-hook kimi")
                        && e.get("event").and_then(|v| v.as_str()) == Some(*event)
                }),
                "{event} carries the tty7 hook"
            );
        }

        let healthy = std::fs::read_to_string(&config).unwrap();
        std::fs::write(
            &config,
            healthy.replace("agent-hook kimi stop", "agent-hook kimi stop --stale"),
        )
        .unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("reinstall over an outdated entry succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);

        uninstall_hooks(&t, HookAgent::Kimi).expect("uninstall succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        let after = std::fs::read_to_string(&config).unwrap();
        assert!(
            after.contains("afplay ding.aiff"),
            "the user's own Stop hook survives uninstall"
        );
        assert!(!after.contains("agent-hook kimi"));
        uninstall_hooks(&t, HookAgent::Kimi).expect("uninstall is idempotent");

        std::fs::write(&config, "not = valid = toml").unwrap();
        assert!(
            install_hooks(&t, HookAgent::Kimi).is_err(),
            "a config.toml that does not parse is left alone"
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "not = valid = toml",
            "and is not rewritten on the way out"
        );
        assert!(
            uninstall_hooks(&t, HookAgent::Kimi).is_err(),
            "uninstall refuses the same file"
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "not = valid = toml"
        );

        unsafe { std::env::remove_var("KIMI_CODE_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `config.toml` that parses but spells `hooks` as something other than
    /// an array of tables is a file we do not understand. Every one of these
    /// must come back as a refusal with the file untouched — the one thing
    /// that must never happen to the file holding the user's API keys is a
    /// silent rewrite.
    #[test]
    fn kimi_refuses_a_hooks_key_of_the_wrong_toml_type() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("tty7-kimi-shapes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        for (name, text) in [
            ("a_string", "hooks = \"nope\"\n"),
            ("a_table", "[hooks]\nfoo = 1\n"),
            (
                "an_inline_array",
                "hooks = [{ event = \"Stop\", command = \"afplay a.aiff\" }]\n",
            ),
        ] {
            let home = base.join(name);
            let t = HookTarget::remote(&*host, home.clone());
            let config = HookAgent::Kimi.target_path(&t);
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(&config, text).unwrap();

            assert_eq!(
                hooks_state(&t, HookAgent::Kimi),
                HooksState::NotInstalled,
                "{name}: nothing of ours is in there"
            );
            assert!(
                install_hooks(&t, HookAgent::Kimi).is_err(),
                "{name}: install refuses"
            );
            assert_eq!(
                uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
                HookOutcome::NoTty7Hooks,
                "{name}: uninstall finds nothing of ours"
            );
            assert_eq!(
                std::fs::read_to_string(&config).unwrap(),
                text,
                "{name}: the file is byte-for-byte what it was"
            );
        }

        // `hooks = []` is the one shape that carries no configuration at all,
        // so it is promoted instead of refused.
        let home = base.join("an_empty_array");
        let t = HookTarget::remote(&*host, home.clone());
        let config = HookAgent::Kimi.target_path(&t);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "model = \"k2\"\nhooks = []\n").unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("an empty inline array is promoted, not refused");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let written = std::fs::read_to_string(&config).unwrap();
        assert!(written.starts_with("model = \"k2\"\n"), "{written}");
        assert!(!written.contains("hooks = []"), "{written}");
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::Removed
        );
        assert!(
            !std::fs::read_to_string(&config).unwrap().contains("hooks"),
            "the key goes when the last entry in it does"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The rest of the TOML merge contract: a file that does not exist yet, a
    /// second install that changes nothing, entries a hand-edit has mangled,
    /// and an uninstall that has to thread its removals between the user's own
    /// entries and the tables that follow them.
    #[test]
    fn kimi_toml_merge_holds_up_across_the_awkward_shapes() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("tty7-kimi-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let marker = "agent-hook kimi";

        // Nothing there at all: install creates the directory and the file.
        let t = HookTarget::remote(&*host, base.join("fresh"));
        let config = HookAgent::Kimi.target_path(&t);
        assert!(!config.exists());
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::NothingInstalled,
            "there is no file to take anything out of"
        );
        install_hooks(&t, HookAgent::Kimi).expect("install writes a fresh config.toml");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let once = std::fs::read_to_string(&config).unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("re-install succeeds");
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            once,
            "a second install is byte-for-byte the first — no churn, no growth"
        );

        // A hand-edit that drops `event` leaves an entry that is ours and is
        // broken. That is Outdated, not NotInstalled: `refresh_hooks` only
        // ever revisits Outdated, so anything else hides the damage.
        let mangled = once.replacen("event = \"SessionStart\"\n", "", 1);
        assert_ne!(mangled, once);
        std::fs::write(&config, &mangled).unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("install repairs it");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), once);

        // One marked entry too many is Outdated too, and install prunes it.
        // This one has no `event` at all, so counting only the entries that
        // still name one would find the full roster and call it Installed
        // while a broken ninth entry sat there.
        let mut extra = std::fs::read_to_string(&config).unwrap();
        extra.push_str("\n[[hooks]]\ncommand = \"tty7 agent-hook kimi stop\"\n");
        std::fs::write(&config, &extra).unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("install prunes the stray");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let doc: toml_edit::DocumentMut =
            std::fs::read_to_string(&config).unwrap().parse().unwrap();
        assert_eq!(
            doc["hooks"]
                .as_array_of_tables()
                .unwrap()
                .iter()
                .filter(|e| toml_command_is_marked(e, marker))
                .count(),
            KIMI_HOOK_EVENTS.len()
        );

        // The user's own entry comes first and another table follows ours:
        // uninstall has to take out the middle and leave both ends alone.
        let t = HookTarget::remote(&*host, base.join("sandwich"));
        let config = HookAgent::Kimi.target_path(&t);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let user_half = concat!(
            "# mine\n",
            "[[hooks]]\n",
            "event = \"Stop\"\n",
            "command = \"afplay a.aiff\"  # ding\n",
            "\n",
            "[providers.moonshot]\n",
            "api_key = \"secret\"\n",
        );
        std::fs::write(&config, user_half).unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("install");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let merged = std::fs::read_to_string(&config).unwrap();
        assert!(
            merged.starts_with(
                "# mine\n[[hooks]]\nevent = \"Stop\"\ncommand = \"afplay a.aiff\"  # ding\n"
            ),
            "the user's entry and its trailing comment come through verbatim:\n{merged}"
        );
        assert!(merged.contains("[providers.moonshot]\napi_key = \"secret\"\n"));
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            user_half,
            "uninstall puts the file back exactly as the user left it"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Kimi's `Stop` does not fire when the user interrupts a turn or when one
    /// dies on an error, so the pane would sit on "working" forever without
    /// the two events that do.
    #[test]
    fn kimi_reports_every_way_a_turn_ends() {
        for event in ["Stop", "Interrupt", "StopFailure"] {
            assert_eq!(
                KIMI_HOOK_EVENTS
                    .iter()
                    .find(|(hook_event, _)| *hook_event == event)
                    .map(|(_, tty7_event)| *tty7_event),
                Some("stop"),
                "{event} has to end the turn like Stop does"
            );
        }
        assert!(
            !KIMI_HOOK_EVENTS
                .iter()
                .any(|(hook_event, _)| *hook_event == "Notification"),
            "Notification fires for background-task chatter and would strand the pane on waiting"
        );
    }
}
