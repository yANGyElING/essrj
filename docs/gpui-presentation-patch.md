# GPUI Windows presentation probe patch

This directory vendors only `crates/gpui_windows` from the existing fork checkout `ece710e` at `D:/Apps/Scoop/persist/rustup-msvc/.cargo/git/checkouts/zed-ae6c6d17a0373988/ece710e`. All build/shader/source files were copied. The upstream `LICENSE-APACHE` relative-link placeholder is materialized from that checkout's root Apache license. No shared Cargo cache source was edited.

The standalone manifest expands workspace registry dependencies with the same versions/features and uses `https://github.com/l0ng-ai/zed`, branch `tty7`, for `gpui`, `collections`, and `util`, preserving the source identity of the existing root patch. Cargo.lock must continue pinning that fork to the existing commit; the branch declaration does not itself pin a new build. `windows-sys 0.61` is a new optional dependency for the probe only.

## Parent integration

Add to the root manifest (the delegated implementation does not modify it):

```toml
[patch."https://github.com/l0ng-ai/zed"]
gpui_windows = { path = "vendor/gpui_windows" }

# Merge into the existing Windows target dependency table:
[target.'cfg(windows)'.dependencies]
gpui_windows = { git = "https://github.com/l0ng-ai/zed", branch = "tty7", default-features = false, optional = true }

# Extend the existing performance-probe feature:
[features]
performance-probe = ["dep:gpui_windows", "gpui_windows/terminal-performance-probe"]
```

Add `vendor/gpui_windows` to root workspace `exclude` if Cargo treats the nested path package as an unlisted member. Keep the root's upstream Zed source patches. Confirm Cargo resolves one `gpui` and one `gpui_windows`; do not add a second incompatible GPUI source.

Register before the isolated workload:

```rust
use gpui_windows::presentation_probe::{install_observer, PresentationObserver, PresentRecord};

impl PresentationObserver for NativeProbe {
    fn bind_scene(&self, scene: &gpui::Scene, hwnd: isize) -> Option<u64> {
        // Check isolated HWND, decode/validate primitives from this exact Scene,
        // and resolve a unique full scene ID in this process/capture epoch.
        self.decode_exact_scene(scene, hwnd)
    }
    fn on_present(&self, record: PresentRecord) {
        self.record_actual_present(record);
    }
}
install_observer(std::sync::Arc::new(native_probe))?;
```

Those two application methods are illustrative; sentinel decoding, target filtering, capture epoch and sidecar ownership belong to the parent's observer. The library writes no sidecars. Registration is once per process and returns a Win32 error status; 183 means already installed. The registration/observer remain alive for the process lifetime, avoiding callbacks through destroyed storage. Do not panic or reenter rendering from either callback; defer expensive processing until after capture. Unselected HWNDs return `None` and still produce explicitly unbound Present records; the parent should retain/filter them without guessing scene identity.

## Binding and ETW contract

After all batches from the immutable `Scene` passed into `DirectXRenderer::draw` succeed, the renderer calls `bind_scene(&Scene, hwnd)` and carries the returned local binding into the native Present wrapper. Draw skips after device loss and drawing errors return before binding/ID allocation. Missing scene binding stays `None`; repeated presents of the same scene each receive a fresh ID. With no installed observer the feature-enabled wrapper calls native Present directly, without allocation or registration. With the feature disabled all probe code/dependency/callback branches compile out.

Each instrumented native invocation allocates one nonzero process-wide uint32 AppFrameId. Exhaustion prevents that invocation with an error before writing markers or calling Present; IDs never wrap/reset/reuse. HRESULT failures remain recorded as actual attempted Presents and are returned through the existing renderer error path. The swapchain address is `IDXGISwapChain1::as_raw()` for the interface on which Present is actually invoked, not a guessed window/global swapchain.

Official wire definitions verified against PresentMon **v2.6.0**:

- [Intel_PresentMon.h](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/PresentData/ETW/Intel_PresentMon.h): GUID `ECAA4712-4644-442F-B94C-A32F6CF8A499`, FrameType ID 1, version 1, channel 0, level 4, opcode 0, task 1, keyword 1. Packed payload is exactly `{u32 FrameId, u8 Original=1, u32 AppFrameId}` in Windows little-endian wire order (9 bytes).
- [PresentMonProvider.cpp](https://github.com/GameTechDev/PresentMon/blob/v2.6.0/Provider/PresentMonProvider.cpp): PresentStart ID/task 56 and PresentEnd ID/task 57, version 0, keyword `0x20`, each containing the same uint32 ID. Enable callback matches the official level/MatchAnyKeyword/MatchAllKeyword filtering. Intel notices and MIT license are retained in `LICENSE-PRESENTMON-MIT`.

Call order on the actual renderer thread is PresentStart, QPC-before, FrameType, DXGI Present, QPC-after, PresentEnd, observer completion. There is no observer callback, thread handoff, other Present or application work between FrameType and DXGI Present. QPC-before includes marker-call overhead; these brackets are native audit metadata, not screen timestamps. The record includes PID/TID/HWND/raw swapchain/HRESULT, all three write statuses, and enabled keyword bits sampled immediately before emission. Disabled writes return zero as the official implementation does; **zero status does not prove receipt**. Enable/disable can race event writes, so even enabled bits plus zero status require collector AppFrameId receipt. One collector should own this provider; the callback snapshot follows the official provider semantics rather than auditing multiple competing sessions.

Use stock PresentMon 2.6.0 `--track_frame_type --track_app_timing --write_frame_id` when testing exact AppFrameId receipt. Application PresentStart/End are included, but no invented simulation/render/input events are emitted. Native scene association alone does not establish display completion, visibility, physical scanout or a kernel PresentId. The parent may evaluate the stock composed-path AppFrameId and DisplayLatency evidence under its separately reviewed parser contract; this patch neither implements a collector nor weakens any schema.

## Frame queue assessment

The pinned renderer uses three swapchain buffers (`BUFFER_COUNT = 3`) and does not set maximum frame latency. A deeper queue can contribute GPU/display latency, but buffer count alone does not measure that contribution. `IDXGIDevice1::SetMaximumFrameLatency(1)` is a candidate for the current D3D11/DXGI-device path; compare real baseline/changed captures and device-recreation behavior before applying it. `IDXGISwapChain2::SetMaximumFrameLatency` with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` requires creation flags, a waitable-handle lifecycle and render scheduling changes (including composition/device-loss compatibility). No queue limit, wait or creation flag is changed here. Parent decides after measurements.

## Verification

Executed: `rustfmt --edition 2024` for the new probe/wire/test files; standalone `rustc --edition 2024 --test vendor/gpui_windows/tests/probe_wire.rs` and its executable: **3 passed** (official 9-byte payload, distinct nonzero IDs/exhaustion without wrap, keyword/level filtering). Temporary test executable removed. Python TOML comparison confirmed every inherited registry version/feature, including the full Windows feature list, matches the pinned fork workspace. Byte comparison confirmed all original crate files are preserved except the manifest, renderer hook, public module export, and materialized Apache license.

A Windows unit test in `presentation_probe.rs` additionally covers no-observer invocation without ID allocation, missing binding without latest-scene fallback, repeated scene/new Present IDs, failed HRESULT records, and completion callback after native invocation. **This test has not been run**; root Cargo wiring/compilation is delegated to the parent. Skipped/error draw paths were inspected in source, not exercised against a GPU. Exact live marker ordering/receipt and display association must be checked in a real capture. No standalone Cargo dependency download, full GPUI build, live ETW capture, collector build, display verification or performance improvement is claimed.

## R6 isolated waitable clock trial (implementation, not performance acceptance)

The earlier queue assessment and verification above describe the original instrumentation patch. This appended trial adds a separate opt-in path. Both `terminal-performance-probe` and an already-installed observer are required, and `TTY7_PERF_WAITABLE_CLOCK` must equal `1` **when the swapchain is created**. Ordinary application creation flags and queue behavior remain unchanged. Install the observer before creating the isolated window. No FPS cap or timed polling is introduced. Existing `TTY7_PERF_MAX_FRAME_LATENCY` remains a separate device-level diagnostic; omit it from the waitable trial because the waitable swapchain uses its own limit.

Both HWND and DirectComposition swapchain creation receive `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`; existing flip-sequential, buffer count, alpha modes, scaling and `Present(0, ...)` remain intact. `IDXGISwapChain2::SetMaximumFrameLatency(1)` must succeed before acquiring the handle. Unsupported creation, queue control, invalid handle, duplication or worker creation returns an explicit error through the existing constructor/draw path; there is no false active configuration or silent unsupported fallback. A healthy-device kernel wait failure returns an explicit clock error; a removed device reports its removal HRESULT. The platform draw error sets the existing `invalidate_devices` flag for clock failures so the normal platform device-recreation path can recover. A failed wait produces at most one failure notification and does not poll a broken slot.

The renderer starts one worker per window/clock epoch at the first draw (when the native window validation number is available). Its shared state contains demand, slot readiness, message coalescing, failure and stop only. The worker owns a duplicated kernel handle plus stop/wake events and integer HWND/validation/epoch values. It owns no Scene, atlas, COM object, GPUI reference or D3D immediate context. A UI-built frame with no ready slot returns before clearing/uploading/drawing/binding/Present; GPUI's existing `rendered_frame.scene` stays the sole retained latest Scene. Multiple demands coalesce into one bit rather than a Scene queue.

The worker uses `WaitForMultipleObjects` with stop first, demand wake second, and the DXGI slot only when demand needs a slot. It posts one `WM_GPUI_FRAME_READY` carrying window validation in WPARAM and renderer epoch in LPARAM. The window rejects a stale validation/epoch and checks current demand/readiness before requesting `RequestFrameOptions { require_presentation: true, force_render: false }`. This submits the current GPUI Scene even when the dirty flag has already been consumed. A successful native Present clears demand/readiness and wakes the worker. An earlier ordinary paint can consume the slot; its queued ready notification then does nothing. A queued notification can also serve a newer demand if that demand has already become ready. Idle demand-free state waits on kernel stop/wake events and does not post or paint. Existing GPUI inactive-window throttling can defer a ready callback, so already-existing ordinary paints retain `require_presentation` while the clock has pending ready demand; the clock does not generate retry paints.

The swapchain resource owns the original returned wait handle. Each worker owns a `DuplicateHandle(..., DUPLICATE_SAME_ACCESS)` copy until it exits, allowing nonblocking UI teardown without closing an in-flight kernel wait. Resize stops the old epoch before releasing render targets, preserves the creation flag in `ResizeBuffers`, retains the original handle for the same swapchain, and starts a fresh worker/epoch on the next draw. Device recreation/disposal stops the clock before releasing resource fields; the UI does not join the worker. All original/duplicate/event handles close exactly once by ownership. Epochs are process-wide, never reused, and fail rather than wrap. HWND reuse therefore cannot apply an old ready notification to a new renderer.

### Public observer integration

`PresentationObserver` gains a default no-op callback, preserving existing implementors:

```rust
fn on_queue_config(&self, config: gpui_windows::presentation_probe::PresentConfig) {
    // Parent records this configuration outside the renderer; do not reenter GPUI.
}
```

`PresentConfig` contains `hwnd`, `swapchain`, `clock_installed`, `clock_epoch` and `maximum_frame_latency`. The renderer emits `{ clock_installed: true, maximum_frame_latency: 1, ... }` only after native queue setup, handle duplication and worker startup succeed. A fresh epoch is reported after resize/recovery. No callback is emitted for a disabled clock; absence of a config is not evidence that the clock was active. Parent must wire and persist this callback before measuring the trial. PresentRecord, Scene/AppFrameId identity, ETW payload, marker ordering, QPC and native HRESULT are unchanged.

### API evidence and remaining validation

Microsoft Learn, Windows SDK DXGI/D3D11 contract (retrieved during this implementation):

- [GetFrameLatencyWaitableObject](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_3/nf-dxgi1_3-idxgiswapchain2-getframelatencywaitableobject), Microsoft: “For every frame it renders, the app should wait on this handle before starting any rendering operations”; explicitly includes the first frame; “When you are done with the handle, use CloseHandle to close it.” Minimum client Windows 8.1. This implementation waits on the background worker and publishes readiness before any UI GPU rendering.
- [DXGI_SWAP_CHAIN_FLAG](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/ne-dxgi-dxgi_swap_chain_flag), Microsoft: latency “must be set with the IDXGISwapChain2::SetMaximumFrameLatency API instead of IDXGIDevice1::SetMaximumFrameLatency”; D3D11 exclusive fullscreen does not support this flag. The trial retains the existing windowed/composition path.
- [ResizeBuffers](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiswapchain-resizebuffers), Microsoft: release all direct/indirect back-buffer references, then re-query with GetBuffer. Existing target/view unbind and recreation remain. The handle is owned at swapchain lifetime, not buffer lifetime; the API pages do **not** explicitly promise resize readiness behavior. Same-swapchain handle reuse and its new worker epoch still require a real Windows resize/DPI/device-loss trial; no such verification is claimed here.

Executed Windows checks: `cargo check -p tty7 -p gpui_windows --features performance-probe --offline` and `cargo check -p gpui_windows --offline` passed. The single-package feature command is rejected because this patched package is excluded from the root workspace; selecting the root package enables its existing `performance-probe` feature. Standalone manifest offline resolution cannot find the cached `origin/tty7` reference, so validation uses the existing root Cargo.lock/source mapping. No manifest features were added.

`cargo test -p tty7 -p gpui_windows --features performance-probe --lib --offline` passed **16 tests**, including four pure scheduling tests, actual Present wrapper binding/ID tests and official wire tests. The first compilation exceeded one 60-second tool call; the subsequent invocation completed and ran the tests. **Execution mistake:** this broad suite also ran upstream `platform::tests::test_clipboard`, which overwrites the system clipboard and does not restore it; no prior clipboard was captured, so restoration cannot be claimed. Future verification must filter to the clock/probe tests to avoid user-state side effects. After the final lifecycle/throttle changes, both compilation modes passed again; the filtered `frame_clock::tests` and `presentation_probe::` runs each passed **4 tests** (8 total) without running the clipboard test.

No app Release build, new app process, live ETW/PresentMon capture or GPU performance comparison was performed by this delegated implementation. R6 remains **not passed**: parent must record config receipt and run baseline/trial scroll p99, real active/idle/inactive windows, HWND/composition variants, opaque/transparent rendering, 192-DPI resize, device recovery/disposal and stale-message/HWND reuse. The target remains matched release scroll p99 <= 33.3 ms; implementation and unit tests alone provide no evidence of improvement.
