//! Isolated native-window performance harness. No daemon, shell, persisted state or clipboard.
//! The sidecar records scene paint, not scanout; correlate the binary sentinel with capture/ETW.
use std::ffi::OsString;

#[cfg(windows)]
mod correlation;
#[cfg(windows)]
mod driver;
#[cfg(windows)]
mod native;
mod options;
#[cfg(windows)]
mod scene_identity;
#[cfg(windows)]
mod workload;

pub fn run(args: &[OsString]) -> anyhow::Result<()> {
    let options = options::Options::parse(args)?;
    #[cfg(windows)]
    return native::run(options);
    #[cfg(not(windows))]
    {
        let _ = options;
        anyhow::bail!("--performance-probe requires a native Windows desktop")
    }
}

/// A feature-gated reader hook, called only after the real parser consumes bytes.
/// term_key is Arc::as_ptr(&RemoteTerminal.term) as usize.
pub(crate) fn parsed_output(term_key: usize, bytes: usize) {
    #[cfg(windows)]
    native::parsed_output(term_key, bytes);
    #[cfg(not(windows))]
    let _ = (term_key, bytes);
}

pub(crate) fn terminal_paint_anchor(pane: u64, anchor: Option<(u64, u64, u64)>) {
    #[cfg(windows)]
    native::terminal_paint_anchor(pane, anchor);
    #[cfg(not(windows))]
    let _ = (pane, anchor);
}

pub(crate) fn viewport_target(pane: u64, anchor: Option<(u64, u64, u64)>) {
    #[cfg(windows)]
    native::viewport_target(pane, anchor);
    #[cfg(not(windows))]
    let _ = (pane, anchor);
}

/// Publication-worker telemetry: queue wait + run time per job, and the
/// incremental/full split with row counts per capture. See the two-phase
/// reflow's measurement plan.
pub(crate) fn publication_job(generation: u64, sequence: u64, queued_us: u64, run_us: u64) {
    #[cfg(windows)]
    native::publication_job(
        generation,
        sequence,
        std::time::Duration::from_micros(queued_us),
        std::time::Duration::from_micros(run_us),
    );
    #[cfg(not(windows))]
    let _ = (generation, sequence, queued_us, run_us);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn publication_capture(
    generation: u64,
    sequence: u64,
    columns: usize,
    history_size: usize,
    incremental: bool,
    inspected_rows: usize,
    copied_rows: usize,
    run_us: u64,
) {
    #[cfg(windows)]
    native::publication_capture(
        generation,
        sequence,
        columns,
        history_size,
        incremental,
        inspected_rows,
        copied_rows,
        std::time::Duration::from_micros(run_us),
    );
    #[cfg(not(windows))]
    let _ = (
        generation,
        sequence,
        columns,
        history_size,
        incremental,
        inspected_rows,
        copied_rows,
        run_us,
    );
}

/// Geometric facts from the same paint as the content/selection signatures.
pub(crate) fn terminal_paint_bounds(
    pane: u64,
    bounds: gpui::Bounds<gpui::Pixels>,
    client: gpui::Size<gpui::Pixels>,
    scale: f32,
) {
    #[cfg(windows)]
    native::terminal_paint_bounds(pane, bounds, client, scale);
    #[cfg(not(windows))]
    let _ = (pane, bounds, client, scale);
}

/// Called after the actual TerminalElement has prepared the cells it paints.
/// Signatures describe that frame's cells/selection, never a newer live Term lock.
#[allow(clippy::too_many_arguments)]
pub(crate) fn terminal_paint(
    pane_id: u64,
    columns: usize,
    rows: usize,
    display_offset: usize,
    history_size: usize,
    content_signature: u64,
    selection_signature: u64,
) {
    #[cfg(windows)]
    native::terminal_paint(
        pane_id,
        columns,
        rows,
        display_offset,
        history_size,
        content_signature,
        selection_signature,
    );
    #[cfg(not(windows))]
    let _ = (
        pane_id,
        columns,
        rows,
        display_offset,
        history_size,
        content_signature,
        selection_signature,
    );
}
