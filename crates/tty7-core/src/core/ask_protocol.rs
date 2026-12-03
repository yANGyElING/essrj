//! tty7-ask/v1 — the wire format shared by every agent's ask popup.
//!
//! Status rides OSC 7501 or the 777 `question-asked` sentinel; the question
//! itself and the answer are two small text files in `control_dir`, so a
//! multi-question ask with markdown previews never has to fit in a bounded
//! escape sequence. See `docs/ask-protocol.md`.
//!
//! Wire shape (the same `key=value:key=value` grammar OSC 7501 uses):
//!
//! ```text
//! ask-request-<id>.txt : v=1:pane=42:req=<id>:tool=<call>:q=<b64>:opts=<b64 json>
//! ask-answer-<id>.txt  : v=1:pane=42:req=<id>:cancel=0:ans=<b64 json>
//! ```
//!
//! Values are base64 so the `:` pair separator can never appear inside one;
//! unknown keys are ignored, matching OSC 7501's extension rule.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;

use crate::core::managed_pi::{AskAnswerEntry, EmmaAskQuestion};

/// Prefix of the one-line notice that points a pane at its request file. It
/// rides the existing 777 `question-asked` message, so the amber dot and the
/// card agree on which ask they are talking about.
pub const ASK_NOTICE_PREFIX: &str = "TTY7_ASK_V1|";

const ENGINE: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;

/// One ask as it goes on the wire. Mirrors `EmmaGateRequest` closely enough
/// that the UI can convert between them without losing a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AskRequest {
    pub pane_id: String,
    pub request_id: String,
    pub tool_call_id: String,
    pub title: String,
    pub questions: Vec<EmmaAskQuestion>,
    pub presentation: Option<crate::core::managed_pi::EmmaGateRequest>,
    /// Display-only metadata; never part of answer identity.
    pub permission: Option<PermissionDescription>,
    /// Unix ms after which the producer is gone for good. The UI drops a card
    /// past this so a killed hook cannot leave it on screen forever.
    pub expires_at: Option<u64>,
}

/// The permission description from upstream d9e11a20's `AgentPromptKind::Permission`,
/// without its independent prompt id. Pi confirm has no separate tool name.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionDescription {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl PermissionDescription {
    fn sanitized(self) -> Option<Self> {
        // The same per-field character bounds as upstream pending_prompt.rs.
        let tool = self.tool.and_then(|tool| clip(&tool, 100));
        let summary = clip(&self.summary, 500).unwrap_or_default();
        let detail = self.detail.and_then(|detail| clip(&detail, 1000));
        (tool.is_some() || !summary.is_empty() || detail.is_some()).then_some(Self {
            tool,
            summary,
            detail,
        })
    }
}

/// `text` trimmed and cut to `max` characters, or `None` when blank.
// From d9e11a20: crates/tty7-core/src/core/pending_prompt.rs.
fn clip(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_string(),
        None => text.to_string(),
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AskAnswer {
    pub pane_id: String,
    pub request_id: String,
    pub tool_call_id: String,
    pub cancel: bool,
    pub answers: Vec<AskAnswerEntry>,
    pub global_note: Option<String>,
}

/// The id a request and its answer share. Short enough for OSC 7501's `id`
/// record-path segment (≤32 bytes), where a uuid does not fit.
pub fn short_id() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..16].to_string()
}

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn key(value: &str) -> Result<&str> {
    if valid_key(value) {
        Ok(value)
    } else {
        bail!("invalid ask key")
    }
}

pub fn request_path(request_id: &str) -> Result<PathBuf> {
    Ok(crate::core::managed_pi::control_dir()?
        .join(format!("ask-request-{}.txt", key(request_id)?)))
}

pub fn answer_path(request_id: &str) -> Result<PathBuf> {
    Ok(
        crate::core::managed_pi::control_dir()?
            .join(format!("ask-answer-{}.txt", key(request_id)?)),
    )
}

/// Marker the UI writes when it actually has the card on screen. A blocking
/// hook watches for it: if no UI claims the ask, the hook returns at once and
/// the agent shows its own prompt instead of hanging on a popup nobody sees.
pub fn claim_path(request_id: &str) -> Result<PathBuf> {
    Ok(crate::core::managed_pi::control_dir()?.join(format!("ask-claim-{}.txt", key(request_id)?)))
}

fn b64(value: &str) -> String {
    ENGINE.encode(value.as_bytes())
}

fn unb64(value: &str) -> Result<String> {
    let bytes = ENGINE
        .decode(value)
        .with_context(|| "ask field is not valid base64")?;
    String::from_utf8(bytes).with_context(|| "ask field is not valid UTF-8")
}

/// Split `key=value:key=value` into a map. The first `=` in a pair is the
/// separator; base64 padding and alphabet never contain `:`, so the pair split
/// is unambiguous. Unknown keys are kept and simply read by nobody.
fn parse_pairs(body: &str) -> Vec<(String, String)> {
    body.split(':')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let (k, v) = (k.trim(), v.trim());
            if k.is_empty() {
                return None;
            }
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

fn get<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// One-line notice a pane receives before reading the request file.
pub fn notice(pane_key: &str, request_id: &str) -> String {
    format!("{ASK_NOTICE_PREFIX}{pane_key}|{request_id}")
}

/// What a notice points at. `pane` is checked against the receiving pane so a
/// stale or misrouted notice cannot open another pane's card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskNotice {
    pub pane_key: String,
    pub request_id: String,
}

pub fn parse_notice(body: &str) -> Option<AskNotice> {
    let first = body.lines().next()?.trim_end_matches('\n');
    let rest = first.strip_prefix(ASK_NOTICE_PREFIX)?;
    let (pane_key, request_id) = rest.split_once('|')?;
    if !valid_key(pane_key) || !valid_key(request_id) {
        return None;
    }
    Some(AskNotice {
        pane_key: pane_key.to_owned(),
        request_id: request_id.to_owned(),
    })
}

impl AskRequest {
    /// The `msg` a notice carries for a human: the first question, one line.
    pub fn subject(&self) -> String {
        self.questions
            .first()
            .map(|q| {
                if !q.question.is_empty() {
                    q.question.clone()
                } else if !q.header.is_empty() {
                    q.header.clone()
                } else if !q.title.is_empty() {
                    q.title.clone()
                } else {
                    self.title.clone()
                }
            })
            .unwrap_or_else(|| self.title.clone())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        key(&self.pane_id)?;
        key(&self.request_id)?;
        let questions = serde_json::to_string(&self.questions)?;
        let body = format!(
            "v=1:pane={}:req={}:tool={}:q={}:opts={}",
            self.pane_id,
            self.request_id,
            b64(&self.tool_call_id),
            b64(&self.title),
            b64(&questions),
        );
        let body = if let Some(view) = &self.presentation {
            format!("{body}:view={}", b64(&serde_json::to_string(view)?))
        } else {
            body
        };
        let body = if let Some(permission) = self
            .permission
            .clone()
            .and_then(PermissionDescription::sanitized)
        {
            format!(
                "{body}:permission={}",
                b64(&serde_json::to_string(&permission)?)
            )
        } else {
            body
        };
        let body = match self.expires_at {
            Some(at) => format!("{body}:expires={at}"),
            None => body,
        };
        Ok(body.into_bytes())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 256 * 1024 {
            bail!("ask request too large");
        }
        let body = std::str::from_utf8(bytes).context("ask request is not UTF-8")?;
        let pairs = parse_pairs(body);
        if get(&pairs, "v") != Some("1") {
            bail!("unsupported ask request version");
        }
        let pane_id = get(&pairs, "pane")
            .context("ask request has no pane")?
            .to_string();
        let request_id = get(&pairs, "req")
            .context("ask request has no req")?
            .to_string();
        key(&pane_id)?;
        key(&request_id)?;
        let tool_call_id = unb64(get(&pairs, "tool").unwrap_or(""))?;
        let title = unb64(
            get(&pairs, "q")
                .or_else(|| get(&pairs, "title"))
                .unwrap_or(""),
        )?;
        let presentation = get(&pairs, "view")
            .map(|v| -> Result<_> {
                Ok(serde_json::from_str::<
                    crate::core::managed_pi::EmmaGateRequest,
                >(&unb64(v)?)?)
            })
            .transpose()?;
        if let Some(view) = &presentation {
            if view.pane_id != pane_id
                || view.request_id != request_id
                || view.tool_call_id != tool_call_id
            {
                bail!("ask presentation identity mismatch");
            }
        }
        let questions: Vec<EmmaAskQuestion> =
            serde_json::from_str(&unb64(get(&pairs, "opts").unwrap_or(""))?)
                .context("ask request questions are not valid JSON")?;
        Ok(Self {
            pane_id,
            request_id,
            tool_call_id,
            title,
            questions,
            presentation,
            // A malformed optional description must not cost a valid ask.
            permission: get(&pairs, "permission")
                .and_then(|v| unb64(v).ok())
                .and_then(|v| serde_json::from_str::<PermissionDescription>(&v).ok())
                .and_then(PermissionDescription::sanitized),
            expires_at: get(&pairs, "expires").and_then(|v| v.parse::<u64>().ok()),
        })
    }

    pub fn write(&self) -> Result<()> {
        let path = request_path(&self.request_id)?;
        std::fs::create_dir_all(crate::core::managed_pi::control_dir()?)?;
        crate::core::config::write_atomic_private(&path, &self.encode()?)?;
        Ok(())
    }

    pub fn read(request_id: &str) -> Result<Self> {
        let path = request_path(request_id)?;
        let bytes = std::fs::read(&path)
            .with_context(|| format!("reading ask request {}", path.display()))?;
        let request = Self::parse(&bytes)?;
        if request.request_id != request_id {
            bail!("ask request does not match its file name");
        }
        Ok(request)
    }

    /// Refresh the request file's mtime while a card is on screen. A bridge or
    /// hook reads a stale lease as "the UI went away" and cancels the ask.
    pub fn touch(&self) -> Result<()> {
        let path = request_path(&self.request_id)?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .with_context(|| format!("opening ask request {}", path.display()))?;
        file.set_modified(std::time::SystemTime::now())
            .with_context(|| format!("touching ask request {}", path.display()))
    }

    pub fn remove(&self) -> Result<()> {
        self.unclaim();
        if let Ok(path) = answer_path(&self.request_id) {
            let _ = std::fs::remove_file(path);
        }
        let path = request_path(&self.request_id)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
        }
    }

    /// Tell a blocking hook a card is on screen for this ask.
    pub fn claim(&self) -> Result<()> {
        let path = claim_path(&self.request_id)?;
        std::fs::create_dir_all(crate::core::managed_pi::control_dir()?)?;
        crate::core::config::write_atomic_private(&path, b"1")?;
        Ok(())
    }

    pub fn is_claimed(request_id: &str) -> bool {
        claim_path(request_id).is_ok_and(|path| path.exists())
    }

    pub fn unclaim(&self) {
        if let Ok(path) = claim_path(&self.request_id) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Drop a request whose producer is gone: its request and claim go, but an
    /// answer the user just wrote stays for whoever may still read it.
    pub fn expire(&self) {
        self.unclaim();
        if let Ok(path) = request_path(&self.request_id) {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl AskAnswer {
    pub fn validate(&self, request: &AskRequest) -> Result<()> {
        if self.pane_id != request.pane_id
            || self.request_id != request.request_id
            || self.tool_call_id != request.tool_call_id
        {
            bail!("ask answer identity mismatch");
        }
        if self.cancel {
            return Ok(());
        }
        if self.answers.len() != request.questions.len() {
            bail!("incomplete ask answer");
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.answers {
            if !seen.insert(entry.question_index) {
                bail!("duplicate question");
            }
            let q = request
                .questions
                .iter()
                .find(|q| q.index == entry.question_index)
                .context("unknown question")?;
            let text = entry.text.as_deref().is_some_and(|s| !s.trim().is_empty());
            let selected: std::collections::BTreeSet<_> =
                entry.option_indexes.iter().copied().collect();
            if selected.len() != entry.option_indexes.len() || (!text && selected.is_empty()) {
                bail!("invalid empty/duplicate answer");
            }
            if !q.multi_select && (selected.len() > 1 || (text && !selected.is_empty())) {
                bail!("invalid single select");
            }
            if selected
                .iter()
                .any(|i| !q.options.iter().any(|o| o.index == *i))
            {
                bail!("unknown option");
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let answers = serde_json::to_string(&self.answers)?;
        let mut body = format!(
            "v=1:pane={}:req={}:tool={}:cancel={}",
            self.pane_id,
            self.request_id,
            b64(&self.tool_call_id),
            if self.cancel { "1" } else { "0" },
        );
        if !self.cancel {
            body.push_str(&format!(":ans={}", b64(&answers)));
        }
        if let Some(note) = &self.global_note {
            body.push_str(&format!(":note={}", b64(note)));
        }
        Ok(body.into_bytes())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 256 * 1024 {
            bail!("ask answer too large");
        }
        let body = std::str::from_utf8(bytes).context("ask answer is not UTF-8")?;
        let pairs = parse_pairs(body);
        if get(&pairs, "v") != Some("1") {
            bail!("unsupported ask answer version");
        }
        let cancel = matches!(get(&pairs, "cancel"), Some("1") | Some("true"));
        let answers: Vec<AskAnswerEntry> = if cancel {
            Vec::new()
        } else {
            serde_json::from_str(&unb64(get(&pairs, "ans").unwrap_or(""))?)
                .context("ask answers are not valid JSON")?
        };
        let global_note = match get(&pairs, "note") {
            Some(note) if !note.is_empty() => Some(unb64(note)?),
            _ => None,
        };
        Ok(Self {
            pane_id: get(&pairs, "pane").unwrap_or("").to_string(),
            request_id: get(&pairs, "req").unwrap_or("").to_string(),
            tool_call_id: unb64(get(&pairs, "tool").unwrap_or(""))?,
            cancel,
            answers,
            global_note,
        })
    }

    pub fn write(&self) -> Result<()> {
        let path = answer_path(&self.request_id)?;
        std::fs::create_dir_all(crate::core::managed_pi::control_dir()?)?;
        crate::core::config::write_atomic_private(&path, &self.encode()?)?;
        Ok(())
    }

    /// Read the answer without removing it. The producer validates it against
    /// the request before settling and cleaning up the request's files.
    pub fn read(request_id: &str) -> Result<Option<Self>> {
        let path = answer_path(request_id)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("reading ask answer {}", path.display()));
            }
        };
        Ok(Some(Self::parse(&bytes)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::managed_pi::EmmaAskOption;

    fn question() -> EmmaAskQuestion {
        EmmaAskQuestion {
            index: 0,
            header: "DB".into(),
            question: "Which database?".into(),
            multi_select: false,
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
                    description: "embedded".into(),
                    preview: String::new(),
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn request_round_trips() {
        let request = AskRequest {
            pane_id: "42".into(),
            request_id: "abcd1234ef567890".into(),
            tool_call_id: "toolu_1".into(),
            title: "DB".into(),
            presentation: None,
            permission: None,
            expires_at: None,
            questions: vec![question()],
        };
        let parsed = AskRequest::parse(&request.encode().unwrap()).unwrap();
        assert_eq!(parsed, request);
        assert_eq!(parsed.subject(), "Which database?");
    }

    #[test]
    fn answer_round_trips_answered_and_cancelled() {
        let answered = AskAnswer {
            pane_id: "42".into(),
            request_id: "abcd1234ef567890".into(),
            tool_call_id: "toolu_1".into(),
            cancel: false,
            answers: vec![AskAnswerEntry {
                question_index: 0,
                option_indexes: vec![1],
                text: None,
                notes: None,
            }],
            global_note: Some("because".into()),
        };
        let parsed = AskAnswer::parse(&answered.encode().unwrap()).unwrap();
        assert_eq!(parsed, answered);

        let cancelled = AskAnswer {
            cancel: true,
            answers: Vec::new(),
            global_note: None,
            ..answered
        };
        let parsed = AskAnswer::parse(&cancelled.encode().unwrap()).unwrap();
        assert!(parsed.cancel);
        assert!(parsed.answers.is_empty());
    }

    #[test]
    fn notice_round_trips_and_rejects_bad_keys() {
        let body = format!("{ASK_NOTICE_PREFIX}42|abcd1234ef567890");
        let notice = parse_notice(&body).unwrap();
        assert_eq!(notice.pane_key, "42");
        assert_eq!(notice.request_id, "abcd1234ef567890");
        assert!(parse_notice("TTY7_GATE_V1|42|x").is_none());
        assert!(parse_notice(&format!("{ASK_NOTICE_PREFIX}bad pane|x")).is_none());
    }

    fn request() -> AskRequest {
        AskRequest {
            pane_id: "42".into(),
            request_id: "abcd1234ef567890".into(),
            tool_call_id: "toolu_1".into(),
            title: "DB".into(),
            presentation: None,
            permission: None,
            expires_at: None,
            questions: vec![question()],
        }
    }

    #[test]
    fn permission_is_optional_bounded_and_does_not_replace_identity() {
        let old = request();
        let old_body = String::from_utf8(old.encode().unwrap()).unwrap();
        assert!(!old_body.contains(":permission="));
        for optional in [
            "??",
            &b64("not JSON"),
            &b64(r#"{"summary":42}"#),
            &b64("{}"),
        ] {
            let body = format!("{old_body}:permission={optional}");
            assert_eq!(AskRequest::parse(body.as_bytes()).unwrap(), old);
        }
        let description = PermissionDescription {
            tool: Some(" Bash ".into()),
            summary: "printf 'hello:世界'".into(),
            detail: Some("é".repeat(1001)),
        };
        let described = AskRequest {
            permission: Some(description),
            ..old.clone()
        };
        let parsed = AskRequest::parse(&described.encode().unwrap()).unwrap();
        assert_eq!(
            parsed.permission.as_ref().unwrap().tool.as_deref(),
            Some("Bash")
        );
        assert_eq!(
            parsed.permission.as_ref().unwrap().summary,
            "printf 'hello:世界'"
        );
        assert_eq!(
            parsed.permission.as_ref().unwrap().detail.as_deref(),
            Some("é".repeat(1000).as_str())
        );
        assert_eq!(
            AskRequest {
                permission: None,
                ..parsed
            },
            old
        );
    }

    #[test]
    fn expires_round_trips_and_stays_absent() {
        let mut request = request();
        request.expires_at = Some(1_700_000_000_000);
        let parsed = AskRequest::parse(&request.encode().unwrap()).unwrap();
        assert_eq!(parsed.expires_at, Some(1_700_000_000_000));

        request.expires_at = None;
        let parsed = AskRequest::parse(&request.encode().unwrap()).unwrap();
        assert_eq!(parsed.expires_at, None);
    }

    #[test]
    fn validate_accepts_option_text_or_cancel() {
        let request = request();
        let option = AskAnswer {
            pane_id: "42".into(),
            request_id: "abcd1234ef567890".into(),
            tool_call_id: "toolu_1".into(),
            cancel: false,
            answers: vec![AskAnswerEntry {
                question_index: 0,
                option_indexes: vec![1],
                text: None,
                notes: None,
            }],
            global_note: None,
        };
        assert!(option.validate(&request).is_ok());

        // A typed "other" replaces the option list; the Rust validator and
        // the Pi bridge both accept it, so the card and the agent agree.
        let typed = AskAnswer {
            answers: vec![AskAnswerEntry {
                question_index: 0,
                option_indexes: Vec::new(),
                text: Some("MySQL".into()),
                notes: None,
            }],
            ..option.clone()
        };
        assert!(typed.validate(&request).is_ok());

        // Cancel may carry no answers at all.
        let cancel = AskAnswer {
            cancel: true,
            answers: Vec::new(),
            ..option.clone()
        };
        assert!(cancel.validate(&request).is_ok());

        // Wrong identity and unknown options are rejected.
        let wrong = AskAnswer {
            tool_call_id: "other".into(),
            ..option.clone()
        };
        assert!(wrong.validate(&request).is_err());
        let bad_option = AskAnswer {
            answers: vec![AskAnswerEntry {
                question_index: 0,
                option_indexes: vec![9],
                text: None,
                notes: None,
            }],
            ..option
        };
        assert!(bad_option.validate(&request).is_err());
    }

    #[test]
    fn unknown_keys_are_ignored_and_duplicates_take_the_last() {
        let body = "v=1:pane=42:req=abc:tool=:title=:opts=W10=:future=x:v=1";
        // opts "W10=" is base64 "[]" (an empty questions array).
        let parsed = AskRequest::parse(body.as_bytes()).unwrap();
        assert_eq!(parsed.pane_id, "42");
        assert!(parsed.questions.is_empty());
    }
}
