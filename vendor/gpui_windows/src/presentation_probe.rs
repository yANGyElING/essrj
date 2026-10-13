//! Opt-in immutable Scene -> actual DXGI Present instrumentation.
//!
//! Wire schema and enable filtering adapted from Intel PresentMon v2.6.0:
//! Provider/PresentMonProvider.cpp (Copyright (C) 2017-2024 Intel Corporation)
//! PresentData/ETW/Intel_PresentMon.h (Copyright (C) 2025 Intel Corporation).
//! Both SPDX-License-Identifier: MIT; see ../LICENSE-PRESENTMON-MIT.
//! EventWrite success alone does not prove collector receipt or display.
use std::sync::{Arc, OnceLock};
use windows_sys::{
    Win32::System::{
        Diagnostics::Etw::*,
        Performance::QueryPerformanceCounter,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
    core::GUID,
};

mod wire;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use wire::{allocate_id, frame_type_payload};

/// Callbacks run on the renderer thread. They must not panic or reenter rendering.
/// Return None for an absent/ambiguous scene; never substitute the latest scene.
pub trait PresentationObserver: Send + Sync + 'static {
    fn bind_scene(&self, scene: &gpui::Scene, hwnd: isize) -> Option<u64>;
    fn on_present(&self, record: PresentRecord);
    fn on_queue_config(&self, _config: PresentConfig) {}
    fn on_input_begin(&self, _input: InputRecord) {}
    fn on_input_end(&self, _input: InputRecord) {}
}

/// Emitted on the window thread only after clock installation succeeds.
#[derive(Clone, Copy, Debug)]
pub struct PresentConfig {
    pub hwnd: isize,
    pub swapchain: usize,
    pub clock_installed: bool,
    pub clock_epoch: usize,
    pub maximum_frame_latency: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PresentStatistics {
    pub count_status: i32,
    pub statistics_status: i32,
    pub last_present_count: u32,
    pub displayed_present_count: u32,
    pub present_refresh_count: u32,
    pub sync_refresh_count: u32,
    pub sync_qpc_time: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct PresentRecord {
    pub scene_id: Option<u64>,
    pub app_frame_id: u32,
    pub qpc_before: i64,
    pub qpc_after: i64,
    pub process_id: u32,
    pub thread_id: u32,
    pub hwnd: isize,
    pub swapchain: usize,
    pub hresult: i32,
    pub statistics: PresentStatistics,
    pub provider_enabled_keywords: u64,
    pub present_start_write_status: u32,
    pub frame_type_write_status: u32,
    pub present_end_write_status: u32,
}

/// Registry-backed native input transport for the isolated probe. No pointer
/// supplied by a window message is dereferenced, and no user window is targeted.
#[derive(Clone, Copy, Debug)]
pub struct InputRecord {
    pub seq: u64,
    pub hwnd: isize,
    pub message: u32,
    pub wparam: usize,
    pub lparam: isize,
}

pub const INPUT_MESSAGE: u32 = 0x0400 + 10;
const MAX_PENDING_INPUTS: usize = 512;

struct Probe {
    observer: Arc<dyn PresentationObserver>,
    handle: REGHANDLE,
    inputs: std::sync::Mutex<std::collections::BTreeMap<u64, InputRecord>>,
    live_inputs: AtomicU32,
}
static PROBE: OnceLock<Probe> = OnceLock::new();

pub fn register_input(input: InputRecord) -> Result<(), u32> {
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::GetWindowThreadProcessId};
    let probe = PROBE.get().ok_or(6u32)?;
    if input.seq == 0 || !matches!(input.message, 0x0200 | 0x0201 | 0x0202 | 0x020a) {
        return Err(87);
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(HWND(input.hwnd as *mut _), Some(&mut pid)); }
    if pid != unsafe { GetCurrentProcessId() } { return Err(5); }
    let mut pending = probe.inputs.lock().map_err(|_| 1359u32)?;
    if pending.contains_key(&input.seq) { return Err(183); }
    if probe.live_inputs.load(Ordering::Relaxed) as usize >= MAX_PENDING_INPUTS { return Err(8); }
    probe.live_inputs.fetch_add(1, Ordering::Relaxed);
    pending.insert(input.seq, input);
    Ok(())
}

pub fn cancel_input(seq: u64) {
    if let Some(probe) = PROBE.get() {
        if let Ok(mut pending) = probe.inputs.lock() {
            if pending.remove(&seq).is_some() { probe.live_inputs.fetch_sub(1, Ordering::Relaxed); }
        }
    }
}

pub(crate) struct InputScope {
    pub(crate) record: InputRecord,
    probe: &'static Probe,
}

impl Drop for InputScope {
    fn drop(&mut self) {
        self.probe.observer.on_input_end(self.record);
        self.probe.live_inputs.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn begin_input(hwnd: isize, seq: u64) -> Option<InputScope> {
    let probe = PROBE.get()?;
    let mut pending = probe.inputs.lock().ok()?;
    if pending.get(&seq)?.hwnd != hwnd { return None; }
    let record = pending.remove(&seq)?;
    drop(pending);
    probe.observer.on_input_begin(record);
    Some(InputScope { record, probe })
}

pub(crate) fn queue_config(config: PresentConfig) {
    if let Some(probe) = PROBE.get() {
        probe.observer.on_queue_config(config);
    }
}

pub(crate) fn observer_installed() -> bool {
    PROBE.get().is_some()
}
// Callback storage has process lifetime, including callbacks during EventRegister.
static ENABLED_KEYWORDS: AtomicU64 = AtomicU64::new(0);
static LAST_ID: AtomicU32 = AtomicU32::new(0);
static INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Register once for this process; no registration occurs until explicitly installed.
/// Err is a Win32 status (183 = already installed). IDs never reset within a process.
pub fn install_observer(observer: Arc<dyn PresentationObserver>) -> Result<(), u32> {
    let _guard = INSTALL.lock().map_err(|_| 1359u32)?;
    if PROBE.get().is_some() {
        return Err(183);
    }
    let mut handle = 0;
    let status = unsafe {
        EventRegister(
            &GUID::from_u128(0xecaa4712_4644_442f_b94c_a32f6cf8a499),
            Some(enable_callback),
            std::ptr::null(),
            &mut handle,
        )
    };
    if status != 0 {
        return Err(status);
    }
    if PROBE.set(Probe { observer, handle, inputs: std::sync::Mutex::new(std::collections::BTreeMap::new()), live_inputs: AtomicU32::new(0) }).is_err() {
        unsafe {
            EventUnregister(handle);
        }
        return Err(183);
    }
    Ok(())
}

unsafe extern "system" fn enable_callback(
    _source: *const GUID,
    control: u32,
    level: u8,
    any: u64,
    all: u64,
    _filter: *const EVENT_FILTER_DESCRIPTOR,
    _context: *mut std::ffi::c_void,
) {
    match control {
        1 => ENABLED_KEYWORDS.store(wire::enabled_keywords(level, any, all), Ordering::Release),
        0 => ENABLED_KEYWORDS.store(0, Ordering::Release),
        _ => {}
    }
}

pub(crate) struct Binding {
    probe: &'static Probe,
    scene_id: Option<u64>,
    hwnd: isize,
}

pub(crate) fn bind_scene(scene: &gpui::Scene, hwnd: isize) -> Option<Binding> {
    let probe = PROBE.get()?;
    Some(Binding {
        probe,
        scene_id: probe.observer.bind_scene(scene, hwnd),
        hwnd,
    })
}

const fn descriptor(id: u16, version: u8, keyword: u64) -> EVENT_DESCRIPTOR {
    EVENT_DESCRIPTOR {
        Id: id,
        Version: version,
        Channel: 0,
        Level: 4,
        Opcode: 0,
        Task: id,
        Keyword: keyword,
    }
}
const START: EVENT_DESCRIPTOR = descriptor(56, 0, 0x20);
const FRAME_TYPE: EVENT_DESCRIPTOR = descriptor(1, 1, 1);
const END: EVENT_DESCRIPTOR = descriptor(57, 0, 0x20);

fn write(probe: &Probe, event: &EVENT_DESCRIPTOR, bytes: &[u8], enabled: u64) -> u32 {
    if enabled & event.Keyword == 0 {
        return 0;
    }
    let mut data: EVENT_DATA_DESCRIPTOR = unsafe { std::mem::zeroed() };
    data.Ptr = bytes.as_ptr() as u64;
    data.Size = bytes.len() as u32;
    unsafe { EventWrite(probe.handle, event, 1, &data) }
}
fn qpc() -> i64 {
    let mut value = 0;
    if unsafe { QueryPerformanceCounter(&mut value) } == 0 {
        return 0;
    }
    value
}

/// No observer callback occurs between the FrameType write and native Present.
/// Exhaustion rejects the invocation before Present rather than reusing any ID.
pub(crate) fn present(
    binding: Option<Binding>,
    swapchain: usize,
    native_present: impl FnOnce() -> i32,
) -> Result<i32, u32> {
    present_with_statistics(binding, swapchain, native_present, || PresentStatistics {
        count_status: -1, statistics_status: -1, ..Default::default()
    })
}

pub(crate) fn present_with_statistics(
    binding: Option<Binding>,
    swapchain: usize,
    native_present: impl FnOnce() -> i32,
    query_statistics: impl FnOnce() -> PresentStatistics,
) -> Result<i32, u32> {
    let Some(binding) = binding else {
        return Ok(native_present());
    };
    let id = allocate_id(&LAST_ID).ok_or(534u32)?;
    let enabled = ENABLED_KEYWORDS.load(Ordering::Acquire);
    let pid = unsafe { GetCurrentProcessId() };
    let tid = unsafe { GetCurrentThreadId() };
    let payload = frame_type_payload(id);
    let start_status = write(binding.probe, &START, &id.to_le_bytes(), enabled);
    let before = qpc();
    let frame_status = write(binding.probe, &FRAME_TYPE, &payload, enabled);
    let result = native_present();
    let after = qpc();
    let end_status = write(binding.probe, &END, &id.to_le_bytes(), enabled);
    let statistics = query_statistics();
    binding.probe.observer.on_present(PresentRecord {
        scene_id: binding.scene_id,
        app_frame_id: id,
        qpc_before: before,
        qpc_after: after,
        process_id: pid,
        thread_id: tid,
        hwnd: binding.hwnd,
        swapchain,
        hresult: result,
        statistics,
        provider_enabled_keywords: enabled,
        present_start_write_status: start_status,
        frame_type_write_status: frame_status,
        present_end_write_status: end_status,
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Observer(std::sync::Mutex<Vec<PresentRecord>>);
    impl PresentationObserver for Observer {
        fn bind_scene(&self, _: &gpui::Scene, _: isize) -> Option<u64> {
            None
        }
        fn on_present(&self, record: PresentRecord) {
            self.0.lock().unwrap().push(record);
        }
    }
    #[test]
    fn absent_observer_and_missing_binding_preserve_actual_invocation() {
        // No EventRegister, collector, swapchain or GPU required. Disabled writes
        // use the official successful-no-op semantics and must retain enable=0.
        let prior = LAST_ID.load(Ordering::Relaxed);
        assert_eq!(present(None, 0, || -1), Ok(-1));
        assert_eq!(LAST_ID.load(Ordering::Relaxed), prior);
        let observer = Arc::new(Observer(std::sync::Mutex::new(Vec::new())));
        let probe = Box::leak(Box::new(Probe {
            observer: observer.clone(),
            handle: 0,
            inputs: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            live_inputs: AtomicU32::new(0),
        }));
        for scene_id in [Some(42), None, Some(42)] {
            let result = present(
                Some(Binding {
                    probe,
                    scene_id,
                    hwnd: 17,
                }),
                19,
                || {
                    // Completion callback must happen after the actual native call.
                    assert_eq!(
                        observer.0.lock().unwrap().len(),
                        LAST_ID.load(Ordering::Relaxed).saturating_sub(prior + 1) as usize
                    );
                    -2
                },
            );
            assert_eq!(result, Ok(-2));
        }
        let records = observer.0.lock().unwrap();
        assert_eq!(
            records.iter().map(|r| r.scene_id).collect::<Vec<_>>(),
            [Some(42), None, Some(42)]
        );
        assert!(
            records
                .windows(2)
                .all(|r| r[0].app_frame_id + 1 == r[1].app_frame_id)
        );
        assert!(records.iter().all(|r| r.app_frame_id != 0
            && r.hresult == -2
            && r.provider_enabled_keywords == 0
            && r.swapchain == 19
            && r.hwnd == 17
            && r.qpc_after >= r.qpc_before));
    }
}
