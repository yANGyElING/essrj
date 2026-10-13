# Exact terminal scene to Windows display bridge: implementation research

Research date: 2026-10-02. Scope: implementation research for the existing authorized build; no product or tool implementation is included here. The existing elevated collector host PID 18240 was not inspected, controlled, elevated, or stopped. No window was focused or captured.

## Recommendation and acceptance boundary

Implement **the official Intel-PresentMon application provider, immediately before GPUI's actual DXGI Present, plus a narrowly extended PresentMon 2.6.0 console collector that exports the exact association and carries display identity through its existing DWM dependency graph**. Keep the ordinary official executable as the reference decoder. This uses the official consumer's backend event tracking instead of independently reimplementing Windows presentation analysis in TraceEvent.

The official provider already supplies the missing explicit application frame identifier. However, the stock CLI alone is insufficient for the current strict parser on all windowed presentation paths: it propagates DWM display timestamps to surviving application presents but does **not** propagate DWM `ReportedPresentIds`. Consequently an application frame can have a valid displayed timestamp but zero/default display-layer metadata. Copying those defaults into `revisions.jsonl` would manufacture identity.

This is a concrete source-backed recipe, **not a verified running bridge**. R6 stays pending until a native capture proves the chain on this Windows/driver/display combination, including the required DxgKrnl event version. If the target path never emits the required display IDs, this exact schema cannot pass. Do not substitute DXGI counters, a nearest timestamp, or desktop capture acquisition time.

## Official sources actually examined

All PresentMon implementation claims below refer to **GameTechDev/PresentMon tag `v2.6.0`**, matching the downloaded official executable, rather than an unpinned main branch. Publisher: Intel / GameTechDev; individual implementation files retain their Intel and, where applicable, NVIDIA copyright notices. Access date: 2026-10-02. A release-publication date and tag commit SHA were not independently retrieved; the GitHub API was rate-limited. No claim is made about a newer release.

Downloaded official source archive: <https://codeload.github.com/GameTechDev/PresentMon/zip/refs/tags/v2.6.0>. Local scratch archive `target/tmp/perf-tools/bridge-research/PresentMon-v2.6.0.zip`, SHA256 `b9bfb884849bc147014478de9b5a40d296cdf21777a84f91136be738f5dec83b`. This is a locally measured reproduction hash, not a publisher checksum. Extracted source is under `target/tmp/perf-tools/bridge-research/PresentMon-2.6.0/`.

| Source | Verified fact / short original quote |
| --- | --- |
| [Provider README](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/Provider/README.md) | “Installing the manifest is not required for the provider to create and send events to PresentMon.” Copy `PresentMonProvider.h` and `.cpp`; no installer, service, manifest installation, or user configuration change is necessary. |
| [Provider header, lines 48–62](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/Provider/PresentMonProvider.h#L48) | `PresentFrameType` “should be called before calling each Present(), on the same thread as the Present() call”; `appFrameId` identifies the matching application timing data. |
| [Provider implementation, lines 253–277](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/Provider/PresentMonProvider.cpp#L253) | Four-argument overload writes event version 1 with `frameId`, `uint8_t frameType`, `appFrameId`. |
| [Intel provider event header](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/ETW/Intel_PresentMon.h) | Exact GUID, event descriptors, packed payload structs. The source suffix `_2` denotes the second schema; its actual ETW `Version` is **1**, not 2. |
| [Consumer, lines 2677–2755](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/PresentMonTraceConsumer.cpp#L2677) | `RuntimePresentStart` calls `ApplyPresentFrameType` before tracking the new runtime present; runtime Stop obtains application timing by its nonzero explicit ID. |
| [Consumer, lines 3163–3188 and 3565–3578](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/PresentMonTraceConsumer.cpp#L3163) | Pending marker is keyed by ETW thread ID, consumed once, and sets `FrameId` and `AppFrameId` on that exact `PresentEvent`. |
| [Consumer, lines 3823–3892](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/PresentMonTraceConsumer.cpp#L3823) | Nonzero `appFrameId` performs `(appFrameId, processId)` lookup. Zero-ID fallback finds “closest to (but earlier than)” Present start; the comment explicitly calls this “a hack”. **That fallback is prohibited for this bridge.** |
| [Consumer, lines 1411–1494](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/PresentMonTraceConsumer.cpp#L1411) | Exact display IDs come from `MMIOFlipMultiPlaneOverlay3_Info`, version >=8, joined by `FlipSubmitSequence`, not from `GetLastPresentCount`. |
| [Consumer, lines 2171–2298](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/PresentMonTraceConsumer.cpp#L2171) | First completion flushes startup presents. During DWM completion all but the latest dependent composed present per HWND are discarded; survivors receive parent `Displayed` timestamps. No `ReportedPresentIds` propagation exists there. |
| [FrameData conversion, lines 64–81](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/IntelPresentMon/CommonUtilities/mc/MetricsTypes.cpp#L64) | `appFrameId` is copied. Display identity selects the first `ReportedPresentIds` entry if available; otherwise fields remain defaults. Do not rely on the arbitrary first entry for multiple planes. |
| [CSV output, lines 647–669 and 1098–1115](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentMon/CsvOutput.cpp#L647) | `AppFrameId` appears only when **both** `mWriteFrameId` and `mTrackAppTiming` are true. |
| [Command-line parser, lines 473–483](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentMon/CommandLine.cpp#L473) | Accepts `--track_frame_type`, `--track_app_timing`, `--write_frame_id`; last flag is not shown by this executable's ordinary help. |
| [Console schema](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/README-ConsoleApplication.md#csv-columns) | `PresentId` belongs to the reported `VidPnSourceId` / `LayerIndex`; `DisplayLatency` is CPU-start to display; `DisplayedTime` is duration. |

This route uses the **provider shipped in v2.6.0**, not the separate PresentMon service/client SDK. The provider header defines no separate semantic SDK version or runtime callback API for reporting display completions back to the application. The callbacks that matter are the Windows ETW provider enable callback and the collector's event-record consumer; do not invent an application-facing “display callback”.

## Exact API and payload contract

Provider GUID: `ECAA4712-4644-442F-B94C-A32F6CF8A499`.

Use these public C++ functions, with tiny `extern "C"` wrappers if called from Rust:

```cpp
PresentMonProvider* PresentMonProvider_Initialize();
ULONG PresentMonProvider_PresentFrameType(
    PresentMonProvider*, uint32_t frameId,
    PresentMonProvider_FrameType frameType, uint32_t appFrameId);
ULONG PresentMonProvider_Application_PresentStart(PresentMonProvider*, uint32_t frame_id);
ULONG PresentMonProvider_Application_PresentEnd(PresentMonProvider*, uint32_t frame_id);
void PresentMonProvider_ShutDown(PresentMonProvider*);
```

`PresentMonProvider_FrameType_Original = 1`. Allocate a new nonzero uint32 ID for **every actual Present invocation** and use it for both `frameId` and `appFrameId`. Map that Present ID explicitly to a full scene ID in the application's sidecar. Re-presenting the same scene gets a new Present ID mapped to the old scene; it is not a changed-visible revision. Avoid reuse and wrap for the entire capture. The sentinel's low-24-bit ID is a different namespace.

| Event | ID / Version / keyword | Packed payload, in wire order |
| --- | --- | --- |
| `PresentFrameType_Info_2` | `1 / 1 / 0x1` | `FrameId: uint32`, `FrameType: uint8`, `AppFrameId: uint32` (9 bytes) |
| `AppPresentStart_Info` | `56 / 0 / 0x20` | `FrameId: uint32` |
| `AppPresentEnd_Info` | `57 / 0 / 0x20` | `FrameId: uint32` |
| `AppRenderSubmitStart_Info`, `AppRenderSubmitEnd_Info` | `54`, `55 / 0 / 0x20` | `FrameId: uint32` |
| `AppSimulationStart_Info`, `AppSimulationEnd_Info` | `52`, `53 / 0 / 0x20` | `FrameId: uint32` |
| `AppInputSample_Info` | `58 / 0 / 0x20` | `FrameId: uint32`, `InputType: uint32` |

The latter render/simulation events are optional and must only describe real corresponding work. `AppInputSample` supports unspecified, mouse click, keyboard click; it is not an exact wheel/selection/resize identity contract. Keep actual HWND dispatch QPC and scene-state matching in the native probe. Do not use `--track_pc_latency`: that code invokes the zero-ID heuristic and does not establish scene identity.

Provider initialization uses `EventRegister`; official `EnableCallback` receives `SourceId`, `ControlCode`, `Level`, `MatchAnyKeyword`, `MatchAllKeyword`, filter descriptor, and context, then controls enabled event bits. `WriteEvent` returns `ERROR_SUCCESS` **even if the event is disabled**. Thus an application write result of zero is not evidence that a collector recorded the marker. Audit receipt is mandatory; record every write failure and fail the bridge on missing receipts. One authorized collector session should own this instrumentation; avoid competing Intel-provider enable/disable sessions.

## Attach the immutable native scene to the actual renderer

Pinned source inspected locally: `D:/Apps/Scoop/persist/rustup-msvc/.cargo/git/checkouts/zed-ae6c6d17a0373988/ece710e/crates/gpui_windows/src/directx_renderer.rs`. `present()` calls `.Present(0, DXGI_PRESENT(0))` at line 225. `draw(&Scene, ...)` renders `scene.batches()` and calls `self.present()` at line 355. Device-loss skip at the start of `draw()` returns without presenting.

Use a **repo-local copy of this pinned `gpui_windows` crate** wired by a Cargo patch. Do not edit the shared Cargo checkout. Enable the hook only for the explicitly configured isolated PID/HWND. The minimum metadata transport can use the sentinel primitives already inside the exact `Scene` passed to `draw`, avoiding a cross-crate global “latest scene” guess:

1. In `draw`, inspect the supplied `scene.quads` (public `Scene.quads` and public `Quad.bounds`, `background`, `order`, `content_mask` verified in pinned `gpui/src/scene.rs`, lines 27–32 and 484–496). Decode only the expected 26-cell strip, using the probe's origin and recorded scale: cell 0 white, cell 1 black, cells 2–25 low-24-bit scene ID. Validate exact strip geometry, opaque solid colors, masks, and drawing order/overlap; ambiguity or missing cells produces an unbound Present, never the last known ID.
2. Match that decoded value to exactly one full `scene_paint.frame_id` from this same process/epoch. Bound capture to fewer than 2^24 scene allocations; reject collision/wrap. Retain the decoded primitive description and full immutable scene-state record as provenance. This is **CPU scene identity transport**, not a claim that reading the quads observed desktop pixels. The displayed claim comes later from ETW for the GPU Present that renders those very primitives.
3. Carry the decoded scene ID as a local argument into `present`, after all scene batches succeeded. Immediately around the actual native call, on the same thread, perform `Application_PresentStart(id)`, `PresentFrameType(id, Original, id)`, actual `.Present(...)`, `Application_PresentEnd(id)`. No other Present, thread handoff, pending marker overwrite, or reentrant rendering may occur between the marker and native call. Save PID/TID/HWND, swapchain interface address, epoch, per-Present ID, full scene ID, QPC brackets, HRESULT and provider write statuses in bounded sidecar records.
4. Present flags remain the real flags. On device loss, a draw error, resize/recreation or skip-without-Present, log the failure/epoch and do not emit a successful bridge record. ETW verifies the actual `pIDXGISwapChain`; raw pointer values are not portable across epochs.

A more invasive typed `Scene` metadata field can replace sentinel decoding if desired, but is unnecessary for the minimum route. Whichever transport is chosen, never sample `JOURNAL.frame` at Present and assume it identifies the passed Scene: cached scenes and repaint scheduling can invalidate that assumption.

Current native records inspected in `src/terminal/perf_native/native.rs` include `scene_paint.qpc`, `frame_id`, `pane_states_complete`, per-pane `content_signature`, `selection_signature`, dimensions, offset/history, scale and sentinel origin. Do **not** normalize an incomplete pane snapshot. The hook must carry the prepared paint state of every rendered pane, including cached primitives, and the actual pane rectangles/client dimensions/DPI/PTY grid needed for resize signatures. The current columns/rows plus sentinel origin alone are not a complete pixel-geometry proof. Selection signatures must cover the actual rendered overlay; verify the upstream `TerminalElement::paint` hook derives them from that paint's immutable cells/overlay, not live terminal state. Compose deterministic per-scene signatures for scroll, selection and resize, including relevant state for all panes. An unchanged signature cannot satisfy a changed input.

## Exact Windows event chain and collector extension

Reuse these v2.6.0 callback/API entry points:

- `PMTraceSession::Start(etlPath, sessionName, enableProviders)`; `etlPath != nullptr` is offline decode. Live mode uses its own unique session in the existing authorized collector host.
- `PresentData/PresentMonTraceSession.cpp::EventRecordCallback(EVENT_RECORD*)` obtains `PMTraceSession` via `UserContext` and dispatches to `HandleIntelPresentMonEvent`, `HandleDXGIEvent`, `HandleDXGKEvent`, `HandleWin32kEvent`, `HandleDWMEvent`. Hook audit output here and at the association/completion sites; preserve integer event-header QPC.
- `PMTraceConsumer::DequeuePresentEvents(vector<shared_ptr<PresentEvent>>&)`; inspect `IsLost`, `PresentFailed`, `FinalState`, `Displayed`, `AppFrameId`, and display identities. Output-thread filtering otherwise silently omits lost/failed records.
- `PMTraceSession::QueryEtwStatus(EtwStatus*)` and session loss counters: retain `mEtwEventsLost`, `mEtwBuffersLost`, `mNumOverflowedPresents` and fail incomplete evidence rather than silently shrinking the sample set.

| Provider / GUID | Relevant events and actual payload names |
| --- | --- |
| `Microsoft-Windows-DXGI` / `CA11C036-0102-4A2D-A6AD-F03CFED5D3C9` | `Present_Start` ID `0x2a`, v0: `pIDXGISwapChain`, `Flags`, `SyncInterval`; `Present_Stop` ID `0x2b`, v0: `Result`. Header PID/TID binds marker/start/stop; timestamps only check ordering. |
| `Microsoft-Windows-DxgKrnl` / `802EC45A-1E99-4B83-9920-87C98277BA9D` | `QueuePacket_Start` ID `0xb2`, v1 / alternate `0xf4`: `hContext`, `SubmitSequence`, `PacketType`, `bPresent`; `PresentHistory_Start` `0xab` / detailed `0xd7`: `Token`, `Model`, `TokenData`; `PresentHistory_Info` `0xac`: `Token`. Retain the event version actually observed. |
| Same DxgKrnl provider | `MMIOFlipMultiPlaneOverlay3_Info` ID `0x182`, **version >=8**: `VidPnSourceId: uint32`, `PlaneCount: uint32`, `PresentId: uint64[PlaneCount]`, `LayerIndex: uint32[PlaneCount]`, `FlipSubmitSequence: uint32`. This yields display-layer identities for the Present found by exact submit sequence. |
| Same DxgKrnl provider | `MMIOFlipMultiPlaneOverlay_Info`: `FlipSubmitSequence`, optional `FlipEntryStatusAfterFlip` (version >=2); `VSyncDPC_Info` ID `0x11`: `FlipFenceId`; `VSyncDPCMultiPlane_Info` ID `0x111` and `HSyncDPCMultiPlane_Info` ID `0x17e`: `PlaneCount`, `ScannedPhysicalAddress` or version-dependent `PresentIdOrPhysicalAddress`, `FlipEntryCount`, `FlipSubmitSequence`. Official consumer chooses MMIO or sync-DPC screen time according to flip status. |
| `Microsoft-Windows-Win32k` / `8C416C79-D49B-4F01-A467-E56D3AA8234C` | `TokenCompositionSurfaceObject_Info` `0xc9`, v1: `CompositionSurfaceLuid`, `PresentCount`, `BindId`; `TokenStateChanged_Info` `0x12d`, v1 records whether the surface entered the DWM frame. These counts are **not** PresentMon's display `PresentId`. |
| `Microsoft-Windows-Dwm-Core` / `9E9BBA3C-2E38-40CB-99F4-9E8281425164` | `SCHEDULE_SURFACEUPDATE_Info` `0xc4`: `luidSurface`, `PresentCount` (legacy alias `OutOfFrameDirectFlipPresentCount`), `bindId`; `SCHEDULE_PRESENT_Start` `0xf` establishes DWM present PID/TID. |

Exact causal sequence:

```text
immutable scene + signatures
  -> renderer's unique appPresentId -> Intel marker on actual Present thread
  -> DXGI Present_Start/Stop -> official PresentEvent
  -> direct flip: QueueSubmitSequence -> kernel display tuple -> screen QPC
  OR composed flip:
     surface token (LUID, PresentCount, BindId) -> SCHEDULE_SURFACEUPDATE
     -> mPresentsWaitingForDWM -> DWM flip DependentPresents
     -> latest surviving app present for HWND
     -> parent DWM QueueSubmitSequence -> kernel display tuple -> screen QPC
```

Implement only these collector changes on top of the pinned official consumer:

1. Audit the consumed Intel marker with its PID/TID, event schema, `FrameId`, `AppFrameId`, associated runtime start/stop, swapchain and immutable internal present-object key. The upstream pending map is keyed only by TID; the audit must additionally enforce PID/process epoch, one marker per immediate DXGI invocation, and no fallback-created `Runtime::Other` object. Missing/reordered/overwritten markers invalidate the affected capture. Nonzero IDs must be known in the application sidecar.
2. At direct-display identity creation, retain **all** `ReportedPresentIds`, source event payload/version and submit-object association. The upstream `FindPresentBySubmitSequence` searches contexts and is not an application-supplied global ID: audit the chosen object/context and reject unresolved ambiguity. Select only the proven target display source/plane; never use the first array entry by default. Retain the renderer adapter LUID and compare it with the target `QueryDisplayConfig` path's adapter/source identity; source IDs on an unproven adapter must not be treated as the target monitor.
3. In the existing `CompletePresent` DWM branch, **after** its per-HWND discard decision, carry the parent identity/provenance to each surviving target dependent present alongside the `Displayed` timestamp. Prefer a separate `BridgeDisplayIdentity` field with parent object key/PID/TID/start QPC/submit sequence/source-event reference. Copy only the tuple shown to correspond to that target monitor and timestamp. Preserve the child's original application PID/swapchain/app ID. Do not copy metadata to discarded/IsLost children. Do not describe a DWM tuple as a kernel flip owned by the application.
4. At `FrameData::CopyFrameData`, use the verified single direct tuple or the verified single DWM fallback tuple for normalized target CSV output; preserve which branch produced it in the audit. Multiple unexplained planes/displays, absent tuples, or timestamps inconsistent with the parent remain pending. If a child's exact direct tuple exists, do not replace it merely because a DWM parent exists.
5. Emit raw audit JSONL for every target Present, including undisplayed, startup-lost, failed and unmatched rows, plus explicit marker/submit/token/parent/tuple edge records. Store relevant ETW event descriptors, integer header fields and payload bytes or lossless typed fields as provenance; retain only the isolated target chain and the DWM/kernel records necessary for that chain. No screenshots or terminal cell text are required. Hash audit, native sidecar, CSV, source pin, extended collector executable and patch diff. Do not relabel the extended executable as the unmodified official release.

The official consumer's DWM dependency edge is a concrete surface-token relationship, not a QPC-nearest join. Nevertheless it needs runtime validation on DirectComposition: if this pinned path does not expose a correct HWND/surface relationship, do not attach a tuple based on the last DWM frame or enumerate a list of guessed alternative chains.

## CSV and normalized bridge output

Extend the existing capture arguments with:

```text
--track_frame_type --track_app_timing --write_frame_id
```

Retain `--process_id <isolated PID> --v2_metrics --qpc_time --write_display_metadata`, the existing unique session name/bounded capture, and CPU/GPU/display tracking. Do not exclude dropped frames. `--write_frame_id` is parsed by both the inspected source and installed binary although omitted from ordinary help: an offline invocation with a deliberately nonexistent ETL accepted it and reached file-open failure (exit 6), with no live session. **`--track_app_timing` alone does not emit AppFrameId.**

Verified v2 CSV columns relevant here: `ProcessID`, `SwapChainAddress`, `VidPnSourceId`, `LayerIndex`, `PresentMode`, `FrameType`, `CPUStartQPC`, `CPUBusy`, `GPUBusy`, `DisplayLatency`, `DisplayedTime`, `PresentId`, `FrameId`, `AppFrameId`, plus `InstrumentedLatency` when app timing is tracked. `--track_pc_latency` would add `PCLFrameId`, but is not an acceptable identity mechanism. `--write_display_time` exists in source as an optional display-time column; its CSV representation is milliseconds, not integral raw screen QPC.

Use exact `AppFrameId` to join CSV to the renderer's per-Present mapping and then its full immutable `scene_paint`. Use the audited display tuple to create the existing parser contract:

```json
{"kind":"frame","revision":41,"scene_qpc":1103000000100,"swapchain":"0x1234","vidpn_source_id":0,"layer_index":0,"present_id":591,"identity_source":"verified_etw_present_bridge","visible_state":{"scroll":"actual-viewport-signature","selection":"actual-overlay-signature","resize":"actual-grid-and-pixel-geometry-signature"}}
```

Here `revision` is the real interaction-state revision supported by the immutable scene; it is not automatically `AppFrameId` or `latest_receipt_seq`. Inputs must name the resulting actual state/signature and true dispatch QPC. Preserve separate present IDs, scene IDs, input IDs and capture/process epochs in the raw bridge audit even though this normalized row has fewer fields.

Save raw integral screen QPC from `PresentEvent.Displayed` in the bridge audit. For stock-schema analysis use `CPUStartQPC + DisplayLatency * qpc_frequency / 1000` and cross-check against that raw screen QPC within the CSV's four-decimal-millisecond rounding bound. `CPUStartQPC` is an estimated frame CPU start and is **not** the DXGI start key. The source renders durations with `%.4lf`; use decimal/integer arithmetic during normalization, with a documented rounding tolerance of half a final decimal unit converted to ticks plus tick rounding. Do not invent extra timestamp precision.

The parser currently rejects any repeated `(swapchain, source, layer, present)` among displayed CSV rows and requires one surface. A bounded single-window/single-display trace with one surviving app present per composed display should meet that contract only if the audit proves uniqueness. Repeated display occurrences or ambiguous reused IDs need a separately reviewed schema extension using epoch/occurrence identity; silently dropping duplicate rows is not a workaround.

## Missing and coalesced work

- **First/warm frame:** `CompletePresent` explicitly marks startup queued presents lost at first successful completion to synchronize providers. OutputThread omits them. Preserve the audit's startup category; begin measured input only after marker, DXGI start/stop, surface/submit identity and at least consecutive displayed frames are verified. Do not map the first visible desktop image to the first sidecar scene by position. Warmups outside the measured interval remain archived.
- **Many presents, one display:** each actual Present has its own marker/ID; the official consumer discards earlier composed presents for the same HWND. Their CSV `DisplayedTime`/`DisplayLatency` are `NA` if emitted, and their audit says undisplayed. Only the surviving scene can satisfy input. Do not carry the survivor's display time back to all earlier scenes.
- **Cached scene or repeated present:** preserve same immutable scene state; a new per-Present ID does not mean new terminal content. The same rendered state cannot manufacture a new visible update.
- **Coalesced WM_MOUSEMOVE/native resize:** a post is not a dispatch. Preserve `input_unmatched` and unreceived posts; derive latency from actual unique receipt. If inputs dispatch but intermediate states never paint/display, those intermediate revisions have no exact match. Preserve missing samples; the current parser must remain pending. Any contract change to latest-state coalescing needs explicit demand/state semantics, not assignment to the next convenient frame.
- **Tail:** frame-type tracking defers completion until a subsequent identity for that display layer; v2 metrics also need later display for duration. Continue genuine warm/drain presents beyond the measured interval while the window remains alive. Never fill the final frame's missing duration/timestamp from a CPU timer.
- **System activity/occlusion:** keep the window isolated and visible without moving focus or other windows. Record target ownership/title/monitor checks; invalidate hidden/minimized/occluded/ambiguous frames. ETW reports presentation, not whether another window covered the terminal. Before/after visibility checks alone cannot exclude brief occlusion during measurement.

## Runtime verification recipe (not run in this research)

1. Build the repo-local renderer/provider wrapper and pinned collector extension. Source review verifies metadata is decoded from the exact `Scene` rendered into that swapchain, and signatures come from those same painted panes. Test malformed/duplicate/wrapped sentinel primitives and marker overwrite/loss as rejection cases.
2. In the already authorized admin collector host, collect only a new isolated probe through a bounded session. Archive all raw data and extension provenance. This document does not authorize any new elevation, session stopping, or process control.
3. For a short deterministic alternating viewport/selection/geometry workload, audit every accepted row: full scene -> distinct app marker -> same PID/TID DXGI start and successful Stop -> actual submit/token chain -> direct tuple or surviving DWM parent tuple -> exact integer screen QPC -> identical CSV `AppFrameId` and tuple. Observe actual event versions and zero loss counters. No absent edge is repaired using timestamps.
4. Exercise several presents before a display, cached/repeated content, first-frame startup, rapid coalesced moves, native resize and final drain. Confirm undisplayed/unchanged/unreceived states cannot pass. Check strict tuple uniqueness and monitor identity. Synthetic parser success alone does not satisfy this test.
5. Preserve official reference decode of a bounded ETL if the authorized collector infrastructure can produce one; otherwise preserve the extension's lossless raw event/edge audit and its deterministic offline replay. Use `PMTraceSession::Start(etlPath, ...)` or stock `--etl_file` without retiming. Raw stock output may lack composed child display metadata; its `AppFrameId`/screen timing should still agree. The extension must explain every added tuple by a retained parent edge, not merely a matching time.
6. Only after this verification label normalized rows `verified_etw_present_bridge`, attach them with the existing finalization mechanism, and run strict analysis. Then perform the actual baseline/final matrix/endurance; no performance result follows from the bridge design itself.

## Why Desktop Duplication is not the selected shortcut

Microsoft's [DXGI_OUTDUPL_FRAME_INFO](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/ns-dxgi1_2-dxgi_outdupl_frame_info) documentation, publisher Microsoft, accessed 2026-10-02, defines `LastPresentTime` as “The time stamp of the last update of the desktop image” obtained with `QueryPerformanceCounter`. It defines `AccumulatedFrames > 1` as multiple desktop updates while the application processed the previous update; pointer-only updates have zero LastPresentTime. [AcquireNextFrame](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-acquirenextframe) returns a desktop image update, not a target swapchain `PresentId`.

A transient GPU copy of only the isolated window's sentinel ROI could independently check desktop pixels without saving or mapping other desktop content. But crop read QPC, `LastPresentTime`, or `AccumulatedFrames == 1` alone does not prove physical scanout or exact ETW Present identity. Skipped/accumulated images cannot reconstruct undisplayed scenes. Consequently this is optional visual corroboration with an explicit capture/privacy boundary, not the selected identity bridge; do not add capture to the current task or promote PrintWindow output to visible evidence.

Even the selected ETW route measures OS/GPU-reported presentation timing. It is not a photon sensor and cannot prove panel response or per-pixel scanout arrival. Retain PresentMon's documented timing/HAGS limitations and the actual visibility/monitor constraints when reporting results.

## Research verification actually performed / remaining unknowns

Performed: read the repository's strict parser contract and native scene journal; read pinned GPUI Windows renderer and public scene primitive fields; download/extract official v2.6.0 source; inspect provider payloads, exact-ID and heuristic branches, DWM dependencies/discard logic, startup logic, display IDs, event callback routing and CSV gates; fetch the two Microsoft duplication documents; run official executable `--help`; run an **offline nonexistent-ETL argument probe**, which exited 6 with `file not found` after accepting the hidden flag. GitHub tree API failed due to rate limit; the first archive operation hit a tool timeout during extraction, and a later extraction completed. A guessed raw header URL returned 404; the archive's real `Intel_PresentMon.h` was used.

Not performed: provider-wrapper compilation, extended collector build, renderer modifications, live ETW capture, actual desktop/GPU/scanout observation, test suite, performance analysis or thresholds. No test is claimed passed. Unknowns that the first runtime probe must resolve: whether the actual driver emits event `0x182` version >=8 for this DirectComposition path; whether a unique relevant DWM plane/source and HWND/surface-token edge can be recovered; whether any context/tuple ambiguities arise; whether current cached-pane/geometry/selection journaling is complete; continuous occlusion and target mode evidence. Missing facts remain pending rather than becoming a weakened pass.
