//! Opt-in, per-pane interaction timing. No terminal bytes or user text enter this module.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(crate) enum Metric {
    Drain,
    Dispatch,
    ReaderWait,
    ReaderAdvance,
    WheelWait,
    Wheel,
    SelectWait,
    Select,
    BarTry,
    SearchWait,
    Search,
    Paint,
    InputPaint,
    ReflowWait,
    Reflow,
    RedrawStart,
    RedrawDone,
}

const METRICS: usize = 17;
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
const LABELS: [&str; METRICS] = [
    "drain",
    "dispatch",
    "reader_wait",
    "reader_advance",
    "wheel_wait",
    "wheel",
    "select_wait",
    "select",
    "bar_try",
    "search_wait",
    "search_scan",
    "paint",
    "input_paint",
    "reflow_wait",
    "reflow",
    "redraw_start",
    "redraw_done",
];

#[derive(Default)]
struct Timing {
    window: Mutex<TimingWindow>,
}

#[derive(Default)]
struct TimingWindow {
    count: u64,
    total_us: u64,
    max_us: u64,
}

impl Timing {
    fn record(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u64::MAX as u128) as u64;
        let mut window = self.window.lock().unwrap();
        window.count += 1;
        window.total_us = window.total_us.saturating_add(us);
        window.max_us = window.max_us.max(us);
    }

    fn take(&self) -> TimingWindow {
        std::mem::take(&mut *self.window.lock().unwrap())
    }
}

#[derive(Default)]
struct PendingWindow {
    sent: u64,
    received: u64,
    since: Option<Instant>,
}

pub(crate) struct InteractionTrace {
    pane: AtomicU64,
    instance: u64,
    start: Instant,
    active: AtomicBool,
    sampler_started: AtomicBool,
    pending: Mutex<PendingWindow>,
    output_bytes: AtomicU64,
    last_ui_ms: AtomicU64,
    drain_since_ms: AtomicU64,
    dispatch_since_ms: AtomicU64,
    wait_since_ms: AtomicU64,
    wait_stage: AtomicU64,
    last_input_ms: AtomicU64,
    search_open: AtomicU64,
    history: AtomicU64,
    bar_deferrals: AtomicU64,
    resizes_sent: AtomicU64,
    resize_cols: AtomicU64,
    redraw_overruns: AtomicU64,
    timings: [Timing; METRICS],
}

impl InteractionTrace {
    pub(crate) fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            crate::core::rate_meter::flag_enables(std::env::var("TTY7_TRACE").ok().as_deref())
        }) && log::log_enabled!(log::Level::Info)
    }

    pub(crate) fn start(self: &Arc<Self>, pane: u64) {
        self.pane.store(pane, Ordering::Relaxed);
        if self.sampler_started.swap(true, Ordering::Relaxed) {
            return;
        }
        Self::spawn_sampler(Arc::downgrade(self), Duration::from_secs(1), |line| {
            log::info!(target: "terminal_interaction", "{line}");
        });
    }

    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            pane: AtomicU64::new(0),
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            start: Instant::now(),
            active: AtomicBool::new(true),
            sampler_started: AtomicBool::new(false),
            pending: Mutex::new(PendingWindow::default()),
            output_bytes: AtomicU64::new(0),
            last_ui_ms: AtomicU64::new(1),
            drain_since_ms: AtomicU64::new(0),
            dispatch_since_ms: AtomicU64::new(0),
            wait_since_ms: AtomicU64::new(0),
            wait_stage: AtomicU64::new(0),
            last_input_ms: AtomicU64::new(0),
            search_open: AtomicU64::new(0),
            history: AtomicU64::new(0),
            bar_deferrals: AtomicU64::new(0),
            resizes_sent: AtomicU64::new(0),
            resize_cols: AtomicU64::new(0),
            redraw_overruns: AtomicU64::new(0),
            timings: std::array::from_fn(|_| Timing::default()),
        })
    }

    fn spawn_sampler(
        weak: std::sync::Weak<Self>,
        interval: Duration,
        emit: impl Fn(String) + Send + 'static,
    ) {
        std::thread::Builder::new()
            .name("tty7-interaction-trace".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);
                    let Some(trace) = weak.upgrade() else { break };
                    if !trace.active.load(Ordering::Relaxed) {
                        break;
                    }
                    emit(trace.summary(Instant::now()));
                }
            })
            .expect("spawn terminal interaction trace");
    }

    pub(crate) fn stop(&self) {
        self.active.store(false, Ordering::Relaxed);
    }

    pub(crate) fn sent(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.sent += 1;
        if pending.sent == pending.received + 1 {
            pending.since = Some(Instant::now());
        }
    }

    pub(crate) fn send_failed(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.sent -= 1;
        if pending.sent <= pending.received {
            pending.since = None;
        }
    }

    pub(crate) fn received(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.received += 1;
        if pending.received >= pending.sent {
            pending.since = None;
        }
    }

    #[cfg(test)]
    pub(super) fn counts_for_test(&self) -> (u64, u64) {
        let pending = self.pending.lock().unwrap();
        (pending.sent, pending.received)
    }

    #[cfg(test)]
    pub(super) fn summary_for_test(&self) -> String {
        self.summary(Instant::now())
    }

    pub(crate) fn bar_deferred(&self) {
        self.bar_deferrals.fetch_add(1, Ordering::Relaxed);
    }

    /// One geometry the owner was asked to adopt. A burst of these against the
    /// `reflow` timings says how much of a drag became whole-history work.
    pub(crate) fn resize_sent(&self, cols: usize) {
        self.resizes_sent.fetch_add(1, Ordering::Relaxed);
        self.resize_cols.store(cols as u64, Ordering::Relaxed);
    }

    /// A new geometry was applied before the program finished drawing the
    /// last one, so it is being asked for frames faster than it delivers them.
    pub(crate) fn redraw_overrun(&self) {
        self.redraw_overruns.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn output_bytes(&self, bytes: usize) {
        self.output_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(crate) fn ui_activity(&self) {
        self.last_ui_ms
            .store(self.elapsed_ms() + 1, Ordering::Relaxed);
    }

    pub(crate) fn begin_drain(&self) {
        self.ui_activity();
        self.drain_since_ms
            .store(self.elapsed_ms() + 1, Ordering::Relaxed);
    }

    pub(crate) fn end_drain(&self) {
        self.drain_since_ms.store(0, Ordering::Relaxed);
        self.ui_activity();
    }

    pub(crate) fn begin_dispatch(&self) {
        self.ui_activity();
        self.dispatch_since_ms
            .store(self.elapsed_ms() + 1, Ordering::Relaxed);
    }

    pub(crate) fn end_dispatch(&self) {
        self.dispatch_since_ms.store(0, Ordering::Relaxed);
        self.ui_activity();
    }

    pub(crate) fn input(&self) {
        self.ui_activity();
        self.last_input_ms
            .store(self.elapsed_ms() + 1, Ordering::Relaxed);
    }

    pub(crate) fn painted(&self, elapsed: Duration, history: usize, search_open: bool) {
        self.ui_activity();
        self.history.store(history as u64, Ordering::Relaxed);
        self.search_open
            .store(search_open as u64, Ordering::Relaxed);
        self.record(Metric::Paint, elapsed);
        let last = self.last_input_ms.swap(0, Ordering::Relaxed);
        if last != 0 {
            let age = self.elapsed_ms().saturating_sub(last - 1);
            self.record(Metric::InputPaint, Duration::from_millis(age));
        }
    }

    pub(crate) fn record(&self, metric: Metric, elapsed: Duration) {
        self.timings[metric as usize].record(elapsed);
    }

    pub(crate) fn begin_wait(&self, metric: Metric) -> Instant {
        let start = Instant::now();
        self.wait_since_ms
            .store(self.elapsed_ms() + 1, Ordering::Relaxed);
        self.wait_stage.store(metric as u64 + 1, Ordering::Relaxed);
        start
    }

    pub(crate) fn end_wait(&self, metric: Metric, start: Instant) {
        self.record(metric, start.elapsed());
        self.wait_stage.store(0, Ordering::Relaxed);
    }

    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    fn summary(&self, now: Instant) -> String {
        let ms = now.duration_since(self.start).as_millis() as u64;
        let (sent, received, pending_since) = {
            let pending = self.pending.lock().unwrap();
            (pending.sent, pending.received, pending.since)
        };
        let pending_count = sent.saturating_sub(received);
        let pending_age = pending_since
            .filter(|_| pending_count > 0)
            .map(|since| now.saturating_duration_since(since).as_millis().to_string())
            .unwrap_or_else(|| "-".to_string());
        let ui = self.last_ui_ms.load(Ordering::Relaxed);
        let drain_since = self.drain_since_ms.load(Ordering::Relaxed);
        let drain_ms = if drain_since == 0 {
            "-".to_string()
        } else {
            ms.saturating_sub(drain_since - 1).to_string()
        };
        let dispatch_since = self.dispatch_since_ms.load(Ordering::Relaxed);
        let dispatch_ms = if dispatch_since == 0 {
            "-".to_string()
        } else {
            ms.saturating_sub(dispatch_since - 1).to_string()
        };
        let wait_stage = self.wait_stage.load(Ordering::Relaxed);
        let wait_since = self.wait_since_ms.load(Ordering::Relaxed);
        let wait_active = if wait_stage == 0 || wait_since == 0 {
            "-".to_string()
        } else {
            format!(
                "{}:{}",
                LABELS[(wait_stage as usize - 1).min(METRICS - 1)],
                ms.saturating_sub(wait_since - 1)
            )
        };
        let mut line = format!(
            "instance={} pane={} output_bytes={} sent={} received={} pending~={} pending_age_upper_ms={} ui_idle_ms={} drain_active_ms={} dispatch_active_ms={} wait_active={} history={} search_open={}",
            self.instance,
            self.pane.load(Ordering::Relaxed),
            self.output_bytes.swap(0, Ordering::Relaxed),
            sent,
            received,
            pending_count,
            pending_age,
            ms.saturating_sub(ui.saturating_sub(1)),
            drain_ms,
            dispatch_ms,
            wait_active,
            self.history.load(Ordering::Relaxed),
            self.search_open.load(Ordering::Relaxed),
        );
        line.push_str(&format!(
            " bar_deferred={} resize_sent={} cols={} redraw_overrun={}",
            self.bar_deferrals.swap(0, Ordering::Relaxed),
            self.resizes_sent.swap(0, Ordering::Relaxed),
            self.resize_cols.load(Ordering::Relaxed),
            self.redraw_overruns.swap(0, Ordering::Relaxed),
        ));
        for (label, timing) in LABELS.iter().zip(&self.timings) {
            let TimingWindow {
                count,
                total_us,
                max_us,
            } = timing.take();
            if count == 0 {
                line.push_str(&format!(" {label}=-"));
            } else {
                line.push_str(&format!(
                    " {label}={count}/{:.2}/{:.2}ms",
                    total_us as f64 / count as f64 / 1000.,
                    max_us as f64 / 1000.
                ));
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_shows_backlog_idle_time_and_windowed_timings() {
        let trace = InteractionTrace::new();
        trace.pane.store(42, Ordering::Relaxed);
        trace.sent();
        trace.sent();
        trace.sent();
        trace.received();
        trace.history.store(10_000, Ordering::Relaxed);
        trace.record(Metric::WheelWait, Duration::from_millis(4));
        trace.record(Metric::WheelWait, Duration::from_millis(8));
        let first = trace.summary(trace.start + Duration::from_secs(2));
        assert!(
            first.contains(
                "pane=42 output_bytes=0 sent=3 received=1 pending~=2 pending_age_upper_ms="
            )
        );
        assert!(first.contains("ui_idle_ms=2000"));
        assert!(first.contains("wheel_wait=2/6.00/8.00ms"));
        assert!(first.contains("search_scan=-"));
        let next = trace.summary(trace.start + Duration::from_secs(3));
        assert!(next.contains("pending~=2 pending_age_upper_ms="));
        assert!(next.contains("ui_idle_ms=3000"));
        assert!(next.contains("wheel_wait=-"));
    }

    #[test]
    fn a_resize_burst_reports_its_demand_and_reflow_cost_per_window() {
        let trace = InteractionTrace::new();
        trace.resize_sent(119);
        trace.resize_sent(118);
        trace.record(Metric::ReflowWait, Duration::from_millis(3));
        trace.record(Metric::Reflow, Duration::from_millis(9));
        let burst = trace.summary(trace.start + Duration::from_secs(1));
        assert!(burst.contains("resize_sent=2 cols=118"), "{burst}");
        assert!(burst.contains("reflow_wait=1/3.00/3.00ms"), "{burst}");
        assert!(burst.contains(" reflow=1/9.00/9.00ms"), "{burst}");
        assert!(burst.contains("redraw_overrun=0"), "{burst}");
        let quiet = trace.summary(trace.start + Duration::from_secs(2));
        assert!(quiet.contains("resize_sent=0 cols=118"), "{quiet}");
        assert!(quiet.contains(" reflow=-"), "{quiet}");
    }

    #[test]
    fn dispatch_stall_is_visible_after_queue_has_been_drained() {
        let trace = InteractionTrace::new();
        trace.begin_dispatch();
        let stalled = trace.summary(trace.start + Duration::from_secs(2));
        assert!(stalled.contains("pending~=0"), "{stalled}");
        assert!(!stalled.contains("dispatch_active_ms=-"), "{stalled}");
        assert!(stalled.contains(" dispatch=-"), "{stalled}");
        trace.end_dispatch();
        let finished = trace.summary(trace.start + Duration::from_secs(3));
        assert!(finished.contains("dispatch_active_ms=-"), "{finished}");
    }

    #[test]
    fn concurrent_send_and_receive_clear_age_before_the_next_burst() {
        let trace = InteractionTrace::new();
        let (tx, rx) = smol::channel::unbounded();
        let sender = trace.clone();
        let worker = std::thread::spawn(move || {
            for _ in 0..5_000 {
                sender.sent();
                tx.try_send(()).unwrap();
                std::thread::yield_now();
            }
        });
        for _ in 0..5_000 {
            smol::block_on(rx.recv()).unwrap();
            trace.received();
        }
        worker.join().unwrap();
        assert!(trace.pending.lock().unwrap().since.is_none());
        let drained = trace.summary(trace.start + Duration::from_secs(2));
        assert!(
            drained.contains("sent=5000 received=5000 pending~=0 pending_age_upper_ms=-"),
            "{drained}"
        );
        std::thread::sleep(Duration::from_millis(3));
        let next_burst = Instant::now();
        trace.sent();
        assert!(trace.pending.lock().unwrap().since.unwrap() >= next_burst);
        trace.send_failed();
        let pending = trace.pending.lock().unwrap();
        assert!(pending.since.is_none());
        assert_eq!(pending.sent, pending.received);
    }

    #[test]
    fn pending_lock_wait_is_visible_before_it_finishes() {
        let trace = InteractionTrace::new();
        let start = trace.begin_wait(Metric::SelectWait);
        let waiting = trace.summary(trace.start + Duration::from_secs(2));
        assert!(waiting.contains("wait_active=select_wait:"), "{waiting}");
        assert!(waiting.contains("select_wait=-"), "{waiting}");
        trace.end_wait(Metric::SelectWait, start);
        let done = trace.summary(trace.start + Duration::from_secs(3));
        assert!(done.contains("wait_active=-"), "{done}");
        assert!(done.contains("select_wait=1/"), "{done}");
    }

    #[test]
    fn pending_backlog_ages_even_while_ui_paints_and_clears_after_drain() {
        let trace = InteractionTrace::new();
        trace.sent();
        trace.sent();
        trace.received();
        trace.ui_activity();
        let line = trace.summary(trace.start + Duration::from_secs(2));
        assert!(line.contains("pending~=1 pending_age_upper_ms="), "{line}");
        assert!(!line.contains("pending_age_upper_ms=-"), "{line}");
        trace.received();
        let drained = trace.summary(trace.start + Duration::from_secs(3));
        assert!(
            drained.contains("pending~=0 pending_age_upper_ms=-"),
            "{drained}"
        );
    }

    #[test]
    fn timing_windows_do_not_split_counts_from_durations() {
        let timing = Arc::new(Timing::default());
        let producer = timing.clone();
        let writer = std::thread::spawn(move || {
            for _ in 0..10_000 {
                producer.record(Duration::from_micros(4_000));
            }
        });
        let mut total = 0;
        while !writer.is_finished() {
            let window = timing.take();
            assert_eq!(window.total_us, window.count * 4_000);
            if window.count > 0 {
                assert_eq!(window.max_us, 4_000);
            }
            total += window.count;
        }
        writer.join().unwrap();
        let final_window = timing.take();
        assert_eq!(final_window.total_us, final_window.count * 4_000);
        assert_eq!(total + final_window.count, 10_000);
    }

    #[test]
    fn early_events_are_counted_before_the_view_has_a_daemon_pane_id() {
        let trace = InteractionTrace::new();
        trace.sent();
        trace.sent();
        assert!(
            trace
                .summary(trace.start + Duration::from_secs(1))
                .contains("pane=0 output_bytes=0 sent=2 received=0 pending~=2")
        );
        trace.pane.store(1, Ordering::Relaxed);
        trace.received();
        let line = trace.summary(trace.start + Duration::from_secs(2));
        assert!(
            line.contains("pane=1 output_bytes=0 sent=2 received=1 pending~=1"),
            "{line}"
        );
    }

    #[test]
    fn identical_daemon_pane_ids_still_have_distinct_instance_ids() {
        let first = InteractionTrace::new();
        let second = InteractionTrace::new();
        first.pane.store(1, Ordering::Relaxed);
        second.pane.store(1, Ordering::Relaxed);
        assert_ne!(first.instance, second.instance);
    }

    #[test]
    fn sampler_reports_active_drain_without_ui_and_exits_with_pane() {
        let trace = InteractionTrace::new();
        trace.begin_drain();
        trace.sent();
        let (tx, rx) = std::sync::mpsc::channel();
        InteractionTrace::spawn_sampler(
            Arc::downgrade(&trace),
            Duration::from_millis(30),
            move |line| {
                let _ = tx.send(line);
            },
        );
        let line = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("background sampler ran");
        assert!(line.contains("pending~=1"), "{line}");
        assert!(!line.contains("drain_active_ms=-"), "{line}");
        trace.stop();
        // A retired reader may still retain a reference; explicit stop must
        // end sampling without waiting for that reader to exit.
        let mut extra = 0;
        while rx.recv_timeout(Duration::from_millis(100)).is_ok() {
            extra += 1;
            assert!(extra < 2, "sampler continued after stop");
        }
        drop(trace);
        // Once the sole pane reference is gone the worker must not emit again.
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    }
}
