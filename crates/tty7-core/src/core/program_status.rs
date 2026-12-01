//! Program Status Protocol (OSC 7501), revision 0.4. Records belong to a pane,
//! independently of its foreground process and primary/alternate screen.
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const CAPABILITY_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
pub const MAX_SEQUENCE: usize = 4096;
const MAX_RECORDS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub state: State,
    /// Empty denotes the root. An explicitly empty wire id is invalid.
    pub id: String,
    pub app: Option<String>,
    pub kind: Option<String>,
    pub progress: Option<u8>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Query,
    Report(Report),
}

/// `sequence_len` includes ESC ], the identifier, and BEL or ESC backslash.
/// Validate every pair, including values superseded by a duplicate, before
/// constructing a report. Rejected reports never reach the store.
pub fn parse(payload: &[u8], sequence_len: usize) -> Option<Event> {
    if sequence_len > MAX_SEQUENCE {
        return None;
    }
    let body = std::str::from_utf8(payload.strip_prefix(b"7501;")?).ok()?;
    if body == "?" {
        return Some(Event::Query);
    }
    let mut fields = BTreeMap::new();
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key.len() > 16 {
            return None;
        }
        match key {
            "id" if !valid_id(value) => return None,
            "msg" => {
                decode_text(value, 2732, 2048)?;
            }
            "title" => {
                decode_text(value, 256, 192)?;
            }
            _ => {}
        }
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_lowercase())
            || !value.bytes().all(value_byte)
        {
            continue;
        }
        match key {
            "app" if value.len() > 32 => return None,
            "id" if !valid_id(value) => return None,
            _ => {}
        }
        fields.insert(key, value);
    }
    let state = match *fields.get("state")? {
        "idle" => State::Idle,
        "working" => State::Working,
        "done" => State::Done,
        "blocked" => State::Blocked,
        "error" => State::Error,
        "clear" => State::Clear,
        _ => return None,
    };
    let active = matches!(state, State::Working | State::Blocked);
    Some(Event::Report(Report {
        state,
        id: fields.get("id").copied().unwrap_or_default().to_string(),
        app: fields
            .get("app")
            .filter(|v| valid_segment(v))
            .map(|v| v.to_string()),
        kind: fields
            .get("kind")
            .filter(|v| {
                state == State::Blocked && matches!(**v, "permission" | "question" | "auth")
            })
            .map(|v| v.to_string()),
        progress: fields
            .get("progress")
            .filter(|v| active && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| *v <= 100),
        title: match fields.get("title") {
            Some(v) => Some(decode_text(v, 256, 192)?),
            None => None,
        },
        msg: match fields.get("msg") {
            Some(v) => Some(decode_text(v, 2732, 2048)?),
            None => None,
        },
    }))
}

fn value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b)
}
fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
}
fn valid_id(id: &str) -> bool {
    id.len() <= 128 && id.split('/').count() <= 8 && id.split('/').all(valid_segment)
}
fn decode_text(value: &str, encoded: usize, decoded: usize) -> Option<String> {
    if value.len() > encoded {
        return None;
    }
    let engine = base64::engine::general_purpose::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::general_purpose::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let bytes = engine.decode(value).ok()?;
    if bytes.len() > decoded {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Store {
    // Update order, not wall-clock time, determines eviction.
    records: Vec<Report>,
}

impl<'de> Deserialize<'de> for Store {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            records: Vec<Report>,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.records.len() > MAX_RECORDS {
            return Err(serde::de::Error::custom("too many program status records"));
        }
        let mut store = Store::default();
        for record in wire.records {
            // Handoff is a separate trust boundary: use the wire validator again.
            let mut body = format!(
                "7501;state={}:app={}",
                match record.state {
                    State::Idle => "idle",
                    State::Working => "working",
                    State::Done => "done",
                    State::Blocked => "blocked",
                    State::Error => "error",
                    State::Clear => "clear",
                },
                record.app.as_deref().unwrap_or_default()
            );
            if !record.id.is_empty() {
                body.push_str(&format!(":id={}", record.id));
            }
            for (key, text) in [("title", &record.title), ("msg", &record.msg)] {
                if let Some(text) = text {
                    body.push_str(&format!(
                        ":{key}={}",
                        base64::engine::general_purpose::STANDARD.encode(text)
                    ));
                }
            }
            if let Some(kind) = &record.kind {
                body.push_str(&format!(":kind={kind}"));
            }
            if let Some(progress) = record.progress {
                body.push_str(&format!(":progress={progress}"));
            }
            if !matches!(parse(body.as_bytes(), body.len() + 4), Some(Event::Report(ref r)) if r == &record)
                || record.state == State::Clear
            {
                return Err(serde::de::Error::custom("invalid program status record"));
            }
            store.apply(record);
        }
        Ok(store)
    }
}

impl Store {
    pub fn apply(&mut self, report: Report) {
        if report.state == State::Clear {
            self.records.retain(|r| {
                !(report.id.is_empty()
                    || r.id == report.id
                    || r.id
                        .strip_prefix(&report.id)
                        .is_some_and(|s| s.starts_with('/')))
            });
            return;
        }
        self.records.retain(|r| r.id != report.id);
        if self.records.len() == MAX_RECORDS {
            self.records.remove(0);
        }
        self.records.push(report);
    }
    /// Pending tty7 ask records are independent children of the program root.
    ///
    /// Only Pi's own reports own the pane: `app=pi` is required, so another
    /// program in the pane cannot forge a `waiting` state with a bare
    /// `id=ask-*` record.
    pub fn pending_ask(&self) -> Option<&Report> {
        self.records.iter().rev().find(|r| {
            r.state == State::Blocked
                && r.id.starts_with("ask-")
                && r.app.as_deref() == Some("pi")
        })
    }

    pub fn root(&self) -> Option<&Report> {
        self.records.iter().find(|r| r.id.is_empty())
    }
    pub fn clear(&mut self) {
        self.records.clear();
    }
    pub fn end_command(&mut self) {
        self.records
            .retain(|r| !matches!(r.state, State::Working | State::Blocked));
    }
    pub fn inherited_app(&self, id: &str) -> Option<&str> {
        let mut ancestor = id;
        loop {
            if let Some(app) = self
                .records
                .iter()
                .find(|r| r.id == ancestor)
                .and_then(|r| r.app.as_deref())
            {
                return Some(app);
            }
            if ancestor.is_empty() {
                return None;
            }
            ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub started: Option<u128>,
}

/// Native ownership survives `clear` until an observable runtime boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RuntimeWire")]
pub struct Runtime {
    pub records: Store,
    pub taken: bool,
    #[serde(default)]
    pub retained: bool,
    #[serde(default)]
    pub generation: u64,
    pub snapshot: Option<crate::core::cli_agent::AgentSessionState>,
    pub process_id: Option<ProcessIdentity>,
    #[serde(default)]
    pub command_ended: bool,
}

#[derive(Deserialize)]
struct RuntimeWire {
    records: Store,
    taken: bool,
    #[serde(default)]
    retained: bool,
    #[serde(default)]
    generation: u64,
    snapshot: Option<crate::core::cli_agent::AgentSessionState>,
    process_id: Option<ProcessIdentity>,
    #[serde(default)]
    command_ended: bool,
}

impl TryFrom<RuntimeWire> for Runtime {
    type Error = &'static str;

    fn try_from(wire: RuntimeWire) -> Result<Self, Self::Error> {
        if let Some(snapshot) = &wire.snapshot {
            if snapshot
                .message
                .as_ref()
                .is_some_and(|s| s.len() > 2048 || s.chars().any(char::is_control))
                || snapshot.session_id.is_some()
                || snapshot.launch_argv.is_some()
                || snapshot.cwd.is_some()
                || snapshot.model.is_some()
                || snapshot.provider.is_some()
                || snapshot.thinking_level.is_some()
                || snapshot.status_owner.is_some()
                || snapshot.rich
                || snapshot.activity != 0
            {
                return Err("invalid native status snapshot");
            }
        }
        if (wire.taken || wire.retained) && wire.snapshot.is_none() {
            return Err("native status owner has no snapshot");
        }
        Ok(Self {
            records: wire.records,
            taken: wire.taken,
            retained: wire.retained,
            generation: wire.generation,
            snapshot: wire.snapshot,
            process_id: wire.process_id,
            command_ended: wire.command_ended,
        })
    }
}

impl Runtime {
    pub fn effective(
        &self,
        legacy: Option<&crate::core::cli_agent::AgentSessionState>,
    ) -> Option<crate::core::cli_agent::AgentSessionState> {
        if !self.taken && !self.retained {
            return legacy.cloned();
        }
        let mut result = legacy.cloned().unwrap_or_default();
        let native = self.snapshot.as_ref()?;
        result.status = native.status;
        result.message = native.message.clone();
        result.turns = native.turns;
        result.since_ms = native.since_ms;
        result.status_owner = Some(crate::core::cli_agent::CLIAgent::Pi);
        result.status_generation = native.status_generation;
        Some(result)
    }

    /// Returns true only for a newly completed native turn.
    pub fn apply(
        &mut self,
        report: Report,
        legacy: Option<&crate::core::cli_agent::AgentSessionState>,
        now: u64,
    ) -> bool {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};
        let pi_root = report.id.is_empty() && report.app.as_deref() == Some("pi");
        let root_changed = report.id.is_empty();
        self.records.apply(report);
        if !root_changed && self.records.root().is_some() {
            return false;
        }
        if !self.taken && !pi_root {
            return false;
        }
        if !self.taken {
            self.generation = self.generation.wrapping_add(1);
            self.snapshot = Some(AgentSessionState {
                turns: legacy.map_or(0, |s| s.turns),
                status_generation: Some(self.generation),
                ..Default::default()
            });
        }
        self.taken = true;
        self.retained = false;
        self.command_ended = false;
        let root = self
            .records
            .root()
            .filter(|r| r.app.as_deref() == Some("pi"));
        let next = match root.map(|r| r.state) {
            Some(State::Working) => AgentStatus::Working,
            Some(State::Blocked) => AgentStatus::Waiting,
            Some(State::Done) => AgentStatus::Done,
            Some(State::Error) => AgentStatus::Error,
            _ => AgentStatus::Idle,
        };
        let snapshot = self.snapshot.get_or_insert_with(|| AgentSessionState {
            turns: legacy.map_or(0, |s| s.turns),
            ..Default::default()
        });
        let completed = matches!(next, AgentStatus::Done | AgentStatus::Error)
            && !matches!(snapshot.status, AgentStatus::Done | AgentStatus::Error);
        if completed {
            snapshot.turns = snapshot.turns.wrapping_add(1);
        }
        let before = snapshot.status;
        snapshot.status = next;
        snapshot.message = root.and_then(|r| r.msg.clone());
        snapshot.note_transition(Some(before), now);
        completed
    }

    pub fn end_command(&mut self, now: u64) {
        self.command_ended = true;
        self.records.end_command();
        if let Some(snapshot) = self.snapshot.as_mut()
            && matches!(
                snapshot.status,
                crate::core::cli_agent::AgentStatus::Working
                    | crate::core::cli_agent::AgentStatus::Waiting
            )
        {
            let before = snapshot.status;
            snapshot.status = crate::core::cli_agent::AgentStatus::Idle;
            snapshot.message = None;
            snapshot.note_transition(Some(before), now);
        }
        self.process_id = None;
    }

    pub fn new_command(&mut self) {
        self.command_ended = false;
        self.taken = false;
        self.retained = self.snapshot.as_ref().is_some_and(|s| {
            matches!(
                s.status,
                crate::core::cli_agent::AgentStatus::Done
                    | crate::core::cli_agent::AgentStatus::Error
            )
        });
        if !self.retained {
            self.snapshot = None;
        }
        self.process_id = None;
    }

    pub fn legacy_started(&mut self) {
        if !self.taken {
            self.retained = false;
            self.snapshot = None;
        }
    }

    pub fn reset(&mut self, now: u64) {
        self.records.clear();
        if self.taken || self.retained {
            let snapshot = self.snapshot.get_or_insert_with(Default::default);
            snapshot.status = crate::core::cli_agent::AgentStatus::Idle;
            snapshot.message = None;
            snapshot.since_ms = Some(now);
        }
    }
}

#[cfg(test)]
mod program_status_tests {
    use super::*;
    fn report(body: &str) -> Report {
        let payload = format!("7501;{body}");
        let Some(Event::Report(r)) = parse(payload.as_bytes(), payload.len() + 4) else {
            panic!("rejected {body}");
        };
        r
    }
    #[test]
    fn program_status_validation_and_replacement() {
        assert_eq!(parse(b"7501;?", 11), Some(Event::Query));
        for state in ["idle", "working", "done", "blocked", "error", "clear"] {
            assert_eq!(report(&format!("state={state}")).id, "");
        }
        let r = report("state=working:broken:state=blocked:kind=auth:progress=100:app=pi:msg=aGk");
        assert_eq!(r.msg.as_deref(), Some("hi"));
        assert_eq!(r.kind.as_deref(), Some("auth"));
        assert_eq!(r.progress, Some(100));
        assert_eq!(report("state=done:kind=auth:progress=100").kind, None);
        assert_eq!(report("state=working:progress=101").progress, None);
        assert_eq!(report("state=working:app=bad/app").app, None);
        for body in [
            "state=unknown",
            "app=pi",
            "state=done:id=",
            "state=done:id=a//b",
            "state=done:id=a!",
            "state=clear:id=a!",
            "state=done:msg=Cg==",
            "state=done:msg=woA=",
            "state=done:title=/w==",
            "state=done:msg=Z===",
            "state=done:msg=Cg==:msg=aGk=",
        ] {
            let p = format!("7501;{body}");
            assert_eq!(parse(p.as_bytes(), p.len() + 4), None, "{body}");
        }
        let mut store = Store::default();
        store.apply(r);
        store.apply(report("state=done"));
        assert_eq!(store.root().unwrap().msg, None);
        let saved = store.clone();
        assert_eq!(parse(b"7501;state=working", 4097), None);
        assert_eq!(store, saved);
    }
    #[test]
    fn program_status_invalid_text_is_atomic() {
        let mut runtime = Runtime::default();
        runtime.apply(report("state=working:app=pi"), None, 1);
        let before = runtime.clone();
        for fields in [
            "msg=!!!!",
            "title=!!!!",
            "msg=!!!!:msg=b2s=",
            "msg=b2s=:msg=!!!!",
            "title=!!!!:title=b2s=",
        ] {
            let payload = format!("7501;state=done:app=pi:{fields}");
            if let Some(Event::Report(report)) = parse(payload.as_bytes(), payload.len() + 4) {
                runtime.apply(report, None, 2);
            }
            assert_eq!(runtime, before, "{fields}");
        }
    }

    #[test]
    fn program_status_runtime_lifecycle() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        let legacy = AgentSessionState {
            session_id: Some("s1".into()),
            turns: 2,
            ..Default::default()
        };
        let mut runtime = Runtime::default();
        runtime.apply(report("state=working:app=other"), Some(&legacy), 1);
        assert!(!runtime.taken);
        runtime.apply(report("state=working:app=pi:msg=aGk="), Some(&legacy), 2);
        let effective = runtime.effective(Some(&legacy)).unwrap();
        assert_eq!(effective.status, AgentStatus::Working);
        assert_eq!(effective.status_owner, Some(CLIAgent::Pi));
        assert_eq!(effective.session_id.as_deref(), Some("s1"));
        assert!(!runtime.apply(report("state=blocked:app=pi"), Some(&legacy), 3));
        assert!(runtime.apply(report("state=done:app=pi"), Some(&legacy), 4));
        assert!(!runtime.apply(report("state=error:app=pi"), Some(&legacy), 5));
        assert_eq!(runtime.snapshot.as_ref().unwrap().turns, 3);
        runtime.end_command(6);
        runtime.new_command();
        assert_eq!(runtime.effective(None).unwrap().status, AgentStatus::Error);
        runtime.legacy_started();
        assert!(runtime.effective(None).is_none());
        runtime.apply(report("state=working:app=pi"), Some(&legacy), 7);
        runtime.apply(report("state=clear"), Some(&legacy), 8);
        assert!(runtime.taken);
        assert_eq!(
            runtime.effective(Some(&legacy)).unwrap().status,
            AgentStatus::Idle
        );
        runtime.apply(report("state=blocked:app=pi"), Some(&legacy), 9);
        runtime.end_command(10);
        assert_eq!(runtime.effective(None).unwrap().status, AgentStatus::Idle);
        runtime.apply(report("state=done:app=pi"), Some(&legacy), 11);
        let json = serde_json::to_string(&runtime).unwrap();
        assert_eq!(serde_json::from_str::<Runtime>(&json).unwrap(), runtime);
        runtime.reset(12);
        assert_eq!(runtime.effective(None).unwrap().status, AgentStatus::Idle);
        assert!(runtime.records.root().is_none());
        let previous_generation = runtime.effective(None).unwrap().status_generation;
        runtime.end_command(13);
        runtime.new_command();
        runtime.apply(report("state=working:app=pi"), None, 14);
        assert_ne!(
            runtime.effective(None).unwrap().status_generation,
            previous_generation
        );
        let mut invalid = serde_json::to_value(&runtime).unwrap();
        invalid["snapshot"]["message"] = serde_json::json!("x".repeat(2049));
        assert!(serde_json::from_value::<Runtime>(invalid).is_err());
    }

    #[test]
    fn program_status_limits_and_trees() {
        let mut store = Store::default();
        store.apply(report("state=done:app=pi"));
        store.apply(report("state=working:id=a"));
        store.apply(report("state=blocked:id=a/b:app=other"));
        store.apply(report("state=error:id=a/b/c"));
        assert_eq!(store.inherited_app("a/x"), Some("pi"));
        assert_eq!(store.inherited_app("a/b/c"), Some("other"));
        store.end_command();
        assert_eq!(store.records.len(), 2);
        store.apply(report("state=clear:id=a/b"));
        assert_eq!(store.records.len(), 1);
        store.apply(report("state=clear"));
        assert!(store.records.is_empty());
        for i in 0..65 {
            store.apply(report(&format!("state=done:id={i}")));
        }
        assert_eq!(store.records.len(), 64);
        assert!(!store.records.iter().any(|r| r.id == "0"));
        store.apply(report("state=working:id=1"));
        store.apply(report("state=done:id=65"));
        assert!(!store.records.iter().any(|r| r.id == "2"));
        let json = serde_json::to_string(&store).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&json).unwrap(), store);
        for (key, value) in [
            ("app", "x".repeat(33)),
            ("id", "a/".repeat(8) + "a"),
            ("abcdefghijklmnopq", "x".into()),
            (
                "msg",
                base64::engine::general_purpose::STANDARD.encode(vec![b'x'; 2049]),
            ),
            (
                "title",
                base64::engine::general_purpose::STANDARD.encode(vec![b'x'; 193]),
            ),
        ] {
            let p = format!("7501;state=done:{key}={value}");
            assert!(parse(p.as_bytes(), p.len() + 4).is_none(), "{key}");
        }
    }
}
