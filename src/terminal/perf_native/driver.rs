//! Native messages address only this process's probe HWND. Foreground testing
//! is explicit opt-in. Do not use SendInput, SetCursorPos or change any other
//! window's contents. Restore focus only if the user has not switched away.
use super::{native, options::Options};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ScreenToClient,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(super) struct ForegroundRestore {
    window: usize,
    process: u32,
}

impl ForegroundRestore {
    pub fn capture(enabled: bool) -> Self {
        let window = if enabled {
            unsafe { GetForegroundWindow() }
        } else {
            std::ptr::null_mut()
        };
        let mut process = 0;
        if !window.is_null() {
            unsafe {
                GetWindowThreadProcessId(window, &mut process);
            }
        }
        Self {
            window: window as usize,
            process,
        }
    }

    pub fn restore(self) {
        if self.window == 0 {
            return;
        }
        let current = unsafe { GetForegroundWindow() };
        if current.is_null() || !owned(current) {
            native::record(
                json!({"event":"focus_restore","restored":false,"reason":"user changed foreground; preserve current focus"}),
            );
            return;
        }
        let target = self.window as HWND;
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(target, &mut process);
        }
        if unsafe { IsWindow(target) } == 0 || process != self.process {
            native::record(
                json!({"event":"focus_restore","restored":false,"reason":"original window retired; no substitute target"}),
            );
            return;
        }
        let restored = unsafe { SetForegroundWindow(target) } != 0;
        native::record(json!({"event":"focus_restore","restored":restored}));
    }
}

pub(super) fn is_foreground(window: usize) -> bool {
    window != 0 && unsafe { GetForegroundWindow() } as usize == window
}

pub(super) fn activate_owned_window_once(window: usize) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    let hwnd = window as HWND;
    anyhow::ensure!(
        owned(hwnd),
        "activation target must be the isolated own window"
    );
    if is_foreground(window) {
        return Ok(());
    }
    let immediate = unsafe { SetForegroundWindow(hwnd) } != 0;
    if !immediate && !is_foreground(window) {
        let foreground = unsafe { GetForegroundWindow() };
        let current_thread = unsafe { GetCurrentThreadId() };
        let mut process = 0;
        let foreground_thread = unsafe { GetWindowThreadProcessId(foreground, &mut process) };
        let attached = foreground_thread != 0
            && foreground_thread != current_thread
            && unsafe { AttachThreadInput(current_thread, foreground_thread, 1) } != 0;
        if attached {
            // The user's opt-in applies only to this activation. Detach before
            // returning, never inject keys or retry after the user switches.
            unsafe {
                SetForegroundWindow(hwnd);
            }
            let detached = unsafe { AttachThreadInput(current_thread, foreground_thread, 0) } != 0;
            anyhow::ensure!(
                detached,
                "temporary input-thread attachment failed to detach"
            );
        }
    }
    let activated = is_foreground(window);
    native::record(
        json!({"event":"foreground_activation","hwnd":window,"success":activated,"attempts":1,"scope":"explicit user opt-in; own test HWND only; no synthetic keys and no later reacquisition"}),
    );
    anyhow::ensure!(
        activated,
        "Windows did not grant the authorized isolated window foreground; measurement has not started"
    );
    Ok(())
}

pub(super) fn fit_owned_window(window: usize) -> anyhow::Result<()> {
    let hwnd = window as HWND;
    anyhow::ensure!(
        owned(hwnd),
        "foreground fixture must belong to this process"
    );
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    anyhow::ensure!(
        unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
        } != 0,
        "probe monitor work area unavailable"
    );
    let work = monitor.rcWork;
    // Cover the work area so active-window tracking cannot return focus to a
    // different window underneath a stationary cursor. Pane width is bounded
    // by the probe host/driver instead of exposing the user's old window.
    let width = (work.right - work.left - 32).max(100);
    let height = (work.bottom - work.top - 32).max(100);
    anyhow::ensure!(
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                work.left + 16,
                work.top + 16,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        } != 0,
        "failed to fit own fixture to its monitor"
    );
    native::record(
        json!({"event":"fixture_monitor_bounds","left":work.left + 16,"top":work.top + 16,"width":width,"height":height,"monitor_work_left":work.left,"monitor_work_top":work.top,"monitor_work_right":work.right,"monitor_work_bottom":work.bottom,"reason":"do not count off-screen panes as visible updates"}),
    );
    Ok(())
}

unsafe extern "system" fn find_probe(hwnd: HWND, destination: LPARAM) -> i32 {
    let mut process = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut process);
    }
    if process != std::process::id() {
        return 1;
    }
    let mut title = [0u16; 128];
    let length = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
    if String::from_utf16_lossy(&title[..length.max(0) as usize]) == "[tty7-perf isolated]" {
        unsafe {
            *(destination as *mut usize) = hwnd as usize;
        }
        return 0;
    }
    1
}
fn owned(hwnd: HWND) -> bool {
    let mut process = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut process);
    }
    process == std::process::id() && unsafe { IsWindow(hwnd) } != 0
}
fn point_param(x: i32, y: i32) -> LPARAM {
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as LPARAM
}
fn post(hwnd: HWND, seq: &mut u64, kind: &'static str, msg: u32, parameter: usize, x: i32, y: i32) {
    post_gesture(hwnd, seq, kind, msg, parameter, x, y, "none");
}
fn post_gesture(
    hwnd: HWND,
    seq: &mut u64,
    kind: &'static str,
    msg: u32,
    parameter: usize,
    x: i32,
    y: i32,
    gesture: &str,
) {
    if !owned(hwnd) {
        return;
    }
    *seq += 1;
    let mut client = POINT { x, y };
    if kind == "wheel" {
        unsafe {
            ScreenToClient(hwnd, &mut client);
        }
    }
    let wheel_delta = (parameter >> 16) as u16 as i16;
    native::posted(
        *seq,
        kind,
        json!({"hwnd":hwnd as usize,"message":msg,"x_physical":x,"y_physical":y,"client_x_physical":client.x,"client_y_physical":client.y,"dragging":parameter & 1 != 0,"wheel_direction":wheel_delta.signum(),"wparam":parameter,"gesture":gesture}),
    );
    let input = gpui_windows::presentation_probe::InputRecord {
        seq: *seq,
        hwnd: hwnd as isize,
        message: msg,
        wparam: parameter,
        lparam: point_param(x, y),
    };
    if let Err(status) = gpui_windows::presentation_probe::register_input(input) {
        native::record(
            json!({"event":"post_error","seq":*seq,"error":"bounded native input registration failed","status":status}),
        );
        return;
    }
    let success = unsafe {
        PostMessageW(
            hwnd,
            gpui_windows::presentation_probe::INPUT_MESSAGE,
            *seq as usize,
            0,
        )
    };
    if success == 0 {
        gpui_windows::presentation_probe::cancel_input(*seq);
        native::record(
            json!({"event":"post_error","seq":*seq,"error":std::io::Error::last_os_error().to_string()}),
        );
    }
}

fn resize(hwnd: HWND, seq: &mut u64, width: i32, height: i32, final_resize: bool) {
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut position = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut position);
    }
    let (width, height) = if unsafe {
        GetMonitorInfoW(
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
    } != 0
    {
        (
            width.min((monitor.rcWork.right - position.left).max(100)),
            height.min((monitor.rcWork.bottom - position.top).max(100)),
        )
    } else {
        (width, height)
    };
    let mut outer = RECT::default();
    let mut client = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut outer);
        GetClientRect(hwnd, &mut client);
    }
    let nonclient_width = outer.right - outer.left - client.right;
    let nonclient_height = outer.bottom - outer.top - client.bottom;
    *seq += 1;
    native::posted(
        *seq,
        "resize",
        json!({"width_physical":width,"height_physical":height,"client_width_physical":width - nonclient_width,"client_height_physical":height - nonclient_height,"final":final_resize,"driver":"SetWindowPos; SWP_NOACTIVATE|SWP_NOZORDER|SWP_NOMOVE"}),
    );
    if unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE,
        )
    } == 0
    {
        native::record(
            json!({"event":"resize_error","seq":*seq,"error":std::io::Error::last_os_error().to_string()}),
        );
    }
}

pub(super) fn spawn(
    options: Options,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<std::thread::JoinHandle<()>> {
    Ok(std::thread::Builder::new().name("perf-native-input".into()).spawn(move || {
        let mut address = 0usize;
        unsafe { EnumWindows(Some(find_probe), &mut address as *mut usize as LPARAM); }
        if address == 0 { native::record(json!({"event":"driver_error","error":"probe HWND not found"})); return; }
        let hwnd = address as HWND;
        let mut rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect); }
        let base_width = rect.right - rect.left;
        let base_height = rect.bottom - rect.top;
        native::record(json!({"event":"probe_hwnd","hwnd":address,"outer_width":base_width,"outer_height":base_height}));
        let begin = Instant::now();
        let mut tick = 0u64;
        let mut seq = 0;
        let mut dragging = false;
        while !stop.load(Ordering::Acquire) && owned(hwnd) {
            if options.foreground && !is_foreground(address) {
                let foreground = unsafe { GetForegroundWindow() };
                let mut foreground_process = 0;
                unsafe { GetWindowThreadProcessId(foreground, &mut foreground_process); }
                native::record(json!({"event":"driver_error","error":"foreground changed during active measurement; stopped without reacquiring focus","expected_hwnd":address,"actual_foreground_hwnd":foreground as usize,"actual_foreground_pid":foreground_process,"scope":"window/process IDs only; no titles or user contents"}));
                stop.store(true, Ordering::Release);
                break;
            }
            let mut client = RECT::default();
            unsafe { GetClientRect(hwnd, &mut client); }
            let width = client.right.min((1920. * native::scale_factor()).round() as i32).max(100);
            let height = client.bottom.max(100);
            let index = if options.panes == 4 { (tick / 128) % 4 } else { 0 };
            let pane_width = width / if options.panes == 4 { 2 } else { 1 };
            let header = (12. * native::scale_factor()).round() as i32;
            let pane_height = (height - header) / if options.panes == 4 { 2 } else { 1 };
            let x0 = (index % 2) as i32 * pane_width;
            let y0 = header + (index / 2) as i32 * pane_height;
            let x = x0 + pane_width / 3;
            let y = y0 + pane_height / 3;
            let action = if options.scenario == "mixed" {
                ["wheel", "select", "resize", "scrollbar"][(tick / 320 % 4) as usize]
            } else { options.scenario.as_str() };
            if dragging && action != "select" && action != "scrollbar" {
                post(hwnd, &mut seq, "up", WM_LBUTTONUP, 0, x, y); dragging = false;
            }
            match action {
                "wheel" => {
                    let mut screen = POINT { x, y };
                    unsafe { ClientToScreen(hwnd, &mut screen); }
                    // Hit-test position in GPUI also tracks prior mouse moves.
                    post(hwnd, &mut seq, "move", WM_MOUSEMOVE, 0, x, y);
                    let delta: i16 = if tick / 64 % 2 == 0 { 120 } else { -120 };
                    post(hwnd, &mut seq, "wheel", WM_MOUSEWHEEL, (delta as u16 as usize) << 16, screen.x, screen.y);
                }
                "select" | "scrollbar" => {
                    let cycle = tick % 128;
                    let select_x = if action == "scrollbar" { x0 + pane_width - (4. * native::scale_factor()).round() as i32 } else { x };
                    if !dragging {
                        post(hwnd, &mut seq, "move", WM_MOUSEMOVE, 0, select_x, y);
                        post_gesture(hwnd, &mut seq, "down", WM_LBUTTONDOWN, 1, select_x, y, action);
                        dragging = true;
                    }
                    let drag_y = if action == "scrollbar" { y0 + 20 + (cycle as i32 * (pane_height - 30) / 127) } else { y + cycle as i32 * pane_height / 100 };
                    let drag_x = if action == "scrollbar" { select_x } else { x + (cycle % 16) as i32 * 8 };
                    post_gesture(hwnd, &mut seq, "move", WM_MOUSEMOVE, 1, drag_x, drag_y.min(height - 2), action);
                    if cycle == 127 { post(hwnd, &mut seq, "up", WM_LBUTTONUP, 0, drag_x, drag_y.min(height - 2)); dragging = false; }
                }
                "resize" => {
                    let change = ((tick % 120) as i32 - 60) * 3;
                    resize(hwnd, &mut seq, base_width + change, base_height + change / 2, false);
                }
                _ => {}
            }
            tick += 1;
            let deadline = begin + Duration::from_nanos(tick * 15_625_000);
            if let Some(delay) = deadline.checked_duration_since(Instant::now()) { std::thread::sleep(delay); }
        }
        if owned(hwnd) {
            if dragging { post(hwnd, &mut seq, "up", WM_LBUTTONUP, 0, 100, 100); }
            if options.scenario == "resize" || options.scenario == "mixed" {
                resize(hwnd, &mut seq, base_width, base_height, true);
            }
        }
        native::record(json!({"event":"driver_end","inputs":seq,"elapsed_ms":begin.elapsed().as_millis()}));
    })?)
}
