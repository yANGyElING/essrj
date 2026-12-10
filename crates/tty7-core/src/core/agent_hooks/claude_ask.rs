//! Claude Code's PreToolUse adapter for the pane-local ask/1 protocol.
use std::io::{self, Read as _};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};
use tokio::time::{Instant, timeout_at};

use crate::core::ask_v1::{Agent, Answer, Ask, Mode, Question, now_ms};

// Return before Claude's hook watchdog, leaving time to flush the final
// hook decision even when the answer deadline fires.
const ANSWER_WAIT: Duration = Duration::from_secs(590);
const CLAIM_WAIT: Duration = Duration::from_secs(1);
const WRITE_WAIT: Duration = Duration::from_secs(1);
const FALLBACK_STATUS_WAIT: Duration = Duration::from_millis(100);
const MAX_ASK_STDIN: usize = 256 * 1024;
// Give native fallback status a separate bounded read budget. Never infer
// tool identity or emit status from an incomplete JSON prefix.
pub(super) const MAX_STATUS_STDIN: usize = 1024 * 1024;
const MAX_FRAME: usize = 256 * 1024;

fn ask_from_input(tool_input: &Value, deadline_at: u64) -> Option<Ask> {
    let questions: Vec<Question> =
        serde_json::from_value(tool_input.get("questions")?.clone()).ok()?;
    let ask = Ask {
        agent: Agent::ClaudeCode,
        mode: Mode::Form,
        deadline_at: Some(deadline_at),
        blocking: true,
        questions,
    };
    // Native answers use exact question text as the map key and comma-joined
    // labels for multi-select answers. Don't take over ambiguous questionnaires.
    (ask.valid()
        && ask.questions.iter().enumerate().all(|(i, question)| {
            ask.questions[..i]
                .iter()
                .all(|other| other.question != question.question)
                && (!question.multi_select
                    || question
                        .options
                        .iter()
                        .all(|option| !option.label.contains(',')))
        }))
    .then_some(ask)
}

fn answers_for_input(ask: &Ask, answers: &[Answer], note: Option<&str>) -> Option<Value> {
    if !ask.valid_answer(answers, note) {
        return None;
    }
    Some(Value::Object(
        ask.questions
            .iter()
            .zip(answers)
            .map(|(question, answer)| {
                let text = answer.text.clone().unwrap_or_else(|| {
                    answer
                        .choices
                        .iter()
                        .map(|&i| question.options[i].label.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                });
                (question.question.clone(), Value::String(text))
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum FromHost {
    Claim,
    Answer {
        answers: Vec<Answer>,
        #[serde(default)]
        note: Option<String>,
    },
    Cancel,
}

async fn read_frame<S: AsyncRead + Unpin>(stream: &mut BufReader<S>) -> io::Result<FromHost> {
    let mut frame = Vec::new();
    loop {
        let buf = stream.fill_buf().await?;
        if buf.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let end = buf.iter().position(|&byte| byte == b'\n');
        let len = end.map_or(buf.len(), |i| i + 1);
        if frame.len() + len > MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        frame.extend_from_slice(&buf[..len]);
        stream.consume(len);
        if end.is_some() {
            let value: Value = serde_json::from_slice(&frame)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            // Optional wire fields may be omitted, but null is not omission.
            // The shared model uses Option for ergonomic internal storage.
            let null_note = value.get("note").is_some_and(Value::is_null);
            let null_answer_field =
                value
                    .get("answers")
                    .and_then(Value::as_array)
                    .is_some_and(|answers| {
                        answers.iter().any(|answer| {
                            ["text", "note"]
                                .iter()
                                .any(|field| answer.get(field).is_some_and(Value::is_null))
                        })
                    });
            if null_note || null_answer_field {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return serde_json::from_value(value)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
        }
    }
}

async fn write_frame<S: AsyncWrite + Unpin>(stream: &mut S, frame: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame)?;
    if bytes.len() >= MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    timeout_at(Instant::now() + WRITE_WAIT, stream.write_all(&bytes)).await??;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    Native,
    Answered(Value),
    Cancelled,
    Timeout,
    Disconnected,
    Aborted,
}

impl Outcome {
    fn status(&self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Answered(_) => "answered",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::Disconnected => "disconnected",
            Self::Aborted => "aborted",
        }
    }

    fn disconnect(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::InvalidData => Self::Aborted,
            _ => Self::Disconnected,
        }
    }
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    ask: &Ask,
    answer_deadline: Instant,
    trace: &str,
    deliver: impl FnOnce(Outcome) -> io::Result<()>,
) -> Outcome {
    let mut stream = BufReader::new(stream);
    let Ok(mut frame) = serde_json::to_value(ask) else {
        return Outcome::Native;
    };
    frame["type"] = json!("ask");
    if let Err(error) = write_frame(stream.get_mut(), &frame).await {
        log::info!(
            "claude_ask {trace} stage=ask_write_failed kind={:?}",
            error.kind()
        );
        return Outcome::Native;
    }
    let claim_deadline = (Instant::now() + CLAIM_WAIT).min(answer_deadline);
    if !matches!(
        timeout_at(claim_deadline, read_frame(&mut stream)).await,
        Ok(Ok(FromHost::Claim))
    ) || Instant::now() >= claim_deadline
        || ask.expired()
    {
        log::info!("claude_ask {trace} stage=claim_not_accepted");
        return Outcome::Native;
    }

    // Accepting claim is the point of no return, not delivering the ack.
    if write_frame(stream.get_mut(), &json!({"type": "claimed"}))
        .await
        .is_err()
    {
        log::warn!("claude_ask {trace} stage=claimed_write_failed");
        let _ = deliver(Outcome::Disconnected);
        return Outcome::Disconnected;
    }
    log::info!("claude_ask {trace} stage=claim_accepted");
    let outcome = loop {
        let message = timeout_at(answer_deadline, read_frame(&mut stream)).await;
        if Instant::now() >= answer_deadline || ask.expired() {
            break Outcome::Timeout;
        }
        match message {
            Ok(Ok(FromHost::Cancel)) => break Outcome::Cancelled,
            Ok(Ok(FromHost::Answer { answers, note })) => {
                log::info!(
                    "claude_ask {trace} stage=answer_received count={}",
                    answers.len()
                );
                if let Some(answer) = answers_for_input(ask, &answers, note.as_deref()) {
                    log::info!("claude_ask {trace} stage=answer_validated");
                    break Outcome::Answered(answer);
                }
                log::info!("claude_ask {trace} stage=answer_rejected");
                if write_frame(stream.get_mut(), &json!({"type": "rejected"}))
                    .await
                    .is_err()
                {
                    break Outcome::Disconnected;
                }
            }
            Ok(Ok(FromHost::Claim)) => break Outcome::Aborted,
            Ok(Err(error)) => break Outcome::disconnect(&error),
            Err(_) => break Outcome::Timeout,
        }
    };
    if deliver(outcome.clone()).is_err() {
        return Outcome::Disconnected;
    }
    // A malformed frame or other protocol violation closes the connection;
    // an already broken stream cannot receive a terminal frame either.
    if !matches!(outcome, Outcome::Disconnected | Outcome::Aborted) {
        let sent = write_frame(
            stream.get_mut(),
            &json!({"type": "closed", "status": outcome.status()}),
        )
        .await
        .is_ok();
        log::info!(
            "claude_ask {trace} stage=closed status={} sent={sent}",
            outcome.status()
        );
    }
    outcome
}

#[cfg(unix)]
async fn connect(endpoint: &std::path::Path) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    if !endpoint.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    tokio::net::UnixStream::connect(endpoint).await
}

#[cfg(windows)]
async fn connect(endpoint: &std::path::Path) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    if !endpoint
        .to_str()
        .is_some_and(|path| path.starts_with(r"\\.\pipe\"))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
            Err(err)
                if err.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32) =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            result => return result,
        }
    }
}

const ASK_TOOL: &str = super::CLAUDE_ASK_MATCHER;

fn trace_ids(payload: &Value) -> String {
    fn id(value: Option<&Value>) -> &str {
        value
            .and_then(Value::as_str)
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
            })
            .unwrap_or("-")
    }
    format!(
        "session_id={} tool_use_id={}",
        id(payload.get("session_id")),
        id(payload
            .get("tool_use_id")
            .or_else(|| payload.get("tool_call_id")))
    )
}

fn completion_record(input: &str) -> Option<String> {
    if input.len() > MAX_STATUS_STDIN || !input.contains(ASK_TOOL) {
        return None;
    }
    let payload = serde_json::from_str::<Value>(input).ok()?;
    if payload["tool_name"] != ASK_TOOL || payload["hook_event_name"] != "PostToolUse" {
        return None;
    }
    let count = |field: &str| {
        payload
            .pointer(field)
            .and_then(Value::as_object)
            .map(|map| map.len())
    };
    Some(format!(
        "{} stage=post_tool_use input_answers={:?} response_answers={:?}",
        trace_ids(&payload),
        count("/tool_input/answers"),
        count("/tool_response/answers")
    ))
}

pub(super) fn trace_completion(input: &str) {
    if let Some(record) = completion_record(input) {
        crate::core::logfile::install("claude-ask");
        log::info!("claude_ask {record}");
    }
}

#[derive(Deserialize)]
struct StatusInput {
    tool_name: String,
    session_id: Option<String>,
    tool_use_id: Option<String>,
    tool_call_id: Option<String>,
}

fn read_input(input: impl io::Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(MAX_STATUS_STDIN as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn fallback_status_sequence(input: &[u8]) -> Option<Vec<u8>> {
    if input.len() > MAX_STATUS_STDIN {
        return None;
    }
    // Deserialize only the status envelope, ignoring questionnaire fields.
    // Validate UTF-8 even in skipped fields; require a JSON object rather
    // than Serde's positional representation of a struct.
    let input = std::str::from_utf8(input).ok()?;
    if !input.trim_start().starts_with('{') {
        return None;
    }
    let payload: StatusInput = serde_json::from_str(input).ok()?;
    if payload.tool_name != ASK_TOOL {
        return None;
    }
    let detail = json!({
        "session_id": payload.session_id,
        "tool_call_id": payload.tool_use_id.or(payload.tool_call_id),
    });
    let sequence = super::build_hook_sequence("claude", "question-asked", &detail.to_string());
    (!sequence.is_empty()).then_some(sequence)
}

fn emit_fallback_status(input: &[u8]) {
    let Some(sequence) = fallback_status_sequence(input) else {
        return;
    };
    // This short-lived hook may exit with the best-effort writer still
    // blocked. Never let tty lookup or an unresponsive console hold up the
    // native prompt. A claimed ask never starts this worker at all.
    let (done, completed) = std::sync::mpsc::channel();
    if std::thread::Builder::new()
        .spawn(move || {
            super::write_to_controlling_tty(&sequence);
            let _ = done.send(());
        })
        .is_ok()
    {
        let _ = completed.recv_timeout(FALLBACK_STATUS_WAIT);
    }
}

/// The command's stdout belongs exclusively to Claude's hook runner. No
/// decision means native presentation; after claim even an I/O failure must
/// yield a deny rather than reopen the native questionnaire.
pub(super) fn run(input: impl io::Read) {
    let bytes = match read_input(input) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::warn!(
                "claude_ask stage=native_fallback reason=stdin_read kind={:?}",
                error.kind()
            );
            return;
        }
    };
    if bytes.len() > MAX_ASK_STDIN {
        log::info!("claude_ask stage=native_fallback reason=stdin_size");
        emit_fallback_status(&bytes);
        return;
    }
    let Ok(mut payload) = serde_json::from_slice::<Value>(&bytes) else {
        log::warn!("claude_ask stage=native_fallback reason=invalid_json");
        return;
    };
    if payload.get("tool_name").and_then(Value::as_str) != Some(ASK_TOOL) {
        return;
    }
    let trace = trace_ids(&payload);
    log::info!("claude_ask {trace} stage=pre_tool_use");
    let outcome = (|| -> Result<Outcome, &'static str> {
        let endpoint =
            std::path::PathBuf::from(std::env::var_os("ASK_V1_SOCKET").ok_or("no_endpoint")?);
        let ask = ask_from_input(
            &payload["tool_input"],
            now_ms() + ANSWER_WAIT.as_millis() as u64,
        )
        .ok_or("unsupported_input")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "runtime")?;
        runtime.block_on(async {
            let start = Instant::now();
            let endpoint = timeout_at(start + CLAIM_WAIT, connect(&endpoint))
                .await
                .map_err(|_| "connect_timeout")?
                .map_err(|_| "connect_failed")?;
            Ok(
                exchange(endpoint, &ask, start + ANSWER_WAIT, &trace, |outcome| {
                    let status = outcome.status();
                    let result = emit_decision(io::stdout().lock(), &mut payload, outcome);
                    match &result {
                        Ok(()) => log::info!(
                            "claude_ask {trace} stage=hook_stdout_flushed status={status}"
                        ),
                        Err(error) => log::warn!(
                            "claude_ask {trace} stage=hook_stdout_failed status={status} kind={:?}",
                            error.kind()
                        ),
                    }
                    result
                })
                .await,
            )
        })
    })()
    .unwrap_or_else(|reason| {
        log::info!("claude_ask {trace} stage=native_fallback reason={reason}");
        Outcome::Native
    });
    if outcome == Outcome::Native {
        emit_fallback_status(&bytes);
    }
    log::info!(
        "claude_ask {trace} stage=hook_end status={}",
        outcome.status()
    );
}

fn emit_decision(mut out: impl io::Write, payload: &mut Value, outcome: Outcome) -> io::Result<()> {
    let decision = match outcome {
        Outcome::Native => return Ok(()),
        Outcome::Answered(answers) => {
            let mut updated = payload["tool_input"].take();
            updated["answers"] = answers;
            json!({"hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": updated})
        }
        _ => {
            let reason = match outcome {
                Outcome::Cancelled => "The user dismissed the question in tty7.",
                Outcome::Timeout => "The tty7 question timed out without an answer.",
                _ => "The tty7 question was interrupted before an answer was accepted.",
            };
            json!({"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason})
        }
    };
    writeln!(out, "{}", json!({"hookSpecificOutput": decision}))?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::DuplexStream;

    fn input() -> Value {
        json!({"questions": [{
            "question": "Which databases?", "header": "DB", "multiSelect": true,
            "options": [{"label": "Postgres", "description": "Relational", "preview": "**Preview**"}, {"label": "SQLite"}]
        }, {"question": "Why?"}]})
    }

    #[test]
    fn completion_records_only_ids_and_answer_counts() {
        let mut payload = json!({
            "hook_event_name": "PostToolUse", "tool_name": ASK_TOOL,
            "session_id": "trace-id", "tool_use_id": "toolu_123",
            "tool_input": {"answers": {"private question": "private answer"}},
            "tool_response": {"answers": {"private question": "private answer"}},
            "padding": "a".repeat(super::super::MAX_STDIN as usize),
        });
        assert_eq!(
            completion_record(&payload.to_string()).as_deref(),
            Some(
                "session_id=trace-id tool_use_id=toolu_123 stage=post_tool_use input_answers=Some(1) response_answers=Some(1)"
            )
        );
        payload["tool_name"] = json!("Read");
        payload["message"] = json!(ASK_TOOL);
        assert!(completion_record(&payload.to_string()).is_none());
        payload["tool_name"] = json!(ASK_TOOL);
        payload["hook_event_name"] = json!("PreToolUse");
        assert!(completion_record(&payload.to_string()).is_none());
        payload["hook_event_name"] = json!("PostToolUse");
        payload["padding"] = json!("x".repeat(MAX_STATUS_STDIN));
        assert!(completion_record(&payload.to_string()).is_none());
    }

    #[test]
    fn trace_ids_omit_malformed_and_oversize_fields() {
        assert_eq!(
            trace_ids(&json!({"tool_call_id": "call.1"})),
            "session_id=- tool_use_id=call.1"
        );
        assert_eq!(
            trace_ids(&json!({"tool_use_id": "call\nprivate", "session_id": "a".repeat(129)})),
            "session_id=- tool_use_id=-"
        );
    }

    #[test]
    fn claude_mapping_preserves_question_text_and_previews() {
        let ask = ask_from_input(&input(), now_ms() + 1000).unwrap();
        assert_eq!(ask.questions[0].options[0].description, "Relational");
        assert_eq!(ask.questions[0].options[0].preview, "**Preview**");
        let answer = serde_json::from_value::<Vec<Answer>>(json!([
            {"choices": [0, 1]}, {"text": "Try both"}
        ]))
        .unwrap();
        assert_eq!(
            answers_for_input(&ask, &answer, None).unwrap(),
            json!({
                "Which databases?": "Postgres, SQLite", "Why?": "Try both"
            })
        );
    }

    #[test]
    fn ambiguous_claude_input_stays_native() {
        let mut input = input();
        input["questions"][1]["question"] = json!("Which databases?");
        assert!(ask_from_input(&input, now_ms() + 1000).is_none());
    }

    #[test]
    fn multi_select_with_comma_labels_stays_native() {
        let mut input = input();
        input["questions"][0]["options"][0]["label"] = json!("Postgres, hosted");
        assert!(ask_from_input(&input, now_ms() + 1000).is_none());
        input["questions"][0]["multiSelect"] = json!(false);
        assert!(ask_from_input(&input, now_ms() + 1000).is_some());
    }

    #[test]
    fn hook_stdout_is_empty_before_claim_and_one_json_decision_after_claim() {
        let mut payload = json!({"tool_input": input()});
        let mut out = Vec::new();
        emit_decision(&mut out, &mut payload, Outcome::Native).unwrap();
        assert!(out.is_empty());
        let answers = json!({"Which databases?": "Postgres", "Why?": "Existing app"});
        let mut updated = input();
        updated["answers"] = answers.clone();
        emit_decision(&mut out, &mut payload, Outcome::Answered(answers)).unwrap();
        assert_eq!(out.iter().filter(|&&byte| byte == b'\n').count(), 1);
        assert_eq!(
            serde_json::from_slice::<Value>(&out).unwrap(),
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": updated
            }})
        );
        for outcome in [
            Outcome::Cancelled,
            Outcome::Timeout,
            Outcome::Disconnected,
            Outcome::Aborted,
        ] {
            out.clear();
            emit_decision(&mut out, &mut payload, outcome).unwrap();
            let decision = &serde_json::from_slice::<Value>(&out).unwrap()["hookSpecificOutput"];
            assert_eq!(decision["permissionDecision"], "deny");
            assert!(decision.get("updatedInput").is_none());
        }
    }

    #[test]
    fn native_fallback_emits_only_status_even_above_takeover_limit() {
        let bytes = serde_json::to_vec(&json!({
            "tool_input": {"questions": input(), "padding": "x".repeat(MAX_ASK_STDIN)},
            "session_id": "a-session",
            "tool_use_id": "a-call",
            "tool_name": ASK_TOOL,
        }))
        .unwrap();
        let bytes = read_input(bytes.as_slice()).unwrap();
        assert!(bytes.len() > MAX_ASK_STDIN);
        let sequence = fallback_status_sequence(&bytes).unwrap();
        let frame = std::str::from_utf8(&sequence).unwrap();
        let prefix = format!("\x1b]777;notify;{};", super::super::AGENT_EVENT_SENTINEL);
        let body = frame
            .strip_prefix(&prefix)
            .unwrap()
            .strip_suffix('\x07')
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({
                "v": 1, "agent": "claude", "event": "question-asked",
                "session_id": "a-session", "tool_call_id": "a-call"
            })
        );
    }

    #[test]
    fn native_fallback_does_not_infer_tool_identity_from_untrusted_data() {
        for bytes in [
            br#"{"tool_name":"AskUserQuestion","tool_input": "#.as_slice(),
            br#"{"tool_name":"AskUserQuestion","tool_name":"Bash"}"#,
            br#"{"tool_name":"Bash","tool_input":{"tool_name":"AskUserQuestion"}}"#,
            br#"["AskUserQuestion", null, null, null]"#,
        ] {
            assert!(fallback_status_sequence(bytes).is_none());
        }
        let mut bytes = br#"{"tool_name":"AskUserQuestion"}"#.to_vec();
        bytes.resize(MAX_STATUS_STDIN + 32, b' ');
        let bytes = read_input(bytes.as_slice()).unwrap();
        assert_eq!(bytes.len(), MAX_STATUS_STDIN + 1);
        assert!(fallback_status_sequence(&bytes).is_none());
    }

    async fn frame(peer: &mut BufReader<DuplexStream>) -> Value {
        let mut line = String::new();
        assert!(peer.read_line(&mut line).await.unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    }

    async fn send(peer: &mut BufReader<DuplexStream>, value: Value) {
        write_frame(peer.get_mut(), &value).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn rejects_invalid_answer_then_accepts_retry() {
        let ask = ask_from_input(&input(), now_ms() + 10_000).unwrap();
        let (adapter, peer) = tokio::io::duplex(4096);
        let (outcome, ()) = tokio::join!(
            exchange(
                adapter,
                &ask,
                Instant::now() + Duration::from_secs(5),
                "test",
                |_| Ok(())
            ),
            async {
                let mut peer = BufReader::new(peer);
                let request = frame(&mut peer).await;
                assert_eq!(request["type"], "ask");
                assert_eq!(request["agent"], "claude-code");
                send(&mut peer, json!({"type":"claim"})).await;
                assert_eq!(frame(&mut peer).await["type"], "claimed");
                send(
                    &mut peer,
                    json!({"type":"answer","answers":[{"choices":[3]},{"text":"Both"}]}),
                )
                .await;
                assert_eq!(frame(&mut peer).await["type"], "rejected");
                send(
                    &mut peer,
                    json!({"type":"answer","answers":[{"choices":[0,1]},{"text":"Both"}]}),
                )
                .await;
                assert_eq!(
                    frame(&mut peer).await,
                    json!({"type":"closed","status":"answered"})
                );
            }
        );
        assert_eq!(
            outcome,
            Outcome::Answered(json!({"Which databases?":"Postgres, SQLite","Why?":"Both"}))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_and_deadline_are_closed_without_native_fallback() {
        for cancel in [true, false] {
            let ask = ask_from_input(&input(), now_ms() + 10_000).unwrap();
            let (adapter, peer) = tokio::io::duplex(4096);
            let (outcome, ()) = tokio::join!(
                exchange(
                    adapter,
                    &ask,
                    Instant::now() + Duration::from_secs(2),
                    "test",
                    |_| Ok(())
                ),
                async {
                    let mut peer = BufReader::new(peer);
                    assert_eq!(frame(&mut peer).await["type"], "ask");
                    send(&mut peer, json!({"type":"claim"})).await;
                    assert_eq!(frame(&mut peer).await["type"], "claimed");
                    if cancel {
                        send(&mut peer, json!({"type":"cancel"})).await;
                    }
                    let closed = frame(&mut peer).await;
                    assert_eq!(
                        closed,
                        json!({"type":"closed","status": if cancel { "cancelled" } else { "timeout" }})
                    );
                }
            );
            assert_eq!(
                outcome,
                if cancel {
                    Outcome::Cancelled
                } else {
                    Outcome::Timeout
                }
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failed_hook_delivery_never_reports_answered() {
        let ask = ask_from_input(&input(), now_ms() + 10_000).unwrap();
        let (adapter, peer) = tokio::io::duplex(4096);
        let (outcome, ()) = tokio::join!(
            exchange(
                adapter,
                &ask,
                Instant::now() + Duration::from_secs(2),
                "test",
                |outcome| {
                    assert!(matches!(outcome, Outcome::Answered(_)));
                    Err(io::ErrorKind::BrokenPipe.into())
                }
            ),
            async {
                let mut peer = BufReader::new(peer);
                assert_eq!(frame(&mut peer).await["type"], "ask");
                send(&mut peer, json!({"type":"claim"})).await;
                assert_eq!(frame(&mut peer).await["type"], "claimed");
                send(
                    &mut peer,
                    json!({"type":"answer","answers":[{"choices":[0]},{"text":"Both"}]}),
                )
                .await;
                assert_eq!(peer.read_line(&mut String::new()).await.unwrap(), 0);
            }
        );
        assert_eq!(outcome, Outcome::Disconnected);
    }

    #[tokio::test]
    async fn framing_rejects_partial_oversized_and_null_fields() {
        for bytes in [
            b"{\"type\":\"claim\"}".to_vec(),
            vec![b'x'; MAX_FRAME + 1],
            b"{\"type\":\"answer\",\"answers\":[{\"text\":null}]}\n".to_vec(),
            b"{\"type\":\"answer\",\"answers\":[],\"note\":null}\n".to_vec(),
        ] {
            let mut stream = BufReader::new(bytes.as_slice());
            assert!(read_frame(&mut stream).await.is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_to_claim_falls_back_but_disconnect_after_claim_does_not() {
        let ask = ask_from_input(&input(), now_ms() + 10_000).unwrap();
        let (adapter, _peer) = tokio::io::duplex(4096);
        let deadline = Instant::now() + Duration::from_secs(5);
        assert_eq!(
            exchange(adapter, &ask, deadline, "test", |_| Ok(())).await,
            Outcome::Native
        );
        let (adapter, peer) = tokio::io::duplex(4096);
        let (outcome, ()) = tokio::join!(
            exchange(adapter, &ask, deadline, "test", |_| Ok(())),
            async {
                let mut peer = BufReader::new(peer);
                assert_eq!(frame(&mut peer).await["type"], "ask");
                send(&mut peer, json!({"type":"claim"})).await;
                assert_eq!(frame(&mut peer).await["type"], "claimed");
            }
        );
        assert_eq!(outcome, Outcome::Disconnected);
    }
}
