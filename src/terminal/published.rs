//! Demand-driven, immutable terminal publication. No UI operation takes the Term lock.
//!
//! Retain only the current snapshot (and snapshots used by an in-flight frame/copy).
//! Each generation owns at most history_size + screen_lines raw rows, rounded to
//! 64-row pages. Old versions share unchanged rows/pages; retaining arbitrary old
//! snapshots is deliberately not a history archive. Layout/GPU caches are separate.
//!
//! Ordinary refresh examines the screen and newly scrolled rows only; a
//! capture after a reflow walks the whole grid but shares every row whose
//! identity survived — which, with the two-phase width reflow
//! (see [`super::two_phase`]), is all of history: only the screen is
//! rewrapped at commit time, and convergence steps republish exactly the
//! rows they rewrote.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::selection::{Selection, SelectionRange};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{RenderableCursor, Term, TermMode};
use alacritty_terminal::vte::ansi::CursorShape;
use smol::channel::{Receiver, Sender, TrySendError};

use super::remote::EventProxy;

const PAGE_ROWS: usize = 64;
const MAX_JOBS: usize = 1024;
const SLICE_JOBS: usize = 32;
const SLICE_TIME: Duration = Duration::from_millis(2);

type Completion = Box<dyn FnOnce() + Send>;
type Action<T> = Box<dyn FnOnce(&mut Term<T>) -> Completion + Send>;
type DeferredAction<T> = Box<dyn FnMut(&mut Term<T>) -> Option<Completion> + Send>;

/// A queue refusal preserves the command so the caller can retry without losing input.
pub struct EnqueueError<J> {
    pub reason: EnqueueFailure,
    pub job: J,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueFailure {
    Full,
    Retired,
}

impl<J> std::fmt::Debug for EnqueueError<J> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnqueueError")
            .field("reason", &self.reason)
            .finish()
    }
}

pub struct JobResult<R> {
    pub generation: u64,
    pub sequence: u64,
    pub value: R,
}

pub struct PublishedRow {
    pub identity: u64,
    pub revision: u64,
    // Globally increasing publication stamps make the range maximum an exact
    // change certificate: replacing any row increases it above every old stamp.
    validation_stamp: u64,
    pub cells: Arc<Vec<Cell>>,
}

static NEXT_VALIDATION_STAMP: AtomicU64 = AtomicU64::new(1);

struct Page {
    rows: [Option<Arc<PublishedRow>>; PAGE_ROWS],
}

impl Page {
    fn validation_stamp(&self) -> u64 {
        self.rows
            .iter()
            .flatten()
            .map(|row| row.validation_stamp)
            .max()
            .unwrap_or(0)
    }
}

impl Default for Page {
    fn default() -> Self {
        Self {
            rows: std::array::from_fn(|_| None),
        }
    }
}

impl Clone for Page {
    fn clone(&self) -> Self {
        Self {
            rows: self.rows.clone(),
        }
    }
}

/// Persistent radix tree: a page update copies only a fixed 64-node path.
/// Looking up a historical line never walks preceding history or clones Cells.
#[derive(Clone, Default)]
pub(super) struct Pages(Option<Arc<Node>>);

enum Node {
    Branch {
        left: Pages,
        right: Pages,
        stamp: u64,
    },
    Leaf(Arc<Page>),
}

impl Pages {
    fn page(&self, key: u64) -> Option<&Arc<Page>> {
        let mut node = self.0.as_deref()?;
        for bit in (0..64).rev() {
            match node {
                Node::Branch { left, right, .. } => {
                    node = if (key >> bit) & 1 == 0 { left } else { right }
                        .0
                        .as_deref()?;
                }
                Node::Leaf(_) => return None,
            }
        }
        match node {
            Node::Leaf(page) => Some(page),
            _ => None,
        }
    }

    fn replace(&self, key: u64, page: Option<Arc<Page>>) -> Self {
        fn walk(tree: &Pages, key: u64, bit: i32, page: &Option<Arc<Page>>) -> Pages {
            if bit < 0 {
                return Pages(page.as_ref().map(|p| Arc::new(Node::Leaf(p.clone()))));
            }
            let (mut left, mut right) = match tree.0.as_deref() {
                Some(Node::Branch { left, right, .. }) => (left.clone(), right.clone()),
                _ => (Pages::default(), Pages::default()),
            };
            if (key >> bit) & 1 == 0 {
                left = walk(&left, key, bit - 1, page);
            } else {
                right = walk(&right, key, bit - 1, page);
            }
            if left.0.is_none() && right.0.is_none() {
                Pages::default()
            } else {
                let stamp = left.validation_stamp().max(right.validation_stamp());
                Pages(Some(Arc::new(Node::Branch { left, right, stamp })))
            }
        }
        walk(self, key, 63, &page)
    }

    fn validation_stamp(&self) -> u64 {
        match self.0.as_deref() {
            Some(Node::Branch { stamp, .. }) => *stamp,
            Some(Node::Leaf(page)) => page.validation_stamp(),
            None => 0,
        }
    }

    fn span_stamp(&self, first: u64, last: u64) -> u64 {
        fn visit(tree: &Pages, low: u64, high: u64, first: u64, last: u64) -> u64 {
            if tree.0.is_none() || high < first || low > last {
                return 0;
            }
            if first <= low && high <= last {
                return tree.validation_stamp();
            }
            match tree.0.as_deref() {
                Some(Node::Branch { left, right, .. }) => {
                    let mid = low + (high - low) / 2;
                    visit(left, low, mid, first, last).max(visit(right, mid + 1, high, first, last))
                }
                _ => tree.validation_stamp(),
            }
        }
        let first_page = first / PAGE_ROWS as u64;
        let last_page = last / PAGE_ROWS as u64;
        let mut stamp = 0;
        if let Some(page) = self.page(first_page) {
            let end = if first_page == last_page {
                last as usize % PAGE_ROWS
            } else {
                PAGE_ROWS - 1
            };
            stamp = page.rows[first as usize % PAGE_ROWS..=end]
                .iter()
                .flatten()
                .map(|r| r.validation_stamp)
                .max()
                .unwrap_or(0);
        }
        if first_page != last_page {
            if let Some(page) = self.page(last_page) {
                stamp = stamp.max(
                    page.rows[..=last as usize % PAGE_ROWS]
                        .iter()
                        .flatten()
                        .map(|r| r.validation_stamp)
                        .max()
                        .unwrap_or(0),
                );
            }
            if last_page > first_page + 1 {
                stamp = stamp.max(visit(self, 0, u64::MAX, first_page + 1, last_page - 1));
            }
        }
        stamp
    }

    fn row(&self, absolute: u64) -> Option<&Arc<PublishedRow>> {
        self.page(absolute / PAGE_ROWS as u64)?.rows[absolute as usize % PAGE_ROWS].as_ref()
    }
}

/// All metadata and raw rows originate from one acquisition of the authoritative grid.
/// `sequence` is the last completed UI command; `version` also advances on output refresh.
pub struct PublishedSnapshot {
    pub ready: bool,
    pub generation: u64,
    pub sequence: u64,
    pub version: u64,
    pub screen_identity: u64,
    pub topology_revision: u64,
    pub history_revision: u64,
    pub scrolled: u64,
    pub columns: usize,
    pub screen_lines: usize,
    pub history_size: usize,
    pub display_offset: usize,
    pub mode: TermMode,
    pub cursor: RenderableCursor,
    pub selection: Option<SelectionRange>,
    pub raw_selection: Option<Selection>,
    pub colors: Colors,
    pub tab_stops: Arc<Vec<bool>>,
    /// Publication diagnostics; normal refresh examines screen + newly scrolled rows.
    pub inspected_rows: usize,
    pub copied_rows: usize,
    pages: Pages,
    // Absolute screen row zero; rebased only when topology invalidates anchors.
    screen_start: u64,
    reclaim: Option<super::retirement::Permit>,
    #[cfg(test)]
    drop_observer: Option<std::sync::mpsc::Sender<std::thread::ThreadId>>,
}

impl Drop for PublishedSnapshot {
    fn drop(&mut self) {
        if let Some(permit) = self.reclaim.take() {
            super::retirement::defer(
                std::mem::take(&mut self.pages),
                permit,
                #[cfg(test)]
                self.drop_observer.take(),
            );
        }
    }
}

impl PublishedSnapshot {
    fn empty(generation: u64) -> Self {
        Self {
            ready: false,
            generation,
            sequence: 0,
            version: 0,
            screen_identity: 0,
            topology_revision: 0,
            history_revision: 0,
            scrolled: 0,
            columns: 0,
            screen_lines: 0,
            history_size: 0,
            display_offset: 0,
            mode: TermMode::empty(),
            cursor: RenderableCursor {
                point: Default::default(),
                shape: CursorShape::Hidden,
            },
            selection: None,
            raw_selection: None,
            colors: Colors::default(),
            tab_stops: Arc::new(Vec::new()),
            inspected_rows: 0,
            copied_rows: 0,
            pages: Pages::default(),
            screen_start: 0,
            reclaim: None,
            #[cfg(test)]
            drop_observer: None,
        }
    }

    /// Logical lines use the alacritty convention: history is negative, screen is >= 0.
    pub fn line(&self, line: i32) -> Option<&Arc<PublishedRow>> {
        if line < -(self.history_size as i32) || line >= self.screen_lines as i32 {
            return None;
        }
        let absolute = self.screen_start.checked_add_signed(i64::from(line))?;
        self.pages.row(absolute)
    }

    /// Exact content-version check for a row interval. At most two boundary
    /// pages and two radix paths are visited, regardless of its history span.
    pub fn span_stamp(&self, first: i32, last: i32) -> Option<u64> {
        if first > last || first < -(self.history_size as i32) || last >= self.screen_lines as i32 {
            return None;
        }
        let first = self.screen_start.checked_add_signed(i64::from(first))?;
        let last = self.screen_start.checked_add_signed(i64::from(last))?;
        Some(self.pages.span_stamp(first, last))
    }

    pub fn viewport_line(&self, row: usize, display_offset: usize) -> Option<&Arc<PublishedRow>> {
        self.line(
            i32::try_from(row).ok()? - i32::try_from(display_offset.min(self.history_size)).ok()?,
        )
    }
}

impl Dimensions for PublishedSnapshot {
    fn total_lines(&self) -> usize {
        self.history_size + self.screen_lines
    }
    fn screen_lines(&self) -> usize {
        self.screen_lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

struct Job<T> {
    sequence: u64,
    /// When the producer enqueued it. The worker turns this into queue-wait
    /// measurements — the number that says whether input waited behind a
    /// convergence step or a capture.
    enqueued_at: Instant,
    action: Action<T>,
}

enum Message<T> {
    Refresh,
    Job(Job<T>),
    Deferred(DeferredAction<T>),
}

struct Shared<T> {
    published: RwLock<Arc<PublishedSnapshot>>,
    tx: Sender<Message<T>>,
    refresh: AtomicBool,
    stream_frozen: AtomicBool,
    stream_epoch: AtomicU64,
    retired: AtomicBool,
    lock_wait: Mutex<()>,
    lock_wake: std::sync::Condvar,
    // Sequence numbers are assigned by the worker in receive order, not by racing producers.
    completed: AtomicU64,
    generation: u64,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// The thread owns Shared, not this handle; dropping the last UI handle retires it.
/// `wake` should capture a weak UI/event target, never this handle.
pub struct PublishedTerminal<T: EventListener + Send + 'static = EventProxy> {
    shared: Arc<Shared<T>>,
}

impl<T: EventListener + Send + 'static> PublishedTerminal<T> {
    pub fn new(
        term: Arc<FairMutex<Term<T>>>,
        generation: u64,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let (tx, rx) = smol::channel::bounded(MAX_JOBS);
        let shared = Arc::new(Shared {
            published: RwLock::new(Arc::new(PublishedSnapshot::empty(generation))),
            tx,
            refresh: AtomicBool::new(true),
            stream_frozen: AtomicBool::new(false),
            stream_epoch: AtomicU64::new(0),
            retired: AtomicBool::new(false),
            lock_wait: Mutex::new(()),
            lock_wake: std::sync::Condvar::new(),
            completed: AtomicU64::new(0),
            generation,
            wake: Box::new(wake),
        });
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name(format!("terminal-publish-{generation}"))
            .spawn(move || worker(term, worker_shared, rx))
            .expect("spawn terminal publication worker");
        Arc::new(Self { shared })
    }

    pub fn snapshot(&self) -> Arc<PublishedSnapshot> {
        self.shared
            .published
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(test)]
    pub(super) fn stream_frozen_for_test(&self) -> bool {
        self.shared.stream_frozen.load(Ordering::Acquire)
    }

    /// Whether the byte stream is frozen (a replay or a synchronized
    /// update is in flight). Convergence steps defer while this is set:
    /// they are invisible behind the frozen publication, and stepping
    /// against a replaying grid would interleave slices with row
    /// insertions at replay volume.
    pub fn stream_frozen(&self) -> bool {
        self.shared.stream_frozen.load(Ordering::Acquire)
    }

    pub(super) fn set_stream_frozen(&self, frozen: bool) {
        let before = self.shared.stream_frozen.swap(frozen, Ordering::AcqRel);
        if before != frozen {
            self.shared.stream_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if before && !frozen {
            self.request_refresh();
        }
    }

    pub fn request_refresh(&self) -> bool {
        if self.shared.retired.load(Ordering::Acquire) {
            return false;
        }
        if !self.shared.refresh.swap(true, Ordering::AcqRel) {
            // A full queue already guarantees the worker will wake and inspect refresh.
            let _ = self.shared.tx.try_send(Message::Refresh);
        }
        true
    }

    /// Accepted jobs run in receive order. Completion sequence is in the snapshot/result.
    /// Callers must handle Full; no input is silently discarded.
    pub fn enqueue<J>(&self, job: J) -> Result<(), EnqueueError<J>>
    where
        J: FnOnce(&mut Term<T>) + Send + 'static,
    {
        self.enqueue_action(job, |job| {
            Box::new(move |term| {
                job(term);
                Box::new(|| {})
            })
        })
    }

    pub fn enqueue_with_result<J, R>(
        &self,
        job: J,
    ) -> Result<Receiver<JobResult<R>>, EnqueueError<J>>
    where
        J: FnOnce(&mut Term<T>) -> R + Send + 'static,
        R: Send + 'static,
    {
        let (tx, rx) = smol::channel::bounded(1);
        let shared = Arc::downgrade(&self.shared);
        self.enqueue_action(job, move |job| {
            Box::new(move |term| {
                let value = job(term);
                Box::new(move || {
                    if let Some(shared) = shared.upgrade() {
                        if shared.retired.load(Ordering::Acquire) {
                            return;
                        }
                        let _ = tx.try_send(JobResult {
                            generation: shared.generation,
                            sequence: shared.completed.load(Ordering::Acquire),
                            value,
                        });
                    }
                })
            })
        })?;
        Ok(rx)
    }

    /// One connection-owned resize may wait for the reader's complete frame
    /// and transport capacity. It never blocks ordinary owner commands.
    pub(super) fn enqueue_resize<J>(
        &self,
        job: J,
    ) -> Result<Receiver<JobResult<()>>, EnqueueError<J>>
    where
        J: FnMut(&mut Term<T>) -> bool + Send + 'static,
    {
        if self.shared.retired.load(Ordering::Acquire) {
            return Err(EnqueueError {
                reason: EnqueueFailure::Retired,
                job,
            });
        }
        let (tx, rx) = smol::channel::bounded(1);
        let payload = Arc::new(Mutex::new(Some(job)));
        let worker_payload = payload.clone();
        let shared = Arc::downgrade(&self.shared);
        let action: DeferredAction<T> = Box::new(move |term| {
            let mut payload = worker_payload.lock().unwrap_or_else(|e| e.into_inner());
            if !(payload.as_mut().expect("accepted resize payload"))(term) {
                return None;
            }
            payload.take();
            let tx = tx.clone();
            let shared = shared.clone();
            Some(Box::new(move || {
                if let Some(shared) = shared.upgrade()
                    && !shared.retired.load(Ordering::Acquire)
                {
                    let _ = tx.try_send(JobResult {
                        generation: shared.generation,
                        sequence: shared.completed.load(Ordering::Acquire),
                        value: (),
                    });
                }
            }))
        });
        match self.shared.tx.try_send(Message::Deferred(action)) {
            Ok(()) => Ok(rx),
            Err(error) => Err(EnqueueError {
                reason: if matches!(error, TrySendError::Closed(_)) {
                    EnqueueFailure::Retired
                } else {
                    EnqueueFailure::Full
                },
                job: payload
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .unwrap(),
            }),
        }
    }

    fn enqueue_action<J: Send + 'static>(
        &self,
        job: J,
        wrap: impl FnOnce(J) -> Action<T> + Send + 'static,
    ) -> Result<(), EnqueueError<J>> {
        if self.shared.retired.load(Ordering::Acquire) {
            return Err(EnqueueError {
                reason: EnqueueFailure::Retired,
                job,
            });
        }
        // Keep a recoverable typed payload until the nonblocking send succeeds.
        // No command waits for its submitting thread while holding the Term lock.
        let payload = Arc::new(Mutex::new(Some(job)));
        let worker_payload = payload.clone();
        let action: Action<T> = Box::new(move |term| {
            let job = worker_payload
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("accepted publication job supplied");
            wrap(job)(term)
        });
        match self.shared.tx.try_send(Message::Job(Job {
            sequence: 0,
            enqueued_at: Instant::now(),
            action,
        })) {
            Ok(()) => Ok(()),
            Err(error) => Err(EnqueueError {
                reason: if matches!(error, TrySendError::Closed(_)) {
                    EnqueueFailure::Retired
                } else {
                    EnqueueFailure::Full
                },
                job: payload
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                    .expect("refused publication job remains owned by producer"),
            }),
        }
    }

    pub fn is_retired(&self) -> bool {
        self.shared.retired.load(Ordering::Acquire)
    }

    pub fn retire(&self) {
        // Publication's pointer lock is always short and never nests the Term lock.
        // Retiring under the same gate prevents a waiting worker publishing afterward.
        let _publication = self
            .shared
            .published
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let _wait = self
            .shared
            .lock_wait
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.retired.store(true, Ordering::Release);
        self.shared.tx.close();
        self.shared.lock_wake.notify_all();
    }
}

impl<T: EventListener + Send + 'static> Drop for PublishedTerminal<T> {
    fn drop(&mut self) {
        self.retire();
    }
}

struct WorkerExit<T>(Arc<Shared<T>>);

impl<T> Drop for WorkerExit<T> {
    fn drop(&mut self) {
        // Also close a panicked worker so demand cannot silently target a dead thread.
        self.0.retired.store(true, Ordering::Release);
        self.0.tx.close();
    }
}

fn with_authoritative<T, R>(
    term: &FairMutex<Term<T>>,
    shared: &Shared<T>,
    action: impl FnOnce(&mut Term<T>) -> R,
) -> Option<R> {
    let mut delay = Duration::from_millis(1);
    let mut reservation = None;
    loop {
        if shared.retired.load(Ordering::Acquire) {
            return None;
        }
        if reservation.is_none() {
            reservation = term.try_lease_for(Duration::from_millis(1));
        }
        if let Some(mut owner) = reservation.as_ref().and_then(|_| term.try_lock_unfair()) {
            if shared.retired.load(Ordering::Acquire) {
                return None;
            }
            return Some(action(&mut owner));
        }
        // Only actual queued work uses a bounded wait. Idle workers block on rx.
        // Retirement wakes this wait immediately, including snapshot acquisition.
        let wait = shared.lock_wait.lock().unwrap_or_else(|e| e.into_inner());
        if shared.retired.load(Ordering::Acquire) {
            return None;
        }
        let _ = shared
            .lock_wake
            .wait_timeout(wait, delay)
            .unwrap_or_else(|e| e.into_inner());
        delay = (delay * 2).min(Duration::from_millis(8));
    }
}

fn worker<T: EventListener + Send + 'static>(
    term: Arc<FairMutex<Term<T>>>,
    shared: Arc<Shared<T>>,
    rx: Receiver<Message<T>>,
) {
    let _exit = WorkerExit(shared.clone());
    let reclaim_pool = super::retirement::pool();
    let mut previous = Arc::new(PublishedSnapshot::empty(shared.generation));
    let mut sequence = 0;
    let mut pending = VecDeque::new();
    // The connection submits at most one resize until its acknowledgement.
    // Keep that single operation outside the ordinary command FIFO while it
    // waits; incoming demand and thaw transitions are its only retry signals.
    let mut deferred: Option<DeferredAction<T>> = None;
    loop {
        if shared.retired.load(Ordering::Acquire) {
            break;
        }
        if pending.is_empty() && !shared.refresh.load(Ordering::Acquire) {
            match rx.recv_blocking() {
                Ok(message) => pending.push_back(message),
                Err(_) => break,
            }
        }
        let started = Instant::now();
        let mut completions = Vec::new();
        let mut changed = shared.refresh.swap(false, Ordering::AcqRel);
        if let Some(action) = deferred.as_mut() {
            let Some(completion) = with_authoritative(&term, &shared, |owner| {
                // Reader transitions and this check share the Term lock.
                if shared.stream_frozen.load(Ordering::Acquire) {
                    None
                } else {
                    action(owner)
                }
            }) else {
                break;
            };
            if let Some(completion) = completion {
                deferred = None;
                sequence += 1;
                completions.push((sequence, completion));
                changed = true;
            }
        }
        for _ in 0..SLICE_JOBS {
            if shared.retired.load(Ordering::Acquire) {
                break;
            }
            let message = pending.pop_front().or_else(|| rx.try_recv().ok());
            let Some(message) = message else { break };
            match message {
                Message::Deferred(mut action) => {
                    assert!(deferred.is_none(), "one outstanding connection resize");
                    let Some(completion) = with_authoritative(&term, &shared, |owner| {
                        if shared.stream_frozen.load(Ordering::Acquire) {
                            None
                        } else {
                            action(owner)
                        }
                    }) else {
                        break;
                    };
                    if let Some(completion) = completion {
                        sequence += 1;
                        completions.push((sequence, completion));
                        changed = true;
                    } else {
                        deferred = Some(action);
                    }
                }
                Message::Job(mut job) => {
                    sequence += 1;
                    job.sequence = sequence;
                    let queued_for = job.enqueued_at.elapsed();
                    let run_started = Instant::now();
                    let Some(completion) =
                        with_authoritative(&term, &shared, |owner| (job.action)(owner))
                    else {
                        break;
                    };
                    #[cfg(feature = "performance-probe")]
                    super::perf_native::publication_job(
                        shared.generation,
                        job.sequence,
                        queued_for.as_micros() as u64,
                        run_started.elapsed().as_micros() as u64,
                    );
                    completions.push((job.sequence, completion));
                    std::thread::yield_now();
                    changed = true;
                    // Release the fair Term lock between commands, including extraction.
                }
                Message::Refresh => {}
            }
            if started.elapsed() >= SLICE_TIME {
                break;
            }
        }
        if shared.retired.load(Ordering::Acquire) {
            break;
        }
        if changed {
            // Reserve destruction capacity before the Term lock. The last UI
            // reference can then release a complete history in constant time.
            let Some(permit) = super::retirement::acquire(&reclaim_pool, &shared.retired) else {
                break;
            };
            let Some((next, frozen_at_capture, captured_epoch)) =
                with_authoritative(&term, &shared, |authoritative| {
                    let frozen = shared.stream_frozen.load(Ordering::Acquire);
                    let epoch = shared.stream_epoch.load(Ordering::Acquire);
                    (
                        Arc::new(capture_with_permit(
                            authoritative,
                            &previous,
                            shared.generation,
                            sequence,
                            permit,
                        )),
                        frozen,
                        epoch,
                    )
                })
            else {
                break;
            };
            if shared.retired.load(Ordering::Acquire) {
                break;
            }
            {
                let mut published = shared.published.write().unwrap_or_else(|e| e.into_inner());
                if shared.retired.load(Ordering::Acquire) {
                    break;
                }
                if !frozen_at_capture
                    && !shared.stream_frozen.load(Ordering::Acquire)
                    && shared.stream_epoch.load(Ordering::Acquire) == captured_epoch
                {
                    *published = next.clone();
                } else if !shared.stream_frozen.load(Ordering::Acquire) {
                    // A complete transition overtook this capture. Demand a
                    // fresh one; never publish the now-obsolete partial grid.
                    shared.refresh.store(true, Ordering::Release);
                }
            }
            previous = next;
            for (completed, completion) in completions {
                shared.completed.store(completed, Ordering::Release);
                completion();
            }
            if !shared.retired.load(Ordering::Acquire) {
                (shared.wake)();
            }
        }
        // No timer or idle retry: new output/commands signal demand directly.
    }
    shared.tx.close();
    while rx.try_recv().is_ok() {} // Cancel queued result senders and release closure captures.
}

#[cfg(test)]
fn capture<T: EventListener>(
    term: &Term<T>,
    old: &PublishedSnapshot,
    generation: u64,
    sequence: u64,
) -> PublishedSnapshot {
    let pool = old
        .reclaim
        .as_ref()
        .map(|permit| permit.pool())
        .unwrap_or_else(super::retirement::pool);
    let permit =
        super::retirement::acquire(&pool, &AtomicBool::new(false)).expect("test snapshot budget");
    capture_with_permit(term, old, generation, sequence, permit)
}

fn capture_with_permit<T: EventListener>(
    term: &Term<T>,
    old: &PublishedSnapshot,
    generation: u64,
    sequence: u64,
    permit: super::retirement::Permit,
) -> PublishedSnapshot {
    let capture_started = Instant::now();
    let grid = term.grid();
    let identity = grid.identity();
    let topology_revision = grid.topology_epoch();
    let history_revision = grid.dirty_history_revision();
    let scrolled = grid.history_scroll_count();
    let history_size = grid.history_size();
    let screen_lines = grid.screen_lines();
    let columns = grid.columns();
    let incremental = old.ready
        && old.screen_identity == identity
        && old.topology_revision == topology_revision
        && old.columns == columns
        && old.screen_lines == screen_lines
        && scrolled >= old.scrolled;
    let delta = if incremental {
        scrolled - old.scrolled
    } else {
        0
    };
    let screen_start = if incremental {
        old.screen_start
            .checked_add(delta)
            .expect("publication row ordinal exhausted")
    } else {
        history_size as u64
    };
    let mut pages = if incremental {
        old.pages.clone()
    } else {
        Pages::default()
    };
    let first = screen_start - history_size as u64;
    let end = screen_start + screen_lines as u64;
    if incremental {
        let old_first = old.screen_start - old.history_size as u64;
        let old_end = old.screen_start + old.screen_lines as u64;
        let eviction_end = (first / PAGE_ROWS as u64).min(old_end.div_ceil(PAGE_ROWS as u64));
        for page in old_first / PAGE_ROWS as u64..eviction_end {
            pages = pages.replace(page, None);
        }
    }
    // Screen mutations and newly scrolled rows are the only ordinary candidates.
    // Partial-region movement, reflow, reset and history truncation change topology.
    // Uncommon explicit historical mutation scans revisions but still shares unchanged
    // row payloads. Ordinary output never inspects untouched historical revisions.
    let candidate_first = if incremental && old.history_revision == history_revision {
        old.screen_start.max(first)
    } else {
        first
    };
    let inspected_rows = (end - candidate_first) as usize;
    let mut copied_rows = 0;
    let mut current_page = None;
    let mut edited_page = Page::default();
    let mut page_changed = false;
    for absolute in candidate_first..end {
        let key = absolute / PAGE_ROWS as u64;
        if current_page != Some(key) {
            if let Some(previous_key) = current_page {
                if page_changed {
                    pages = pages.replace(previous_key, Some(Arc::new(edited_page)));
                }
            }
            edited_page = pages.page(key).map(|p| (**p).clone()).unwrap_or_default();
            page_changed = false;
            current_page = Some(key);
        }
        let line = i32::try_from(absolute as i128 - screen_start as i128)
            .expect("terminal history exceeds supported logical coordinates");
        let row = &grid[Line(line)];
        let identity = row.identity();
        let revision = row.revision();
        let slot = &mut edited_page.rows[absolute as usize % PAGE_ROWS];
        if slot
            .as_ref()
            .is_some_and(|old| old.identity == identity && old.revision == revision)
        {
            continue;
        }
        copied_rows += 1;
        *slot = Some(Arc::new(PublishedRow {
            identity,
            revision,
            validation_stamp: NEXT_VALIDATION_STAMP
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |stamp| {
                    stamp.checked_add(1)
                })
                .expect("publication validation stamp exhausted"),
            cells: row.shared_cells(),
        }));
        page_changed = true;
    }
    if let Some(key) = current_page {
        if page_changed {
            pages = pages.replace(key, Some(Arc::new(edited_page)));
        }
    }
    // Drop unreachable cells in partially evicted pages as well; a snapshot owns
    // no more than its live raw rows, rather than one extra page of old payload.
    if first % PAGE_ROWS as u64 != 0 {
        let key = first / PAGE_ROWS as u64;
        if let Some(page) = pages.page(key) {
            let cut = first as usize % PAGE_ROWS;
            if page.rows[..cut].iter().any(Option::is_some) {
                let mut page = (**page).clone();
                page.rows[..cut].fill(None);
                pages = pages.replace(key, Some(Arc::new(page)));
            }
        }
    }
    let content = term.renderable_content();
    #[cfg(feature = "performance-probe")]
    super::perf_native::publication_capture(
        generation,
        sequence,
        columns,
        history_size,
        incremental,
        inspected_rows,
        copied_rows,
        capture_started.elapsed().as_micros() as u64,
    );
    PublishedSnapshot {
        ready: true,
        generation,
        sequence,
        version: old.version + 1,
        screen_identity: identity,
        topology_revision,
        history_revision,
        scrolled,
        columns,
        screen_lines,
        history_size,
        display_offset: content.display_offset,
        mode: content.mode,
        cursor: content.cursor,
        selection: content.selection,
        raw_selection: term.selection.clone(),
        colors: *content.colors,
        tab_stops: if old.tab_stops.as_slice() == term.tab_stops() {
            old.tab_stops.clone()
        } else {
            Arc::new(term.tab_stops().to_vec())
        },
        inspected_rows,
        copied_rows,
        pages,
        screen_start,
        reclaim: Some(permit),
        #[cfg(test)]
        drop_observer: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::Event;
    use alacritty_terminal::grid::Scroll;
    use alacritty_terminal::index::{Column, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Handler, Processor};

    struct Listener;
    impl EventListener for Listener {
        fn send_event(&self, _: Event) {}
    }

    #[derive(Clone, Copy)]
    struct Size {
        cols: usize,
        rows: usize,
    }
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.rows
        }
        fn screen_lines(&self) -> usize {
            self.rows
        }
        fn columns(&self) -> usize {
            self.cols
        }
    }

    fn term(history: usize) -> Term<Listener> {
        Term::new(
            Config {
                scrolling_history: history,
                ..Config::default()
            },
            &Size { cols: 20, rows: 4 },
            Listener,
        )
    }

    fn feed(term: &mut Term<Listener>, text: &[u8]) {
        let mut processor: Processor = Processor::new();
        processor.advance(term, text);
    }

    fn assert_same(snapshot: &PublishedSnapshot, term: &Term<Listener>) {
        assert_eq!(snapshot.history_size, term.grid().history_size());
        for line in -(snapshot.history_size as i32)..snapshot.screen_lines as i32 {
            let row = snapshot.line(line).unwrap();
            let authoritative: Vec<_> = (&term.grid()[Line(line)]).into_iter().cloned().collect();
            assert_eq!(&*row.cells, authoritative.as_slice(), "logical line {line}");
        }
    }

    fn wait_snapshot(
        publisher: &PublishedTerminal<Listener>,
        predicate: impl Fn(&PublishedSnapshot) -> bool,
    ) -> Arc<PublishedSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snapshot = publisher.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "publication did not converge");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// PROBE: the publication at tiny widths — the drag path. Phase one at
    /// width `cols`, the capture right after it, and the capture after
    /// convergence; the frame the renderer would project (first `cols` cells
    /// of every visible row) must hold content at every width down to the
    /// 1-column floor. History sits at its cap on purpose — a variant with
    /// headroom lives in
    /// [`a_convergence_step_that_grows_history_stays_publishable`], which is
    /// the one that catches the incremental-capture underflow this probe's
    /// saturated scrollback silently masks.
    #[test]
    fn probe_publication_frames_stay_nonempty_down_to_one_column() {
        fn visible_frame(
            snapshot: &PublishedSnapshot,
            cols: usize,
            rows: usize,
        ) -> Vec<Vec<char>> {
            let mut frame = Vec::new();
            for row in 0..rows {
                let mut cells = Vec::new();
                for col in 0..cols {
                    let cell = snapshot
                        .line(row as i32 - snapshot.display_offset as i32)
                        .and_then(|line| line.cells.get(col));
                    cells.push(cell.map(|cell| cell.c).unwrap_or(' '));
                }
                frame.push(cells);
            }
            frame
        }

        fn assert_nonempty(frame: &[Vec<char>], width: usize, stage: &str) {
            assert!(
                frame.iter().any(|row| row.iter().any(|&c| c != ' ')),
                "width {width} ({stage}): the published frame is blank ({frame:?})"
            );
        }

        let mut terminal = term(2000);
        feed(&mut terminal, &b"historical row\r\n".repeat(2020));
        let mut publication = capture(&terminal, &PublishedSnapshot::empty(3), 3, 0);
        for width in (1..=19).rev() {
            terminal.resize_screen(super::super::size::TermSize::new(width, 4));
            publication = capture(&terminal, &publication, 3, 1);
            assert_nonempty(
                &visible_frame(&publication, width, 4),
                width,
                "after phase one",
            );
            while !terminal.rewrap_history_step(4096) {}
            publication = capture(&terminal, &publication, 3, 2);
            assert_nonempty(
                &visible_frame(&publication, width, 4),
                width,
                "after convergence",
            );
        }
    }

    /// A convergence step that GROWS history (a narrowing re-split divides
    /// rows) must stay publishable. The incremental capture derives the oldest
    /// published ordinal as `screen_start - history_size`, an arithmetic that
    /// assumes history only changes by scroll-append (tracked by the scroll
    /// count) under one topology epoch. A re-split that changes the row count
    /// without a topology change made that subtraction underflow and killed
    /// the publication worker thread — the pane then froze on its last frame
    /// and never converged. This test keeps history headroom below the cap,
    /// which is exactly what the cap-saturated probe above cannot see.
    #[test]
    fn a_convergence_step_that_grows_history_stays_publishable() {
        let mut terminal = term(5000);
        feed(&mut terminal, &b"row of output\r\n".repeat(200));
        let mut publication = capture(&terminal, &PublishedSnapshot::empty(3), 3, 0);
        // Phase one at a much narrower width: the screen reflows and overflows
        // into history, which keeps the old width for now.
        terminal.resize_screen(super::super::size::TermSize::new(5, 4));
        publication = capture(&terminal, &publication, 3, 1);
        // ONE partial convergence step: the newest group re-splits, history
        // grows, nothing else moved. The next capture used to panic here.
        terminal.rewrap_history_step(16);
        publication = capture(&terminal, &publication, 3, 2);
        assert_same(&publication, &terminal);
        // And the whole convergence, step by step, every capture in between.
        while !terminal.rewrap_history_step(4096) {
            publication = capture(&terminal, &publication, 3, 2);
        }
        publication = capture(&terminal, &publication, 3, 2);
        assert_same(&publication, &terminal);
    }

    #[test]
    fn rv28_many_current_panes_do_not_exhaust_another_panes_update_capacity() {
        let mut publishers = Vec::new();
        let mut held_frames = Vec::new();
        // More than the old process-wide 128 live permits. Every current frame
        // remains held, just as inactive tabs and their views retain them.
        for generation in 0..130 {
            let terminal = Arc::new(FairMutex::new(term(10)));
            let publisher = PublishedTerminal::new(terminal, generation, || {});
            publisher.request_refresh();
            held_frames.push(wait_snapshot(&publisher, |snapshot| snapshot.ready));
            publishers.push(publisher);
        }
        for publisher in &publishers {
            let completion = publisher
                .enqueue_with_result(|term| {
                    feed(term, b"responsive");
                    true
                })
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Ok(result) = completion.try_recv() {
                    assert!(result.value);
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "current frames stranded a command acknowledgement"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let fresh = wait_snapshot(publisher, |snapshot| snapshot.sequence >= 1);
            assert_eq!(fresh.line(0).unwrap().cells[0].c, 'r');
        }
        drop(held_frames);
        for publisher in publishers {
            publisher.retire();
        }
    }

    #[test]
    fn span_versions_detect_middle_edits_without_invalidating_unrelated_rows() {
        let mut terminal = term(100_000);
        feed(&mut terminal, &b"immutable history\r\n".repeat(100_020));
        let original = capture(&terminal, &PublishedSnapshot::empty(1), 1, 0);
        let span = (-99_999, -100);
        let stamp = original.span_stamp(span.0, span.1).unwrap();
        let untouched = original.span_stamp(-99_990, -99_985).unwrap();
        terminal.grid_mut()[Line(-50_000)][Column(1)].c = 'X';
        let changed = capture(&terminal, &original, 1, 1);
        assert_ne!(changed.span_stamp(span.0, span.1), Some(stamp));
        assert_eq!(changed.span_stamp(-99_990, -99_985), Some(untouched));
        for line in [span.0, span.1] {
            assert!(
                Arc::ptr_eq(original.line(line).unwrap(), changed.line(line).unwrap()),
                "unchanged endpoints do not validate the middle"
            );
        }
        terminal.grid_mut()[Line(-50_000)][Column(1)].c = 'm';
        let restored = capture(&terminal, &changed, 1, 2);
        assert_ne!(
            restored.span_stamp(span.0, span.1),
            Some(stamp),
            "returning to the same text cannot revive an old result"
        );
        feed(&mut terminal, b"more output\r\n");
        let scrolled = capture(&terminal, &restored, 1, 3);
        let drift = (scrolled.scrolled - restored.scrolled) as i32;
        assert_eq!(
            scrolled.span_stamp(-99_990 - drift, -99_985 - drift),
            Some(untouched)
        );
        assert_eq!(
            scrolled.span_stamp(-100_001, 0),
            None,
            "evicted spans are invalid"
        );
    }

    #[test]
    fn waiting_publisher_reserves_the_next_parser_handoff_and_can_retire() {
        let terminal = Arc::new(FairMutex::new(term(1000)));
        let published = PublishedTerminal::new(terminal.clone(), 41, || {});
        let held = terminal.lock();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        assert!(
            published
                .enqueue(move |term| {
                    feed(term, b"confirmed");
                    done_tx.send(()).unwrap();
                })
                .is_ok()
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        // A failed timed reservation from this thread proves the worker
        // actually joined the handoff, rather than winning a polling race.
        loop {
            let reservation = terminal.try_lease_for(Duration::from_millis(1));
            if reservation.is_none() {
                break;
            }
            drop(reservation);
            assert!(
                Instant::now() < deadline,
                "worker did not reserve a busy owner's next handoff"
            );
            std::thread::yield_now();
        }
        let (parser_tx, parser_rx) = std::sync::mpsc::channel();
        let parser_term = terminal.clone();
        let parser = std::thread::spawn(move || {
            drop(parser_term.lock());
            parser_tx.send(()).unwrap();
        });
        drop(held);
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("publisher must run before a parser reacquisition");
        parser_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        parser.join().unwrap();
        let held = terminal.lock();
        published.request_refresh();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let reservation = terminal.try_lease_for(Duration::from_millis(1));
            if reservation.is_none() {
                break;
            }
            drop(reservation);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        published.retire();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if terminal.try_lease_for(Duration::from_millis(1)).is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "retiring a busy worker must release its fairness reservation"
            );
        }
        drop(held);
    }

    #[test]
    fn final_frame_reference_reclaims_a_full_history_on_a_background_thread() {
        let mut snapshot = std::thread::spawn(|| {
            let mut terminal = term(100_000);
            feed(&mut terminal, &b"immutable history\r\n".repeat(100_020));
            let snapshot = capture(&terminal, &PublishedSnapshot::empty(1), 1, 0);
            assert_eq!(snapshot.history_size, 100_000);
            snapshot
            // The emulator itself is released on this producer thread. Only
            // the immutable published history remains when the frame drops it.
        })
        .join()
        .unwrap();
        let tree = Arc::downgrade(snapshot.pages.0.as_ref().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        snapshot.drop_observer = Some(tx);
        let frame_thread = std::thread::current().id();
        drop(snapshot);
        let reclaim_thread = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_ne!(reclaim_thread, frame_thread);
        assert!(
            tree.upgrade().is_none(),
            "all obsolete history nodes were released"
        );
    }

    #[test]
    fn tab_stops_share_unchanged_versions_and_pin_mutated_versions() {
        let mut terminal = term(0);
        let empty = PublishedSnapshot::empty(1);
        assert!(empty.tab_stops.is_empty());
        feed(&mut terminal, b"\x1b[3g\x1b[5G\x1bH");
        let first = capture(&terminal, &empty, 1, 0);
        assert!(first.tab_stops[4]);
        assert_eq!(first.tab_stops.as_slice(), terminal.tab_stops());
        let second = capture(&terminal, &first, 1, 1);
        assert!(Arc::ptr_eq(&first.tab_stops, &second.tab_stops));
        feed(&mut terminal, b"\x1b[3g");
        let third = capture(&terminal, &second, 1, 2);
        assert!(!third.tab_stops[4]);
        assert!(first.tab_stops[4]);
        assert!(!Arc::ptr_eq(&first.tab_stops, &third.tab_stops));
    }

    #[test]
    fn publication_shares_authoritative_cells_but_cannot_observe_later_mutation() {
        let mut terminal = term(1000);
        feed(&mut terminal, b"original cells");
        let snapshot = capture(&terminal, &PublishedSnapshot::empty(1), 1, 0);
        let row = snapshot.line(0).unwrap();
        assert!(Arc::ptr_eq(
            &row.cells,
            &terminal.grid()[Line(0)].shared_cells()
        ));
        feed(&mut terminal, b"\rchanged");
        assert_eq!(row.cells[0].c, 'o');
        assert_eq!(terminal.grid()[Line(0)][Column(0)].c, 'c');
        assert!(!Arc::ptr_eq(
            &row.cells,
            &terminal.grid()[Line(0)].shared_cells()
        ));
    }

    #[test]
    fn history_and_pages_share_without_cloning_on_selection_and_scroll() {
        let mut terminal = term(1000);
        for _ in 0..180 {
            feed(&mut terminal, b"historical row\r\n");
        }
        let first = capture(&terminal, &PublishedSnapshot::empty(1), 1, 0);
        let historical = first.line(-150).unwrap().clone();
        let page_key = (first.screen_start - 150) / PAGE_ROWS as u64;
        let page = first.pages.page(page_key).unwrap().clone();
        terminal.grid_mut().scroll_display(Scroll::Top);
        terminal.selection = Some(Selection::new(
            SelectionType::Simple,
            Point::new(Line(-150), Column(2)),
            Side::Left,
        ));
        terminal
            .selection
            .as_mut()
            .unwrap()
            .update(Point::new(Line(-149), Column(4)), Side::Right);
        let second = capture(&terminal, &first, 1, 1);
        assert!(Arc::ptr_eq(&historical, second.line(-150).unwrap()));
        assert!(Arc::ptr_eq(&page, second.pages.page(page_key).unwrap()));
        assert!(second.selection.is_some());
        assert_eq!(second.inspected_rows, second.screen_lines);
        assert_eq!(second.copied_rows, 0);
        assert_eq!(second.display_offset, second.history_size);
        assert_same(&second, &terminal);
        feed(&mut terminal, b"next\r\n");
        let third = capture(&terminal, &second, 1, 2);
        assert!(Arc::ptr_eq(&historical, third.line(-151).unwrap()));
        assert!(Arc::ptr_eq(&page, third.pages.page(page_key).unwrap()));
        assert_eq!(third.inspected_rows, third.screen_lines + 1);
        assert!(third.copied_rows <= third.screen_lines + 1);
        assert_same(&third, &terminal);
    }

    #[test]
    fn history_eviction_large_delta_and_reflow_do_not_return_wrong_rows() {
        let mut terminal = term(80);
        for i in 0..100 {
            feed(
                &mut terminal,
                format!("{i}: abcdefghijklmnop\r\n").as_bytes(),
            );
        }
        let first = capture(&terminal, &PublishedSnapshot::empty(2), 2, 0);
        assert_same(&first, &terminal);
        for i in 100..1100 {
            feed(
                &mut terminal,
                format!("{i}: abcdefghijklmnop\r\n").as_bytes(),
            );
        }
        let second = capture(&terminal, &first, 2, 1);
        assert_same(&second, &terminal);
        assert!(second.line(-81).is_none());
        assert!(
            second
                .pages
                .row(first.screen_start - first.history_size as u64)
                .is_none()
        );
        assert!(
            first.line(-80).is_some(),
            "in-flight old snapshot remains immutable"
        );
        terminal.resize(Size { cols: 11, rows: 6 });
        let third = capture(&terminal, &second, 2, 2);
        assert_eq!(third.columns, 11);
        assert_same(&third, &terminal);
        terminal.reset_state();
        let fourth = capture(&terminal, &third, 2, 3);
        assert_same(&fourth, &terminal);
    }

    #[test]
    fn historical_mutation_and_alt_screen_invalidate_content() {
        let mut terminal = term(80);
        for _ in 0..10 {
            feed(&mut terminal, b"history\r\n");
        }
        let first = capture(&terminal, &PublishedSnapshot::empty(3), 3, 0);
        terminal.grid_mut()[Line(-2)][Column(0)].c = 'Z';
        let second = capture(&terminal, &first, 3, 1);
        assert_eq!(second.line(-2).unwrap().cells[0].c, 'Z');
        assert_same(&second, &terminal);
        feed(&mut terminal, b"\x1b[?1049hALT");
        let third = capture(&terminal, &second, 3, 2);
        assert_ne!(third.screen_identity, second.screen_identity);
        assert_same(&third, &terminal);
        feed(&mut terminal, b"\x1b[?1049l");
        let fourth = capture(&terminal, &third, 3, 3);
        assert_same(&fourth, &terminal);
    }

    #[test]
    fn idle_is_demand_only_and_refresh_coalesces_while_term_is_held() {
        let term = Arc::new(FairMutex::new(term(80)));
        let wakes = Arc::new(AtomicU64::new(0));
        let worker_wakes = wakes.clone();
        let publisher = PublishedTerminal::new(term.clone(), 4, move || {
            worker_wakes.fetch_add(1, Ordering::Release);
        });
        let initial = wait_snapshot(&publisher, |s| s.ready);
        let held = term.lock();
        for _ in 0..10_000 {
            assert!(publisher.request_refresh());
        }
        let start = Instant::now();
        let published = publisher.snapshot();
        assert!(Arc::ptr_eq(&initial, &published));
        assert!(start.elapsed() < Duration::from_millis(20));
        drop(held);
        let updated = wait_snapshot(&publisher, |s| s.version > initial.version);
        std::thread::sleep(Duration::from_millis(30));
        let stable = publisher.snapshot().version;
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            publisher.snapshot().version,
            stable,
            "idle worker must not poll"
        );
        assert!(
            stable <= updated.version + 1,
            "refresh burst stays coalesced"
        );
        publisher.retire();
    }

    #[test]
    fn jobs_publish_in_order_and_retirement_cancels_queued_results_without_join() {
        let term = Arc::new(FairMutex::new(term(80)));
        let publisher = PublishedTerminal::new(term.clone(), 5, || {});
        wait_snapshot(&publisher, |s| s.ready);
        let a = publisher
            .enqueue_with_result(|term| {
                feed(term, b"A");
                'A'
            })
            .unwrap();
        let b = publisher
            .enqueue_with_result(|term| {
                feed(term, b"B");
                'B'
            })
            .unwrap();
        let a = a.recv_blocking().unwrap();
        let b = b.recv_blocking().unwrap();
        assert_eq!((a.value, b.value), ('A', 'B'));
        assert_eq!((a.sequence, b.sequence), (1, 2));
        let snapshot = publisher.snapshot();
        assert_eq!(snapshot.line(0).unwrap().cells[0].c, 'A');
        assert_eq!(snapshot.line(0).unwrap().cells[1].c, 'B');
        let held = term.lock();
        let canceled = publisher
            .enqueue_with_result(|term| feed(term, b"late"))
            .unwrap();
        let start = Instant::now();
        publisher.retire();
        assert!(start.elapsed() < Duration::from_millis(20));
        assert_eq!(
            publisher.enqueue(|_| {}).unwrap_err().reason,
            EnqueueFailure::Retired
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while !canceled.is_closed() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            canceled.is_closed(),
            "retirement must cancel while the old Term stays locked"
        );
        drop(held);
        assert!(canceled.recv_blocking().is_err());
        assert_eq!(publisher.snapshot().sequence, 2);
    }

    #[test]
    fn hundred_thousand_history_rows_do_not_expand_ordinary_publication_work() {
        let mut terminal = Term::new(
            Config {
                scrolling_history: 100_000,
                ..Config::default()
            },
            &Size { cols: 2, rows: 2 },
            Listener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut terminal, &b"x\r\n".repeat(100_002));
        let first = capture(&terminal, &PublishedSnapshot::empty(7), 7, 0);
        assert_eq!(first.history_size, 100_000);
        let oldest = first.line(-100_000).unwrap().clone();
        let second = capture(&terminal, &first, 7, 1);
        assert_eq!(second.inspected_rows, 2);
        assert_eq!(second.copied_rows, 0);
        assert!(Arc::ptr_eq(&oldest, second.line(-100_000).unwrap()));
        terminal.grid_mut()[Line(0)][Column(0)].c = 'Q';
        let third = capture(&terminal, &second, 7, 2);
        assert_eq!(third.inspected_rows, 2);
        assert_eq!(third.copied_rows, 1);
        assert!(Arc::ptr_eq(&oldest, third.line(-100_000).unwrap()));
    }

    #[test]
    fn a_convergence_step_republishes_its_rewrites_without_deep_copying_history() {
        // Narrow reflows only the screen; history rows keep the old width
        // until convergence. The capture after phase one still rebuilds the
        // page shell (topology changed), but every history row's cell
        // payload is shared untouched — the whole point of the two-phase
        // reflow: no cell is copied for history at commit time.
        let mut terminal = term(2000);
        feed(&mut terminal, &b"historical row\r\n".repeat(2020));
        let before = capture(&terminal, &PublishedSnapshot::empty(9), 9, 0);
        terminal.resize_screen(super::super::size::TermSize::new(10, 4));
        let phase_one = capture(&terminal, &before, 9, 1);
        // The screen reflow overflowed rows into history, shifting line
        // numbers; find the old row's payload by identity. Sharing it is
        // the whole point of the two-phase reflow: no history cell is
        // copied at commit time.
        let shared = before.line(-100).unwrap().cells.clone();
        assert!(
            (-(phase_one.history_size as i32)..phase_one.screen_lines as i32).any(|line| {
                phase_one
                    .line(line)
                    .is_some_and(|row| Arc::ptr_eq(&row.cells, &shared))
            }),
            "history payloads survive phase one unrewritten"
        );
        // Convergence rewrites history in place. A step that CHANGES the row
        // count moves topology — it must, or the capture's ordinal arithmetic
        // (`screen_start - history_size`) silently assumes a history that only
        // grows by scroll-append and underflows, killing the publication
        // worker (the frozen narrow pane). The record is then re-derived for
        // every row, but the payload sharing is what carries the cost
        // contract: untouched rows keep their cell `Arc`, so a step never
        // deep-copies history it did not rewrite.
        let partial = terminal.rewrap_history_step(100);
        assert!(!partial, "a partial step leaves convergence work pending");
        let converged = capture(&terminal, &phase_one, 9, 2);
        assert!(
            converged.copied_rows > 0,
            "rewritten rows republish"
        );
        // Rows the step never reached — well above its frontier and outside
        // the cap eviction the growth caused — keep their cell payloads.
        let untouched = phase_one.line(-1500).unwrap();
        assert!(
            (-(converged.history_size as i32)..converged.screen_lines as i32).any(|line| {
                converged
                    .line(line)
                    .is_some_and(|row| Arc::ptr_eq(&row.cells, &untouched.cells))
            }),
            "history the step did not rewrite keeps its cell payload"
        );
        assert_same(&converged, &terminal);
        while !terminal.rewrap_history_step(4096) {}
        let settled = capture(&terminal, &converged, 9, 3);
        assert_same(&settled, &terminal);
    }

    #[test]
    fn full_queue_returns_original_command_for_retry() {
        let term = Arc::new(FairMutex::new(term(80)));
        let publisher = PublishedTerminal::new(term.clone(), 6, || {});
        wait_snapshot(&publisher, |s| s.ready);
        let held = term.lock();
        let first = publisher.enqueue(|_| {});
        assert!(first.is_ok());
        let mut refused = None;
        for _ in 0..MAX_JOBS + 2 {
            match publisher.enqueue(|term| feed(term, b"Q")) {
                Ok(()) => {}
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            }
        }
        let refused = refused.expect("bounded queue refuses excess commands");
        assert_eq!(refused.reason, EnqueueFailure::Full);
        publisher.retire();
        drop(held);
        let mut destination = self::term(0);
        (refused.job)(&mut destination);
        assert_eq!(destination.grid()[Line(0)][Column(0)].c, 'Q');
    }
}
