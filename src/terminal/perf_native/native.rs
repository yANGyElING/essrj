//! QPC sidecars and a real GPUI window. Paint is deliberately not called display.
use super::{options::Options, workload};
use crate::core::config::{Config, CoreConfig};
use crate::terminal::{RemoteTerminal, TermSize, view::TerminalView};
use alacritty_terminal::grid::Dimensions;
use gpui::{prelude::*, *};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

thread_local! {
    // Native entry and the ordinary GPUI callbacks are on the same window
    // thread. Reentrant inputs keep separate, bounded native scope identities.
    static CURRENT_INPUT: std::cell::RefCell<Vec<(gpui_windows::presentation_probe::InputRecord, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

static JOURNAL: OnceLock<Journal> = OnceLock::new();
struct Journal {
    tx: std::sync::mpsc::SyncSender<Option<Value>>,
    dropped: AtomicU64,
    unmatched: AtomicU64,
    frame: AtomicU64,
    scale_bits: AtomicU64,
    latest_receipt: AtomicU64,
    pending: Mutex<VecDeque<(u64, &'static str, Value)>>,
    panes: Mutex<BTreeMap<u64, Value>>,
    scenes: Mutex<BTreeMap<u64, Value>>,
    hwnd: AtomicU64,
    parsed: Mutex<BTreeMap<usize, (u64, Arc<AtomicU64>)>>,
    errors: Mutex<Vec<Value>>,
}

pub(super) fn parsed_output(term_key: usize, bytes: usize) {
    let Some(journal) = JOURNAL.get() else { return };
    let counter = journal.parsed.lock().unwrap().get(&term_key).cloned();
    if let Some((pane, counter)) = counter {
        let total = counter.fetch_add(bytes as u64, Ordering::Relaxed) + bytes as u64;
        record(json!({"event":"output_parsed","pane_id":pane,"bytes":bytes,"total_bytes":total}));
    }
}

fn parsed_totals() -> Vec<u64> {
    let journal = JOURNAL.get().unwrap();
    let mut totals = journal
        .parsed
        .lock()
        .unwrap()
        .values()
        .map(|(pane, count)| (*pane, count.load(Ordering::Relaxed)))
        .collect::<Vec<_>>();
    totals.sort_by_key(|(pane, _)| *pane);
    totals.into_iter().map(|(_, count)| count).collect()
}
pub(super) fn scale_factor() -> f32 {
    JOURNAL.get().map_or(1., |journal| {
        f32::from_bits(journal.scale_bits.load(Ordering::Relaxed) as u32)
    })
}

pub(super) fn qpc() -> i64 {
    let mut tick = 0;
    unsafe {
        QueryPerformanceCounter(&mut tick);
    }
    tick
}
pub(super) fn record(mut row: Value) {
    let Some(journal) = JOURNAL.get() else { return };
    if row["qpc"].is_null() {
        row["qpc"] = json!(qpc());
    }
    if row["event"]
        .as_str()
        .is_some_and(|event| event.ends_with("_error"))
    {
        let mut errors = journal.errors.lock().unwrap();
        if errors.len() < 128 {
            errors.push(row.clone());
        }
    }
    if journal.tx.try_send(Some(row)).is_err() {
        journal.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// One publication-worker job's queue wait and run time. Queue wait is the
/// input-latency story (did a keystroke wait behind a convergence step?);
/// run time is the lock-hold story (how long did the step or capture hold
/// the Term mutex?).
pub(super) fn publication_job(generation: u64, sequence: u64, queued_for: Duration, ran_for: Duration) {
    record(json!({
        "event": "publication_job",
        "generation": generation,
        "sequence": sequence,
        "queued_us": queued_for.as_micros() as u64,
        "run_us": ran_for.as_micros() as u64,
    }));
}

/// One snapshot capture: incremental (screen-only) or a full rebuild after
/// reflow, with its row-inspection/copy counts and duration. The
/// incremental/full split over a drag is the T1 evidence; the duration is
/// the last history-scaled lock hold.
#[allow(clippy::too_many_arguments)]
pub(super) fn publication_capture(
    generation: u64,
    sequence: u64,
    columns: usize,
    history_size: usize,
    incremental: bool,
    inspected_rows: usize,
    copied_rows: usize,
    ran_for: Duration,
) {
    record(json!({
        "event": "publication_capture",
        "generation": generation,
        "sequence": sequence,
        "columns": columns,
        "history_size": history_size,
        "incremental": incremental,
        "inspected_rows": inspected_rows,
        "copied_rows": copied_rows,
        "run_us": ran_for.as_micros() as u64,
    }));
}
pub(super) fn terminal_paint(
    pane: u64,
    columns: usize,
    rows: usize,
    offset: usize,
    history: usize,
    content: u64,
    selection: u64,
) {
    let Some(journal) = JOURNAL.get() else { return };
    let state = json!({"pane_id":pane,"columns":columns,"rows":rows,"display_offset":offset,"history_size":history,"content_signature":content,"selection_signature":selection});
    journal.panes.lock().unwrap().insert(pane, state.clone());
    record(
        json!({"event":"terminal_paint","frame_id":journal.frame.load(Ordering::Relaxed),"state":state}),
    );
}

pub(super) fn terminal_paint_anchor(pane: u64, anchor: Option<(u64, u64, u64)>) {
    let Some(journal) = JOURNAL.get() else { return };
    if let Some(state) = journal.panes.lock().unwrap().get_mut(&pane) {
        state["top_row_anchor"] = json!(anchor);
    }
}

pub(super) fn viewport_target(pane: u64, anchor: Option<(u64, u64, u64)>) {
    let Some(journal) = JOURNAL.get() else { return };
    let seq = journal.latest_receipt.load(Ordering::Relaxed);
    if seq != 0 {
        record(
            json!({"event":"viewport_target","seq":seq,"pane_id":pane,"top_row_anchor":anchor,"source":"actual UI viewport projection; stable generation/screen/row identity"}),
        );
    }
}

pub(super) fn terminal_paint_bounds(
    pane: u64,
    bounds: Bounds<Pixels>,
    client: Size<Pixels>,
    scale: f32,
) {
    let Some(journal) = JOURNAL.get() else { return };
    if let Some(state) = journal.panes.lock().unwrap().get_mut(&pane) {
        state["geometry"] = json!({"x":f32::from(bounds.origin.x),"y":f32::from(bounds.origin.y),"width":f32::from(bounds.size.width),"height":f32::from(bounds.size.height),"client_width":f32::from(client.width),"client_height":f32::from(client.height),"scale_factor":scale});
    }
}

pub(super) fn posted(seq: u64, kind: &'static str, detail: Value) {
    let journal = JOURNAL.get().unwrap();
    let mut pending = journal.pending.lock().unwrap();
    // Keep trace state bounded even if Windows/GPUI coalesces move/size events.
    if pending.len() >= 4096 {
        if let Some((old, kind, detail)) = pending.pop_front() {
            journal.unmatched.fetch_add(1, Ordering::Relaxed);
            record(
                json!({"event":"input_unmatched","seq":old,"action":kind,"detail":detail,"reason":"bounded pending queue"}),
            );
        }
    }
    pending.push_back((seq, kind, detail.clone()));
    record(json!({"event":"input_posted","seq":seq,"action":kind,"detail":detail}));
}
fn received(kind: &'static str, detail: Value) {
    let receipt_qpc = qpc();
    let journal = JOURNAL.get().unwrap();
    let mut pending = journal.pending.lock().unwrap();
    let native_input = CURRENT_INPUT.with(|current| current.borrow().last().copied());
    if native_input.is_some_and(|(_, delivered)| delivered) {
        return;
    }
    let candidates = pending
        .iter()
        .enumerate()
        .filter_map(|(index, (seq, action, posted))| {
            let exact_id = native_input.map_or(kind == "resize", |(input, _)| input.seq == *seq);
            (exact_id && *action == kind && super::correlation::matches(kind, posted, &detail))
                .then_some(index)
        })
        .collect::<Vec<_>>();
    let matched = if candidates.len() == 1 {
        pending.remove(candidates[0])
    } else {
        // Identical queued coordinates cannot prove which post was delivered.
        // Preserve this as an explicit ambiguity rather than guess a sequence.
        for index in candidates.iter().rev() {
            let (seq, action, detail) = pending.remove(*index).unwrap();
            journal.unmatched.fetch_add(1, Ordering::Relaxed);
            record(
                json!({"event":"input_unmatched","seq":seq,"action":action,"detail":detail,"reason":"ambiguous repeated coordinate/geometry"}),
            );
        }
        None
    };
    let seq = matched.as_ref().map(|(seq, _, _)| *seq);
    if let Some(seq) = seq {
        journal.latest_receipt.store(seq, Ordering::Relaxed);
        CURRENT_INPUT.with(|current| {
            if let Some((input, delivered)) = current.borrow_mut().last_mut() {
                if input.seq == seq {
                    *delivered = true;
                }
            }
        });
    }
    record(
        json!({"event":"input_received","qpc":receipt_qpc,"seq":seq,"native_input_seq":native_input.map(|(input, _)|input.seq),"action":kind,"detail":detail,"matching_candidates":candidates.len(),"posted_detail":matched.map(|(_,_,detail)|detail),"correlation":"native registered ID plus exact physical geometry/direction/drag-state; resize uses unique synchronous geometry; tolerance 0.51 physical pixel"}),
    );
}

struct NativeObserver;
impl gpui_windows::presentation_probe::PresentationObserver for NativeObserver {
    fn on_input_begin(&self, input: gpui_windows::presentation_probe::InputRecord) {
        CURRENT_INPUT.with(|current| current.borrow_mut().push((input, false)));
        record(
            json!({"event":"native_input_begin","seq":input.seq,"hwnd":input.hwnd,"message":input.message,"wparam":input.wparam,"lparam":input.lparam,"pid":std::process::id(),"source":"registered bounded native message transport; ordinary GPUI handler"}),
        );
    }

    fn on_input_end(&self, input: gpui_windows::presentation_probe::InputRecord) {
        let delivered = CURRENT_INPUT.with(|current| {
            current
                .borrow_mut()
                .pop()
                .filter(|(entry, _)| entry.seq == input.seq)
                .map(|(_, delivered)| delivered)
        });
        record(
            json!({"event":"native_input_end","seq":input.seq,"hwnd":input.hwnd,"pid":std::process::id(),"delivered":delivered}),
        );
        if delivered != Some(true) {
            record(
                json!({"event":"native_input_error","seq":input.seq,"error":"registered input did not reach exactly one matching GPUI callback"}),
            );
        }
    }

    fn bind_scene(&self, scene: &Scene, hwnd: isize) -> Option<u64> {
        let journal = JOURNAL.get()?;
        let (id, geometry) = super::scene_identity::decode(scene, scale_factor())?;
        let state = journal.scenes.try_lock().ok()?.get(&id)?.clone();
        if state["frame_id"].as_u64() != Some(id)
            || state["sentinel_revision"].as_u64() != Some(id)
            || state["scale_factor"].as_f64()? != scale_factor() as f64
            || state["sentinel_origin"]["x"].as_f64()? != 0.
            || state["sentinel_origin"]["y"].as_f64()? != 0.
        {
            return None;
        }
        let target = journal.hwnd.load(Ordering::Relaxed);
        if target == 0 {
            let _ =
                journal
                    .hwnd
                    .compare_exchange(0, hwnd as u64, Ordering::Relaxed, Ordering::Relaxed);
        }
        if journal.hwnd.load(Ordering::Relaxed) != hwnd as u64 {
            return None;
        }
        record(
            json!({"event":"native_bind","scene_id":id,"hwnd":hwnd,"scene":state,"marker_geometry":geometry}),
        );
        Some(id)
    }
    fn on_queue_config(&self, config: gpui_windows::presentation_probe::PresentConfig) {
        record(json!({
            "event": "queue_config",
            "hwnd": config.hwnd,
            "swapchain": format!("0x{:x}", config.swapchain),
            "clock_installed": config.clock_installed,
            "clock_epoch": config.clock_epoch,
            "maximum_frame_latency": config.maximum_frame_latency
        }));
    }

    fn on_present(&self, p: gpui_windows::presentation_probe::PresentRecord) {
        record(
            json!({"event":"dxgi_statistics","pid":p.process_id,"tid":p.thread_id,"hwnd":p.hwnd,"swapchain":format!("0x{:x}",p.swapchain),"submission_app_frame_id":p.app_frame_id,"last_present_count":p.statistics.last_present_count,"displayed_present_count":p.statistics.displayed_present_count,"present_refresh_count":p.statistics.present_refresh_count,"sync_refresh_count":p.statistics.sync_refresh_count,"sync_qpc_time":p.statistics.sync_qpc_time,"count_status":p.statistics.count_status,"statistics_status":p.statistics.statistics_status,"source":"same IDXGISwapChain GetLastPresentCount/GetFrameStatistics pair; never kernel ETW PresentId"}),
        );
        record(
            json!({"event":"native_present","scene_id":p.scene_id,"app_frame_id":p.app_frame_id,"pid":p.process_id,"tid":p.thread_id,"hwnd":p.hwnd,"swapchain":format!("0x{:x}",p.swapchain),"hresult":p.hresult,"qpc_before":p.qpc_before,"qpc_after":p.qpc_after,"provider_enabled_keywords":p.provider_enabled_keywords,"present_start_write_status":p.present_start_write_status,"frame_type_write_status":p.frame_type_write_status,"present_end_write_status":p.present_end_write_status,"last_present_count":p.statistics.last_present_count,"displayed_present_count":p.statistics.displayed_present_count,"present_refresh_count":p.statistics.present_refresh_count,"sync_refresh_count":p.statistics.sync_refresh_count,"sync_qpc_time":p.statistics.sync_qpc_time,"count_status":p.statistics.count_status,"statistics_status":p.statistics.statistics_status,"statistics_source":"same IDXGISwapChain GetLastPresentCount/GetFrameStatistics pair; never kernel ETW PresentId"}),
        );
    }
}

struct ProbeWindow {
    panes: Vec<Entity<TerminalView>>,
    _bounds: Subscription,
}
impl Render for ProbeWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let count = self.panes.len();
        let row = |panes: &[Entity<TerminalView>]| {
            div()
                .flex()
                .flex_row()
                .flex_1()
                .w_full()
                .min_h_0()
                .children(panes.iter().map(|pane| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(pane.clone())
                }))
        };
        let contents = div()
            .flex()
            .flex_col()
            .size_full()
            .max_w(px(1920.))
            .pt(px(12.))
            .child(row(&self.panes[..if count == 4 { 2 } else { 1 }]))
            .when(count == 4, |view| view.child(row(&self.panes[2..])));
        div().size_full().relative().bg(rgb(0x101218)).child(
            canvas(|_, _, _| (), |_, _, _, _| {
                // Allocate in actual paint, including frames where only a pane
                // was invalidated. Host render counts are not frame counts.
                let journal = JOURNAL.get().unwrap();
                let frame = journal.frame.fetch_add(1, Ordering::Relaxed) + 1;
                journal.panes.lock().unwrap().clear();
                record(json!({"event":"frame_begin","frame_id":frame,"latest_receipt_seq":journal.latest_receipt.load(Ordering::Relaxed)}));
            }).absolute().size_full()
        ).child(contents).child(
            canvas(|_, _, _| (), move |bounds, _, window, _| {
                let frame = JOURNAL.get().unwrap().frame.load(Ordering::Relaxed);
                // Register global capture listeners in paint; child stopPropagation
                // cannot hide the receipt timestamp. No OS focus/cursor changes.
                window.on_mouse_event(|event: &ScrollWheelEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture {
                        let delta = event.delta.pixel_delta(px(1.));
                        let direction = if delta.y > px(0.) { 1 } else if delta.y < px(0.) { -1 } else { 0 };
                        received("wheel", json!({"x":f32::from(event.position.x),"y":f32::from(event.position.y),"scale_factor":window.scale_factor(),"wheel_direction":direction}));
                        window.refresh();
                    }
                });
                window.on_mouse_event(|event: &MouseDownEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        received("down", json!({"x":f32::from(event.position.x),"y":f32::from(event.position.y),"scale_factor":window.scale_factor()})); window.refresh();
                    }
                });
                window.on_mouse_event(|event: &MouseMoveEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture {
                        received("move", json!({"x":f32::from(event.position.x),"y":f32::from(event.position.y),"scale_factor":window.scale_factor(),"dragging":event.pressed_button == Some(MouseButton::Left)})); window.refresh();
                    }
                });
                window.on_mouse_event(|event: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        received("up", json!({"x":f32::from(event.position.x),"y":f32::from(event.position.y),"scale_factor":window.scale_factor()})); window.refresh();
                    }
                });
                // 24 little-endian bits, 8 logical px each, preceded by a white
                // locator and a black separator. Capture must apply the recorded DPI.
                for bit in 0..26 {
                    let white = bit == 0 || bit >= 2 && frame & (1 << (bit - 2)) != 0;
                    let rect = Bounds::new(point(bounds.origin.x + px(bit as f32 * 8.), bounds.origin.y), size(px(8.), px(8.)));
                    window.paint_quad(fill(rect, rgb(if white { 0xffffff } else { 0x000000 })));
                }
                let journal = JOURNAL.get().unwrap();
                journal.scale_bits.store(window.scale_factor().to_bits() as u64, Ordering::Relaxed);
                let pane_states = journal.panes.lock().unwrap().values().cloned().collect::<Vec<_>>();
                let scene = json!({"event":"scene_paint","qpc":qpc(),"frame_id":frame,"sentinel_revision":frame,"latest_receipt_seq":journal.latest_receipt.load(Ordering::Relaxed),"pane_states_complete":pane_states.len() == count,"pane_states":pane_states,"scale_factor":window.scale_factor(),"client_geometry":{"width":f32::from(window.viewport_size().width),"height":f32::from(window.viewport_size().height)},"sentinel_origin":{"x":f32::from(bounds.origin.x),"y":f32::from(bounds.origin.y)}});
                if frame < (1 << 24) {
                    let mut scenes = journal.scenes.lock().unwrap();
                    if scenes.len() >= 4096 { scenes.pop_first(); }
                    scenes.insert(frame, scene.clone());
                } else { record(json!({"event":"scene_identity_error","reason":"24-bit scene namespace exhausted"})); }
                record(scene);
            }).absolute().top_0().left_0().w(px(208.)).h(px(8.))
        )
    }
}

pub(super) fn run(options: Options) -> anyhow::Result<()> {
    std::fs::create_dir_all(&options.output_dir)?;
    let events = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(options.output_dir.join("probe-events.jsonl"))?;
    let summary = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(options.output_dir.join("probe-summary.json"))?;
    // This child process's config override is established before constructing
    // any terminal/theme; no user's config/session/cache is even read.
    let scratch = options.output_dir.join("scratch-config");
    std::fs::create_dir(&scratch)?;
    crate::core::config::set_config_dir(scratch.clone());
    let config = Config(CoreConfig {
        scrollback_limit: options.history,
        copy_on_select: false,
        prompt_editor: false,
        theme: "dark".into(),
        theme_preset: "dark".into(),
        ..CoreConfig::default()
    });
    std::fs::write(
        scratch.join("config.json"),
        serde_json::to_vec_pretty(&config.0)?,
    )?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Option<Value>>(32768);
    anyhow::ensure!(
        JOURNAL
            .set(Journal {
                tx,
                dropped: AtomicU64::new(0),
                unmatched: AtomicU64::new(0),
                frame: AtomicU64::new(0),
                scale_bits: AtomicU64::new(1f32.to_bits() as u64),
                latest_receipt: AtomicU64::new(0),
                pending: Mutex::new(VecDeque::new()),
                panes: Mutex::new(BTreeMap::new()),
                scenes: Mutex::new(BTreeMap::new()),
                hwnd: AtomicU64::new(0),
                parsed: Mutex::new(BTreeMap::new()),
                errors: Mutex::new(Vec::new())
            })
            .is_ok(),
        "native probe may only run once per process"
    );
    let journal_thread = std::thread::Builder::new()
        .name("perf-sidecar".into())
        .spawn(move || -> anyhow::Result<()> {
            let mut output = BufWriter::new(events);
            while let Ok(Some(row)) = rx.recv() {
                serde_json::to_writer(&mut output, &row)?;
                output.write_all(b"\n")?;
            }
            output.flush()?;
            Ok(())
        })?;
    let mut frequency = 0;
    anyhow::ensure!(
        unsafe { QueryPerformanceFrequency(&mut frequency) } != 0,
        "QPC unavailable"
    );
    record(
        json!({"event":"metadata","schema":1,"pid":std::process::id(),"qpc_frequency":frequency,"panes":options.panes,"history_target":options.history,"duration_secs":options.duration_secs,"scenario":options.scenario,"text":options.text,"continuous":options.continuous,"search":options.search,"foreground_requested":options.foreground,"input_transport":"registered-native-id","requested_bytes_per_second_per_pane":if options.continuous { 1048576 + 65536 } else { 0 },"visible_proof":false}),
    );
    record(json!({
        "event": "renderer_configuration",
        "probe_max_frame_latency": std::env::var("TTY7_PERF_MAX_FRAME_LATENCY").ok(),
        "disable_direct_composition": std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").ok(),
        "input_frame_experiment": std::env::var("TTY7_PERF_INPUT_FRAME").ok(),
        "waitable_clock_experiment": std::env::var("TTY7_PERF_WAITABLE_CLOCK").ok(),
        "scope": "isolated process; an experiment is not a production performance result"
    }));
    let start = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let runtime_error = Arc::new(Mutex::new(None::<String>));
    let measured = Arc::new(AtomicU64::new(0));
    let byte_totals = Arc::new(Mutex::new(Vec::new()));
    let measurement_stats = Arc::new(Mutex::new(json!({})));
    let options_for_app = options.clone();
    let start_for_app = start.clone();
    let stop_for_app = stop.clone();
    let error_for_app = runtime_error.clone();
    let measured_for_app = measured.clone();
    let totals_for_app = byte_totals.clone();
    let stats_for_app = measurement_stats.clone();
    let foreground_restore = super::driver::ForegroundRestore::capture(options.foreground);
    let finish = Arc::new(Mutex::new(Some(move || -> anyhow::Result<()> {
        stop.store(true, Ordering::Release);
        foreground_restore.restore();
        let journal = JOURNAL.get().unwrap();
        let pending = journal
            .pending
            .lock()
            .unwrap()
            .iter()
            .map(|(seq, action, detail)| json!({"seq":seq,"action":action,"detail":detail}))
            .collect::<Vec<_>>();
        let error = runtime_error.lock().unwrap().clone();
        let invalid = error.is_some()
            || measured.load(Ordering::Relaxed) == 0
            || measurement_stats.lock().unwrap()["output_converged"].as_bool() != Some(true)
            || measurement_stats.lock().unwrap()["load_valid"].as_bool() != Some(true)
            || journal.dropped.load(Ordering::Relaxed) != 0
            || !journal.errors.lock().unwrap().is_empty();
        let report = json!({"schema":2,"pid":std::process::id(),"qpc_frequency":frequency,"measurement_start_qpc":measured.load(Ordering::Relaxed),"measurement_duration_secs":options.duration_secs,"measurement":*measurement_stats.lock().unwrap(),"probe_errors":*journal.errors.lock().unwrap(),"output_bytes_per_pane":*byte_totals.lock().unwrap(),"history_target":options.history,"sidecar_dropped_records":journal.dropped.load(Ordering::Relaxed),"unmatched_input_count":pending.len() as u64 + journal.unmatched.load(Ordering::Relaxed),"unmatched_inputs":pending,"runtime_error":error,"status":if invalid {"failed"} else {"captured_unvalidated"},"r6_pass":false});
        // Only shutdown may block: stop callbacks, drain the bounded writer, join once.
        let signal_error = journal.tx.send(None).err().map(|error| error.to_string());
        let writer_result = journal_thread
            .join()
            .map_err(|_| anyhow::anyhow!("sidecar writer panicked"))
            .and_then(|result| result);
        let mut summary = summary;
        let mut report = report;
        if let Some(error) = &signal_error {
            report["status"] = json!("failed");
            report["writer_error"] = json!(error);
        }
        if let Err(error) = &writer_result {
            report["status"] = json!("failed");
            report["writer_error"] = json!(error.to_string());
        }
        serde_json::to_writer_pretty(&mut summary, &report)?;
        summary.flush()?;
        writer_result?;
        if let Some(error) = signal_error {
            anyhow::bail!("{error}");
        }
        if invalid {
            anyhow::bail!("native probe measurement invalid; inspect probe-summary.json");
        }
        Ok(())
    })));
    if let Err(status) =
        gpui_windows::presentation_probe::install_observer(Arc::new(NativeObserver))
    {
        *error_for_app.lock().unwrap() = Some(format!(
            "presentation observer registration failed: {status}"
        ));
        if let Some(finish) = finish.lock().unwrap().take() {
            let _ = finish();
        }
        anyhow::bail!("presentation observer registration failed: {status}");
    }
    let finish_for_app = finish.clone();
    gpui_platform::application().with_assets(crate::ui::assets::Assets).run(move |cx| {
        let finish_on_quit = finish_for_app.clone();
        cx.on_app_quit(move |_| {
            if let Some(finish) = finish_on_quit.lock().unwrap().take() {
                if let Err(error) = finish() { eprintln!("native probe finalization failed: {error}"); }
            }
            async {}
        }).detach();
        gpui_component::init(cx);
        crate::register_bundled_fonts(cx);
        cx.set_global(config);
        crate::ui::presets::load_registry(cx);
        crate::ui::theme::refresh_system_appearance(cx);
        let mut peers = Vec::new();
        let opened = cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(80.), px(80.)), size(px(1280.), px(800.))))),
            titlebar: Some(TitlebarOptions { title: Some("[tty7-perf isolated]".into()), ..Default::default() }),
            focus: options_for_app.foreground,
            ..Default::default()
        }, |window, cx| {
            window.set_window_title("[tty7-perf isolated]");
            let mut panes = Vec::new();
            for pane in 1..=options_for_app.panes {
                let built = workload::connect(&options_for_app, start_for_app.clone(), stop_for_app.clone()).and_then(|(client, peer)| {
                        let terminal = RemoteTerminal::from_stream_with(client, TermSize::new(80, 24), Vec::new(), crate::terminal::remote::PtySource::Raw)?;
                        Ok((terminal, peer))
                });
                match built {
                    Ok((terminal, peer)) => {
                        JOURNAL.get().unwrap().parsed.lock().unwrap().insert(Arc::as_ptr(&terminal.term) as usize, (pane as u64, Arc::new(AtomicU64::new(0))));
                        peer.registered.store(true, Ordering::Release);
                        peers.push(peer);
                        panes.push(cx.new(|cx| TerminalView::performance_terminal(terminal, pane as u64, window, cx)));
                    },
                    Err(error) => { *error_for_app.lock().unwrap() = Some(error.to_string()); break; }
                }
            }
            let host = cx.new(|cx| {
                let bounds = cx.observe_window_bounds(window, |_, window, cx| {
                    let size = window.viewport_size();
                    received("resize", json!({"width":f32::from(size.width),"height":f32::from(size.height),"scale_factor":window.scale_factor()}));
                    cx.notify();
                });
                ProbeWindow { panes, _bounds: bounds }
            });
            cx.new(|cx| gpui_component::Root::new(host, window, cx))
        });
        let Ok(handle) = opened else { *error_for_app.lock().unwrap() = Some("failed to open native probe window".into()); cx.quit(); return };
        if error_for_app.lock().unwrap().is_some() { cx.quit(); return; }
        let options = options_for_app.clone();
        let start = start_for_app.clone();
        let stop = stop_for_app.clone();
        let error = error_for_app.clone();
        let measured = measured_for_app.clone();
        let totals = totals_for_app.clone();
        let stats = stats_for_app.clone();
        cx.spawn(async move |cx| {
            let warm_begin = Instant::now();
            let mut warmed_at = None;
            let mut fixture_fitted = !options.foreground;
            loop {
                cx.background_executor().timer(Duration::from_millis(25)).await;
                if !fixture_fitted {
                    let window = JOURNAL.get().unwrap().hwnd.load(Ordering::Relaxed) as usize;
                    if window != 0 {
                        if let Err(failure) = super::driver::fit_owned_window(window)
                            .and_then(|_| super::driver::activate_owned_window_once(window))
                        {
                            *error.lock().unwrap() = Some(failure.to_string());
                            let _ = cx.update(|cx| cx.quit());
                            return;
                        }
                        fixture_fitted = true;
                    }
                }
                let ready = handle.update(cx, |root, window, cx| {
                    let host = root.view().clone().downcast::<ProbeWindow>().expect("probe root");
                    let panes = &host.read(cx).panes;
                    let counts = parsed_totals();
                    let painted = JOURNAL.get().unwrap().panes.lock().unwrap();
                    let painted_history = painted.len() == options.panes && painted.values().all(|state| state["history_size"].as_u64() == Some(options.history as u64));
                    let active = window.is_window_active();
                    let foreground = super::driver::is_foreground(JOURNAL.get().unwrap().hwnd.load(Ordering::Relaxed) as usize);
                    let filled = (!options.foreground || (active && foreground)) && painted_history && panes.len() == options.panes && peers.iter().enumerate().all(|(index, peer)| peer.warm_sent.load(Ordering::Acquire) && counts.get(index).is_some_and(|count| *count >= peer.warm_bytes.load(Ordering::Relaxed))) && panes.iter().all(|pane| pane.read(cx).terminal.term.try_lock_unfair().is_some_and(|term| {
                        let grid = term.grid();
                        grid.history_size() == options.history && b"WARM-PROBE-READY".iter().enumerate().all(|(column, byte)| grid[grid.cursor.point.line][alacritty_terminal::index::Column(column)].c == *byte as char)
                    }));
                    if !start.load(Ordering::Acquire) { window.refresh(); }
                    filled
                });
                match ready {
                    Ok(true) => {
                        let since = warmed_at.get_or_insert_with(Instant::now);
                        if since.elapsed() >= Duration::from_secs(2) { break; }
                    }
                    Ok(false) => warmed_at = None,
                    Err(_) => return,
                }
                if warm_begin.elapsed() > Duration::from_secs(120) { *error.lock().unwrap() = Some("real parser/history/paint instrumentation warmup timeout".into()); let _ = cx.update(|cx| cx.quit()); return; }
            }
            record(json!({"event":"warm_ready","history_per_pane":options.history,"warm_elapsed_ms":warm_begin.elapsed().as_millis(),"warm_bytes_per_pane":peers.iter().map(|peer|peer.warm_bytes.load(Ordering::Relaxed)).collect::<Vec<_>>(),"parsed_bytes_per_pane":parsed_totals()}));
            if options.search {
                let _ = handle.update(cx, |root, window, cx| {
                    let host = root.view().clone().downcast::<ProbeWindow>().unwrap();
                    let pane = host.read(cx).panes[0].clone();
                    pane.update(cx, |view, cx| {
                        view.open_search(window, cx);
                        let input = view.search.as_ref().unwrap().input.clone();
                        input.update(cx, |state, cx| state.set_value("native", window, cx));
                        view.recompute_matches(cx);
                        record(json!({"event":"search_query_set","pane_id":1,"query":input.read(cx).value().to_string(),"method":"real InputState set_value and TerminalView recompute_matches; query entry latency not measured"}));
                    });
                });
                let query_begin = Instant::now();
                let mut query_ready = None;
                loop {
                    cx.background_executor().timer(Duration::from_millis(25)).await;
                    let matches = handle.update(cx, |root, _, cx| {
                        let host = root.view().clone().downcast::<ProbeWindow>().unwrap();
                        let view = host.read(cx).panes[0].read(cx);
                        view.search.as_ref().filter(|search| search.input.read(cx).value().as_ref() == "native").map_or(0, |search| search.matches.len())
                    }).unwrap_or(0);
                    if matches > 0 {
                        let ready = query_ready.get_or_insert_with(Instant::now);
                        if ready.elapsed() >= Duration::from_secs(2) {
                            record(json!({"event":"search_query_ready","pane_id":1,"query":"native","matches":matches}));
                            break;
                        }
                    } else { query_ready = None; }
                    if query_begin.elapsed() >= Duration::from_secs(30) {
                        *error.lock().unwrap() = Some("real search query/match warmup timeout".into());
                        let _ = cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            record(json!({"event":"window_measurement_state","foreground_requested":options.foreground,"foreground_confirmed":super::driver::is_foreground(JOURNAL.get().unwrap().hwnd.load(Ordering::Relaxed) as usize),"on_focus_loss":"stop input driver; invalidate measurement; never reacquire focus"}));
            let parsed_before = parsed_totals();
            let begin_qpc = qpc();
            measured.store(begin_qpc as u64, Ordering::Relaxed);
            start.store(true, Ordering::Release);
            record(json!({"event":"measurement_start"}));
            let driver = match super::driver::spawn(options.clone(), stop.clone()) {
                Ok(driver) => Some(driver),
                Err(failure) => { *error.lock().unwrap() = Some(failure.to_string()); None }
            };
            cx.background_executor().timer(Duration::from_secs(options.duration_secs)).await;
            stop.store(true, Ordering::Release);
            let end_qpc = qpc();
            let parsed_after = parsed_totals();
            let actual_seconds = (end_qpc - begin_qpc) as f64 / frequency as f64;
            let parsed_interval = parsed_after.iter().zip(&parsed_before).map(|(after,before)|after.saturating_sub(*before)).collect::<Vec<_>>();
            let active_rates = parsed_interval.iter().map(|count| *count as f64 / actual_seconds).collect::<Vec<_>>();
            let active_bursts = peers.iter().map(|peer| peer.burst_count.load(Ordering::Acquire)).collect::<Vec<_>>();
            let load_valid = !options.continuous || (active_rates.len() == options.panes && active_rates.iter().all(|rate| *rate >= 1048576.) && active_bursts.iter().all(|count| *count >= (actual_seconds.floor() as u64).saturating_sub(1)));
            *stats.lock().unwrap() = json!({"start_qpc":begin_qpc,"end_qpc":end_qpc,"actual_duration_seconds":actual_seconds,"parsed_start_bytes_per_pane":parsed_before,"parsed_end_bytes_per_pane":parsed_after,"parsed_interval_bytes_per_pane":parsed_interval,"parsed_bytes_per_second_per_pane":active_rates,"continuous":options.continuous,"pane_count":options.panes,"burst_bytes":65536,"active_burst_count_per_pane":active_bursts,"load_valid":load_valid});
            if !load_valid { *error.lock().unwrap() = Some("active interval did not sustain the required 1MiB/s per pane plus 64KiB bursts".into()); }
            // Preserve final output/resize convergence separately from the active interval.
            record(json!({"event":"measurement_end"}));
            let settle_begin = Instant::now();
            let converged = loop {
                cx.background_executor().timer(Duration::from_millis(25)).await;
                let parsed = parsed_totals();
                let peers_finished = peers.iter().all(|peer| peer.finished.load(Ordering::Acquire));
                let driver_finished = driver.as_ref().is_none_or(|driver| driver.is_finished());
                let parsed_all = peers.iter().enumerate().all(|(index, peer)| parsed.get(index).is_some_and(|count| *count >= peer.warm_bytes.load(Ordering::Relaxed) + peer.sent_bytes.load(Ordering::Relaxed)));
                if peers_finished && driver_finished && parsed_all && settle_begin.elapsed() >= Duration::from_millis(500) { break true; }
                if settle_begin.elapsed() >= Duration::from_secs(5) { break false; }
            };
            if let Some(driver) = driver.filter(|driver| driver.is_finished()) {
                if driver.join().is_err() { *error.lock().unwrap() = Some("native input driver panicked".into()); }
            }
            *totals.lock().unwrap() = peers.iter().map(|peer| peer.sent_bytes.load(Ordering::Relaxed)).collect::<Vec<_>>();
            stats.lock().unwrap()["warm_bytes_per_pane"] = json!(peers.iter().map(|peer| peer.warm_bytes.load(Ordering::Relaxed)).collect::<Vec<_>>());
            stats.lock().unwrap()["parsed_converged_bytes_per_pane"] = json!(parsed_totals());
            stats.lock().unwrap()["output_converged"] = json!(converged);
            if !converged { *error.lock().unwrap() = Some("output/parser/input-driver convergence timeout".into()); }
            record(json!({"event":"output_converged","success":converged,"parsed_totals_per_pane":parsed_totals()}));
            let _ = cx.update(|cx| cx.quit());
        }).detach();
    });
    if let Some(finish) = finish.lock().unwrap().take() {
        finish()?;
    }
    Ok(())
}
