//! Standalone adapter for probe-specific tests while the shared GUI sources
//! are being edited. Compile with the same debug dependency rlibs as the app;
//! tests exercise the actual options, correlation and workload modules.
#[path = "../size.rs"]
mod size;
mod terminal {
    pub use crate::size::TermSize;
}
mod daemon {
    pub use tty7_core::daemon::protocol;
}
mod native {
    // No journal is installed in workload's parser-only tests.
    pub fn record(_: serde_json::Value) {}
}
mod correlation;
mod options;
mod workload;
