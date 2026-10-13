//! Runtime-only identity allocation for grids and rows.

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_IDENTITY: AtomicU64 = AtomicU64::new(1);

/// A process-local identity. Allocation occurs only on construction, clone, or deserialization.
/// Moving/swapping a row or grid preserves its identity; cloning allocates a distinct identity.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct Identity(u64);

impl Default for Identity {
    fn default() -> Self {
        let id = NEXT_IDENTITY
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("terminal identity exhausted");
        Self(id)
    }
}

impl Identity {
    pub fn get(self) -> u64 {
        self.0
    }
}
