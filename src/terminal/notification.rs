//! One bounded dispatch lane for all desktop notification backends.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DUPLICATE_WINDOW: Duration = Duration::from_secs(10);
const RATE_WINDOW: Duration = Duration::from_secs(2);
const MAX_GLOBAL: usize = 4;
const QUEUE_CAPACITY: usize = 32;
const MAX_AGE: Duration = Duration::from_secs(5);
// At most four admissions per two seconds means only twenty live dedup entries.
const HISTORY_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Default,
    Pane(u64),
    Osc(u64),
}

impl Source {
    pub(super) fn osc() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self::Osc(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Which on-disk protocol a claimed ask speaks. The two share the card UI but
/// differ in file names and field encoding: `Legacy` is Emma's JSON gate file,
/// `V1` is the `tty7-ask/v1` key=value file a Claude/agent hook writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AskProtocol {
    Legacy,
    V1,
}

/// The private-file coordinates of a claimed ask. `pane_key` is the daemon
/// pane id the ask was launched with; `request_id` is that ask's one-shot id.
/// Both are re-checked when the card reads the full prompt and when it writes
/// an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentAskGate {
    pub pane_key: String,
    pub request_id: String,
    pub protocol: AskProtocol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Standard,
    AgentAsk {
        agent: String,
        context: String,
        window: gpui::AnyWindowHandle,
        /// Set for the three Emma stage gates; absent for every plain ask, which
        /// keeps the existing 5s card unchanged.
        gate: Option<AgentAskGate>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct Notification {
    pub source: Source,
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub pane: Option<u64>,
}

struct Pending {
    notification: Notification,
    at: Instant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Suppressed {
    duplicate: u64,
    rate: u64,
    queue: u64,
    stale: u64,
}

struct Policy {
    history: VecDeque<Pending>,
    suppressed: Suppressed,
    reported: Suppressed,
    last_report: Instant,
}

impl Policy {
    fn new(now: Instant) -> Self {
        Self {
            history: VecDeque::new(),
            suppressed: Suppressed::default(),
            reported: Suppressed::default(),
            last_report: now,
        }
    }

    fn allows(&mut self, notification: &Notification, now: Instant) -> bool {
        while self
            .history
            .front()
            .is_some_and(|p| now.saturating_duration_since(p.at) >= DUPLICATE_WINDOW)
        {
            self.history.pop_front();
        }
        if self.history.iter().any(|p| {
            p.notification.source == notification.source
                && p.notification.title == notification.title
                && p.notification.body == notification.body
        }) {
            self.suppressed.duplicate = self.suppressed.duplicate.saturating_add(1);
            return false;
        }
        let recent = self
            .history
            .iter()
            .filter(|p| now.saturating_duration_since(p.at) < RATE_WINDOW);
        if recent.clone().count() >= MAX_GLOBAL
            || recent
                .into_iter()
                .any(|p| p.notification.source == notification.source)
        {
            self.suppressed.rate = self.suppressed.rate.saturating_add(1);
            return false;
        }
        true
    }

    fn commit(&mut self, notification: Notification, now: Instant) {
        if self.history.len() == HISTORY_CAPACITY {
            self.history.pop_front();
        }
        self.history.push_back(Pending {
            notification,
            at: now,
        });
    }

    fn report(&mut self, now: Instant) -> Option<Suppressed> {
        if now.saturating_duration_since(self.last_report) < DUPLICATE_WINDOW
            || self.reported == self.suppressed
        {
            return None;
        }
        self.last_report = now;
        self.reported = self.suppressed;
        Some(self.suppressed)
    }
}

pub(super) struct Dispatcher {
    tx: SyncSender<Pending>,
    policy: Arc<Mutex<Policy>>,
}

impl Dispatcher {
    // The factory runs on the worker so platform objects never cross threads.
    pub(super) fn start<F, S>(factory: F) -> std::io::Result<Self>
    where
        F: FnOnce() -> S + Send + 'static,
        S: FnMut(Notification) + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
        let policy = Arc::new(Mutex::new(Policy::new(Instant::now())));
        let worker_policy = policy.clone();
        std::thread::Builder::new()
            .name("tty7-notifications".into())
            .spawn(move || {
                Self::run(rx, &worker_policy, factory(), DUPLICATE_WINDOW, log_report);
            })?;
        Ok(Self { tx, policy })
    }

    fn run(
        rx: mpsc::Receiver<Pending>,
        policy: &Mutex<Policy>,
        mut sink: impl FnMut(Notification),
        report_interval: Duration,
        mut report: impl FnMut(Option<Suppressed>),
    ) {
        loop {
            match rx.recv_timeout(report_interval) {
                Ok(pending) => {
                    if Self::fresh(policy, &pending, Instant::now()) {
                        sink(pending.notification);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            let summary = policy.lock().unwrap().report(Instant::now());
            report(summary);
        }
    }

    pub(super) fn submit(&self, notification: Notification) {
        self.submit_at(notification, Instant::now());
    }

    fn submit_at(&self, notification: Notification, now: Instant) -> bool {
        let mut policy = self.policy.lock().unwrap();
        let mut accepted = false;
        if policy.allows(&notification, now) {
            let pending = Pending {
                notification: notification.clone(),
                at: now,
            };
            if self.tx.try_send(pending).is_ok() {
                policy.commit(notification, now);
                accepted = true;
            } else {
                policy.suppressed.queue = policy.suppressed.queue.saturating_add(1);
            }
        }
        let report = policy.report(now);
        drop(policy);
        log_report(report);
        accepted
    }

    fn fresh(policy: &Mutex<Policy>, pending: &Pending, now: Instant) -> bool {
        if now.saturating_duration_since(pending.at) < MAX_AGE {
            return true;
        }
        let mut policy = policy.lock().unwrap();
        policy.suppressed.stale = policy.suppressed.stale.saturating_add(1);
        let report = policy.report(now);
        drop(policy);
        log_report(report);
        false
    }
}

fn log_report(report: Option<Suppressed>) {
    if let Some(s) = report {
        log::warn!(
            "desktop notifications suppressed (cumulative): duplicate={} rate={} queue={} stale={}",
            s.duplicate,
            s.rate,
            s.queue,
            s.stale
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(source: u64, body: &str) -> Notification {
        Notification {
            source: Source::Osc(source),
            kind: Kind::Standard,
            title: "tty7".into(),
            body: body.into(),
            pane: None,
        }
    }

    fn admit(policy: &mut Policy, n: Notification, at: Instant) -> bool {
        if !policy.allows(&n, at) {
            return false;
        }
        policy.commit(n, at);
        true
    }

    #[test]
    fn notification_idle_worker_reports_a_finished_burst_without_more_submissions() {
        let now = Instant::now();
        let mut policy = Policy::new(now - DUPLICATE_WINDOW);
        assert!(admit(&mut policy, note(1, "private"), now));
        for _ in 0..10_000 {
            assert!(!admit(&mut policy, note(1, "private"), now));
        }
        let policy = Arc::new(Mutex::new(policy));
        let worker_policy = policy.clone();
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (reported_tx, reported_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            Dispatcher::run(
                rx,
                &worker_policy,
                |_| panic!("no delivery expected"),
                Duration::from_millis(10),
                |summary| {
                    if let Some(summary) = summary {
                        reported_tx.send(summary).unwrap();
                    }
                },
            );
        });
        let summary = reported_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(summary.duplicate, 10_000);
        assert_eq!(policy.lock().unwrap().reported, summary);
        drop(tx);
        worker.join().unwrap();
    }

    #[test]
    fn notification_duplicate_window_does_not_slide() {
        let t = Instant::now();
        let mut p = Policy::new(t);
        assert!(admit(&mut p, note(1, "a"), t));
        for s in 1..10 {
            assert!(!admit(&mut p, note(1, "a"), t + Duration::from_secs(s)));
        }
        assert!(admit(&mut p, note(1, "a"), t + DUPLICATE_WINDOW));
        assert_eq!(p.suppressed.duplicate, 9);
    }

    #[test]
    fn notification_rates_use_source_and_sliding_global_window() {
        let t = Instant::now();
        let mut p = Policy::new(t);
        assert!(admit(&mut p, note(1, "a"), t));
        assert!(!admit(&mut p, note(1, "b"), t));
        for id in 2..=4 {
            assert!(admit(&mut p, note(id, "a"), t));
        }
        assert!(!admit(
            &mut p,
            note(5, "a"),
            t + RATE_WINDOW - Duration::from_nanos(1)
        ));
        assert!(admit(&mut p, note(1, "b"), t + RATE_WINDOW));
        assert_eq!(p.suppressed.rate, 2);
    }

    #[test]
    fn notification_flood_keeps_history_bounded_and_reports_without_payloads() {
        let t = Instant::now();
        let mut p = Policy::new(t);
        for i in 0..10_000 {
            admit(
                &mut p,
                note(i, "private"),
                t + Duration::from_millis(i * 10),
            );
            assert!(p.history.len() <= HISTORY_CAPACITY);
        }
        assert!(p.suppressed.rate > 9000);
        assert!(p.report(t + Duration::from_secs(100)).is_some());
        p.suppressed.queue += 1;
        assert!(p.report(t + Duration::from_secs(109)).is_none());
        assert!(p.report(t + Duration::from_secs(110)).is_some());
        assert!(!format!("{:?}", p.reported).contains("private"));
    }

    #[test]
    fn notification_full_queue_does_not_commit_and_stale_is_discarded() {
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
        let t = Instant::now();
        let d = Dispatcher {
            tx,
            policy: Arc::new(Mutex::new(Policy::new(t))),
        };
        for i in 0..QUEUE_CAPACITY {
            assert!(d.submit_at(note(i as u64, "queued"), t + RATE_WINDOW * i as u32));
        }
        let at = t + RATE_WINDOW * QUEUE_CAPACITY as u32;
        assert!(!d.submit_at(note(99, "retry"), at));
        let old = rx.recv().unwrap();
        assert!(!Dispatcher::fresh(&d.policy, &old, at));
        assert!(d.submit_at(note(99, "retry"), at));
        assert_eq!(d.policy.lock().unwrap().suppressed.queue, 1);
        assert_eq!(d.policy.lock().unwrap().suppressed.stale, 1);
    }

    #[test]
    fn notification_worker_is_single_and_producer_survives_blocked_sink() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let d = Dispatcher::start(move || {
            move |n: Notification| {
                entered_tx
                    .send((std::thread::current().id(), n.pane))
                    .unwrap();
                release_rx.recv().unwrap();
            }
        })
        .unwrap();
        let t = Instant::now();
        let mut first = note(1, "first");
        first.pane = Some(123);
        assert!(d.submit_at(first, t));
        let (worker, pane) = entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(pane, Some(123));
        for i in 0..QUEUE_CAPACITY {
            assert!(d.submit_at(note(i as u64 + 2, "next"), t + RATE_WINDOW * (i as u32 + 1)));
        }
        for i in 0..10_000 {
            assert!(!d.submit_at(note(100 + i, "overflow"), t + Duration::from_secs(70)));
        }
        release_tx.send(()).unwrap();
        let (next_worker, _) = entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(worker, next_worker);
        // Drain every acknowledgement before dropping the receiving test harness.
        for _ in 1..QUEUE_CAPACITY {
            release_tx.send(()).unwrap();
            let (next_worker, _) = entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(worker, next_worker);
        }
        release_tx.send(()).unwrap();
        drop(d);
    }
}
