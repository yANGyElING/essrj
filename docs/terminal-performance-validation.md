# Windows terminal performance validation

These tools collect and preserve evidence for the approved long-history performance contract. A successful collector run is `captured_unvalidated`. Parser `pass` covers one evidenced active capture only; it does not establish full R1–R6 acceptance. Missing native display evidence, missing revision correlation, missing throughput, missing matrix rows, or an unrun endurance session remain pending.

## Official collector and permission boundary

Run in PowerShell 7 on the interactive Windows desktop:

```powershell
pwsh -NoProfile -File scripts/perf/get-presentmon.ps1
pwsh -NoProfile -File scripts/perf/probe-presentmon.ps1
```

The downloader pins the official [GameTechDev PresentMon 2.6.0 release](https://github.com/GameTechDev/PresentMon/releases/tag/v2.6.0), standalone asset `PresentMon-2.6.0-x64.exe`, SHA256 `b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af`. This SHA256 was measured from the official release download during this task and is a local reproducibility pin, **not an independently verified publisher checksum or signature**. An attempt to retrieve the GitHub release API asset digest was rate-limited; no publisher-digest verification is claimed. Its only download destination is `target/tmp/perf-tools`; no installer, service, global driver, user-group change or elevation is performed. Existing binaries are checked again before capture. Download provenance, verification time, whether the asset was downloaded in that run, and the checksum limitation are saved in `presentmon-download.json`.

`probe-presentmon.ps1` creates its own small WinForms window titled `[tty7-perf isolated] collector permission smoke`, with `WS_EX_NOACTIVATE` and no taskbar entry. It never sends input, focuses windows or uses the clipboard. The child closes itself after 20 seconds. The helper uses a fresh PID, a three-second smoke capture and an output directory under `target/tmp/perf-tools/preflight-*`. This is a permissions/collector preflight, not a tty7 rendering benchmark.

PresentMon's [official permissions documentation](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/README.md#permissions) requires administrative privileges or membership in Performance Log Users for ETW tracing. The tools do not arrange either condition. A failure is preserved and reported; never silently replace it with CPU-only measurement.

**Latest actual preflight on 2026-10-02:** the isolated window was successfully created; PresentMon returned exit code 6 and `failed to start trace session: access denied`. Metadata records `elevated: false`. Raw evidence is in `target/tmp/perf-tools/preflight-00a7f760db8f4218b7114153397c5af4/capture/` (`metadata.json`, stdout/stderr, `sentinel.jsonl`, `analysis.json`). No display CSV was produced. The observer exited 0, with 92 valid sentinel samples and no observer error; the parser returned `pending` with exit code 2 and `proves_visible_display: false`. This is an actual R6 blocker; the 60-second matrix and 30-minute endurance acceptance have not run. The earlier permission-only run remains in `preflight-f1b45215bd094e9d9e200b535e3dfd80`. A WinForms reference failure and an observer dynamic-assembly dependency failure were fixed before the final preflight; their failed runs are preserved rather than reported as successes.

That preflight HWND belonged to `\\.\DISPLAY1`, 1440×900, DPI 96, native refresh rational 60/1 Hz. WMI reported both AMD Radeon graphics at 60 Hz and a GameViewer virtual adapter at 144 Hz; the latter was not the target. Every future capture queries its own HWND rather than inheriting this result.

## Capture a native isolated tty7 window

Use a Release tty7 native probe in a separate window and explicitly provide its PID. The required title prefix is `[tty7-perf isolated]`. The scripts reject unrelated, hidden, minimized or wrong-process HWNDs. The native probe CLI and workload driver belong to the application implementation; these scripts do not launch or trace an active user tty7 session.

```powershell
pwsh -NoProfile -File scripts/perf/capture-presentmon.ps1 `
  -TestProcessId 12345 -WindowHandle 7211008 `
  -OutputDirectory target/tmp/perf-results/final-100k-ansi-4pane-scroll `
  -Tag final -Seconds 65 -Scenario 100k-ansi-4pane-scroll `
  -RevisionSidecar target/tmp/native-probe/revisions.jsonl
python scripts/perf/analyze-presentmon.py target/tmp/perf-results/final-100k-ansi-4pane-scroll `
  --output target/tmp/perf-results/final-100k-ansi-4pane-scroll/analysis.json
```

PID and HWND above are examples; substitute the isolated process's actual values. Give each capture a new/empty output directory. Start workload and sidecar recording before capture, sustain at least 60 seconds of evidenced activity within the collector interval, and flush the sidecar before it is copied. Using 65 seconds allows startup/settling margins, but does not excuse fewer than 60 seconds of actual evidence. Keep the native probe window alive through the collector's final monitor check: for example, use a 75-second probe and a 65-second collector after warmup. An already exited HWND invalidates that check. `-Smoke` permits short diagnostic captures and can never pass acceptance.

The native probe's `probe-events.jsonl` is CPU scene/input/output evidence, and is not the normalized `revisions.jsonl` display bridge. Archive the native sidecar and `probe-summary.json` after the probe has completed and flushed. `finalize-capture.ps1` adds new artifacts and their hashes to metadata without replacing any raw file or changing collector status:

```powershell
pwsh -NoProfile -File scripts/perf/finalize-capture.ps1 `
  -CaptureDirectory target/tmp/perf-results/final-100k-ansi-4pane-scroll `
  -ProbeSidecar target/tmp/native-probe/probe-events.jsonl `
  -ProbeSummary target/tmp/native-probe/probe-summary.json
```

A finalized summary must match the captured PID/QPC frequency. Dropped records, unmatched posts and probe errors invalidate evidence. `capture-presentmon.ps1` also accepts `-ProbeSidecar`, `-ProbeSummary` and `-SentinelEvidenceFile` for artifacts that are already flushed; it preserves them even on collector failure. Copying live files can produce partial snapshots, so use finalization after completion for the native probe. The separate display bridge can likewise be attached with `finalize-capture.ps1 -RevisionSidecar ...` when an independently verified bridge exists. Existing destination artifacts are rejected; use a new capture for corrections.

The collector arguments are `--process_id`, `--qpc_time`, `--v2_metrics`, `--write_display_metadata`, a unique `--session_name`, a bounded `--timed`, `--terminate_after_timed`, `--terminate_on_proc_exit` and `--no_console_stats`. It does not request elevation, stop an existing ETW session, register a hotkey, change scroll lock, exclude dropped frames, or disable display tracking. The only process it may terminate on timeout is the freshly created collector. User/test windows are untouched.

`metadata.json` records tag/scenario, exact PID and process start time, HWND/title, monitor/DPI/refresh before and after, QPC frequency and capture interval, executable version/hash/path, arguments, UTC times, collector exit/error, git revision/dirty state, and actual CPU/GPU WMI inventory. `monitor.cs` gets the HWND's monitor via `MonitorFromWindow`, maps its GDI device to exactly one active `QueryDisplayConfig` path, and records the rational native refresh. It rejects cloned/ambiguous paths. `EnumDisplaySettings` integer Hz is a cross-check. Moving across monitors or changing target mode/DPI invalidates a capture. Variable refresh, occlusion or movement away and back during a capture need continuous external evidence; a before/after check cannot prove they never happened.

Raw `presentmon.csv`, stdout/stderr and copied `revisions.jsonl` are retained. CSV and sidecar hashes are recorded and checked again by analysis. Analysis creates a new report and never edits raw CSV. Preserve the entire directory, including failed runs and competing-system-load samples.

## Display timing and required revision bridge

The [official console schema](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/README-ConsoleApplication.md#csv-columns) defines:

| Field | Meaning used by analysis |
| --- | --- |
| `ProcessID`, `SwapChainAddress` | Explicit isolated process and native swapchain identity |
| `CPUStartQPC` | QPC value when CPU work on this frame started, enabled by `--qpc_time` |
| `DisplayLatency` | Milliseconds from that CPU start to display on screen |
| `DisplayedTime` | Milliseconds the frame remained displayed; `NA` means not displayed |
| `VidPnSourceId`, `LayerIndex`, `PresentId` | Display-layer present identity emitted by `--write_display_metadata` |
| `CPUBusy`, `GPUBusy` | CPU/GPU busy milliseconds for tail and maximum reporting |

The first actual display timestamp is `CPUStartQPC + DisplayLatency × qpc_frequency / 1000`. This is neither a Present call timestamp nor `DisplayedTime`; the latter is a duration. Undisplayed frames are retained in raw CSV and counted separately. PresentMon has documented timing limitations, including CPU-frame-start estimation and hardware-accelerated GPU scheduling; retain those limitations and independent verification rather than treating software ETW as a physical photon sensor.

**Required display hook remains pending:** scene paint counters or CPU timestamps alone cannot connect actual terminal content to a displayed frame. A verified native ETW bridge must connect the scene's terminal-visible revision to the exact PresentMon display tuple. `PresentId` is documented for `VidPnSourceId`/`LayerIndex`; it is not documented as equivalent to DXGI `GetLastPresentCount`. The parser deliberately rejects that assumed equivalence. A future bridge must be verified against actual ETW events and preserve its raw provenance. Alternatively implement an observer with independently proven displayed-capture/QPC timing and extend the parser with that evidence. The implemented `PrintWindow` diagnostic below does not meet that requirement.

### Offscreen sentinel diagnostic

`observe-sentinel.ps1` reads only an explicitly supplied PID/HWND with the required isolated title, checks ownership/title/visibility for every read, and uses `PrintWindow(PW_CLIENTONLY | PW_RENDERFULLCONTENT)` into a bitmap clipped to the 26-cell sentinel strip. It never acquires a desktop DC, sends input, focuses windows or saves an image. Only the 26 sample colors, decoded low-24-bit revision, locator/bit validity and QPC before/after the call are retained. Origin and scale are explicit, and must come from `scene_paint` plus validated client-coordinate mapping:

```powershell
pwsh -NoProfile -File scripts/perf/observe-sentinel.ps1 `
  -TestProcessId 12345 -WindowHandle 7211008 `
  -OutputFile target/tmp/native-probe/sentinel.jsonl `
  -OriginX 0 -OriginY 0 -ScaleFactor 1 -Seconds 65
```

These coordinate values are examples, not a native-probe calibration. The strip has white locator cell 0, black separator cell 1, and cells 2–25 encode revision bits least-significant first; each cell is 8×8 logical pixels. Values wrap at 2^24 and ambiguous reused revisions must not be treated as identities. Run the observer concurrently in a separate PowerShell process if diagnostics during collection are desired, and attach its flushed output with `finalize-capture.ps1 -SentinelEvidenceFile ...` afterward. `PrintWindow` may block on an unresponsive target: the permission preflight launches the observer as its own bounded child and terminates only that newly created observer if needed. A direct CLI invocation has no hard bound on a single Win32 call.

`PrintWindow` can request a fresh paint, observe redirected/offscreen content, or return stale/blank data while reporting success. Its QPC brackets measure the read, not when pixels became visible. Therefore records set `evidence_source: printwindow_offscreen_surface` and `proves_visible_display: false`; even a uniquely decoded matching scene cannot pass display acceptance. Do not manufacture an exact ETW mapping by choosing the nearest timestamp. The analyzer reports diagnostic scene/sentinel matches separately and rejects this source as a frame bridge. The final permission preflight also archives the observer output/hash when ETW fails. Actual desktop/scanout observation or an independently verified ETW identity bridge remains required.

The parser's expected UTF-8 JSONL contract is:

```json
{"kind":"input","input_id":41,"interaction":"scroll","revision":41,"qpc":1103000000000,"previous_visible_state":"viewport-signature-before","expected_visible_state":"viewport-signature-after"}
{"kind":"frame","revision":41,"scene_qpc":1103000000100,"swapchain":"0x1234","vidpn_source_id":0,"layer_index":0,"present_id":591,"identity_source":"verified_etw_present_bridge","visible_state":{"scroll":"viewport-signature-after","selection":"selection-signature","resize":"actual-grid-and-pixel-geometry-signature"}}
```

`qpc` is recorded at actual input dispatch into the isolated HWND. `scene_qpc` is the immutable scene snapshot timestamp and must be no earlier than the input it claims to satisfy and no later than the matched actual display timestamp. QPC values must be integral ticks, without lossy conversion through floating point. `revision` identifies the resulting interactive state. `visible_state` must derive from the actual terminal cells, selection overlay and viewport/geometry used in the rendered scene, not merely from a separately animated sentinel, live state sampled after paint, or the requested counter. Both content and selection/geometry facts must belong to the same frame. Signature comparisons must show an actual change; unchanged/old scenes cannot satisfy a new input. `identity_source` describes a verified bridge implementation, not a string to add to existing scene-only logs. Current scene-only sidecars remain pending.

The parser joins process/swapchain/display-layer identities, verifies changed visible state at the requested revision, and derives input-to-first-matching-display latency. Coalesced states with no exact visible match remain pending; there is no fabricated sample for them. It rejects missing display metadata, ambiguous reused present IDs, mismatched PIDs, old samples outside the capture QPC interval, empty sets, missing CPU/GPU tails, insufficient activity and changed monitors. For continuously evidenced demand, intervals between actual matching changed-visible revisions rounded to refresh periods yield missed-refresh counts; unrelated or old-content presents cannot fill those gaps. Any miss is reported as failure requiring attribution, not silently removed. Activity with gaps greater than 3T needs explicit demand intervals and currently remains pending. Reports include P99/max gaps and per-interaction latency, actual displayed/undisplayed frames, CPU/GPU tails, and native T. Exit codes: `0` single-capture pass, `1` measured threshold failure, `2` missing/unproven evidence.

## Acceptance matrix and endurance

Record a manifest for both `baseline` and `final` before running. Every combination uses the same Release configuration, font/window settings, replay bytes/input sequence and actual target display. Hardware identity and native refresh belong to each run. Cover all of these dimensions:

| Dimension | Required cases |
| --- | --- |
| Filled retained history | 10k, 100k |
| Content | Plain text, ANSI colors, CJK/emoji with long wrapped lines |
| Visible panes | 1, 4 |
| Viewport scales | Approximately 80×30 and 240×80 cells per pane, record exact achieved dimensions |
| Search | Off, active |
| Background output | Idle, sustained 1 MiB/s per active pane with deterministic 64 KiB bursts |
| Interaction | Continuous wheel up/down, scrollbar distant jumps, drag selection and out-of-bounds auto-scroll, horizontal/vertical splitter drag and native window resize |

Each base combination needs at least 60 seconds of active visible interaction evidence; separately report scroll, selection and resize P99 ≤2T and max ≤3T. A scroll-only parser report is not coverage for selection/resize. Report delivered/applied output bytes and true throughput: slowing replay, reducing history/refresh, or stopping redraws cannot establish success. No output/input/protocol data may disappear. Exact final grid/PTY/DPI pixel dimensions must converge within 250 ms after release. For maximal-history selection, separately verify copied contents against the initiating revision and record completion latency, without touching the user's clipboard in automated probes.

For each baseline/final 100k sustained-output endurance run, maintain a continuous session for at least 1,800 seconds and repeat ≥60-second active measurements at start, middle and end. Capture queue lengths, cache/memory budgets and output throughput throughout; report trends and final values. The final active interval must still meet the same native-display thresholds. A single long CSV without actual input revision correlation, or three independent restarted short sessions, cannot prove endurance. This parser checks individual captures; a manifest/endurance aggregator and continuous memory/queue hooks remain application/integration work.

Normal merged intermediate output is compatible with latest-state rendering; input-to-visible updates and active redraw demand must still be evidenced. Preserve system contention and failed samples with attribution and reruns. Unavailable permissions or display/revision hooks mean pending R6, not a relaxed acceptance contract.

## Verification actually performed

Run synthetic parser checks with:

```powershell
python scripts/perf/test-analyze-presentmon.py
```

The complete final tool scripts were exercised on 2026-10-02. All five PowerShell scripts parsed successfully; the downloader rechecked the existing executable/hash; the WinForms/monitor/sentinel helpers compiled and ran in the isolated preflight; and finalized sentinel archival was actually run on `preflight-c82558e2aa5a45809605444e7204e89a/capture`. All 37 synthetic parser tests passed. They exercise valid evidence, tail/cadence failures, missing or stale evidence, old visible content, `NA` undisplayed frames, missing CPU/GPU/refresh facts, process/monitor mismatch, scene/input/display ordering, negative GPU time, dropped/unmatched native records, artifact hashes, and rejection of CPU-only/DXGI-count/offscreen identity.

Generate reviewable raw fixtures with:

```powershell
python scripts/perf/make-test-fixture.py target/tmp/perf-tools/example-good --case good
python scripts/perf/analyze-presentmon.py target/tmp/perf-tools/example-good
```

Cases `good`, `missed`, `stale` and `missing` were generated and exercised through the real analyzer CLI under `target/tmp/perf-tools/synthetic-aaa44ff1d2864261bef27513c1fd2106`. Their exit codes were respectively `0`, `1`, `2`, `2`, and reports record `synthetic_fixture: true`. Fixture `pass` validates parser logic only. The ordinary-privilege collector preflight failed at ETW permission; no real performance thresholds have been demonstrated. Next integration steps are to obtain an authorized ETW-capable capture environment or a proven equivalent display observer, implement/verify the revision bridge, validate native content/input correlation and throughput, then run the entire baseline/final matrix and continuous endurance sessions. The tools do not request elevation or change permissions themselves, and R6 remains pending.

## Native exact Scene/AppFrameId API contract (Build extension)

The repo-local Windows renderer exposes `presentation_probe::install_observer`, `PresentationObserver::bind_scene(&gpui::Scene, hwnd: isize) -> Option<u64>` and `on_present(PresentRecord)`. The native harness installs its observer before constructing the GPUI application. Binding decodes the actual immutable Scene's 26 opaque solid quads at physical origin (0,0), with 8 logical pixels per cell multiplied by recorded DPI. It rejects missing/duplicate cells, clipping, rounded/bordered cells, invalid order, later overlaps, zero ID and allocations at or above 2^24. It resolves the decoded ID against a bounded map of exact `scene_paint` snapshots; no high bits or latest-frame inference is allowed. Evicted scenes fail closed. Each `native_bind` retains the exact scene snapshot and decoded quad geometry. Each `native_present` retains the returned scene ID, PID/TID/HWND/raw swapchain, distinct AppFrameId, HRESULT, native QPC brackets, enabled provider keyword bits and all three write statuses. Zero write status alone does not prove collection.

The parent TerminalElement hook must call `native::terminal_paint_bounds(pane, Bounds<Pixels>, Size<Pixels>, scale: f32)` immediately after the same paint's `terminal_paint` call, passing actual painted pane bounds, actual client viewport and window scale. The public forwarding API in `perf_native.rs` and its TerminalElement invocation are parent-owned integration. Every pane must supply geometry and immutable content/selection state, including cached panes; otherwise normalization emits audit errors. Dimensions must describe the painted grid and actual PTY geometry convergence, rather than infer rectangles from pane count. Signatures contain no cell text. The once-only finalizer is registered using `on_app_quit` before window initialization: it stops workload, drains/joins the bounded sidecar writer, writes and flushes `probe-summary.json`. Runtime errors, premature user close, writer errors and dropped records remain failed; reports never set `r6_pass`.

An additional explicit normalized identity source is `verified_presentmon_app_frame`. Its key is `(ProcessID, raw SwapChainAddress, positive AppFrameId)` with exact CSV `FrameId == AppFrameId`. IDs must be unique across displayed and undisplayed rows, native markers must have keywords 0x21 enabled and successful statuses/HRESULT, and each binding must carry complete pane geometry/signatures. Restrict to the capture's exact HWND/PID and one swapchain/target monitor. Stock PresentMon 2.6.0 must run with `--track_frame_type --track_app_timing --write_frame_id`. Its documented `CPUStartQPC + DisplayLatency × frequency / 1000` gives the application frame's displayed time on the composed path. Raw zero `PresentId`/source/layer fields remain archived in `raw_display_identity`; they are not fabricated kernel identities. This extension measures OS-reported display timing, retaining the existing estimation/HAGS/occlusion limits. The older `verified_etw_present_bridge` tuple contract is preserved.

```powershell
python scripts/perf/normalize-native.py metadata.json presentmon.csv probe-events.jsonl probe-summary.json --output revisions.jsonl
```

Normalization creates a new JSONL file and returns 2 when it contains `audit_error` records. Attach that file through the existing finalizer so its hash and the raw native sidecar/final summary hashes are checked during analysis. Analysis recomputes normalization from those hashed raw artifacts and rejects mismatched normalized rows; the identity-source label alone is insufficient. Normalization never edits capture metadata or raw files. It preserves controls separately, retains unmatched posts and distinguishes posting from uniquely coordinate-matched dispatch. Each non-control receipt may use only a changed painted state within its interval before the subsequent receipt, with the same `latest_receipt_seq`; sequence allocation alone cannot establish state. Wheel requires a changed display offset, selection requires a changed rendered selection signature, and resize requires changed painted geometry/grid. The previous state must have actual CSV display evidence before dispatch. Coalesced/unpainted states, missing markers, ambiguous IDs, incomplete pane state and unchanged applicable state remain explicit audit failures. Repeated Present IDs for the same Scene carry the same visible revision and cannot manufacture demand updates.

Executed for this extension: `cargo check --features performance-probe` passed; `python scripts/perf/test-analyze-presentmon.py` passed all **91** tests; `cargo test --features performance-probe --bin tty7-app terminal::perf_native::scene_identity::tests --no-default-features` ran and passed **3** decoder tests (2012 unrelated tests filtered out); PowerShell parsed the changed capture script without errors. An earlier test invocation reached the 60-second tool timeout; a separate owned test invocation completed and supplied the result above. Python synthetic tests verify the new contract and failure cases alongside the original 37 tests. Their success establishes parser behavior only. Live marker receipt, exact geometry/cached-pane integration, the full matrix and endurance remain required before any R6 claim.
