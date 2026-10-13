//! Process-wide clipboard allocation ownership, including background disposal.
//!
//! Reserve the sum of simultaneously live UTF-8 capacity, native UTF-16
//! allocation and extraction scratch *before* allocating. Move the exclusive
//! lease with those allocations, and drop it only after their actual disposal
//! (including on a background thread). Shrink only after freeing the covered
//! allocation; grow successfully before allocating more. This pool accounts for
//! caller-supplied bytes; it does not inspect or truncate clipboard contents.
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

pub(super) const CAPACITY: usize = 1024 * 1024 * 1024;
const MAX_WAITERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    TooLarge { cost: usize, capacity: usize },
    Overflow,
    TooManyWaiters,
    Cancelled,
}

/// Sum allocation capacities, rather than text lengths, with checked arithmetic.
pub(super) fn allocation_cost(utf8: usize, native: usize, scratch: usize) -> Result<usize, Error> {
    utf8.checked_add(native)
        .and_then(|n| n.checked_add(scratch))
        .ok_or(Error::Overflow)
}

/// Bytes for UTF-16 code units plus the native trailing NUL.
pub(super) fn utf16_cost(units: usize) -> Result<usize, Error> {
    units
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(Error::Overflow)
}

#[derive(Clone)]
pub(super) struct Budget(Arc<Inner>);

struct Inner {
    capacity: usize,
    state: Mutex<State>,
}

struct State {
    used: usize,
    waiters: [Option<Waiter>; MAX_WAITERS],
}

struct Waiter {
    cost: usize,
    waker: Waker,
}

/// Exclusive, Send ownership: moving this value transfers the accounted bytes.
/// Intentionally not Clone, so resizing cannot invalidate another owner's cost.
pub(super) struct Lease {
    budget: Budget,
    cost: usize,
}

pub(super) struct Acquire {
    budget: Budget,
    cost: usize,
    cancelled: Option<Arc<AtomicBool>>,
    slot: Option<usize>,
    done: bool,
}

/// Call `cancel()` to set the flag AND wake pending acquisition. Merely storing
/// into an external flag is insufficient to notify a sleeping task.
#[derive(Clone)]
pub(super) struct CancelHandle {
    budget: Budget,
    cancelled: Arc<AtomicBool>,
}

impl Budget {
    pub fn global() -> Self {
        static GLOBAL: OnceLock<Budget> = OnceLock::new();
        GLOBAL.get_or_init(|| Self::new(CAPACITY)).clone()
    }

    fn new(capacity: usize) -> Self {
        Self(Arc::new(Inner {
            capacity,
            state: Mutex::new(State {
                used: 0,
                waiters: std::array::from_fn(|_| None),
            }),
        }))
    }

    fn validate(&self, cost: usize) -> Result<(), Error> {
        if cost > self.0.capacity {
            Err(Error::TooLarge {
                cost,
                capacity: self.0.capacity,
            })
        } else {
            Ok(())
        }
    }

    /// Does not wait for capacity; an exhausted pool returns `Ok(None)`.
    pub fn try_acquire(&self, cost: usize) -> Result<Option<Lease>, Error> {
        self.validate(cost)?;
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if cost > self.0.capacity - state.used {
            return Ok(None);
        }
        state.used += cost;
        Ok(Some(Lease {
            budget: self.clone(),
            cost,
        }))
    }

    pub fn wake_waiters(&self) {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let wakes: Vec<_> = state
            .waiters
            .iter()
            .flatten()
            .map(|w| w.waker.clone())
            .collect();
        drop(state);
        for waker in wakes {
            waker.wake();
        }
    }

    pub fn acquire(&self, cost: usize) -> Acquire {
        self.acquisition(cost, None)
    }

    pub fn acquire_cancellable(
        &self,
        cost: usize,
        cancelled: Arc<AtomicBool>,
    ) -> (Acquire, CancelHandle) {
        let handle = CancelHandle {
            budget: self.clone(),
            cancelled: cancelled.clone(),
        };
        (self.acquisition(cost, Some(cancelled)), handle)
    }

    fn acquisition(&self, cost: usize, cancelled: Option<Arc<AtomicBool>>) -> Acquire {
        Acquire {
            budget: self.clone(),
            cost,
            cancelled,
            slot: None,
            done: false,
        }
    }

    // Snapshot while holding the accounting/registration lock, wake outside it.
    // Registration and checking capacity share this lock: release cannot fall
    // between a failed capacity check and installation of its notification.
    fn eligible(&self, state: &State) -> Vec<Waker> {
        let available = self.0.capacity - state.used;
        state
            .waiters
            .iter()
            .flatten()
            .filter(|w| w.cost <= available)
            .map(|w| w.waker.clone())
            .collect()
    }

    #[cfg(test)]
    fn usage(&self) -> (usize, usize) {
        let state = self.0.state.lock().unwrap();
        (state.used, state.waiters.iter().flatten().count())
    }
}

impl Lease {
    pub fn bytes(&self) -> usize {
        self.cost
    }

    /// Returns false when growth cannot fit. Errors/failure leave cost intact.
    pub fn resize(&mut self, cost: usize) -> Result<bool, Error> {
        self.budget.validate(cost)?;
        let mut state = self
            .budget
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let other = state.used - self.cost;
        if cost > self.budget.0.capacity - other {
            return Ok(false);
        }
        let shrinking = cost < self.cost;
        state.used = other + cost;
        self.cost = cost;
        let wakes = if shrinking {
            self.budget.eligible(&state)
        } else {
            Vec::new()
        };
        drop(state);
        for waker in wakes {
            waker.wake();
        }
        Ok(true)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self
            .budget
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.used -= self.cost;
        let wakes = self.budget.eligible(&state);
        drop(state);
        for waker in wakes {
            waker.wake();
        }
    }
}

impl CancelHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let state = self
            .budget
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let wakes: Vec<_> = state
            .waiters
            .iter()
            .flatten()
            .map(|w| w.waker.clone())
            .collect();
        drop(state);
        for waker in wakes {
            waker.wake();
        }
    }
}

impl Future for Acquire {
    type Output = Result<Lease, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        assert!(!this.done, "completed clipboard acquisition polled again");
        let budget = this.budget.clone();
        let mut state = budget.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let error = budget.validate(this.cost).err().or_else(|| {
            this.cancelled
                .as_ref()
                .filter(|flag| flag.load(Ordering::Acquire))
                .map(|_| Error::Cancelled)
        });
        if let Some(error) = error {
            if let Some(slot) = this.slot.take() {
                state.waiters[slot] = None;
            }
            this.done = true;
            return Poll::Ready(Err(error));
        }
        if this.cost <= budget.0.capacity - state.used {
            if let Some(slot) = this.slot.take() {
                state.waiters[slot] = None;
            }
            state.used += this.cost;
            this.done = true;
            return Poll::Ready(Ok(Lease {
                budget: budget.clone(),
                cost: this.cost,
            }));
        }
        let slot = match this.slot {
            Some(slot) => slot,
            None => {
                let Some(slot) = state.waiters.iter().position(Option::is_none) else {
                    this.done = true;
                    return Poll::Ready(Err(Error::TooManyWaiters));
                };
                this.slot = Some(slot);
                slot
            }
        };
        state.waiters[slot] = Some(Waiter {
            cost: this.cost,
            waker: cx.waker().clone(),
        });
        Poll::Pending
    }
}

impl Drop for Acquire {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let mut state = self
                .budget
                .0
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.waiters[slot] = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Barrier, atomic::AtomicUsize},
        task::Wake,
        thread,
        time::Duration,
    };

    #[derive(Default)]
    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn poll(future: &mut Acquire, counter: &Arc<Counter>) -> Poll<Result<Lease, Error>> {
        let waker = Waker::from(counter.clone());
        Pin::new(future).poll(&mut Context::from_waker(&waker))
    }
    struct ThreadWake(thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    fn block_on(mut future: Acquire) -> Result<Lease, Error> {
        let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            match Pin::new(&mut future).poll(&mut cx) {
                Poll::Ready(value) => return value,
                Poll::Pending => thread::park(),
            }
        }
    }

    #[test]
    fn exclusive_lease_moves_to_disposal_thread() {
        let budget = Budget::new(10);
        let lease = budget.try_acquire(10).unwrap().unwrap();
        let (dispose_tx, dispose_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let allocation = vec![0u8; lease.bytes()];
            dispose_rx.recv().unwrap();
            drop(allocation);
            drop(lease);
        });
        assert!(budget.try_acquire(1).unwrap().is_none());
        assert_eq!(budget.usage(), (10, 0));
        dispose_tx.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(budget.usage(), (0, 0));
        assert!(budget.try_acquire(10).unwrap().is_some());
    }

    #[test]
    fn resize_is_atomic_and_shrink_wakes_eligible_only() {
        let budget = Budget::new(10);
        let mut held = budget.try_acquire(8).unwrap().unwrap();
        let other = budget.try_acquire(2).unwrap().unwrap();
        assert!(!held.resize(9).unwrap());
        assert_eq!(held.bytes(), 8);
        assert_eq!(
            held.resize(11),
            Err(Error::TooLarge {
                cost: 11,
                capacity: 10
            })
        );
        let small_counter = Arc::new(Counter::default());
        let big_counter = Arc::new(Counter::default());
        let mut small = budget.acquire(3);
        let mut big = budget.acquire(9);
        assert!(poll(&mut small, &small_counter).is_pending());
        assert!(poll(&mut big, &big_counter).is_pending());
        assert!(held.resize(5).unwrap());
        assert_eq!(small_counter.0.load(Ordering::SeqCst), 1);
        assert_eq!(big_counter.0.load(Ordering::SeqCst), 0);
        let Poll::Ready(Ok(small_lease)) = poll(&mut small, &small_counter) else {
            panic!("not acquired")
        };
        assert_eq!(budget.usage(), (10, 1));
        drop(small_lease);
        drop(big);
        drop(other);
        assert!(held.resize(10).unwrap());
        assert_eq!(budget.usage(), (10, 0));
        drop(held);
        assert_eq!(budget.usage(), (0, 0));
    }

    #[test]
    fn cancellation_notifies_and_unregisters() {
        let budget = Budget::new(1);
        let _held = budget.try_acquire(1).unwrap().unwrap();
        let counter = Arc::new(Counter::default());
        let flag = Arc::new(AtomicBool::new(false));
        let (mut future, handle) = budget.acquire_cancellable(1, flag.clone());
        assert!(poll(&mut future, &counter).is_pending());
        handle.cancel();
        assert!(flag.load(Ordering::Acquire));
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert!(matches!(
            poll(&mut future, &counter),
            Poll::Ready(Err(Error::Cancelled))
        ));
        assert_eq!(budget.usage(), (1, 0));
        let (mut future, _) = budget.acquire_cancellable(1, flag);
        assert!(matches!(
            poll(&mut future, &counter),
            Poll::Ready(Err(Error::Cancelled))
        ));
    }

    #[test]
    fn pending_drop_reclaims_slots_and_waker() {
        let budget = Budget::new(1);
        let _held = budget.try_acquire(1).unwrap().unwrap();
        let counter = Arc::new(Counter::default());
        let mut pending: Vec<_> = (0..MAX_WAITERS).map(|_| budget.acquire(1)).collect();
        for future in &mut pending {
            assert!(poll(future, &counter).is_pending());
        }
        assert_eq!(budget.usage(), (1, 4));
        let mut extra = budget.acquire(1);
        assert!(matches!(
            poll(&mut extra, &counter),
            Poll::Ready(Err(Error::TooManyWaiters))
        ));
        drop(pending.pop());
        let mut replacement = budget.acquire(1);
        assert!(poll(&mut replacement, &counter).is_pending());
        drop(replacement);
        drop(pending);
        assert_eq!(budget.usage(), (1, 0));
        assert_eq!(Arc::strong_count(&counter), 1);
    }

    #[test]
    fn impossible_and_overflow_costs_fail_without_waiting() {
        let budget = Budget::new(4);
        assert!(matches!(
            budget.try_acquire(usize::MAX),
            Err(Error::TooLarge { .. })
        ));
        let counter = Arc::new(Counter::default());
        let mut future = budget.acquire(5);
        assert!(matches!(
            poll(&mut future, &counter),
            Poll::Ready(Err(Error::TooLarge { .. }))
        ));
        assert_eq!(budget.usage(), (0, 0));
        assert_eq!(allocation_cost(usize::MAX, 1, 0), Err(Error::Overflow));
        assert_eq!(allocation_cost(0, usize::MAX, 1), Err(Error::Overflow));
        assert_eq!(utf16_cost(usize::MAX), Err(Error::Overflow));
        assert_eq!(utf16_cost(usize::MAX / 2), Err(Error::Overflow));
        assert_eq!(allocation_cost(10, utf16_cost(3).unwrap(), 4), Ok(22));
    }

    #[test]
    fn maximum_arithmetic_never_wraps() {
        let budget = Budget::new(usize::MAX);
        let mut lease = budget.try_acquire(usize::MAX).unwrap().unwrap();
        assert!(budget.try_acquire(1).unwrap().is_none());
        assert!(lease.resize(usize::MAX - 1).unwrap());
        let other = budget.try_acquire(1).unwrap().unwrap();
        assert!(!lease.resize(usize::MAX).unwrap());
        assert_eq!(budget.usage(), (usize::MAX, 0));
        drop(other);
        assert!(lease.resize(usize::MAX).unwrap());
        drop(lease);
        assert_eq!(budget.usage(), (0, 0));
    }

    #[test]
    fn wake_all_contenders_recheck_capacity_and_reregister() {
        let budget = Budget::new(1);
        let held = budget.try_acquire(1).unwrap().unwrap();
        let counter = Arc::new(Counter::default());
        let mut first = budget.acquire(1);
        let mut second = budget.acquire(1);
        assert!(poll(&mut first, &counter).is_pending());
        assert!(poll(&mut second, &counter).is_pending());
        drop(held);
        let Poll::Ready(Ok(lease)) = poll(&mut first, &counter) else {
            panic!("first")
        };
        assert!(poll(&mut second, &counter).is_pending());
        assert_eq!(budget.usage(), (1, 1));
        drop(lease);
        let Poll::Ready(Ok(lease)) = poll(&mut second, &counter) else {
            panic!("second")
        };
        drop(lease);
        assert_eq!(budget.usage(), (0, 0));
    }

    #[test]
    fn real_threads_compete_without_lost_wakes_or_overcommit() {
        let budget = Budget::new(1);
        let barrier = Arc::new(Barrier::new(3));
        let active = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let budget = budget.clone();
                let barrier = barrier.clone();
                let active = active.clone();
                let tx = tx.clone();
                thread::spawn(move || {
                    barrier.wait();
                    for _ in 0..2000 {
                        let lease = block_on(budget.acquire(1)).unwrap();
                        assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                        assert_eq!(budget.usage().0, 1);
                        thread::yield_now();
                        assert_eq!(active.fetch_sub(1, Ordering::SeqCst), 1);
                        drop(lease);
                    }
                    tx.send(()).unwrap();
                })
            })
            .collect();
        barrier.wait();
        for _ in 0..2 {
            rx.recv_timeout(Duration::from_secs(10))
                .expect("lost wake or stalled worker");
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(budget.usage(), (0, 0));
    }

    #[test]
    fn cancellation_wakes_a_real_sleeping_thread() {
        let budget = Budget::new(1);
        let _held = budget.try_acquire(1).unwrap().unwrap();
        let (mut future, cancel) = budget.acquire_cancellable(1, Arc::new(AtomicBool::new(false)));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
            let mut cx = Context::from_waker(&waker);
            assert!(Pin::new(&mut future).poll(&mut cx).is_pending());
            ready_tx.send(()).unwrap();
            // unpark preserves its token if cancellation precedes park.
            thread::park();
            assert!(matches!(
                Pin::new(&mut future).poll(&mut cx),
                Poll::Ready(Err(Error::Cancelled))
            ));
            done_tx.send(()).unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        cancel.cancel();
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("cancellation did not wake task");
        worker.join().unwrap();
        assert_eq!(budget.usage(), (1, 0));
    }

    #[test]
    fn repoll_updates_waker_without_retaining_the_old_one() {
        let budget = Budget::new(1);
        let held = budget.try_acquire(1).unwrap().unwrap();
        let old = Arc::new(Counter::default());
        let current = Arc::new(Counter::default());
        let mut future = budget.acquire(1);
        assert!(poll(&mut future, &old).is_pending());
        assert!(poll(&mut future, &current).is_pending());
        assert_eq!(Arc::strong_count(&old), 1);
        drop(held);
        assert_eq!(old.0.load(Ordering::SeqCst), 0);
        assert_eq!(current.0.load(Ordering::SeqCst), 1);
        let Poll::Ready(Ok(lease)) = poll(&mut future, &current) else {
            panic!("updated task did not acquire");
        };
        drop(lease);
        assert_eq!(budget.usage(), (0, 0));
    }

    #[test]
    fn global_handles_share_the_fixed_process_pool() {
        let first = Budget::global();
        let second = Budget::global();
        assert!(Arc::ptr_eq(&first.0, &second.0));
        assert_eq!(first.0.capacity, CAPACITY);
        let _lease = first.try_acquire(CAPACITY).unwrap().unwrap();
        assert!(second.try_acquire(1).unwrap().is_none());
    }
}
