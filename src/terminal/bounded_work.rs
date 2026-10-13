//! Ownership budgets follow requests through pending, owner execution and UI delivery.
//! A lease is released only when the last owner drops it; there is no retry registry.
use std::sync::{Arc, Mutex};

pub(super) const MAX_REQUESTS: usize = 1024;
pub(super) const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
// Geometric growth of GapHold's two buffers (including reallocation and
// retained empty capacity) stays below 8 MiB with this conservative cost cap.
pub(super) const MAX_HELD_INPUT_COST: usize = 4 * 1024 * 1024;
const MAX_RESOURCES: usize = 4;
const MAX_COMPLETIONS: usize = 8;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Usage {
    pub requests: usize,
    pub bytes: usize,
    pub resources: usize,
    pub completions: usize,
}

#[derive(Clone, Default)]
pub(super) struct Budget(Arc<Mutex<Usage>>);

#[derive(Clone)]
pub(super) struct Lease(Arc<Reservation>);

struct Reservation {
    budget: Budget,
    cost: Usage,
}

impl Budget {
    pub fn acquire(&self, bytes: usize, resources: usize) -> Option<Lease> {
        self.reserve(Usage {
            requests: 1,
            bytes,
            resources,
            completions: 0,
        })
    }

    pub fn resources_available(&self, resources: usize) -> bool {
        let used = self.0.lock().unwrap_or_else(|e| e.into_inner());
        resources <= MAX_RESOURCES.saturating_sub(used.resources)
    }

    // Held from admission of a press until its necessary release is delivered.
    pub fn completion(&self) -> Option<Lease> {
        self.reserve(Usage {
            completions: 1,
            ..Usage::default()
        })
    }

    fn reserve(&self, cost: Usage) -> Option<Lease> {
        let mut used = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if cost.requests > MAX_REQUESTS.saturating_sub(used.requests)
            || cost.bytes > MAX_INPUT_BYTES.saturating_sub(used.bytes)
            || cost.resources > MAX_RESOURCES.saturating_sub(used.resources)
            || cost.completions > MAX_COMPLETIONS.saturating_sub(used.completions)
        {
            return None;
        }
        used.requests += cost.requests;
        used.bytes += cost.bytes;
        used.resources += cost.resources;
        used.completions += cost.completions;
        Some(Lease(Arc::new(Reservation {
            budget: self.clone(),
            cost,
        })))
    }

    #[cfg(test)]
    pub fn usage(&self) -> Usage {
        *self.0.lock().unwrap()
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut used = self.budget.0.lock().unwrap_or_else(|e| e.into_inner());
        used.requests -= self.cost.requests;
        used.bytes -= self.cost.bytes;
        used.resources -= self.cost.resources;
        used.completions -= self.cost.completions;
    }
}

impl Lease {
    pub fn bytes(&self) -> usize {
        self.0.cost.bytes
    }

    pub fn retain(&self) -> Self {
        Self(self.0.clone())
    }
}
