//! Bounded background reclamation for immutable history trees.
//!
//! A frame can be the last owner of an obsolete 100k-row snapshot. Its drop
//! must not recursively release that history on the UI thread. Each populated
//! snapshot reserves a queue slot before taking the Term lock; its final drop
//! transfers the tree and reservation to the sleeping collector. Reservations
//! Each publication owner reserves its own live-version/reclamation slots.
//! One pane's current frame must not exhaust another pane's update capacity.
//! Reservations bound live versions plus pending destruction per owner.

use super::published::Pages;
use smol::channel::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const LIVE_VERSIONS: usize = 128;

pub(super) struct Permit {
    pool: Arc<Pool>,
}

impl Permit {
    pub(super) fn pool(&self) -> Arc<Pool> {
        self.pool.clone()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        // One reservation returns exactly one slot. Nothing on this path waits.
        self.pool
            .available_tx
            .try_send(())
            .unwrap_or_else(|_| panic!("history reclamation reservation accounting violated"));
    }
}

struct Retired {
    pages: Pages,
    permit: Permit,
    #[cfg(test)]
    observed: Option<std::sync::mpsc::Sender<std::thread::ThreadId>>,
}

pub(super) struct Pool {
    available_tx: Sender<()>,
    available_rx: Receiver<()>,
    retired_tx: Sender<Retired>,
}

pub(super) fn pool() -> Arc<Pool> {
    // This pool belongs to one publisher, including its retired generations.
    // The collector exits when that pool's last owner and live snapshot go.
    {
        let (available_tx, available_rx) = smol::channel::bounded(LIVE_VERSIONS);
        let (retired_tx, retired_rx) = smol::channel::bounded::<Retired>(LIVE_VERSIONS);
        for _ in 0..LIVE_VERSIONS {
            available_tx.try_send(()).expect("initial reclamation slot");
        }
        std::thread::Builder::new()
            .name("tty7-history-reclaim".into())
            .spawn(move || {
                while let Ok(retired) = retired_rx.recv_blocking() {
                    let Retired {
                        pages,
                        permit,
                        #[cfg(test)]
                        observed,
                    } = retired;
                    drop(pages);
                    drop(permit);
                    #[cfg(test)]
                    if let Some(observed) = observed {
                        let _ = observed.send(std::thread::current().id());
                    }
                }
            })
            .expect("spawn immutable history reclamation worker");
        Arc::new(Pool {
            available_tx,
            available_rx,
            retired_tx,
        })
    }
}

/// Called by the publication worker BEFORE acquiring the authoritative lock.
/// Budget exhaustion backpressures publication, never a frame's final drop.
pub(super) fn acquire(pool: &Arc<Pool>, retired: &AtomicBool) -> Option<Permit> {
    loop {
        if retired.load(Ordering::Acquire) {
            return None;
        }
        match pool.available_rx.try_recv() {
            Ok(()) => return Some(Permit { pool: pool.clone() }),
            Err(TryRecvError::Closed) => return None,
            Err(TryRecvError::Empty) => {
                // There is pending publication work, not an idle periodic timer.
                // The check also makes retiring a budget-blocked worker prompt.
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}

pub(super) fn defer(
    pages: Pages,
    permit: Permit,
    #[cfg(test)] observed: Option<std::sync::mpsc::Sender<std::thread::ThreadId>>,
) {
    let sender = permit.pool.retired_tx.clone();
    sender
        .try_send(Retired {
            pages,
            permit,
            #[cfg(test)]
            observed,
        })
        .unwrap_or_else(|_| panic!("reserved immutable history retirement slot unavailable"));
}
