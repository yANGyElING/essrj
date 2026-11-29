//! Bounded, pane-local snapshots of observed subagent runs.
use serde::{Deserialize, Serialize};

pub const SENTINEL: &str = "tty7://subagents";
pub const MAX_BYTES: usize = 256 * 1024;
const MAX_PARTS: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub v: u32,
    pub session_id: String,
    pub epoch: String,
    pub seq: u64,
    pub runs: Vec<Run>,
    /// Wire batches upsert records; attach snapshots contain the complete list.
    #[serde(default)]
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub name: String,
    pub title: String,
    pub status: Status,
    pub started_at: u64,
    #[serde(default)]
    pub completed_at: Option<u64>,
    pub mode: Mode,
    /// The run's own Pi session file, so a page can reopen the conversation
    /// once the run has settled.
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    pub events: Vec<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Completed,
    Error,
    Cancelled,
    Steered,
    Interrupted,
}
impl Status {
    pub fn running(self) -> bool {
        self == Self::Running
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Live,
    File,
    Waiting,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub kind: EventKind,
    pub text: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<Status>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    /// The task the subagent received (a user message in its session).
    Prompt,
    Text,
    Thinking,
    Tool,
    Result,
}

impl Snapshot {
    pub fn valid(&self) -> bool {
        let key = |s: &str| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control);
        self.v == 1
            && key(&self.session_id)
            && key(&self.epoch)
            && self.seq > 0
            && self.runs.iter().enumerate().all(|(i, r)| {
                key(&r.id)
                    && r.name.len() <= 512
                    && r.title.len() <= 2048
                    && !self.runs[..i].iter().any(|prev| prev.id == r.id)
                    && r.events.len() <= 256
                    && r.completed_at.is_none_or(|end| end >= r.started_at)
                    && r.events.iter().enumerate().all(|(j, e)| {
                        key(&e.id)
                            && e.text.len() <= 32768
                            && e.name.as_ref().is_none_or(|n| n.len() <= 512)
                            && !r.events[..j].iter().any(|prev| prev.id == e.id)
                    })
            })
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Part {
    pub epoch: String,
    pub seq: u64,
    pub index: usize,
    pub total: usize,
    pub data: String,
}

pub fn parse_part(payload: &[u8]) -> Option<Part> {
    let prefix = format!("777;notify;{SENTINEL};");
    let part: Part = serde_json::from_slice(payload.strip_prefix(prefix.as_bytes())?).ok()?;
    (part.epoch.len() <= 200
        && !part.epoch.is_empty()
        && part.seq > 0
        && part.total > 0
        && part.total <= MAX_PARTS
        && part.index < part.total
        && part.data.len() <= 4096)
        .then_some(part)
}

/// Split on scalar boundaries; the JSON escaping overhead is bounded by the
/// size of the actual encoded frame, not by a character count assumption.
pub fn encode_snapshot(input: &str) -> Option<Vec<u8>> {
    if input.len() > MAX_BYTES {
        return None;
    }
    let snapshot: Snapshot = serde_json::from_str(input).ok()?;
    if !snapshot.valid() {
        return None;
    }
    encode_large_snapshot(input, &snapshot)
}

fn encode_large_snapshot(input: &str, snapshot: &Snapshot) -> Option<Vec<u8>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < input.len() {
        let mut end = (start + 2048).min(input.len());
        while !input.is_char_boundary(end) {
            end -= 1;
        }
        pieces.push(&input[start..end]);
        start = end;
    }
    encode_parts(pieces, snapshot)
}

fn encode_parts(pieces: Vec<&str>, snapshot: &Snapshot) -> Option<Vec<u8>> {
    if pieces.len() > MAX_PARTS {
        return None;
    }
    let mut bytes = Vec::new();
    for (index, data) in pieces.iter().enumerate() {
        let part = Part {
            epoch: snapshot.epoch.clone(),
            seq: snapshot.seq,
            index,
            total: pieces.len(),
            data: (*data).into(),
        };
        let frame = format!(
            "\x1b]777;notify;{SENTINEL};{}\x07",
            serde_json::to_string(&part).ok()?
        );
        if frame.len() >= 8192 {
            return None;
        }
        bytes.extend_from_slice(frame.as_bytes());
    }
    Some(bytes)
}

#[derive(Default)]
pub struct Store {
    pub snapshot: Option<Snapshot>,
    pending: Option<(String, u64, Vec<Option<String>>, usize)>,
    retired: Vec<String>,
    /// Wall-clock ms when the last accepted batch arrived, and per run the
    /// last batch that named it — the honest "alive until" stamp a
    /// turn-boundary finalization freezes elapsed at.
    last_part_at: u64,
    heard: std::collections::HashMap<String, u64>,
}

impl Store {
    pub fn apply(&mut self, part: Part, host: Option<&str>, now_ms: u64) -> bool {
        if part.total == 0
            || part.total > MAX_PARTS
            || part.index >= part.total
            || part.data.len() > 4096
        {
            return false;
        }
        if self.retired.contains(&part.epoch) {
            return false;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.epoch == part.epoch && s.seq >= part.seq)
        {
            return false;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(epoch, seq, _, _)| epoch == &part.epoch && *seq > part.seq)
        {
            return false;
        }
        if !self.pending.as_ref().is_some_and(|(epoch, seq, parts, _)| {
            epoch == &part.epoch && *seq == part.seq && parts.len() == part.total
        }) {
            self.pending = Some((part.epoch.clone(), part.seq, vec![None; part.total], 0));
        }
        let (_, _, pieces, size) = self.pending.as_mut().unwrap();
        if pieces[part.index].is_some() {
            return false;
        }
        *size += part.data.len();
        if *size > MAX_BYTES {
            self.pending = None;
            return false;
        }
        pieces[part.index] = Some(part.data);
        if pieces.iter().any(Option::is_none) {
            return false;
        }
        let (epoch, seq, pieces, _) = self.pending.take().unwrap();
        let json: String = pieces.into_iter().flatten().collect();
        let Ok(next) = serde_json::from_str::<Snapshot>(&json) else {
            return false;
        };
        if !next.valid()
            || next.epoch != epoch
            || next.seq != seq
            || host.is_some_and(|host| host != next.session_id)
        {
            return false;
        }
        if let Some(prev) = &self.snapshot {
            if prev.epoch != next.epoch {
                self.retired.push(prev.epoch.clone());
                if self.retired.len() > 32 {
                    self.retired.remove(0);
                }
            }
        }
        if next.partial
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.epoch == next.epoch)
        {
            let current = self.snapshot.as_mut().unwrap();
            current.seq = next.seq;
            for run in &next.runs {
                self.heard.insert(run.id.clone(), now_ms);
            }
            for run in next.runs {
                if let Some(previous) = current.runs.iter_mut().find(|r| r.id == run.id) {
                    *previous = run;
                } else {
                    current.runs.push(run);
                }
            }
            // Metadata is session-scoped. Only recent output is cached; keep
            // every run selectable and disclose eviction on that record.
            let retained = current
                .runs
                .iter()
                .rev()
                .filter(|r| !r.events.is_empty())
                .take(32)
                .map(|r| r.id.clone())
                .collect::<std::collections::HashSet<_>>();
            for run in &mut current.runs {
                if !run.events.is_empty() && !retained.contains(&run.id) {
                    run.events.clear();
                    run.truncated = true;
                }
            }
        } else {
            self.heard = next.runs.iter().map(|r| (r.id.clone(), now_ms)).collect();
            self.snapshot = Some(Snapshot {
                partial: false,
                ..next
            });
        }
        self.last_part_at = now_ms;
        true
    }

    /// A subagent cannot outlive the turn that spawned it. When the pane sees
    /// the main agent's turn end, every run the snapshot still calls `Running`
    /// is a completion the push channel lost — settle it as `Interrupted`
    /// frozen at the last batch that named it. The snapshot's `seq` is left
    /// alone: the emitter owns that counter, and a late real batch (which
    /// replaces this verdict) must still land.
    pub fn finalize_running(&mut self) -> bool {
        let Some(snapshot) = self.snapshot.as_mut() else {
            return false;
        };
        let mut changed = false;
        for run in &mut snapshot.runs {
            if !run.status.running() {
                continue;
            }
            run.status = Status::Interrupted;
            // `max` keeps the wire invariant `completed_at >= started_at`
            // when the emitter's clock runs ahead of the pane's.
            run.completed_at = Some(
                run.started_at.max(
                    self.heard
                        .get(&run.id)
                        .copied()
                        .unwrap_or(self.last_part_at),
                ),
            );
            changed = true;
        }
        changed
    }

    pub fn clear(&mut self) -> bool {
        self.pending = None;
        self.last_part_at = 0;
        self.heard.clear();
        if let Some(snapshot) = self.snapshot.take() {
            self.retired.push(snapshot.epoch);
            if self.retired.len() > 32 {
                self.retired.remove(0);
            }
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(seq: u64) -> Snapshot {
        Snapshot {
            v: 1,
            session_id: "host".into(),
            epoch: "epoch".into(),
            seq,
            runs: vec![],
            partial: false,
        }
    }
    #[test]
    fn ordered_snapshots_and_host_isolation() {
        let mut store = Store::default();
        let part = |s: Snapshot| Part {
            epoch: s.epoch.clone(),
            seq: s.seq,
            index: 0,
            total: 1,
            data: serde_json::to_string(&s).unwrap(),
        };
        assert!(!store.apply(part(snapshot(1)), Some("other"), 0));
        assert!(store.apply(part(snapshot(1)), Some("host"), 0));
        assert!(!store.apply(part(snapshot(1)), Some("host"), 0));
        assert!(store.apply(part(snapshot(3)), Some("host"), 0));
        assert!(!store.apply(part(snapshot(2)), Some("host"), 0));
        store.clear();
        assert!(!store.apply(part(snapshot(4)), Some("host"), 0));
    }
    #[test]
    fn partial_batches_preserve_all_run_identities_and_repair_missing_parts() {
        let mut store = Store::default();
        for index in 0..40 {
            let mut s = snapshot(index + 1);
            s.partial = true;
            s.runs.push(Run {
                id: format!("r{index}"),
                name: "Explore".into(),
                title: "task".into(),
                status: Status::Completed,
                started_at: 1,
                completed_at: Some(2),
                mode: Mode::Live,
                session: None,
                truncated: false,
                events: vec![Event {
                    id: "e".into(),
                    kind: EventKind::Text,
                    text: "body".into(),
                    name: None,
                    status: None,
                }],
            });
            let data = serde_json::to_string(&s).unwrap();
            let mid = data.len() / 2;
            let a = Part {
                epoch: s.epoch.clone(),
                seq: s.seq,
                index: 0,
                total: 2,
                data: data[..mid].into(),
            };
            let b = Part {
                epoch: s.epoch.clone(),
                seq: s.seq,
                index: 1,
                total: 2,
                data: data[mid..].into(),
            };
            assert!(!store.apply(a, Some("host"), 0));
            assert!(store.apply(b, Some("host"), 0));
        }
        let s = store.snapshot.as_ref().unwrap();
        assert_eq!(s.runs.len(), 40);
        assert!(s.runs[0].truncated);
        assert!(s.runs[0].events.is_empty());
        assert_eq!(s.runs.last().unwrap().id, "r39");
    }

    #[test]
    fn unicode_frames_fit_and_reassemble_out_of_order() {
        let mut s = snapshot(1);
        s.runs.push(Run {
            id: "run".into(),
            name: "Explore".into(),
            title: "测试".into(),
            status: Status::Running,
            started_at: 1,
            completed_at: None,
            mode: Mode::Live,
            session: None,
            truncated: false,
            events: vec![Event {
                id: "e".into(),
                kind: EventKind::Text,
                text: "测试🦀\\\"".repeat(400),
                name: None,
                status: None,
            }],
        });
        let encoded = encode_snapshot(&serde_json::to_string(&s).unwrap()).unwrap();
        let frames: Vec<_> = encoded
            .split(|b| *b == 7)
            .filter(|v| !v.is_empty())
            .collect();
        let mut store = Store::default();
        for frame in frames.into_iter().rev() {
            assert!(frame.len() < 8192);
            store.apply(parse_part(&frame[2..]).unwrap(), Some("host"), 0);
        }
        assert_eq!(store.snapshot, Some(s));
    }

    #[test]
    fn turn_end_freezes_running_runs_and_late_batches_still_land() {
        let mut store = Store::default();
        let run = |status: Status, completed_at: Option<u64>| Run {
            id: "r".into(),
            name: "Explore".into(),
            title: "task".into(),
            status,
            started_at: 1_000,
            completed_at,
            mode: Mode::Live,
            session: None,
            truncated: false,
            events: vec![],
        };
        let part = |seq: u64, run: Run| Part {
            epoch: "epoch".into(),
            seq,
            index: 0,
            total: 1,
            data: serde_json::to_string(&Snapshot {
                v: 1,
                session_id: "host".into(),
                epoch: "epoch".into(),
                seq,
                runs: vec![run],
                partial: true,
            })
            .unwrap(),
        };

        store.apply(part(1, run(Status::Running, None)), Some("host"), 5_000);
        assert!(store.finalize_running());
        let settled = store.snapshot.as_ref().unwrap();
        assert_eq!(settled.runs[0].status, Status::Interrupted);
        assert_eq!(settled.runs[0].completed_at, Some(5_000));
        assert_eq!(
            settled.seq, 1,
            "the emitter owns seq; finalization must not block its next batch"
        );
        assert!(!store.finalize_running(), "a settled store is idempotent");

        // The completion was only lost, not false: a late real batch still
        // lands and replaces the interrupted verdict.
        store.apply(
            part(2, run(Status::Completed, Some(9_000))),
            Some("host"),
            9_500,
        );
        let corrected = store.snapshot.as_ref().unwrap();
        assert_eq!(corrected.runs[0].status, Status::Completed);
        assert_eq!(corrected.runs[0].completed_at, Some(9_000));
    }
}
