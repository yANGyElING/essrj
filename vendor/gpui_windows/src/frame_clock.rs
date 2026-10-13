//! Demand-driven DXGI clock. The worker owns kernel handles only; never a Scene or D3D context.
#[derive(Default, Debug)]
struct Schedule {
    demand: bool,
    ready: bool,
    posted: bool,
    failed: Option<u32>,
    failure_notified: bool,
    stopped: bool,
}
impl Schedule {
    fn demand(&mut self) -> Result<bool, u32> {
        if self.stopped {
            return Err(995);
        }
        self.demand = true;
        if let Some(error) = self.failed {
            return Err(error);
        }
        Ok(self.ready)
    }
    fn slot_ready(&mut self) {
        self.ready = true;
    }
    fn fail(&mut self, status: u32) {
        self.failed = Some(status);
    }
    fn should_post(&mut self) -> bool {
        if !self.stopped
            && self.demand
            && (self.ready || self.failed.is_some())
            && !self.posted
            && !self.failure_notified
        {
            self.posted = true;
            true
        } else {
            false
        }
    }
    fn notification(&mut self, epoch: usize, current_epoch: usize) -> bool {
        if epoch != current_epoch || self.stopped {
            return false;
        }
        self.posted = false;
        if self.failed.is_some() {
            self.failure_notified = true;
        }
        self.demand && (self.ready || self.failed.is_some())
    }
    fn presented(&mut self) {
        self.demand = false;
        self.ready = false;
        // A queued message remains coalesced until the UI receives it. It can serve
        // a newer demand if another normal paint already consumed this slot.
    }
    fn stop(&mut self) {
        self.stopped = true;
        self.demand = false;
    }
    fn pending_presentation(&self) -> bool {
        !self.stopped && self.demand && (self.ready || self.failed.is_some())
    }
    fn wait_for_slot(&self) -> bool {
        !self.stopped && self.demand && !self.ready && self.failed.is_none()
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::Schedule;
    use anyhow::{Context, Result};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use windows::{
        Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::PostMessageW},
        core::PCWSTR,
    };

    static NEXT_EPOCH: AtomicUsize = AtomicUsize::new(1);
    // usize transports an owned HANDLE, not a COM/Rc object. Each instance closes once.
    pub(crate) struct OwnedHandle(usize);
    impl OwnedHandle {
        fn raw(&self) -> HANDLE {
            HANDLE(self.0 as *mut _)
        }
        pub(crate) fn new(handle: HANDLE) -> Result<Self> {
            anyhow::ensure!(!handle.is_invalid(), "Invalid waitable clock handle");
            Ok(Self(handle.0 as usize))
        }
        fn event(manual: bool) -> Result<Self> {
            Self::new(unsafe { CreateEventW(None, manual, false, PCWSTR::null()) }?)
        }
        fn signal(&self) -> Result<()> {
            Ok(unsafe { SetEvent(self.raw()) }?)
        }
        fn duplicate(&self) -> Result<Self> {
            let mut copy = HANDLE::default();
            unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    self.raw(),
                    GetCurrentProcess(),
                    &mut copy,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
            }?;
            Self::new(copy)
        }
    }
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.raw()) };
        }
    }
    struct Shared {
        state: Mutex<Schedule>,
        stop: OwnedHandle,
        wake: OwnedHandle,
    }
    pub(crate) struct FrameClock {
        shared: Arc<Shared>,
        pub(crate) epoch: usize,
    }
    impl FrameClock {
        pub(crate) fn new(slot: &OwnedHandle, hwnd: HWND, validation: usize) -> Result<Self> {
            let worker_slot = slot.duplicate().context("Pinning DXGI wait handle")?;
            let shared = Arc::new(Shared {
                state: Mutex::new(Schedule::default()),
                stop: OwnedHandle::event(true)?,
                wake: OwnedHandle::event(false)?,
            });
            let epoch = NEXT_EPOCH
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .map_err(|_| anyhow::anyhow!("Frame clock epochs exhausted"))?;
            let worker_shared = shared.clone();
            let weak_hwnd = hwnd.0 as usize;
            std::thread::Builder::new()
                .name("gpui-dxgi-clock".into())
                .spawn(move || {
                    worker(worker_shared, worker_slot, weak_hwnd, validation, epoch);
                })
                .context("Starting DXGI clock worker")?;
            Ok(Self { shared, epoch })
        }
        pub(crate) fn demand(&self) -> Result<bool> {
            let result = self.shared.state.lock().unwrap().demand();
            self.shared.wake.signal()?;
            result.map_err(|status| anyhow::anyhow!("DXGI frame clock failed: Win32 {status}"))
        }
        pub(crate) fn pending_presentation(&self) -> bool {
            self.shared.state.lock().unwrap().pending_presentation()
        }
        pub(crate) fn failed(&self) -> bool {
            self.shared.state.lock().unwrap().failed.is_some()
        }
        pub(crate) fn notification(&self, epoch: usize) -> bool {
            self.shared
                .state
                .lock()
                .unwrap()
                .notification(epoch, self.epoch)
        }
        pub(crate) fn presented(&self) -> Result<()> {
            self.shared.state.lock().unwrap().presented();
            self.shared.wake.signal()
        }
    }
    impl Drop for FrameClock {
        fn drop(&mut self) {
            self.shared.state.lock().unwrap().stop();
            let _ = self.shared.stop.signal();
            // Detached worker holds a duplicate slot and shared events until exit;
            // the UI never joins a GPU wait during resize, recovery or disposal.
        }
    }
    fn worker(
        shared: Arc<Shared>,
        slot: OwnedHandle,
        hwnd: usize,
        validation: usize,
        epoch: usize,
    ) {
        loop {
            let wait_slot = {
                let mut state = shared.state.lock().unwrap();
                if state.stopped {
                    return;
                }
                if state.should_post() {
                    // Serialize posting with stop so drop prevents any subsequent post.
                    if let Err(error) = unsafe {
                        PostMessageW(
                            Some(HWND(hwnd as *mut _)),
                            crate::events::WM_GPUI_FRAME_READY,
                            WPARAM(validation),
                            LPARAM(epoch as isize),
                        )
                    } {
                        state.fail(error.code().0 as u32);
                        log::error!("DXGI clock PostMessageW failed: {error}");
                        return;
                    }
                }
                state.wait_for_slot()
            };
            let handles = [shared.stop.raw(), shared.wake.raw(), slot.raw()];
            // Stop first gives it priority when multiple objects are signaled.
            let status = unsafe {
                WaitForMultipleObjects(
                    if wait_slot { &handles } else { &handles[..2] },
                    false,
                    INFINITE,
                )
            };
            if status == WAIT_OBJECT_0 {
                return;
            }
            if status.0 == WAIT_OBJECT_0.0 + 1 {
                continue;
            }
            if wait_slot && status.0 == WAIT_OBJECT_0.0 + 2 {
                shared.state.lock().unwrap().slot_ready();
            } else {
                let error = if status == WAIT_FAILED {
                    unsafe { GetLastError() }.0
                } else {
                    status.0
                };
                let mut state = shared.state.lock().unwrap();
                if state.failed.is_some() {
                    return;
                }
                state.fail(error);
                log::error!("DXGI clock kernel wait failed: {error}");
                // Failed clock posts demand once so UI can surface its normal draw
                // error/device-removal check; then waits for demand or stop only.
            }
        }
    }
}
#[cfg(target_os = "windows")]
pub(crate) use native::{FrameClock, OwnedHandle};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_demand_coalesces_without_scene_queue() {
        let mut s = Schedule::default();
        for _ in 0..100 {
            assert_eq!(s.demand(), Ok(false));
        }
        assert!(s.wait_for_slot());
        s.slot_ready();
        assert!(s.should_post());
        assert!(!s.should_post());
        assert!(s.notification(7, 7));
        assert!(s.pending_presentation()); // retained if request_frame is throttled
        assert_eq!(s.demand(), Ok(true));
        s.presented();
        assert!(!s.pending_presentation());
        assert!(!s.should_post());
        assert!(!s.wait_for_slot());
    }
    #[test]
    fn stale_epoch_and_early_normal_paint_do_not_repaint() {
        let mut s = Schedule::default();
        s.demand().unwrap();
        s.slot_ready();
        assert!(s.should_post());
        assert!(!s.notification(4, 5));
        assert!(s.posted);
        assert_eq!(s.demand(), Ok(true));
        s.presented();
        assert!(!s.notification(5, 5));
        assert!(!s.should_post());
        assert_eq!(s.demand(), Ok(false));
        s.slot_ready();
        assert!(s.should_post());
    }
    #[test]
    fn queued_message_can_serve_new_demand_after_normal_present() {
        let mut s = Schedule::default();
        s.demand().unwrap();
        s.slot_ready();
        assert!(s.should_post());
        s.presented();
        s.demand().unwrap();
        s.slot_ready();
        assert!(!s.should_post());
        assert!(s.notification(2, 2));
        assert_eq!(s.demand(), Ok(true));
    }
    #[test]
    fn idle_stop_and_device_failure_are_terminal_or_reported() {
        let mut s = Schedule::default();
        assert!(!s.wait_for_slot());
        assert!(!s.should_post());
        s.demand().unwrap();
        s.fail(6);
        assert!(!s.wait_for_slot());
        assert!(s.should_post());
        assert!(s.notification(1, 1));
        assert_eq!(s.demand(), Err(6));
        assert!(!s.should_post()); // failure delivered once; no failed-wait message loop
        s.stop();
        assert!(!s.should_post());
        assert!(!s.wait_for_slot());
        assert!(!s.notification(1, 1));
        assert_eq!(s.demand(), Err(995));
    }
}
