# Isolated Windows native performance probe

Entry: `perf_native::run(&[OsString]) -> anyhow::Result<()>`, dispatched by
`--performance-probe` before the normal startup path. Build the real GUI with
`--features performance-probe`; this is not a `TestAppContext` harness.

Example (explicit new artifact directory):

```powershell
.\target\release\tty7-app.exe --performance-probe --output-dir D:\scratch\tty7-perf\run-001 --panes 4 --history 100000 --text cjk --scenario wheel --duration 60
```

Options: panes `1|4`, history `10000|100000`, text `ascii|ansi|cjk`, scenario
`wheel|select|scrollbar|resize|mixed`, duration in seconds. `--static` disables
measured output. `--search` opens the actual search UI on pane 1, sets `native`
through its real `InputState`, recomputes through `TerminalView`, and waits for
nonempty matches plus two seconds of warm paint before measurement. Query-entry
latency is not measured. Without `--static`, every pane requests 1 MiB/s with an
additional 64 KiB burst per second. Absolute deadlines do not reduce the target
rate under backpressure. Successful socket writes are reported separately from
actual parsed bytes. Peers wait for term-key counter registration before sending
warm output. The reader hook must count consumed bytes after the real parser;
missing reader instrumentation fails warmup instead of producing zero throughput.

The process establishes an explicit scratch config directory before any
terminal/theme construction, with copy-on-select off and the real default font
settings. All terminal content comes from local fake TCP peers. No daemon,
shell, restored session, startup updates, tray, hooks, or install path is run.
Only the probe's own PID and exactly titled HWND are driven. PostMessage injects
wheel/mouse events; real resizing uses SetWindowPos with NOACTIVATE, NOZORDER and
NOMOVE. The probe never calls SendInput or changes the foreground window/cursor.

Warmup waits for each real Term to contain the requested history count **and**
the final `WARM-PROBE-READY` stream marker at its current row, all warm bytes
confirmed by the parser hook, and actual paint snapshots at the exact history
count for every pane; it then paints for two seconds before measurement. Missing
parser or paint instrumentation therefore fails warmup. It warms actual parsed
history and the initial visible viewport, not every historical text-layout cache.

Artifacts:

- `probe-events.jsonl`: schema-1 rows with `event` and absolute `qpc` ticks.
  Receipt QPC is captured on entry to the capture callback before correlation.
  Metadata records QPC frequency and PID. Input posts and actual GPUI receipts
  include seq/action/coordinates. `frame_begin` and `terminal_paint` associate
  immutable painted content/selection signatures, dimensions and offset/history
  with a frame allocated during actual scene paint (not host render).
  `scene_paint` publishes only that frame's pane states, completeness flag and DPI.
- `probe-summary.json`: requested and actual QPC duration, measured parsed bytes
  and parsed bytes/second per pane, successful socket output bytes, separate
  warm-byte totals, final parser convergence, unmatched input posts, sidecar
  drops, errors and explicit uncollected display metrics. `r6_pass` remains false;
  a native smoke is not PRD acceptance.
- `scratch-config/config.json`: only this child's isolated synthetic settings.

Sentinel: 26 cells of 8 x 8 **logical** pixels at the scene's recorded
`sentinel_origin`. Cell 0 is white, cell 1 is black, cells 2..25 encode the low
24 bits of frame_id, least significant bit first. Multiply by scale_factor for
physical capture pixels. Match a captured revision to `scene_paint`, then its
`terminal_paint` snapshots and input receipt. A changed sentinel alone does not
prove the requested content/selection/geometry changed: inspect that frame's
pane state/signatures too.

Neither `scene_paint` nor DXGI Present-call time proves screen-visible update.
Collect ETW displayed presentation timing and a visual sentinel capture (or an
explicitly documented equivalent display hook) to establish input-to-visible
latency. The sidecar is bounded and nonblocking; any dropped record invalidates
measurement. Input receipts require a unique pending post with equal physical
client coordinates (after DPI conversion), wheel direction and drag state;
identical queued coordinates are reported as ambiguous rather than assigned a
sequence. Resize receipts match expected physical client dimensions, not outer dimensions.
The tolerance is 0.51 physical pixel for float/coordinate rounding. Receipt rows
include the matched post's original details. Windows/GPUI may coalesce moves and
bounds changes; unmatched posts remain explicit and must not be silently counted
as successful updates. Native resize injection can block until Windows handles
the resize; driver pacing must
be examined separately from terminal response.

Clipboard writes/copy are intentionally excluded. Validate actual copy content,
maximum-history extraction, selection semantics, full query search coverage, divider gestures,
IME/report-mouse correctness, original现场 AI workload, the full 60-second
matrix, 30-minute endurance, actual displayed latency and missed-refresh counts
in the parent task. None is certified by this entry point alone.

The feature-gated hooks required from the parent implementation are:

```rust
// Reader: after actual parser consumption, with the actual consumed count.
perf_native::parsed_output(Arc::as_ptr(&term) as usize, consumed_bytes);
// TerminalElement::paint: after scene frame_begin, using the immutable cells
// and selection prepared for this paint. Do not lock a newer live Term here.
perf_native::terminal_paint(pane_id, columns, rows, display_offset,
    history_size, content_signature, selection_signature);
```

Probe unit tests run with
`cargo test -p tty7 --bin tty7-app --features performance-probe terminal::perf_native`.
`standalone_tests.rs` is a small
adapter for running the same options/correlation/workload tests against the
compiled dependency rlibs while shared GUI sources are being changed. It does
not certify GPUI, HWND receipts, the reader hook or display timing.
