//! tty7-owned Pi entry point and the private v3 control-file protocol.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::agent_provider::AgentProvider;
use crate::core::config::{Config, write_atomic_private};

const FILES: &[(&str, &str)] = &[
    ("launcher.mjs", include_str!("managed_pi/launcher.mjs")),
    ("control.mjs", include_str!("managed_pi/control.mjs")),
    ("runtime.mjs", include_str!("managed_pi/runtime.mjs")),
    ("dispatch.mjs", include_str!("managed_pi/dispatch.mjs")),
    ("sdk.mjs", include_str!("managed_pi/sdk.mjs")),
    ("thinking.mjs", include_str!("managed_pi/thinking.mjs")),
];

pub fn control_dir() -> Result<PathBuf> {
    let home = crate::core::agent_hooks::home_dir().context("home directory is unavailable")?;
    Ok(home
        .join(".pi")
        .join("agent")
        .join("extensions")
        .join("tty7"))
}

/// Prefix of the one-line notice tty7's Pi bridge folds into the pane's status
/// message for an Emma stage gate. The message only names the private request
/// file; the full prompt never rides the bounded OSC/status path.
pub const EMMA_GATE_NOTICE_PREFIX: &str = "TTY7_GATE_V1|";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmmaGateNotice {
    pub pane_key: String,
    pub request_id: String,
}

/// Parse the first line of a gate notice. Ordinary ask text never carries this
/// prefix, so old/plain notifications stay on the existing card.
pub fn parse_gate_notice(body: &str) -> Option<EmmaGateNotice> {
    let first = body.lines().next()?.trim_end_matches('\n');
    let rest = first.strip_prefix(EMMA_GATE_NOTICE_PREFIX)?;
    let (pane_key, request_id) = rest.split_once('|')?;
    if !gate_key_ok(pane_key) || !gate_key_ok(request_id) {
        return None;
    }
    Some(EmmaGateNotice {
        pane_key: pane_key.to_owned(),
        request_id: request_id.to_owned(),
    })
}

fn gate_key_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn gate_key(value: &str) -> Result<&str> {
    if gate_key_ok(value) {
        Ok(value)
    } else {
        bail!("invalid Emma gate key")
    }
}

/// The per-pane slot tty7's Pi bridge polls to hand a prompt typed into the
/// subagent page to the run that is still live. One message at a time: a new
/// `id` replaces whatever was there.
pub fn subagent_message_path(pane_key: &str) -> Result<PathBuf> {
    Ok(control_dir()?.join(format!("subagent-message-{}.json", gate_key(pane_key)?)))
}

pub fn write_subagent_message(pane_key: &str, agent_id: &str, message: &str) -> Result<()> {
    let pane_key = gate_key(pane_key)?;
    let path = subagent_message_path(pane_key)?;
    std::fs::create_dir_all(control_dir()?)?;
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let body = serde_json::json!({
        "id": id,
        "paneId": pane_key,
        "agentId": agent_id,
        "message": message,
    });
    crate::core::config::write_atomic_private(&path, &serde_json::to_vec(&body)?)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmmaGateOption {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub label: String,
    /// `continue`, `fix`, `finish` or `stash`; the card puts `stash` on the
    /// secondary button and every other action on the primary button.
    #[serde(default)]
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmmaAskOption {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Optional markdown shown as a preview for this option.
    #[serde(default)]
    pub preview: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmmaAskQuestion {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<EmmaAskOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmmaGateRequest {
    pub pane_id: String,
    pub request_id: String,
    pub tool_call_id: String,
    /// `gate` for the three stage gates, `ask` for every other claimed ask.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub question: String,
    /// Full markdown alignment document, kept out of the bounded status path.
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub options: Vec<EmmaGateOption>,
    /// All questions for a plain ask. Stage-gate requests may leave this empty
    /// and keep using the flat fields above.
    #[serde(default)]
    pub questions: Vec<EmmaAskQuestion>,
}

pub fn gate_request_path(pane_key: &str, request_id: &str) -> Result<PathBuf> {
    let pane_key = gate_key(pane_key)?;
    let request_id = gate_key(request_id)?;
    Ok(control_dir()?.join(format!("gate-request-{pane_key}-{request_id}.json")))
}

/// The single per-pane answer slot. Emma's bridge polls it, validates the
/// `requestId`/`toolCallId` pair and removes it after the answer-result ack.
pub fn gate_answer_path(pane_key: &str) -> Result<PathBuf> {
    Ok(control_dir()?.join(format!("gate-answer-{}.json", gate_key(pane_key)?)))
}

/// Read the full prompt the bridge wrote for a gate notice. The pane and
/// request ids are checked again here so a stale notification cannot submit an
/// answer for another pane's gate.
pub fn read_gate_request(pane_key: &str, request_id: &str) -> Result<EmmaGateRequest> {
    let path = gate_request_path(pane_key, request_id)?;
    let bytes = std::fs::read(&path)
        .with_context(|| format!("reading Emma gate request {}", path.display()))?;
    let request: EmmaGateRequest = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing Emma gate request {}", path.display()))?;
    if request.pane_id != pane_key || request.request_id != request_id {
        bail!("Emma gate request does not match its notice");
    }
    Ok(request)
}

/// Refresh the request file's mtime while the card is on screen. Emma's bridge
/// treats a stale lease as a disconnected UI and cancels the gate, so a hard
/// tty7 exit cannot leave the questionnaire waiting forever.
pub fn touch_gate_request(request: &EmmaGateRequest) -> Result<()> {
    let path = gate_request_path(&request.pane_id, &request.request_id)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .with_context(|| format!("opening Emma gate request {}", path.display()))?;
    file.set_modified(std::time::SystemTime::now())
        .with_context(|| format!("touching Emma gate request {}", path.display()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAnswerEntry {
    pub question_index: usize,
    pub option_indexes: Vec<usize>,
    pub text: Option<String>,
    pub notes: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmmaAskAnswerEntry {
    question_index: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    option_indexes: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmmaAskAnswer {
    pane_id: String,
    request_id: String,
    tool_call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answers: Option<Vec<EmmaAskAnswerEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    global_note: Option<String>,
}

fn known_option_indexes(request: &EmmaGateRequest, question_index: usize) -> Vec<usize> {
    if let Some(question) = request
        .questions
        .iter()
        .find(|question| question.index == question_index)
    {
        return question.options.iter().map(|option| option.index).collect();
    }
    // Backwards-compatible flat gate request: its single question is index 0.
    if question_index == 0 && request.questions.is_empty() {
        return request.options.iter().map(|option| option.index).collect();
    }
    Vec::new()
}

fn validate_answer_entry(request: &EmmaGateRequest, answer: &AskAnswerEntry) -> Result<()> {
    let question = request
        .questions
        .iter()
        .find(|question| question.index == answer.question_index);
    if !request.questions.is_empty() && question.is_none() {
        bail!(
            "question index {} is not part of this ask",
            answer.question_index
        );
    }
    if request.questions.is_empty() && answer.question_index != 0 {
        bail!(
            "question index {} is not part of this ask",
            answer.question_index
        );
    }
    let known = known_option_indexes(request, answer.question_index);
    let has_text = answer
        .text
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    if answer.option_indexes.is_empty() && !has_text {
        bail!(
            "ask answer entry for question {} is empty",
            answer.question_index
        );
    }
    for option_index in &answer.option_indexes {
        if !known.contains(option_index) {
            bail!(
                "option index {option_index} is not part of question {}",
                answer.question_index
            );
        }
    }
    if let Some(question) = question {
        if !question.multi_select {
            if answer.option_indexes.len() > 1 {
                bail!(
                    "single-select question {} takes at most one option",
                    answer.question_index
                );
            }
            if !answer.option_indexes.is_empty() && has_text {
                bail!(
                    "single-select question {} takes optionIndexes or text, not both",
                    answer.question_index
                );
            }
        }
    }
    Ok(())
}

fn build_ask_answer(
    request: &EmmaGateRequest,
    answers: &[AskAnswerEntry],
    cancel: bool,
    global_note: Option<String>,
) -> Result<EmmaAskAnswer> {
    let pane_key = gate_key(&request.pane_id)?;
    let request_id = gate_key(&request.request_id)?;
    // The tool-call id is only echoed to Emma; it is not part of a path, so
    // provider-specific punctuation (`:`, `.`, `+`) must stay valid.
    let tool_call_id = request.tool_call_id.as_str();
    let answers = if cancel {
        None
    } else {
        if answers.is_empty() {
            bail!("an ask answer needs at least one entry");
        }
        let mut checked = Vec::with_capacity(answers.len());
        for answer in answers {
            validate_answer_entry(request, answer)?;
            checked.push(EmmaAskAnswerEntry {
                question_index: answer.question_index,
                option_indexes: answer.option_indexes.clone(),
                text: answer
                    .text
                    .as_ref()
                    .filter(|value| !value.is_empty())
                    .cloned(),
                notes: answer
                    .notes
                    .as_ref()
                    .filter(|value| !value.is_empty())
                    .cloned(),
            });
        }
        Some(checked)
    };
    Ok(EmmaAskAnswer {
        pane_id: pane_key.to_owned(),
        request_id: request_id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        cancel: cancel.then_some(true),
        answers,
        global_note: global_note.filter(|value| !value.is_empty()),
    })
}

/// Submit one or more answers into the per-pane answer slot. The bridge owns
/// the actual `emma:ask-user:answer` emission and its acknowledgement. Emma's
/// answer channel is first-wins, so a duplicate click is harmless; the request
/// file is re-read here so a stale card cannot answer a request that already
/// settled and was cleaned up.
pub fn write_ask_answer(
    request: &EmmaGateRequest,
    answers: &[AskAnswerEntry],
    cancel: bool,
    global_note: Option<String>,
) -> Result<()> {
    let answer = build_ask_answer(request, answers, cancel, global_note)?;
    let pane_key = gate_key(&request.pane_id)?;
    let request_id = gate_key(&request.request_id)?;
    read_gate_request(pane_key, request_id)
        .with_context(|| format!("Emma ask {request_id} is no longer pending"))?;
    let path = gate_answer_path(pane_key)?;
    std::fs::create_dir_all(control_dir()?)?;
    write_atomic_private(&path, &serde_json::to_vec(&answer)?)?;
    Ok(())
}

/// Submit a stage-gate choice, or decline it with `cancel`, into the per-pane
/// answer slot. Kept as a thin wrapper over the generic ask answer writer so
/// the gate card and the plain ask cards share exactly one protocol path.
pub fn write_gate_answer(
    request: &EmmaGateRequest,
    choice: Option<usize>,
    cancel: bool,
) -> Result<()> {
    let answers = if cancel {
        Vec::new()
    } else {
        vec![AskAnswerEntry {
            question_index: 0,
            option_indexes: vec![choice.context("a gate answer needs an option index")?],
            text: None,
            notes: None,
        }]
    };
    write_ask_answer(request, &answers, cancel, None)
}

// A persistent OS-locked file serializes marker inspection/replacement/removal.
// Never unlink the lock file: another process may already have it open.
fn provider_update_lock(directory: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(directory)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let lock = options.open(directory.join("providers.lock"))?;
    lock.lock().context("cannot lock Pi provider update")?;
    Ok(lock)
}

fn provider_marker(active: bool) -> Value {
    json!({"v": 3, "blocked": true, "ownerPid": std::process::id(), "active": active})
}

fn read_provider_marker(directory: &Path) -> Result<Value> {
    let marker: Value = serde_json::from_slice(&std::fs::read(directory.join("providers.block"))?)
        .map_err(|_| anyhow::anyhow!("Invalid Pi provider barrier"))?;
    if marker["v"] != 3
        || marker["blocked"] != true
        || marker["ownerPid"]
            .as_u64()
            .filter(|pid| *pid > 0 && *pid <= u32::MAX as u64)
            .is_none()
        || marker["active"].as_bool().is_none()
    {
        bail!("Unknown Pi provider barrier; recovery refused");
    }
    Ok(marker)
}

fn require_provider_owner(directory: &Path) -> Result<()> {
    if read_provider_marker(directory)?["ownerPid"].as_u64() != Some(std::process::id() as u64) {
        bail!("Pi provider barrier belongs to another process");
    }
    Ok(())
}

/// Establish the request barrier before committing a provider configuration edit.
/// The caller must not commit Config if this fails. Never claim an existing marker.
pub fn begin_provider_update(directory: &Path) -> Result<()> {
    let _lock = provider_update_lock(directory)?;
    begin_provider_update_locked(directory)
}

fn begin_provider_update_locked(directory: &Path) -> Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    // Existence blocks requests even before diagnostic contents are written.
    let mut marker = options
        .open(directory.join("providers.block"))
        .context("cannot establish Pi provider update barrier; configuration was not committed")?;
    marker.write_all(&serde_json::to_vec(&provider_marker(true))?)?;
    marker.sync_all()?;
    Ok(())
}

// Called only while holding providers.lock and owning the marker.
fn finish_provider_update_locked(config: &Config, directory: &Path) -> Result<String> {
    let result = publish_snapshot(config, directory).and_then(|revision| {
        std::fs::remove_file(directory.join("providers.block"))?;
        Ok(revision)
    });
    if result.is_err() {
        // Preserve the request barrier, but make this completed/failed commit
        // explicitly recoverable. A failed marker write stays fail-closed.
        write_atomic_private(
            &directory.join("providers.block"),
            &serde_json::to_vec(&provider_marker(false))?,
        )
        .context("cannot mark failed Pi synchronization recoverable; requests remain blocked")?;
    }
    result.context("Pi synchronization failed; managed provider requests remain blocked")
}

/// Only call after Config committed successfully. Failure leaves a recoverable barrier.
pub fn finish_provider_update(config: &Config, directory: &Path) -> Result<String> {
    let _lock = provider_update_lock(directory)?;
    require_provider_owner(directory)?;
    finish_provider_update_locked(config, directory)
}

/// Release only our barrier after a failed Config commit, never another process's.
pub fn cancel_provider_update(directory: &Path) -> Result<()> {
    let _lock = provider_update_lock(directory)?;
    if !directory.join("providers.block").try_exists()? {
        return Ok(());
    }
    require_provider_owner(directory)?;
    std::fs::remove_file(directory.join("providers.block"))
        .context("cannot release Pi provider update barrier")
}

/// Explicitly retry synchronization of saved Config, without committing any draft.
/// An active transaction is recoverable only when its owner is certainly dead.
pub fn recover_provider_update(config: &Config, directory: &Path) -> Result<String> {
    let _lock = provider_update_lock(directory)?;
    let marker = read_provider_marker(directory)?;
    if marker["active"] == true
        && !provider_owner_is_dead(marker["ownerPid"].as_u64().unwrap() as u32)
    {
        bail!("Pi provider transaction is active or its owner status is unknown");
    }
    // Keep the block present throughout recovery, including while publishing.
    write_atomic_private(
        &directory.join("providers.block"),
        &serde_json::to_vec(&provider_marker(true))?,
    )?;
    finish_provider_update_locked(config, directory)
}

fn provider_owner_is_dead(pid: u32) -> bool {
    if pid == std::process::id() {
        return false;
    }
    #[cfg(unix)]
    {
        if pid > i32::MAX as u32 {
            return false;
        }
        // EPERM and every other uncertain result must remain blocked.
        (unsafe { libc::kill(pid as i32, 0) == -1 })
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if process.is_null() {
                return GetLastError() == ERROR_INVALID_PARAMETER;
            }
            let dead = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
            CloseHandle(process);
            dead
        }
    }
    #[cfg(not(any(unix, windows)))]
    false
}

/// Publish committed configuration without invalidating unrelated provider revisions.
/// Returns the shared revision; unchanged content is not rewritten. Claims its own
/// barrier and never releases another transaction's. Startup/hot-reload callers
/// must surface errors; a pre-existing failed transaction needs explicit recovery.
pub fn publish_providers_at(config: &Config, directory: &Path) -> Result<String> {
    let _lock = provider_update_lock(directory)?;
    match std::fs::symlink_metadata(directory.join("providers.block")) {
        Ok(_) => bail!("Pi provider publication is already blocked"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot check Pi provider barrier"),
    }
    // Default-model/theme saves must not interrupt unrelated requests. Compare
    // only the provider snapshot, under the same lock as begin/recovery, before
    // deciding whether a barrier is necessary. Never bypass an existing block.
    if let Ok((snapshot, false)) = prepare_provider_snapshot(config, directory) {
        return Ok(snapshot["revision"].as_str().unwrap().to_owned());
    }
    if let Err(error) = begin_provider_update_locked(directory) {
        return match std::fs::remove_file(directory.join("providers.json")) {
            Ok(()) => Err(error).context("Pi barrier failed; old provider snapshot removed"),
            Err(remove_error) if remove_error.kind() == std::io::ErrorKind::NotFound => {
                Err(error).context("Pi barrier failed; no provider snapshot remains")
            }
            Err(remove_error) => Err(error).context(format!(
                "cannot block Pi provider requests or remove old snapshot ({remove_error}); existing processes may retain stale configuration"
            )),
        };
    }
    finish_provider_update_locked(config, directory)
}

fn publish_snapshot(config: &Config, directory: &Path) -> Result<String> {
    let (snapshot, changed) = prepare_provider_snapshot(config, directory)?;
    if changed {
        write_json(directory, "providers.json", &snapshot)?;
    }
    Ok(snapshot["revision"].as_str().unwrap().to_owned())
}

fn prepare_provider_snapshot(config: &Config, directory: &Path) -> Result<(Value, bool)> {
    let path = directory.join("providers.json");
    let previous: Option<Value> = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("cannot read Pi provider snapshot"),
    };
    let previous = previous.as_ref().filter(|value| value["v"] == 3);
    let old_records = previous.and_then(|value| value["providers"].as_array());
    let mut providers = Vec::new();
    for provider in &config.agent_providers {
        let mut record = match provider.pi_model_payload("") {
            Some(raw) => {
                let mut record: Value = serde_json::from_str(&raw)?;
                // The in-Pi `/model` catalog: the same curated line-up the
                // sidebar menu offers, so a pick inside Pi can adopt it as the
                // pane's selection (see managed_pi/README.md).
                record["name"] = json!(provider.name.as_str());
                let models: Vec<String> = provider
                    .picker_models()
                    .iter()
                    .map(|model| model.trim().to_string())
                    .filter(|model| !model.is_empty())
                    .collect();
                record["models"] = json!(models);
                record
            }
            None => json!({"providerUuid": provider.id, "enabled": false}),
        };
        record["providerUuid"] = json!(provider.id);
        let old = old_records.and_then(|records| {
            records
                .iter()
                .find(|old| old["providerUuid"] == record["providerUuid"])
        });
        let revision = old
            .filter(|old| without_revision(old) == record)
            .and_then(|old| old["revision"].as_str())
            .filter(|revision| !revision.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        record["revision"] = json!(revision);
        providers.push(record);
    }
    providers.sort_by_key(|record| record["providerUuid"].as_str().unwrap_or("").to_owned());
    if providers
        .windows(2)
        .any(|pair| pair[0]["providerUuid"] == pair[1]["providerUuid"])
    {
        bail!("duplicate Pi provider UUID");
    }
    if let Some(previous) = previous
        && previous["providers"] == json!(providers)
        && let Some(revision) = previous["revision"]
            .as_str()
            .filter(|revision| !revision.is_empty())
    {
        return Ok((
            json!({"v": 3, "revision": revision, "providers": providers}),
            false,
        ));
    }
    Ok((
        json!({
            "v": 3, "revision": Uuid::new_v4().to_string(), "providers": providers,
        }),
        true,
    ))
}

fn without_revision(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        object.remove("revision");
    }
    value
}

pub fn select_model_at(
    provider: &AgentProvider,
    model: &str,
    pane: u64,
    directory: &Path,
) -> Result<String> {
    if !provider.routable() || model.trim().is_empty() {
        bail!("provider or model is not available for routing");
    }
    let revision = Uuid::new_v4().to_string();
    write_json(
        directory,
        &format!("model-{pane}"),
        &json!({
            "v": 3, "paneId": pane, "selectionRevision": revision,
            "providerUuid": provider.id, "id": model.trim(),
        }),
    )?;
    Ok(revision)
}

/// A pane's initial default is a one-time seed, not a broadcast selection.
pub fn initialize_pane_at(config: &Config, pane: u64, directory: &Path) -> Result<()> {
    let model_file = directory.join(format!("model-{pane}"));
    if !model_file.try_exists()?
        && let Some((provider, model)) = config.effective_agent_model()
    {
        select_model_at(provider, model, pane, directory)?;
    }
    let effort_file = directory.join(format!("effort-{pane}"));
    if !effort_file.try_exists()?
        && let Some(effort) = config.agent_effort.as_deref().map(str::trim)
        && matches!(effort, "off" | "low" | "medium" | "high" | "xhigh" | "max")
    {
        std::fs::create_dir_all(directory)?;
        write_json(
            directory,
            &format!("effort-{pane}"),
            &json!({
                "v": 3, "paneId": pane, "revision": Uuid::new_v4().to_string(), "level": effort,
            }),
        )?;
    }
    Ok(())
}

// Only managed startup migrates legacy files. Ordinary pane initialization may
// also run while a pre-v3, unmanaged Pi process is polling its v2 route.
fn initialize_managed_pane_at(config: &Config, pane: u64, directory: &Path) -> Result<()> {
    require_selection_unblocked(pane, directory)?;
    migrate_legacy_selection_at(config, pane, directory)?;
    initialize_pane_at(config, pane, directory)
}

fn legacy_selection_error(pane: u64, reason: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "Cannot migrate the legacy Pi selection for pane {pane}: {reason}. Select a provider and model again in this pane's model picker, then rerun tty7 pi; the global default was not substituted"
    )
}

fn require_selection_unblocked(pane: u64, directory: &Path) -> Result<()> {
    match std::fs::symlink_metadata(directory.join(format!("selection-block-{pane}"))) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(legacy_selection_error(
            pane,
            "the pane selection is pending or failed; select again to complete it",
        )),
    }
}

// Reproduce the pre-v3 identity exactly, never match just a name, model or
// shortened UUID. Two configured rows can still collide: callers require one.
fn legacy_provider_id(provider: &AgentProvider) -> String {
    let stem = match provider
        .builtin
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(builtin) => builtin.to_ascii_lowercase(),
        None => {
            let mut slug = String::new();
            let mut dash = false;
            for ch in provider.name.chars() {
                if ch.is_ascii_alphanumeric() {
                    slug.push(ch.to_ascii_lowercase());
                    dash = false;
                } else if !slug.is_empty() && !dash {
                    slug.push('-');
                    dash = true;
                }
            }
            let slug = slug.trim_end_matches('-');
            format!(
                "{}-{}",
                if slug.is_empty() { "custom" } else { slug },
                &provider.id.as_simple().to_string()[..6]
            )
        }
    };
    format!("tty7-{stem}")
}

fn resolve_legacy_selection<'a>(
    config: &'a Config,
    bytes: &[u8],
    pane: u64,
) -> Result<(&'a AgentProvider, String)> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| legacy_selection_error(pane, "the selection is not valid UTF-8"))?
        .trim();
    let parsed = serde_json::from_str::<Value>(text).ok();
    let (model, identity, legacy_identity) = if let Some(value) = parsed.as_ref() {
        if value["v"] != 2 || value.get("instanceId").is_some() {
            return Err(legacy_selection_error(
                pane,
                "unsupported legacy selection format",
            ));
        }
        if value.get("paneId").is_some() && value["paneId"].as_u64() != Some(pane) {
            return Err(legacy_selection_error(
                pane,
                "the selection belongs to another pane",
            ));
        }
        let model = value["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| legacy_selection_error(pane, "the model id is missing"))?;
        let explicit = match value.get("providerUuid") {
            Some(id) => Some(
                id.as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .ok_or_else(|| legacy_selection_error(pane, "the provider UUID is invalid"))?,
            ),
            None => None,
        };
        let provider = value["provider"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| legacy_selection_error(pane, "the provider identity is missing"))?;
        let full = provider
            .strip_prefix("tty7-")
            .and_then(|id| Uuid::parse_str(id).ok());
        if explicit.is_some() && full.is_some() && explicit != full {
            return Err(legacy_selection_error(pane, "conflicting provider UUIDs"));
        }
        (model, explicit.or(full), Some(provider))
    } else {
        // The original bridge also accepted a plain model id. Do not interpret
        // broken JSON as a model, and never resolve against Pi's global catalog.
        if text.is_empty()
            || text.starts_with(['{', '[', '"'])
            || text.chars().any(char::is_control)
        {
            return Err(legacy_selection_error(pane, "invalid legacy model id"));
        }
        (text, None, None)
    };
    let matches: Vec<_> = config
        .agent_providers
        .iter()
        .filter(|provider| {
            if let Some(identity) = identity {
                provider.id == identity
            } else if let Some(legacy_identity) = legacy_identity {
                legacy_provider_id(provider) == legacy_identity
            } else {
                provider
                    .models
                    .iter()
                    .chain(provider.visible_models.iter().flatten())
                    .any(|id| id.trim() == model)
            }
        })
        .collect();
    if matches.len() != 1 {
        return Err(legacy_selection_error(
            pane,
            "the provider is missing or ambiguous",
        ));
    }
    let provider = matches[0];
    if identity.is_some()
        && let Some(legacy_identity) = legacy_identity
        && config
            .agent_providers
            .iter()
            .any(|other| other.id != provider.id && legacy_provider_id(other) == legacy_identity)
    {
        return Err(legacy_selection_error(
            pane,
            "conflicting provider identities",
        ));
    }
    if !provider.routable() {
        return Err(legacy_selection_error(
            pane,
            "the selected provider is unavailable; configure or enable it first",
        ));
    }
    Ok((provider, model.to_owned()))
}

// Same mkdir guard as Control.start/close: migration must not race managed
// instance ownership. A crashed/foreign guard remains fail-closed.
struct PaneMigrationGuard(PathBuf);

impl Drop for PaneMigrationGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn migrate_legacy_selection_at(config: &Config, pane: u64, directory: &Path) -> Result<()> {
    let path = directory.join(format!("model-{pane}"));
    let read_selection = || -> Result<Option<Vec<u8>>> {
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(legacy_selection_error(
                pane,
                "the selection file cannot be read",
            )),
        }
    };
    let Some(bytes) = read_selection()? else {
        return Ok(());
    };
    let is_v3 =
        |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).is_ok_and(|value| value["v"] == 3);
    // All v3 bytes, including instance bindings, belong to the existing protocol.
    if is_v3(&bytes) {
        return Ok(());
    }
    let guard = directory.join(format!("instance-guard-{pane}"));
    std::fs::create_dir(&guard).map_err(|_| {
        legacy_selection_error(
            pane,
            "managed instance lifecycle is busy; close the managed instance first",
        )
    })?;
    let _guard = PaneMigrationGuard(guard);
    // GUI selection writes use this same guard. Never turn an old selection
    // into authority after a failed/pending pane selection transaction.
    require_selection_unblocked(pane, directory)?;
    let Some(bytes) = read_selection()? else {
        return Ok(());
    };
    if is_v3(&bytes) {
        return Ok(());
    }
    let read_state = |name: &str| -> Result<Option<Value>> {
        match std::fs::read(directory.join(format!("{name}-{pane}"))) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| legacy_selection_error(pane, "managed instance state is invalid")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(legacy_selection_error(
                pane,
                "managed instance state cannot be read",
            )),
        }
    };
    let owner = read_state("instance-owner")?;
    if let Some(owner) = &owner {
        let valid = owner["v"] == 3
            && owner["paneId"].as_u64() == Some(pane)
            && owner["instanceId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            && owner["active"].as_bool().is_some();
        if !valid {
            return Err(legacy_selection_error(
                pane,
                "managed instance owner is invalid",
            ));
        }
        if owner["active"] == true {
            let dead = owner["pid"]
                .as_u64()
                .filter(|pid| *pid > 0 && *pid <= u32::MAX as u64)
                .is_some_and(|pid| provider_owner_is_dead(pid as u32));
            if !dead {
                return Err(legacy_selection_error(
                    pane,
                    "a managed instance is active or its status is unknown; close it first",
                ));
            }
        }
    }
    if let Some(instance) = read_state("instance")?
        && !owner.as_ref().is_some_and(|owner| {
            instance["v"] == 3
                && instance["paneId"].as_u64() == Some(pane)
                && instance["instanceId"] == owner["instanceId"]
        })
    {
        return Err(legacy_selection_error(
            pane,
            "managed instance ownership is inconsistent",
        ));
    }
    let (provider, model) = resolve_legacy_selection(config, &bytes, pane)?;
    // A concurrent picker selection wins; never replace a newly written v3
    // selection with this migration's earlier observation.
    if read_selection()?.as_deref() != Some(bytes.as_slice()) {
        return Err(legacy_selection_error(
            pane,
            "the pane selection changed; retry startup",
        ));
    }
    select_model_at(provider, &model, pane, directory)?;
    Ok(())
}

fn write_json(directory: &Path, name: &str, value: &Value) -> Result<()> {
    std::fs::create_dir_all(directory).context("cannot create Pi control directory")?;
    write_atomic_private(&directory.join(name), &serde_json::to_vec(value)?)
        .context("cannot publish Pi control file")
}

pub fn install_launcher_at(directory: &Path) -> Result<PathBuf> {
    let managed = directory.join("managed");
    std::fs::create_dir_all(&managed).context("cannot create managed Pi directory")?;
    for (name, source) in FILES {
        let path = managed.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(source.as_bytes()) {
            write_atomic_private(&path, source.as_bytes())
                .context("cannot install managed Pi launcher")?;
        }
    }
    Ok(managed.join("launcher.mjs"))
}

// Node resolves the installation, including npm's platform-specific global layout
// and symlinked pi executables. No user settings or credentials are inspected.
const SDK_DISCOVERY: &str = r#"
const fs = require('node:fs');
const path = require('node:path');
const cp = require('node:child_process');
const explicit = process.env.TTY7_PI_SDK;
const candidates = [];
if (explicit) candidates.push(path.resolve(explicit));
else {
    for (const dir of (process.env.PATH || '').split(path.delimiter)) {
        for (const name of process.platform === 'win32' ? ['pi.cmd', 'pi.exe', 'pi'] : ['pi']) {
            const executable = path.join(dir, name);
            if (!fs.existsSync(executable)) continue;
            let parent = path.dirname(fs.realpathSync(executable));
            for (let i = 0; i < 8; i++) {
                candidates.push(parent, path.join(parent, 'node_modules/@earendil-works/pi-coding-agent'), path.join(parent, 'node_modules/@mariozechner/pi-coding-agent'));
                const next = path.dirname(parent);
                if (next === parent) break;
                parent = next;
            }
        }
    }
    const npm = cp.spawnSync('npm', ['root', '-g'], { encoding: 'utf8', shell: process.platform === 'win32', windowsHide: true });
    if (npm.status === 0) {
        const root = npm.stdout.trim();
        candidates.push(path.join(root, '@earendil-works/pi-coding-agent'), path.join(root, '@mariozechner/pi-coding-agent'));
    }
}
for (const root of [...new Set(candidates)]) {
    let metadata;
    try { metadata = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')); }
    catch { continue; }
    if (!['@earendil-works/pi-coding-agent', '@mariozechner/pi-coding-agent'].includes(metadata.name)) continue;
    if (metadata.name !== '@earendil-works/pi-coding-agent') continue;
    // Use the installed Pi package. Compatibility is verified by the managed
    // launcher after loading its public exports, not by a stale version floor.
    if (!fs.existsSync(path.join(root, 'dist/index.js'))) {
        console.error('incomplete Pi SDK installation'); process.exit(1);
    }
    process.stdout.write(root); process.exit(0);
}
console.error('Pi SDK not found; install @earendil-works/pi-coding-agent, or set TTY7_PI_SDK to its package directory');
process.exit(1);
"#;

fn sdk_discovery_command(node: &OsStr, explicit: Option<&OsStr>) -> Command {
    let mut command = Command::new(node);
    command.args(["-e", SDK_DISCOVERY]);
    if let Some(explicit) = explicit {
        command.env("TTY7_PI_SDK", explicit);
    } else {
        command.env_remove("TTY7_PI_SDK");
    }
    command
}

pub fn resolve_sdk(node: &OsStr) -> Result<PathBuf> {
    let explicit = std::env::var_os("TTY7_PI_SDK").filter(|value| !value.is_empty());
    let output =
        crate::core::proc::hide_console(&mut sdk_discovery_command(node, explicit.as_deref()))
            .output()
            .context("cannot run Node.js; install Node.js and make node available on PATH")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let path = String::from_utf8(output.stdout).context("Pi SDK path is not UTF-8")?;
    if path.is_empty() {
        bail!("Pi SDK discovery returned no installation");
    }
    Ok(PathBuf::from(path))
}

fn launcher_command(
    node: &OsStr,
    launcher: &Path,
    pane: u64,
    directory: &Path,
    sdk: &Path,
    args: &[OsString],
) -> Command {
    let mut command = Command::new(node);
    command
        .arg(launcher)
        .arg("--tty7-pane")
        .arg(pane.to_string())
        .arg("--tty7-control-dir")
        .arg(directory)
        .arg("--tty7-sdk")
        .arg(sdk)
        .args(args)
        .env("TTY7_MANAGED_PI", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    command
}

/// Local interactive process: never routes through the daemon or changes system pi.
pub fn run(pane: u64, args: &[OsString]) -> Result<i32> {
    let node = OsStr::new("node");
    let sdk = resolve_sdk(node)?;
    let (config, outcome) = Config::load_with_outcome();
    if outcome.failed() {
        bail!("tty7 configuration failed to load; managed Pi was not started");
    }
    let directory = control_dir()?;
    publish_providers_at(&config, &directory)?;
    initialize_managed_pane_at(&config, pane, &directory)?;
    if !directory.join(format!("model-{pane}")).is_file() {
        bail!("configure a provider and select a model for this pane before running tty7 pi");
    }
    let launcher = install_launcher_at(&directory)?;
    let status = launcher_command(node, &launcher, pane, &directory, &sdk, args)
        .status()
        .context("cannot start managed Pi")?;
    Ok(exit_code(status))
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        return status.signal().map_or(1, |signal| 128 + signal);
    }
    #[cfg(not(unix))]
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_answer_validation_keeps_single_select_mutually_exclusive() {
        let request = EmmaGateRequest {
            pane_id: "7".into(),
            request_id: "req".into(),
            tool_call_id: "tool".into(),
            kind: "ask".into(),
            stage: String::new(),
            title: String::new(),
            question: String::new(),
            preview: String::new(),
            options: Vec::new(),
            questions: vec![EmmaAskQuestion {
                index: 0,
                multi_select: false,
                options: vec![
                    EmmaAskOption {
                        index: 0,
                        label: "A".into(),
                        description: String::new(),
                        preview: String::new(),
                    },
                    EmmaAskOption {
                        index: 1,
                        label: "B".into(),
                        description: String::new(),
                        preview: String::new(),
                    },
                ],
                ..Default::default()
            }],
        };
        let answer = AskAnswerEntry {
            question_index: 0,
            option_indexes: vec![0],
            text: Some("typed".into()),
            notes: None,
        };
        let error = validate_answer_entry(&request, &answer).unwrap_err();
        assert!(error.to_string().contains("not both"), "{error:#}");

        let option_only = AskAnswerEntry {
            text: None,
            ..answer.clone()
        };
        assert!(validate_answer_entry(&request, &option_only).is_ok());
        let text_only = AskAnswerEntry {
            option_indexes: Vec::new(),
            ..answer.clone()
        };
        assert!(validate_answer_entry(&request, &text_only).is_ok());

        let mut multi_request = request.clone();
        multi_request.questions[0].multi_select = true;
        assert!(validate_answer_entry(&multi_request, &answer).is_ok());
        let two_options = AskAnswerEntry {
            option_indexes: vec![0, 1],
            text: None,
            ..answer.clone()
        };
        assert!(validate_answer_entry(&multi_request, &two_options).is_ok());

        let mut text_request = request.clone();
        text_request.questions[0].options.clear();
        assert!(validate_answer_entry(&text_request, &text_only).is_ok());
        assert!(validate_answer_entry(&text_request, &option_only).is_err());

        let absent_question = AskAnswerEntry {
            question_index: 9,
            ..text_only.clone()
        };
        assert!(validate_answer_entry(&request, &absent_question).is_err());
        let empty = AskAnswerEntry {
            option_indexes: Vec::new(),
            text: None,
            ..text_only.clone()
        };
        assert!(validate_answer_entry(&request, &empty).is_err());

        let built = build_ask_answer(&text_request, &[text_only], false, None).unwrap();
        let value = serde_json::to_value(built).unwrap();
        assert_eq!(value["paneId"], "7");
        assert_eq!(value["requestId"], "req");
        assert_eq!(value["toolCallId"], "tool");
        assert_eq!(value["answers"][0]["text"], "typed");
    }

    #[test]
    fn gate_notice_names_only_safe_pane_and_request_keys() {
        let notice = parse_gate_notice("TTY7_GATE_V1|7|3f2a-11\nbody").expect("valid notice");
        assert_eq!(notice.pane_key, "7");
        assert_eq!(notice.request_id, "3f2a-11");
        assert!(parse_gate_notice("ordinary question").is_none());
        assert!(parse_gate_notice("TTY7_GATE_V1|../x|req").is_none());
        assert!(parse_gate_notice("TTY7_GATE_V1|7|").is_none());
    }

    fn fixture() -> Config {
        let provider = AgentProvider {
            name: "Fixture".into(),
            base_url: "http://127.0.0.1:1234/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["one".into()],
            ..Default::default()
        };
        Config {
            agent_provider: Some(provider.id),
            agent_model: Some("one".into()),
            agent_effort: Some("high".into()),
            agent_providers: vec![provider],
            ..Default::default()
        }
    }

    fn snapshot(dir: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(dir.join("providers.json")).unwrap()).unwrap()
    }

    #[test]
    fn thinking_edit_changes_only_its_provider_revision_and_keeps_the_pane_selection() {
        use crate::core::agent_provider::ThinkingOverride;
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        config.agent_providers.push(AgentProvider {
            id: Uuid::new_v4(),
            ..config.agent_providers[0].clone()
        });
        publish_providers_at(&config, dir).unwrap();
        initialize_pane_at(&config, 1, dir).unwrap();
        let before = snapshot(dir);
        let selection = std::fs::read(dir.join("model-1")).unwrap();
        config.agent_providers[0]
            .thinking_overrides
            .insert("one".into(), ThinkingOverride::Disabled);
        publish_providers_at(&config, dir).unwrap();
        let after = snapshot(dir);
        for provider in &config.agent_providers {
            let find = |value: &Value| {
                value["providers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|record| record["providerUuid"] == provider.id.to_string())
                    .unwrap()["revision"]
                    .clone()
            };
            assert_eq!(
                find(&before) == find(&after),
                provider.id != config.agent_providers[0].id
            );
        }
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), selection);
    }

    #[test]
    fn shared_snapshot_publishes_the_model_catalog_pi_model_offers() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        config.agent_providers[0].name = "Relay Fixture".into();
        config.agent_providers[0].models = vec!["one".into(), " two ".into(), " ".into()];
        config.agent_providers[0].visible_models = Some(vec!["visible".into()]);
        let provider_id = config.agent_providers[0].id.to_string();
        let find = |snapshot: &Value| {
            snapshot["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|record| record["providerUuid"] == provider_id)
                .unwrap()
                .clone()
        };
        publish_providers_at(&config, dir).unwrap();
        // The checked curation drives Pi's /model picker, not the typed list.
        let checked = find(&snapshot(dir));
        assert_eq!(checked["name"], "Relay Fixture");
        assert_eq!(checked["models"], json!(["visible"]));
        config.agent_providers[0].visible_models = None;
        publish_providers_at(&config, dir).unwrap();
        // Without a curation the typed list is published trimmed, blanks dropped.
        let typed = find(&snapshot(dir));
        assert_eq!(typed["models"], json!(["one", "two"]));
    }

    #[test]
    fn provider_publication_preserves_unchanged_revisions_and_panes() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        let second = AgentProvider {
            id: Uuid::new_v4(),
            ..config.agent_providers[0].clone()
        };
        config.agent_providers.push(second);
        initialize_pane_at(&config, 1, dir).unwrap();
        initialize_pane_at(&config, 2, dir).unwrap();
        let selection = std::fs::read(dir.join("model-2")).unwrap();
        let revision = publish_providers_at(&config, dir).unwrap();
        let bytes = std::fs::read(dir.join("providers.json")).unwrap();
        assert_eq!(publish_providers_at(&config, dir).unwrap(), revision);
        assert_eq!(std::fs::read(dir.join("providers.json")).unwrap(), bytes);
        let before = snapshot(dir);
        config.agent_providers[0].api_key = "another-fictional-key".into();
        assert_ne!(publish_providers_at(&config, dir).unwrap(), revision);
        let after = snapshot(dir);
        let unchanged_id = config.agent_providers[1].id.to_string();
        let find = |value: &Value| {
            value["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|record| record["providerUuid"] == unchanged_id)
                .unwrap()["revision"]
                .clone()
        };
        assert_eq!(find(&before), find(&after));
        config.agent_model = Some("two".into());
        initialize_pane_at(&config, 2, dir).unwrap();
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), selection);
        let value: Value = serde_json::from_slice(&selection).unwrap();
        assert_eq!(value["v"], 3);
        assert_eq!(value["paneId"], 2);
        assert_eq!(value["id"], "one");
        assert!(Uuid::parse_str(value["selectionRevision"].as_str().unwrap()).is_ok());
        let effort: Value =
            serde_json::from_slice(&std::fs::read(dir.join("effort-2")).unwrap()).unwrap();
        assert_eq!(effort["v"], 3);
        assert_eq!(effort["paneId"], 2);
        assert_eq!(effort["level"], "high");
        assert!(effort.get("instanceId").is_none());
        config.agent_providers[0].enabled = false;
        publish_providers_at(&config, dir).unwrap();
        let disabled = snapshot(dir);
        let record = disabled["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["providerUuid"] == config.agent_providers[0].id.to_string())
            .unwrap();
        assert_eq!(record["enabled"], false);
        assert!(record.get("apiKey").is_none());
        assert_eq!(record.as_object().unwrap().len(), 3);
        config.agent_providers.clear();
        publish_providers_at(&config, dir).unwrap();
        assert_eq!(snapshot(dir)["providers"], json!([]));
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), selection);
    }

    fn legacy_payload(provider: &AgentProvider, model: &str) -> Value {
        // Original v2 payload had no providerUuid or capacity policy fields.
        json!({
            "v": 2, "provider": legacy_provider_id(provider), "id": model, "name": model,
            "baseUrl": provider.base_url, "apiKey": provider.api_key,
            "api": provider.format.pi_api(), "contextWindow": 200_000,
        })
    }

    fn selection(dir: &Path, pane: u64) -> Value {
        serde_json::from_slice(&std::fs::read(dir.join(format!("model-{pane}"))).unwrap()).unwrap()
    }

    #[test]
    fn managed_startup_migrates_original_v2_and_node_accepts_the_selection() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        config.agent_providers[0].name = "BAI 中转 -- One".into();
        config.agent_providers[0].id = "11111100-0000-0000-0000-000000000000".parse().unwrap();
        assert_eq!(
            legacy_provider_id(&config.agent_providers[0]),
            "tty7-bai-one-111111"
        );
        let before = serde_json::to_value(&config).unwrap();
        write_json(
            dir,
            "model-1",
            &legacy_payload(&config.agent_providers[0], "old-choice"),
        )
        .unwrap();
        let old = std::fs::read(dir.join("model-1")).unwrap();
        // Ordinary hook initialization must not hot-migrate legacy processes.
        initialize_pane_at(&config, 1, dir).unwrap();
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), old);
        publish_providers_at(&config, dir).unwrap();
        initialize_managed_pane_at(&config, 1, dir).unwrap();
        let migrated = selection(dir, 1);
        assert_eq!(migrated["v"], 3);
        assert_eq!(migrated["paneId"], 1);
        assert_eq!(
            migrated["providerUuid"],
            config.agent_providers[0].id.to_string()
        );
        assert_eq!(migrated["id"], "old-choice");
        assert!(Uuid::parse_str(migrated["selectionRevision"].as_str().unwrap()).is_ok());
        assert!(migrated.get("apiKey").is_none());
        assert!(migrated.get("baseUrl").is_none());
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
        let launcher = install_launcher_at(dir).unwrap();
        let mut node = Command::new("node");
        node.args([
            "--input-type=module",
            "-e",
            r#"
            import { pathToFileURL } from 'node:url';
            const { Control } = await import(pathToFileURL(process.argv[1]));
            const c = new Control({controlDir: process.argv[2], paneId: 1}).start();
            try {
                const s = c.read();
                if (s.selection.v !== 3 || s.selection.id !== 'old-choice') process.exitCode = 1;
            } finally { c.close(); }
        "#,
        ])
        .arg(launcher.parent().unwrap().join("control.mjs"))
        .arg(dir);
        node.env_clear();
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            node.env("SystemRoot", root);
        }
        let output = node
            .output()
            .expect("Node.js is required for managed Pi tests");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!dir.join("instance-guard-1").exists());
    }

    #[test]
    fn managed_migration_keeps_pane_route_instead_of_the_global_default() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        let mut selected = config.agent_providers[0].clone();
        selected.id = Uuid::new_v4();
        selected.builtin = Some("anthropic".into());
        // Deliberately share a model id; provider identity, not model, routes.
        config.agent_providers.push(selected.clone());
        assert_eq!(legacy_provider_id(&selected), "tty7-anthropic");
        write_json(dir, "model-7", &legacy_payload(&selected, "one")).unwrap();
        write_json(
            dir,
            "model-8",
            &legacy_payload(&config.agent_providers[0], "one"),
        )
        .unwrap();
        let unrelated = std::fs::read(dir.join("model-8")).unwrap();
        std::fs::write(dir.join("effort-7"), b"low").unwrap();
        let before = serde_json::to_value(&config).unwrap();
        initialize_managed_pane_at(&config, 7, dir).unwrap();
        assert_eq!(selection(dir, 7)["providerUuid"], selected.id.to_string());
        assert_eq!(std::fs::read(dir.join("effort-7")).unwrap(), b"low");
        assert_eq!(std::fs::read(dir.join("model-8")).unwrap(), unrelated);
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
    }

    #[test]
    fn migration_uses_full_uuid_across_rename_and_rejects_conflicting_uuids() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        let mut payload: Value = serde_json::from_str(
            &config.agent_providers[0]
                .pi_model_payload("chosen")
                .unwrap(),
        )
        .unwrap();
        config.agent_providers[0].name = "Renamed".into();
        write_json(dir, "model-1", &payload).unwrap();
        initialize_managed_pane_at(&config, 1, dir).unwrap();
        assert_eq!(
            selection(dir, 1)["providerUuid"],
            config.agent_providers[0].id.to_string()
        );
        // Full provider identity works even in transitional v2 without providerUuid.
        payload.as_object_mut().unwrap().remove("providerUuid");
        write_json(dir, "model-2", &payload).unwrap();
        initialize_managed_pane_at(&config, 2, dir).unwrap();
        assert_eq!(selection(dir, 2)["id"], "chosen");
        payload["providerUuid"] = json!(Uuid::new_v4());
        write_json(dir, "model-3", &payload).unwrap();
        let before = std::fs::read(dir.join("model-3")).unwrap();
        assert!(initialize_managed_pane_at(&config, 3, dir).is_err());
        assert_eq!(std::fs::read(dir.join("model-3")).unwrap(), before);
    }

    #[test]
    fn ambiguous_or_unknown_old_identity_requires_reselection_without_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        config.agent_providers[0].id = "11111100-0000-0000-0000-000000000000".parse().unwrap();
        let mut collision = config.agent_providers[0].clone();
        collision.id = "111111ff-0000-0000-0000-000000000000".parse().unwrap();
        config.agent_providers.push(collision);
        let mut payload = legacy_payload(&config.agent_providers[0], "one");
        for identity in ["tty7-fixture-111111", "tty7-deleted-111111"] {
            payload["provider"] = json!(identity);
            write_json(dir, "model-1", &payload).unwrap();
            let before = std::fs::read(dir.join("model-1")).unwrap();
            let error = initialize_managed_pane_at(&config, 1, dir)
                .unwrap_err()
                .to_string();
            assert!(error.contains("Select a provider and model again"));
            assert!(error.contains("global default was not substituted"));
            assert!(!error.contains("fictional"));
            assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
            assert!(!dir.join("instance-guard-1").exists());
        }
    }

    #[test]
    fn bare_model_migration_requires_a_unique_configured_provider() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        config.agent_providers[0].visible_models = Some(vec!["hand-checked".into()]);
        std::fs::write(dir.join("model-1"), b"hand-checked\n").unwrap();
        initialize_managed_pane_at(&config, 1, dir).unwrap();
        assert_eq!(selection(dir, 1)["id"], "hand-checked");
        let mut other = config.agent_providers[0].clone();
        other.id = Uuid::new_v4();
        // Disabled duplicates still make the historical identity ambiguous.
        other.enabled = false;
        config.agent_providers.push(other);
        for model in ["one", "unknown-model", "{broken JSON"] {
            std::fs::write(dir.join("model-2"), model).unwrap();
            assert!(initialize_managed_pane_at(&config, 2, dir).is_err());
            assert_eq!(std::fs::read_to_string(dir.join("model-2")).unwrap(), model);
        }
    }

    #[test]
    fn active_or_unknown_instance_and_lifecycle_guard_prevent_migration() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let config = fixture();
        write_json(
            dir,
            "model-1",
            &legacy_payload(&config.agent_providers[0], "one"),
        )
        .unwrap();
        let old = std::fs::read(dir.join("model-1")).unwrap();
        let owner = json!({"v": 3, "paneId": 1, "instanceId": "running", "active": true, "pid": std::process::id()});
        for state in [
            owner.clone(),
            json!({}),
            json!({"v": 3, "paneId": 1, "instanceId": "running", "active": true, "pid": 0}),
        ] {
            write_json(dir, "instance-owner-1", &state).unwrap();
            let owner_bytes = std::fs::read(dir.join("instance-owner-1")).unwrap();
            assert!(initialize_managed_pane_at(&config, 1, dir).is_err());
            assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), old);
            assert_eq!(
                std::fs::read(dir.join("instance-owner-1")).unwrap(),
                owner_bytes
            );
        }
        std::fs::remove_file(dir.join("instance-owner-1")).unwrap();
        write_json(
            dir,
            "instance-1",
            &json!({"v":3,"paneId":1,"instanceId":"orphan"}),
        )
        .unwrap();
        assert!(initialize_managed_pane_at(&config, 1, dir).is_err());
        std::fs::remove_file(dir.join("instance-1")).unwrap();
        std::fs::create_dir(dir.join("instance-guard-1")).unwrap();
        assert!(initialize_managed_pane_at(&config, 1, dir).is_err());
        assert!(dir.join("instance-guard-1").is_dir());
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), old);
        std::fs::remove_dir(dir.join("instance-guard-1")).unwrap();
        // A retired instance is safe, and its ownership bytes stay untouched.
        let mut retired = owner;
        retired["active"] = json!(false);
        write_json(dir, "instance-owner-1", &retired).unwrap();
        let owner_bytes = std::fs::read(dir.join("instance-owner-1")).unwrap();
        initialize_managed_pane_at(&config, 1, dir).unwrap();
        assert_eq!(selection(dir, 1)["v"], 3);
        assert_eq!(
            std::fs::read(dir.join("instance-owner-1")).unwrap(),
            owner_bytes
        );
    }

    #[test]
    fn pane_selection_failure_barrier_is_never_bypassed_by_migration_or_seeding() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let config = fixture();
        write_json(
            dir,
            "model-1",
            &legacy_payload(&config.agent_providers[0], "one"),
        )
        .unwrap();
        initialize_pane_at(&config, 2, dir).unwrap();
        for pane in [1, 2, 3] {
            let model = dir.join(format!("model-{pane}"));
            let before = std::fs::read(&model).ok();
            let barrier = dir.join(format!("selection-block-{pane}"));
            // Existence is enough, including incomplete/unparseable barriers.
            std::fs::write(&barrier, b"failed-selection").unwrap();
            let error = initialize_managed_pane_at(&config, pane, dir)
                .unwrap_err()
                .to_string();
            assert!(error.contains("select again"));
            assert_eq!(std::fs::read(&model).ok(), before);
            assert_eq!(std::fs::read(&barrier).unwrap(), b"failed-selection");
            assert!(!dir.join(format!("instance-guard-{pane}")).exists());
        }
    }

    #[test]
    fn managed_initialization_never_rewrites_v3_instance_binding() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let config = fixture();
        let current = json!({"v":3, "paneId":1, "instanceId":"retired-bound", "providerUuid":config.agent_providers[0].id, "id":"pane-choice", "selectionRevision":"keep-revision"});
        write_json(dir, "model-1", &current).unwrap();
        let before = std::fs::read(dir.join("model-1")).unwrap();
        std::fs::create_dir(dir.join("instance-guard-1")).unwrap();
        initialize_managed_pane_at(&config, 1, dir).unwrap();
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
    }

    #[test]
    fn provider_update_barrier_covers_commit_and_publication_failure() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        publish_providers_at(&config, dir).unwrap();
        let old = std::fs::read(dir.join("providers.json")).unwrap();
        begin_provider_update(dir).unwrap();
        assert!(dir.join("providers.block").exists());
        assert!(begin_provider_update(dir).is_err());
        assert!(publish_providers_at(&config, dir).is_err());
        assert!(dir.join("providers.block").exists());
        cancel_provider_update(dir).unwrap();
        assert!(!dir.join("providers.block").exists());
        assert_eq!(std::fs::read(dir.join("providers.json")).unwrap(), old);
        begin_provider_update(dir).unwrap();
        config.agent_providers[0].enabled = false;
        finish_provider_update(&config, dir).unwrap();
        assert!(!dir.join("providers.block").exists());
        assert_eq!(snapshot(dir)["providers"][0]["enabled"], false);
        config
            .agent_providers
            .push(config.agent_providers[0].clone());
        assert!(publish_providers_at(&config, dir).is_err());
        assert!(dir.join("providers.block").exists());
        assert!(finish_provider_update(&config, dir).is_err());
        assert!(dir.join("providers.block").exists());
        // A malformed/existing marker still blocks publication; do not steal it.
        cancel_provider_update(dir).unwrap();
        std::fs::create_dir(dir.join("providers.block")).unwrap();
        assert!(publish_providers_at(&config, dir).is_err());
        assert!(dir.join("providers.json").exists());
        assert!(cancel_provider_update(dir).is_err());
        let file = dir.join("not-a-directory");
        std::fs::write(&file, b"fixture").unwrap();
        assert!(begin_provider_update(&file).is_err());
    }

    #[test]
    fn recovery_refuses_active_unknown_and_foreign_transactions() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let config = fixture();
        publish_providers_at(&config, dir).unwrap();
        begin_provider_update(dir).unwrap();
        let before = std::fs::read(dir.join("providers.block")).unwrap();
        assert!(recover_provider_update(&config, dir).is_err());
        assert!(publish_providers_at(&config, dir).is_err());
        assert_eq!(std::fs::read(dir.join("providers.block")).unwrap(), before);
        cancel_provider_update(dir).unwrap();
        // Invalid/unknown ownership cannot be treated as a crashed owner.
        std::fs::write(dir.join("providers.block"), b"{}").unwrap();
        assert!(recover_provider_update(&config, dir).is_err());
        assert!(cancel_provider_update(dir).is_err());
        std::fs::write(
            dir.join("providers.block"),
            serde_json::to_vec(&json!({
                "v": 3, "blocked": true, "ownerPid": u32::MAX, "active": true,
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(cancel_provider_update(dir).is_err());
        assert!(finish_provider_update(&config, dir).is_err());
        assert!(dir.join("providers.block").exists());
    }

    #[test]
    fn failed_publication_can_be_explicitly_recovered_without_reclaiming_active_barrier() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let config = fixture();
        std::fs::create_dir(dir.join("providers.json")).unwrap();
        begin_provider_update(dir).unwrap();
        assert!(finish_provider_update(&config, dir).is_err());
        assert_eq!(read_provider_marker(dir).unwrap()["active"], false);
        assert!(begin_provider_update(dir).is_err());
        assert!(recover_provider_update(&config, dir).is_err());
        assert_eq!(read_provider_marker(dir).unwrap()["active"], false);
        std::fs::remove_dir(dir.join("providers.json")).unwrap();
        recover_provider_update(&config, dir).unwrap();
        assert!(!dir.join("providers.block").exists());
        assert_eq!(
            snapshot(dir)["providers"].as_array().unwrap().len(),
            config.agent_providers.len()
        );
    }

    #[test]
    fn unchanged_default_or_theme_publication_never_creates_a_barrier() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut config = fixture();
        publish_providers_at(&config, dir).unwrap();
        let before = std::fs::read(dir.join("providers.json")).unwrap();
        config.agent_model = Some("two".into());
        config.theme = "light".into();
        let (prepared, changed) = prepare_provider_snapshot(&config, dir).unwrap();
        assert!(!changed);
        assert_eq!(
            publish_providers_at(&config, dir).unwrap(),
            prepared["revision"].as_str().unwrap()
        );
        assert!(!dir.join("providers.block").exists());
        assert_eq!(std::fs::read(dir.join("providers.json")).unwrap(), before);
        // Even identical content must not silently pass an active transaction.
        begin_provider_update(dir).unwrap();
        assert!(publish_providers_at(&config, dir).is_err());
        assert!(recover_provider_update(&config, dir).is_err());
        assert!(dir.join("providers.block").exists());
        cancel_provider_update(dir).unwrap();
    }

    #[test]
    fn concurrent_begin_and_recovery_cannot_release_the_winning_commit() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let gate = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let start = &gate;
            let first = scope.spawn(move || {
                start.wait();
                begin_provider_update(dir)
            });
            gate.wait();
            let second = begin_provider_update(dir);
            assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
        });
        let before = std::fs::read(dir.join("providers.block")).unwrap();
        assert!(recover_provider_update(&fixture(), dir).is_err());
        assert_eq!(std::fs::read(dir.join("providers.block")).unwrap(), before);
        cancel_provider_update(dir).unwrap();
    }

    #[test]
    fn provider_recovery_child_fixture() {
        if let Some(directory) = std::env::var_os("TTY7_PROVIDER_RECOVERY_FIXTURE") {
            begin_provider_update(Path::new(&directory)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
    }

    #[test]
    fn recovery_only_claims_a_crashed_owner_after_confirmed_process_exit() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::managed_pi::tests::provider_recovery_child_fixture",
                "--nocapture",
            ])
            .env("TTY7_PROVIDER_RECOVERY_FIXTURE", dir)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !dir.join("providers.block").exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let config = fixture();
        assert!(dir.join("providers.block").exists());
        assert!(!provider_owner_is_dead(child.id()));
        assert!(recover_provider_update(&config, dir).is_err());
        assert!(cancel_provider_update(dir).is_err());
        assert!(child.wait().unwrap().success());
        assert!(provider_owner_is_dead(child.id()));
        recover_provider_update(&config, dir).unwrap();
        assert!(!dir.join("providers.block").exists());
    }

    #[test]
    fn launcher_installation_is_self_contained_and_arguments_are_native() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = install_launcher_at(dir.path()).unwrap();
        for (name, content) in FILES {
            assert_eq!(
                std::fs::read_to_string(launcher.parent().unwrap().join(name)).unwrap(),
                *content
            );
        }
        let args = vec![
            OsString::from("--continue"),
            OsString::from("a prompt with spaces"),
        ];
        let command = launcher_command(
            OsStr::new("node"),
            &launcher,
            42,
            dir.path(),
            Path::new("SDK with spaces"),
            &args,
        );
        let actual: Vec<_> = command.get_args().map(OsStr::to_owned).collect();
        assert_eq!(&actual[actual.len() - 2..], args);
        assert_eq!(actual[1], "--tty7-pane");
        assert_eq!(actual[2], "42");
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "TTY7_MANAGED_PI" && value == Some(OsStr::new("1")))
        );
        let fake = dir.path().join("fixture-launcher.mjs");
        std::fs::write(&fake, "process.exit(process.env.TTY7_MANAGED_PI === '1' && process.argv[3] === '42' ? 37 : 1);").unwrap();
        let mut child = launcher_command(
            OsStr::new("node"),
            &fake,
            42,
            dir.path(),
            Path::new("fixture-sdk"),
            &[],
        );
        child.env_clear().env("TTY7_MANAGED_PI", "1");
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            child.env("SystemRoot", root);
        }
        assert_eq!(exit_code(child.status().unwrap()), 37);
    }

    #[test]
    fn node_discovery_accepts_supported_version_range() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dist")).unwrap();
        std::fs::write(dir.path().join("dist/index.js"), "export {};").unwrap();
        let package = dir.path().join("package.json");
        let discover = || {
            let mut command =
                sdk_discovery_command(OsStr::new("node"), Some(dir.path().as_os_str()));
            command.env_clear().env("TTY7_PI_SDK", dir.path());
            // Node/OpenSSL needs the Windows system directory for its CSPRNG.
            #[cfg(windows)]
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
            command
                .output()
                .expect("Node.js is required for managed Pi SDK tests")
        };
        // Discovery follows the installed version. Capability validation is
        // performed later by the managed launcher after loading the SDK.
        for version in [
            "0.9.0",
            "1.0.4",
            "1.1.0",
            "1.2.0",
            "1.5.0",
            "2.0.0",
            "3.1.4",
            "2026.11.4",
        ] {
            std::fs::write(
                &package,
                format!(r#"{{"name":"@earendil-works/pi-coding-agent","version":"{version}"}}"#),
            )
            .unwrap();
            let output = discover();
            assert!(
                output.status.success(),
                "Pi {version} must be accepted: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                PathBuf::from(String::from_utf8(output.stdout).unwrap()),
                dir.path()
            );
        }
    }
}
