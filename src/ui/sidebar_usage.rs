//! Sidebar bottom usage tiles and side-anchored inspector popover.
//!
//! Resting at the bottom of the left rail (above the model bar), two quiet
//! borderless tiles show today's token usage and today's spend side by side.
//! Clicking either tile opens a floating inspector card beside the rail
//! focused on that metric without shifting the session list.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt as _, AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, ScrollHandle,
    SharedString, Window, canvas, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, h_flex, v_flex};
use tty7_core::core::usage_ledger::{ModelUsage, UsageBucket, UsageCollector, UsageSummary};

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::menu_fade::menu_enter_alpha;
use crate::ui::presets::{Surfaces, surface_is_dark};
use crate::ui::sidebar_motion::{MOVE, STATE, sticky_animation};

pub(crate) const USAGE_OVERLAY_ID: &str = "usage-inspector-overlay";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum UsageRange {
    Today,
    #[default]
    Days7,
    Days30,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum UsageViewMode {
    #[default]
    Chart,
    Table,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum UsageFocus {
    #[default]
    Tokens,
    Spend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsageSegment {
    Cache,
    Input,
    Output,
}

const USAGE_POLL_INTERVAL: Duration = Duration::from_secs(5);

pub(crate) struct SidebarUsageState {
    /// Latest aggregated multi-agent usage summary, rendered without blocking I/O.
    pub(crate) summary: UsageSummary,
    /// Incremental session-log & ledger collector shared with background scans.
    collector: Arc<Mutex<UsageCollector>>,
    refresh_inflight: bool,
    refresh_dirty: bool,
    poller_started: bool,
    pub(crate) open: bool,
    pub(crate) focus: UsageFocus,
    pub(crate) open_gen: u64,
    pub(crate) opened_at: Option<Instant>,
    pub(crate) range: UsageRange,
    pub(crate) view: UsageViewMode,
    pub(crate) hover_seg: Option<UsageSegment>,
    /// Last painted screen bounds of the footer dock, used to anchor the popover.
    pub(crate) dock_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) table_scroll: ScrollHandle,
}

impl Default for SidebarUsageState {
    fn default() -> Self {
        Self {
            summary: UsageSummary::default(),
            collector: Arc::new(Mutex::new(UsageCollector::default())),
            refresh_inflight: false,
            refresh_dirty: false,
            poller_started: false,
            open: false,
            focus: UsageFocus::Tokens,
            open_gen: 0,
            opened_at: None,
            range: UsageRange::Days7,
            view: UsageViewMode::Chart,
            hover_seg: None,
            dock_bounds: Rc::new(Cell::new(None)),
            table_scroll: ScrollHandle::new(),
        }
    }
}

/// Validated dataviz palette (OKLab CVD ΔE >= 8 in both light and dark modes).
#[derive(Clone, Copy)]
struct UsagePalette {
    s1: gpui::Hsla, // emphasis / cache read (blue)
    s2: gpui::Hsla, // input (orange)
    s3: gpui::Hsla, // output (aqua-green)
    delta_up: gpui::Hsla,
    delta_down: gpui::Hsla,
    tile: gpui::Hsla,
    tile_hover: gpui::Hsla,
    tile_active: gpui::Hsla,
    ic_usage: gpui::Hsla,
    ic_usage_bg: gpui::Hsla,
    ic_usage_bg_hi: gpui::Hsla,
    ic_spend: gpui::Hsla,
    ic_spend_bg: gpui::Hsla,
    ic_spend_bg_hi: gpui::Hsla,
    well: gpui::Hsla,
    well_hover: gpui::Hsla,
    hair: gpui::Hsla,
    grid: gpui::Hsla,
    axis: gpui::Hsla,
    bar_muted: gpui::Hsla,
    bar_muted_hover: gpui::Hsla,
    seg_on: gpui::Hsla,
    seg_border: gpui::Hsla,
}

impl UsagePalette {
    fn for_surface(dark: bool) -> Self {
        if dark {
            let ic_usage: gpui::Hsla = gpui::rgb(0x5a9ef0).into();
            let ic_spend: gpui::Hsla = gpui::rgb(0xe2ab46).into();
            Self {
                s1: gpui::rgb(0x3987e5).into(),
                s2: gpui::rgb(0xd95926).into(),
                s3: gpui::rgb(0x199e70).into(),
                delta_up: gpui::rgb(0x52c48a).into(),
                delta_down: gpui::rgb(0xe66767).into(),
                tile: gpui::white().opacity(0.026),
                tile_hover: gpui::white().opacity(0.055),
                tile_active: gpui::white().opacity(0.09),
                ic_usage,
                ic_usage_bg: ic_usage.opacity(0.11),
                ic_usage_bg_hi: ic_usage.opacity(0.17),
                ic_spend,
                ic_spend_bg: ic_spend.opacity(0.11),
                ic_spend_bg_hi: ic_spend.opacity(0.17),
                well: gpui::white().opacity(0.045),
                well_hover: gpui::white().opacity(0.08),
                hair: gpui::white().opacity(0.085),
                grid: gpui::white().opacity(0.065),
                axis: gpui::white().opacity(0.15),
                bar_muted: gpui::white().opacity(0.20),
                bar_muted_hover: gpui::white().opacity(0.38),
                seg_on: gpui::white().opacity(0.12),
                seg_border: gpui::white().opacity(0.10),
            }
        } else {
            let ic_usage: gpui::Hsla = gpui::rgb(0x2672cf).into();
            let ic_spend: gpui::Hsla = gpui::rgb(0xbe7f12).into();
            Self {
                s1: gpui::rgb(0x2a78d6).into(),
                s2: gpui::rgb(0xeb6834).into(),
                s3: gpui::rgb(0x1baf7a).into(),
                delta_up: gpui::rgb(0x157a46).into(),
                delta_down: gpui::rgb(0xc93b3b).into(),
                tile: gpui::black().opacity(0.026),
                tile_hover: gpui::black().opacity(0.052),
                tile_active: gpui::black().opacity(0.082),
                ic_usage,
                ic_usage_bg: ic_usage.opacity(0.10),
                ic_usage_bg_hi: ic_usage.opacity(0.16),
                ic_spend,
                ic_spend_bg: ic_spend.opacity(0.11),
                ic_spend_bg_hi: ic_spend.opacity(0.17),
                well: gpui::black().opacity(0.038),
                well_hover: gpui::black().opacity(0.068),
                hair: gpui::black().opacity(0.08),
                grid: gpui::black().opacity(0.065),
                axis: gpui::black().opacity(0.15),
                bar_muted: gpui::black().opacity(0.16),
                bar_muted_hover: gpui::black().opacity(0.34),
                seg_on: gpui::white(),
                seg_border: gpui::black().opacity(0.08),
            }
        }
    }
}

#[derive(Clone, Debug)]
struct SeriesPoint {
    short_label: String,
    full_label: String,
    bucket: UsageBucket,
    is_latest: bool,
}

// ── Local calendar & formatting helpers ─────────────────────────────────────

pub(crate) fn local_today_days() -> i64 {
    let (month, day, year) = local_ymd();
    days_from_civil(year, month, day)
}

#[cfg(unix)]
fn local_ymd() -> (i32, i32, i32) {
    unsafe {
        let mut now: libc::time_t = 0;
        libc::time(&mut now);
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        (tm.tm_mon + 1, tm.tm_mday, tm.tm_year + 1900)
    }
}

#[cfg(windows)]
fn local_ymd() -> (i32, i32, i32) {
    unsafe {
        let mut local: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut local);
        (local.wMonth as i32, local.wDay as i32, local.wYear as i32)
    }
}

#[cfg(not(any(unix, windows)))]
fn local_ymd() -> (i32, i32, i32) {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| (elapsed.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    civil_from_days(days)
}

#[cfg(unix)]
fn local_utc_offset_secs() -> i64 {
    unsafe {
        let mut now: libc::time_t = 0;
        libc::time(&mut now);
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm.tm_gmtoff as i64
    }
}

#[cfg(windows)]
fn local_utc_offset_secs() -> i64 {
    unsafe {
        let mut local: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        let mut utc: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut local);
        windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut utc);
        let local_days =
            days_from_civil(local.wYear as i32, local.wMonth as i32, local.wDay as i32);
        let utc_days = days_from_civil(utc.wYear as i32, utc.wMonth as i32, utc.wDay as i32);
        let local_secs = local_days * 86_400
            + local.wHour as i64 * 3_600
            + local.wMinute as i64 * 60
            + local.wSecond as i64;
        let utc_secs = utc_days * 86_400
            + utc.wHour as i64 * 3_600
            + utc.wMinute as i64 * 60
            + utc.wSecond as i64;
        // Round to nearest minute in case the second ticked between the two calls.
        ((local_secs - utc_secs + 30).div_euclid(60)) * 60
    }
}

#[cfg(not(any(unix, windows)))]
fn local_utc_offset_secs() -> i64 {
    0
}

/// Days since the Unix epoch for a civil date (Howard Hinnant's inverse).
pub(crate) fn days_from_civil(year: i32, month: i32, day: i32) -> i64 {
    let year = year - i32::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era as i64) * 146_097 + doe as i64 - 719_468
}

/// Civil date `(month, day, year)` from days since the Unix epoch.
pub(crate) fn civil_from_days(days: i64) -> (i32, i32, i32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i32 + (era as i32) * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as i32;
    let month = (mp + if mp < 10 { 3 } else { -9 }) as i32;
    (month, day, year + i32::from(month <= 2))
}

fn fmt_tokens(n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    if n >= 1_000_000 {
        let s = format!("{:.2}", n as f64 / 1_000_000.);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("{s}M")
    } else if n >= 1_000 {
        let s = format!("{:.1}", n as f64 / 1_000.);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("{s}K")
    } else {
        n.to_string()
    }
}

fn fmt_axis(n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    if n >= 1_000_000 {
        let s = format!("{:.1}", n as f64 / 1_000_000.);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("{s}M")
    } else if n >= 1_000 {
        format!("{}K", ((n as f64) / 1_000.).round() as u64)
    } else {
        n.to_string()
    }
}

fn fmt_cost(micros: Option<u64>) -> Option<String> {
    let micros = micros?;
    let dollars = micros as f64 / 1_000_000.;
    if dollars > 0. && dollars < 0.01 {
        Some("<$0.01".to_string())
    } else {
        Some(format!("${dollars:.2}"))
    }
}

fn fmt_display_cost(cost: Option<(u64, bool)>) -> Option<String> {
    let (micros, complete) = cost?;
    let base = fmt_cost(Some(micros))?;
    if complete {
        Some(base)
    } else {
        Some(format!("{base}+"))
    }
}

fn fmt_axis_cost(micros: u64) -> String {
    if micros == 0 {
        return "$0".to_string();
    }
    let dollars = micros as f64 / 1_000_000.;
    if dollars >= 10. {
        format!("${:.0}", dollars.round())
    } else if dollars >= 0.1 {
        let s = format!("{dollars:.1}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("${s}")
    } else {
        format!("${dollars:.2}")
    }
}

fn nice_y_max_with_floor(raw_max: u64, floor: u64) -> u64 {
    let raw = raw_max.max(floor) as f64;
    let half = raw / 2.;
    let mag = 10_f64.powf(half.log10().floor());
    let norm = half / mag;
    let mult = if norm <= 1. {
        1.
    } else if norm <= 2. {
        2.
    } else if norm <= 5. {
        5.
    } else {
        10.
    };
    let step = mult * mag;
    ((raw / step).ceil() * step).round() as u64
}

fn nice_y_max(raw_max: u64) -> u64 {
    nice_y_max_with_floor(raw_max, 1_000)
}

fn nice_y_max_cost(raw_max_micros: u64) -> u64 {
    nice_y_max_with_floor(raw_max_micros, 100_000)
}

fn build_series(
    summary: &UsageSummary,
    today: i64,
    range: UsageRange,
) -> (Vec<SeriesPoint>, u64, Option<u64>) {
    match range {
        UsageRange::Today => {
            let last_active = summary
                .today_hours
                .iter()
                .rposition(|b| b.total_tokens > 0)
                .unwrap_or(11);
            let today_label = t(L10nKey::SidebarUsageToday);
            let points = summary
                .today_hours
                .iter()
                .enumerate()
                .map(|(i, bucket)| {
                    let h0 = i * 2;
                    let h1 = h0 + 2;
                    SeriesPoint {
                        short_label: format!("{h0:02}:00"),
                        full_label: format!("{today_label} {h0:02}:00–{h1:02}:00"),
                        bucket: *bucket,
                        is_latest: i == last_active && bucket.total_tokens > 0,
                    }
                })
                .collect();
            let prev_bucket = summary.by_day.get(&(today - 1));
            let prev_tokens = prev_bucket.map(|b| b.total_tokens).unwrap_or(0);
            let prev_cost = prev_bucket.and_then(|b| b.display_cost_micros().map(|(c, _)| c));
            (points, prev_tokens, prev_cost)
        }
        UsageRange::Days7 | UsageRange::Days30 => {
            let count: i64 = if range == UsageRange::Days7 { 7 } else { 30 };
            let mut points = Vec::with_capacity(count as usize);
            for offset in (0..count).rev() {
                let day = today - offset;
                let (m, d, y) = civil_from_days(day);
                let bucket = summary.by_day.get(&day).copied().unwrap_or_default();
                points.push(SeriesPoint {
                    short_label: format!("{m}/{d}"),
                    full_label: format!("{y:04}-{m:02}-{d:02}"),
                    bucket,
                    is_latest: offset == 0,
                });
            }
            let mut prev_agg = UsageBucket::default();
            for offset in count..(count * 2) {
                if let Some(b) = summary.by_day.get(&(today - offset)) {
                    prev_agg.merge(b);
                }
            }
            (
                points,
                prev_agg.total_tokens,
                prev_agg.display_cost_micros().map(|(c, _)| c),
            )
        }
    }
}

fn top_models_with_other(models: &[ModelUsage]) -> Vec<ModelUsage> {
    if models.len() <= 3 {
        return models.to_vec();
    }
    let mut out = models[..2].to_vec();
    let mut other = ModelUsage {
        model: t(L10nKey::SidebarUsageOtherModels).to_string(),
        tokens: 0,
        cost_micros: None,
        cost_complete: true,
    };
    for m in &models[2..] {
        other.tokens = other.tokens.saturating_add(m.tokens);
        other.cost_complete = other.cost_complete && m.cost_complete;
        match (&mut other.cost_micros, m.cost_micros) {
            (Some(total), Some(c)) => *total = total.saturating_add(c),
            (None, Some(c)) => other.cost_micros = Some(c),
            (_, None) => {}
        }
    }
    if other.tokens > 0 {
        out.push(other);
    }
    out
}

// ── Tty7App integration ─────────────────────────────────────────────────────

impl Tty7App {
    pub(crate) fn close_usage_popover(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_usage.open {
            self.sidebar_usage.open = false;
            self.sidebar_usage.hover_seg = None;
            let from = menu_enter_alpha(self.sidebar_usage.opened_at.take());
            self.start_menu_fade(USAGE_OVERLAY_ID, from, cx);
        }
    }

    fn toggle_usage_popover_for(&mut self, focus: UsageFocus, cx: &mut Context<Self>) {
        if self.sidebar_usage.open && self.sidebar_usage.focus == focus {
            self.close_usage_popover(cx);
        } else if self.sidebar_usage.open {
            self.sidebar_usage.focus = focus;
            self.sidebar_usage.hover_seg = None;
        } else {
            self.close_model_menu(cx);
            self.close_think_menu(cx);
            self.sidebar_preview.cancel();
            self.sidebar_usage.open = true;
            self.sidebar_usage.focus = focus;
            self.sidebar_usage.hover_seg = None;
            self.sidebar_usage.open_gen = self.menu_enter_gen();
            self.sidebar_usage.opened_at = Some(Instant::now());
            self.refresh_usage_summary(cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    fn toggle_usage_popover(&mut self, cx: &mut Context<Self>) {
        self.toggle_usage_popover_for(UsageFocus::Tokens, cx);
    }

    /// Start periodic background polling of local agent session logs and the
    /// fallback usage ledger. Skipped in tests so UI snapshots stay deterministic.
    pub(crate) fn start_usage_poller(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.sidebar_usage.poller_started {
            return;
        }
        self.sidebar_usage.poller_started = true;
        self.refresh_usage_summary(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(USAGE_POLL_INTERVAL).await;
                let alive = this
                    .update(cx, |app, cx| {
                        app.refresh_usage_summary(cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Incrementally refresh multi-agent usage on a background thread and notify
    /// the view only when the summary actually changes.
    pub(crate) fn refresh_usage_summary(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        if self.sidebar_usage.refresh_inflight {
            self.sidebar_usage.refresh_dirty = true;
            return;
        }
        self.sidebar_usage.refresh_inflight = true;
        let collector = Arc::clone(&self.sidebar_usage.collector);
        let today = local_today_days();
        let offset_secs = local_utc_offset_secs();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move {
                    let mut guard = collector
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.refresh(today, offset_secs)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.sidebar_usage.refresh_inflight = false;
                if app.sidebar_usage.summary != loaded {
                    app.sidebar_usage.summary = loaded;
                    cx.notify();
                }
                if std::mem::take(&mut app.sidebar_usage.refresh_dirty) {
                    app.refresh_usage_summary(cx);
                }
            });
        })
        .detach();
    }

    /// Resting footer widget: two quiet borderless tiles side by side
    /// (today's token usage + today's spend), each with a dedicated left icon
    /// column. Sits between the session list and the model bar.
    pub(crate) fn render_usage_dock(
        &mut self,
        _width: f32,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let today = local_today_days();
        let surfaces = cx.global::<Surfaces>();
        let dark = surface_is_dark(gpui::rgb(surfaces.sidebar.base).into());
        let pal = UsagePalette::for_surface(dark);
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let label_rest = muted.opacity(0.75);
        let open = self.sidebar_usage.open;
        let focus = self.sidebar_usage.focus;

        let today_bucket = self
            .sidebar_usage
            .summary
            .by_day
            .get(&today)
            .copied()
            .unwrap_or_default();
        let has_tokens = today_bucket.total_tokens > 0;
        let cost_str = fmt_display_cost(today_bucket.display_cost_micros());

        let tokens_value = if has_tokens {
            fmt_tokens(today_bucket.total_tokens)
        } else {
            "0".to_string()
        };
        let (spend_value, spend_muted) = if !has_tokens {
            ("$0.00".to_string(), true)
        } else if let Some(cost) = cost_str {
            (cost, false)
        } else {
            ("—".to_string(), true)
        };

        let render_tile = |id: &'static str,
                           group: &'static str,
                           tile_focus: UsageFocus,
                           icon_path: &'static str,
                           ic_fg: gpui::Hsla,
                           ic_bg: gpui::Hsla,
                           ic_bg_hi: gpui::Hsla,
                           label: &'static str,
                           value: String,
                           value_muted: bool,
                           cx: &mut Context<Self>| {
            let active = open && focus == tile_focus;
            let badge = div()
                .flex_shrink_0()
                .size(px(26. * scale))
                .rounded(px(7. * scale))
                .flex()
                .items_center()
                .justify_center()
                .bg(if active { ic_bg_hi } else { ic_bg })
                .when(!active, |el| el.group_hover(group, |s| s.bg(ic_bg_hi)))
                .text_color(ic_fg)
                .child(Icon::empty().path(icon_path).size(px(15. * scale)));

            let body = v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1. * scale))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(10.5 * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(13.5 * scale))
                        .text_color(if active { muted } else { label_rest })
                        .when(!active, |el| el.group_hover(group, |s| s.text_color(muted)))
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14. * scale))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(17.5 * scale))
                        .text_color(if value_muted { muted } else { text })
                        .child(value),
                );

            h_flex()
                .id(id)
                .group(group)
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(8. * scale))
                .px(px(9. * scale))
                .py(px(8. * scale))
                .rounded(px(9. * scale))
                .bg(if active { pal.tile_active } else { pal.tile })
                .cursor_pointer()
                .when(!active, |el| el.hover(|s| s.bg(pal.tile_hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_usage_popover_for(tile_focus, cx);
                }))
                .child(badge)
                .child(body)
        };

        let usage_tile = render_tile(
            "sidebar-usage-tile-tokens",
            "usage-tile-tokens",
            UsageFocus::Tokens,
            "icons/token-usage.svg",
            pal.ic_usage,
            pal.ic_usage_bg,
            pal.ic_usage_bg_hi,
            t(L10nKey::SidebarTodayTokens),
            tokens_value,
            !has_tokens,
            cx,
        );
        let spend_tile = render_tile(
            "sidebar-usage-tile-spend",
            "usage-tile-spend",
            UsageFocus::Spend,
            "icons/token-cost.svg",
            pal.ic_spend,
            pal.ic_spend_bg,
            pal.ic_spend_bg_hi,
            t(L10nKey::SidebarTodaySpend),
            spend_value,
            spend_muted,
            cx,
        );

        let bounds_cell = self.sidebar_usage.dock_bounds.clone();
        let pair = h_flex()
            .id("sidebar-usage-dock")
            .relative()
            .w_full()
            .gap(px(6. * scale))
            .child(
                canvas(
                    move |bounds, _window, _cx| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(usage_tile)
            .child(spend_tile);

        div()
            .flex_shrink_0()
            .w_full()
            .px(px(8. * scale))
            .pt(px(6. * scale))
            .pb(px(2. * scale))
            .child(pair)
            .into_any_element()
    }

    /// Compact `40 × 36` usage trigger for the single-column icon rail. Records
    /// the same `dock_bounds` anchor as [`Self::render_usage_dock`] so clicking
    /// it opens the floating usage inspector popover right beside the rail.
    pub(crate) fn render_usage_icon_tile(
        &mut self,
        tile_w: f32,
        tile_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let today = local_today_days();
        let sf = cx.global::<Surfaces>().sidebar;
        let open = self.sidebar_usage.open;
        let today_bucket = self
            .sidebar_usage
            .summary
            .by_day
            .get(&today)
            .copied()
            .unwrap_or_default();
        let tip = if today_bucket.total_tokens > 0 {
            match fmt_display_cost(today_bucket.display_cost_micros()) {
                Some(cost) => format!(
                    "{} · {} · {cost}",
                    t(L10nKey::SidebarTodayTokens),
                    fmt_tokens(today_bucket.total_tokens)
                ),
                None => format!(
                    "{} · {}",
                    t(L10nKey::SidebarTodayTokens),
                    fmt_tokens(today_bucket.total_tokens)
                ),
            }
        } else {
            t(L10nKey::SidebarTodayTokens).to_string()
        };
        let bounds_cell = self.sidebar_usage.dock_bounds.clone();
        div()
            .id("sidebar-icon-usage")
            .when(cfg!(test), |tile| {
                tile.debug_selector(|| "sidebar-icon-usage".into())
            })
            .relative()
            .flex_shrink_0()
            .w(px(tile_w))
            .h(px(tile_h))
            .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(open, |tile| tile.bg(gpui::rgb(sf.selected)))
            .when(!open, |tile| tile.hover(move |s| s.bg(gpui::rgb(sf.hover))))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_usage_popover_for(UsageFocus::Tokens, cx);
            }))
            .child(
                canvas(
                    move |bounds, _window, _cx| bounds_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                Icon::empty()
                    .path("icons/token-usage.svg")
                    .size(px(16.))
                    .text_color(if open {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
            .into_any_element()
    }

    /// Floating side-anchored inspector popover rendered in the window overlay
    /// layer beside the left rail.
    pub(crate) fn render_usage_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.sidebar_usage.open;
        let fading = self.menu_fade_gen(USAGE_OVERLAY_ID).is_some()
            && !(self.model_menu_open || self.think_menu_open);
        if !open && !fading {
            return None;
        }
        let anchor = self.sidebar_usage.dock_bounds.get()?;
        let today = local_today_days();
        let summary = self.sidebar_usage.summary.clone();

        let surfaces = cx.global::<Surfaces>();
        let popover_base: gpui::Hsla = gpui::rgb(surfaces.popover.base).into();
        let dark = surface_is_dark(popover_base);
        let pal = UsagePalette::for_surface(dark);
        let ink: gpui::Hsla = gpui::rgb(surfaces.popover.text_resting).into();
        let ink2 = cx.theme().muted_foreground;
        let ink3 = ink2.opacity(0.68);
        let border = cx.theme().border;
        let range = self.sidebar_usage.range;
        let view = self.sidebar_usage.view;

        // 1. Top control row: segmented range picker + table/chart toggle
        let seg = h_flex()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(pal.well)
            .children(
                [
                    (
                        UsageRange::Today,
                        L10nKey::SidebarUsageToday,
                        "usage-r-today",
                    ),
                    (UsageRange::Days7, L10nKey::SidebarUsage7d, "usage-r-7d"),
                    (UsageRange::Days30, L10nKey::SidebarUsage30d, "usage-r-30d"),
                ]
                .into_iter()
                .map(|(r, key, id)| {
                    let active = range == r;
                    div()
                        .id(id)
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active { ink } else { ink2 })
                        .when(active, |el| {
                            el.bg(pal.seg_on)
                                .border_1()
                                .border_color(pal.seg_border)
                                .shadow_xs()
                        })
                        .when(!active, |el| el.hover(|s| s.text_color(ink)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar_usage.range = r;
                            this.sidebar_usage.hover_seg = None;
                            cx.notify();
                        }))
                        .child(t(key))
                }),
            );

        let view_tip = if view == UsageViewMode::Table {
            t(L10nKey::SidebarUsageChartView)
        } else {
            t(L10nKey::SidebarUsageTableView)
        };
        let view_btn = div()
            .id("usage-view-toggle")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .text_color(if view == UsageViewMode::Table {
                ink
            } else {
                ink2
            })
            .when(view == UsageViewMode::Table, |el| el.bg(pal.seg_on))
            .hover(|s| s.bg(pal.well_hover).text_color(ink))
            .tooltip(move |window, cx| Tooltip::new(view_tip).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.sidebar_usage.view = match this.sidebar_usage.view {
                    UsageViewMode::Chart => UsageViewMode::Table,
                    UsageViewMode::Table => UsageViewMode::Chart,
                };
                cx.notify();
            }))
            .child(
                Icon::empty()
                    .path(if view == UsageViewMode::Table {
                        "icons/usage-chart.svg"
                    } else {
                        "icons/usage-table.svg"
                    })
                    .size(px(14.)),
            );

        let top_row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .mb(px(14.))
            .child(seg)
            .child(view_btn);

        let (series, prev_tokens, prev_cost) = build_series(&summary, today, range);
        let mut agg = UsageBucket::default();
        for pt in &series {
            agg.merge(&pt.bucket);
        }

        let mut card_body = v_flex().w_full().child(top_row);

        if agg.total_tokens == 0 {
            card_body = card_body.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .py(px(26.))
                    .px(px(8.))
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(t(L10nKey::SidebarUsageEmptyTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(ink2)
                            .text_center()
                            .child(t(L10nKey::SidebarUsageEmptyBody)),
                    ),
            );
        } else {
            // 2. Hero Stat Row (emphasizes whichever tile opened the inspector)
            let agg_display_cost = agg.display_cost_micros();
            let agg_cost_micros = agg_display_cost.map(|(c, _)| c);
            let known_cost = fmt_display_cost(agg_display_cost);
            let spend_focus =
                self.sidebar_usage.focus == UsageFocus::Spend && known_cost.is_some();

            let mut hero_left = h_flex().items_baseline().gap(px(6.)).child(
                div()
                    .text_size(px(26.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(28.))
                    .text_color(ink)
                    .child(if spend_focus {
                        known_cost.clone().unwrap_or_default()
                    } else {
                        fmt_tokens(agg.total_tokens)
                    }),
            );
            if !spend_focus {
                hero_left = hero_left.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink2)
                        .child("tokens"),
                );
            }

            let delta_pair = if spend_focus {
                prev_cost
                    .filter(|&p| p > 0)
                    .zip(agg_cost_micros)
                    .map(|(p, c)| (p as f64, c as f64))
            } else {
                (prev_tokens > 0).then_some((prev_tokens as f64, agg.total_tokens as f64))
            };
            if let Some((prev_val, cur_val)) = delta_pair {
                let pct = (((cur_val - prev_val) / prev_val) * 100.).round() as i64;
                let delta_color = if pct > 0 {
                    pal.delta_up
                } else if pct < 0 {
                    pal.delta_down
                } else {
                    ink2
                };
                let sign = if pct >= 0 { "+" } else { "" };
                hero_left = hero_left.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded_full()
                        .bg(pal.well)
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(delta_color)
                        .child(format!("{sign}{pct}%")),
                );
            }

            let hero_right_text = if spend_focus {
                fmt_tokens(agg.total_tokens)
            } else {
                known_cost.clone().unwrap_or_else(|| {
                    t_fmt(
                        L10nKey::SidebarUsageTurns,
                        &[("count", &agg.turns.to_string())],
                    )
                })
            };

            let hero_row = h_flex()
                .w_full()
                .items_end()
                .justify_between()
                .gap(px(10.))
                .mb(px(6.))
                .child(hero_left)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(20.))
                        .text_color(ink)
                        .child(hero_right_text),
                );

            // Sub-metrics row: cache hit · daily avg (or peak) · turns
            let cache_pct = agg.cache_hit_pct();
            let second_metric = if range == UsageRange::Today {
                let peak = series
                    .iter()
                    .max_by_key(|p| {
                        if spend_focus {
                            p.bucket.display_cost_micros().map(|(c, _)| c).unwrap_or(0)
                        } else {
                            p.bucket.total_tokens
                        }
                    })
                    .map(|p| p.short_label.clone())
                    .unwrap_or_default();
                (t(L10nKey::SidebarUsagePeak), peak)
            } else if spend_focus {
                let avg_micros = agg_cost_micros.unwrap_or(0) / (series.len().max(1) as u64);
                (
                    t(L10nKey::SidebarUsageDailyAvg),
                    fmt_cost(Some(avg_micros)).unwrap_or_else(|| "$0.00".to_string()),
                )
            } else {
                let avg = agg.total_tokens / (series.len().max(1) as u64);
                (t(L10nKey::SidebarUsageDailyAvg), fmt_tokens(avg))
            };

            let mut sub_row = h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .mb(px(14.))
                .text_size(px(11.))
                .text_color(ink2)
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(t(L10nKey::SidebarUsageCacheHit))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ink)
                                .child(format!("{cache_pct}%")),
                        ),
                )
                .child(
                    h_flex().gap(px(4.)).child(second_metric.0).child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(second_metric.1),
                    ),
                );
            if known_cost.is_some() {
                sub_row = sub_row.child(div().text_color(ink2).child(t_fmt(
                    L10nKey::SidebarUsageTurnsLong,
                    &[("count", &agg.turns.to_string())],
                )));
            }

            card_body = card_body.child(hero_row).child(sub_row);

            if view == UsageViewMode::Table {
                card_body = card_body.child(self.render_usage_table(
                    &series,
                    range,
                    known_cost.is_some(),
                    spend_focus,
                    pal,
                    ink,
                    ink2,
                    ink3,
                ));
            } else {
                card_body = card_body
                    .child(self.render_usage_chart(
                        &series,
                        range,
                        spend_focus,
                        pal,
                        ink,
                        ink2,
                        ink3,
                    ))
                    .child(self.render_usage_composition(&agg, pal, ink, ink2, ink3, cx))
                    .child(self.render_usage_models(&summary, range, pal, ink, ink2));
            }
        }

        let card_w: f32 = 344.;
        let card = v_flex()
            .w(px(card_w))
            .p(px(14.))
            .rounded(px(14.))
            .bg(popover_base)
            .border_1()
            .border_color(if dark {
                gpui::white().opacity(0.13)
            } else {
                border
            })
            .shadow_lg()
            .child(card_body);

        // Anchor beside the left rail, bottom-aligned with the usage dock
        let viewport = window.viewport_size();
        let rest_left = (anchor.origin.x + anchor.size.width + px(12.))
            .min(viewport.width - px(card_w + 12.))
            .max(px(12.));
        let rest_bottom = (viewport.height - (anchor.origin.y + anchor.size.height)).max(px(12.));

        let entering = open;
        let anim_gen = if entering {
            self.sidebar_usage.open_gen
        } else {
            self.menu_fade_gen(USAGE_OVERLAY_ID).unwrap_or(0)
        };
        let exit_from = if entering {
            0.
        } else {
            self.menu_fade_from(USAGE_OVERLAY_ID).unwrap_or(1.)
        };

        let placed = div()
            .occlude()
            .absolute()
            .left(rest_left)
            .bottom(rest_bottom)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(card)
            .with_animation(
                (
                    SharedString::from(format!(
                        "{USAGE_OVERLAY_ID}-{}",
                        if entering { "in" } else { "out" }
                    )),
                    anim_gen as usize,
                ),
                sticky_animation(if entering { MOVE } else { STATE }),
                move |el, delta| {
                    let alpha = if entering {
                        delta
                    } else {
                        exit_from * (1. - delta)
                    };
                    el.opacity(alpha).left(rest_left - px(8. * (1. - alpha)))
                },
            );

        Some(
            div()
                .id(USAGE_OVERLAY_ID)
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_usage_popover(cx);
                        cx.notify();
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        this.close_usage_popover(cx);
                        cx.notify();
                    }
                }))
                .child(placed)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_usage_chart(
        &self,
        series: &[SeriesPoint],
        range: UsageRange,
        spend_focus: bool,
        pal: UsagePalette,
        ink: gpui::Hsla,
        ink2: gpui::Hsla,
        ink3: gpui::Hsla,
    ) -> AnyElement {
        const PLOT_H: f32 = 86.;
        const Y_AXIS_W: f32 = 34.;
        const PLOT_W: f32 = 278.;
        let n = series.len().max(1);
        let metric_of = |pt: &SeriesPoint| {
            if spend_focus {
                pt.bucket
                    .display_cost_micros()
                    .map(|(c, _)| c)
                    .unwrap_or(0)
            } else {
                pt.bucket.total_tokens
            }
        };
        let raw_max = series.iter().map(metric_of).max().unwrap_or(0);
        let y_max = if spend_focus {
            nice_y_max_cost(raw_max)
        } else {
            nice_y_max(raw_max)
        };
        let fmt_y = |v: u64| {
            if spend_focus {
                fmt_axis_cost(v)
            } else {
                fmt_axis(v)
            }
        };

        let slot_w = PLOT_W / n as f32;
        let fill_ratio = if n <= 7 {
            0.48
        } else if n <= 12 {
            0.54
        } else {
            0.64
        };
        let bar_w = (slot_w * fill_ratio).floor().clamp(4., 20.);
        let radius = if bar_w >= 10. { 4. } else { 2. };

        // Left Y-axis ticks aligned with top (yMax), mid (yMax/2), and baseline (0)
        let y_axis = v_flex()
            .flex_shrink_0()
            .w(px(Y_AXIS_W))
            .h(px(PLOT_H))
            .pr(px(6.))
            .justify_between()
            .items_end()
            .text_size(px(10.))
            .line_height(px(10.))
            .text_color(ink3)
            .child(div().child(fmt_y(y_max)))
            .child(div().child(fmt_y(y_max / 2)))
            .child(div().child(fmt_y(0)));

        // Horizontal solid hairline gridlines (top, mid) + baseline
        let grid_layer = div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(pal.grid),
            )
            .child(
                div()
                    .absolute()
                    .top(px(PLOT_H / 2.))
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(pal.grid),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(pal.axis),
            );

        // Full-height interactive hit slots + rounded-top bars
        let bars_layer =
            h_flex()
                .relative()
                .size_full()
                .items_end()
                .children(series.iter().enumerate().map(|(idx, pt)| {
                    let metric_val = metric_of(pt);
                    let bar_h = if metric_val == 0 {
                        0.
                    } else {
                        ((metric_val as f32 / y_max as f32) * PLOT_H).max(3.)
                    };
                    let is_emph = pt.is_latest;
                    let group_name: SharedString = format!("usage-bar-slot-{idx}").into();
                    let date_line = pt.full_label.clone();
                    let tok_val = fmt_tokens(pt.bucket.total_tokens);
                    let cost_val = fmt_display_cost(pt.bucket.display_cost_micros());
                    let cache_val = format!("{}%", pt.bucket.cache_hit_pct());
                    let key_color = if is_emph { pal.s1 } else { ink2 };
                    let spend_label = t(L10nKey::SidebarSpend);
                    let cache_label = t(L10nKey::SidebarUsageCacheHit);

                    let bar = (bar_h > 0.).then(|| {
                        div()
                            .w(px(bar_w))
                            .h(px(bar_h))
                            .rounded_t(px(radius))
                            .bg(if is_emph { pal.s1 } else { pal.bar_muted })
                            .when(!is_emph, |el| {
                                el.group_hover(group_name.clone(), |s| s.bg(pal.bar_muted_hover))
                            })
                            .when(is_emph, |el| {
                                el.group_hover(group_name.clone(), |s| s.opacity(0.88))
                            })
                    });

                    div()
                        .id(("usage-bar-hit", idx))
                        .group(group_name)
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_end()
                        .justify_center()
                        .cursor_pointer()
                        .children(bar)
                        .tooltip(move |window, cx| {
                            let date_line = date_line.clone();
                            let tok_val = tok_val.clone();
                            let cost_val = cost_val.clone();
                            let cache_val = cache_val.clone();
                            Tooltip::element(move |_, _| {
                                let row = |label: &'static str, val: String, with_key: bool| {
                                    let left = if with_key {
                                        h_flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .text_color(ink2)
                                            .child(
                                                div()
                                                    .w(px(8.))
                                                    .h(px(2.))
                                                    .rounded_full()
                                                    .bg(key_color),
                                            )
                                            .child(label)
                                            .into_any_element()
                                    } else {
                                        div().text_color(ink2).child(label).into_any_element()
                                    };
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .gap(px(12.))
                                        .text_size(px(11.))
                                        .child(left)
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(ink)
                                                .child(val),
                                        )
                                };
                                let mut tip = v_flex().min_w(px(124.)).gap(px(3.)).child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(ink2)
                                        .child(date_line.clone()),
                                );
                                if spend_focus {
                                    if let Some(ref c) = cost_val {
                                        tip = tip.child(row(spend_label, c.clone(), true));
                                    }
                                    tip = tip.child(row("Tokens", tok_val.clone(), false));
                                } else {
                                    tip = tip.child(row("Tokens", tok_val.clone(), true));
                                    if let Some(ref c) = cost_val {
                                        tip = tip.child(row(spend_label, c.clone(), false));
                                    }
                                }
                                tip.child(row(cache_label, cache_val.clone(), false))
                            })
                            .build(window, cx)
                        })
                }));

        let plot = div()
            .relative()
            .flex_1()
            .h(px(PLOT_H))
            .child(grid_layer)
            .child(bars_layer);

        // X-axis tick row: centered under every bar for 7d, sparse & edge-clean for 12/30 bars
        let x_ticks: AnyElement = if n <= 7 {
            h_flex()
                .w_full()
                .pl(px(Y_AXIS_W))
                .pt(px(5.))
                .children(series.iter().enumerate().map(|(idx, pt)| {
                    let label = if idx == n - 1 && range != UsageRange::Today {
                        t(L10nKey::SidebarUsageToday).to_string()
                    } else {
                        pt.short_label.clone()
                    };
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .text_size(px(10.))
                        .text_color(ink3)
                        .child(label)
                }))
                .into_any_element()
        } else {
            let indices: &[usize] = if n <= 12 {
                &[0, 3, 6, 9, 11]
            } else {
                &[0, 10, 20, 29]
            };
            h_flex()
                .w_full()
                .pl(px(Y_AXIS_W))
                .pt(px(5.))
                .justify_between()
                .children(
                    indices
                        .iter()
                        .filter_map(|&idx| series.get(idx))
                        .enumerate()
                        .map(|(pos, pt)| {
                            let is_last = pos == indices.len() - 1;
                            let label = if is_last && range != UsageRange::Today {
                                t(L10nKey::SidebarUsageToday).to_string()
                            } else {
                                pt.short_label.clone()
                            };
                            div().text_size(px(10.)).text_color(ink3).child(label)
                        }),
                )
                .into_any_element()
        };

        v_flex()
            .w_full()
            .mb(px(14.))
            .child(h_flex().w_full().items_start().child(y_axis).child(plot))
            .child(x_ticks)
            .into_any_element()
    }

    fn render_usage_composition(
        &self,
        agg: &UsageBucket,
        pal: UsagePalette,
        ink: gpui::Hsla,
        ink2: gpui::Hsla,
        ink3: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let total = agg.total_tokens.max(1);
        let parts = [
            (
                UsageSegment::Cache,
                t(L10nKey::SidebarUsageCacheRead),
                agg.cache_read_tokens,
                pal.s1,
            ),
            (
                UsageSegment::Input,
                t(L10nKey::SidebarUsageInput),
                agg.non_cache_input_tokens(),
                pal.s2,
            ),
            (
                UsageSegment::Output,
                t(L10nKey::SidebarUsageOutput),
                agg.output_tokens,
                pal.s3,
            ),
        ];

        let hover_seg = self.sidebar_usage.hover_seg;
        let note = hover_seg
            .and_then(|sel| parts.iter().find(|(k, _, _, _)| *k == sel))
            .map(|(_, label, val, _)| format!("{label} {}", fmt_tokens(*val)))
            .unwrap_or_else(|| {
                t_fmt(
                    L10nKey::SidebarUsageTotal,
                    &[("value", &fmt_tokens(agg.total_tokens))],
                )
            });

        let active_parts: Vec<_> = parts
            .iter()
            .copied()
            .filter(|(_, _, v, _)| *v > 0)
            .collect();
        let gaps = active_parts.len().saturating_sub(1) as f32 * 2.;
        let bar_total_w = (316. - gaps).max(16.);

        let seg_bar = h_flex().w_full().h(px(7.)).gap(px(2.)).mb(px(8.)).children(
            active_parts
                .iter()
                .enumerate()
                .map(|(i, &(seg, _, val, color))| {
                    let w = ((val as f64 / total as f64) as f32 * bar_total_w).max(4.);
                    let dimmed = hover_seg.is_some_and(|h| h != seg);
                    div()
                        .id(("usage-seg-bar", i))
                        .h_full()
                        .w(px(w))
                        .rounded_full()
                        .bg(color)
                        .opacity(if dimmed { 0.28 } else { 1.0 })
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if *hovered {
                                this.sidebar_usage.hover_seg = Some(seg);
                            } else if this.sidebar_usage.hover_seg == Some(seg) {
                                this.sidebar_usage.hover_seg = None;
                            }
                            cx.notify();
                        }))
                }),
        );

        // Legend stays in neutral text tokens; color swatch carries series identity
        let legend = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .children(
                active_parts
                    .iter()
                    .enumerate()
                    .map(|(i, &(seg, label, val, color))| {
                        let pct = ((val as f64 / total as f64) * 100.).round() as u64;
                        let dimmed = hover_seg.is_some_and(|h| h != seg);
                        h_flex()
                            .id(("usage-seg-leg", i))
                            .items_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .opacity(if dimmed { 0.40 } else { 1.0 })
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.sidebar_usage.hover_seg = Some(seg);
                                } else if this.sidebar_usage.hover_seg == Some(seg) {
                                    this.sidebar_usage.hover_seg = None;
                                }
                                cx.notify();
                            }))
                            .child(div().size(px(7.)).rounded(px(2.)).bg(color))
                            .child(div().text_size(px(11.)).text_color(ink2).child(label))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ink)
                                    .child(format!("{pct}%")),
                            )
                    }),
            );

        v_flex()
            .w_full()
            .pt(px(12.))
            .border_t_1()
            .border_color(pal.hair)
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .justify_between()
                    .mb(px(8.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink2)
                            .child(t(L10nKey::SidebarUsageComposition)),
                    )
                    .child(div().text_size(px(11.)).text_color(ink3).child(note)),
            )
            .child(seg_bar)
            .child(legend)
            .into_any_element()
    }

    fn render_usage_models(
        &self,
        summary: &UsageSummary,
        range: UsageRange,
        pal: UsagePalette,
        ink: gpui::Hsla,
        ink2: gpui::Hsla,
    ) -> AnyElement {
        let raw = match range {
            UsageRange::Today => &summary.models_today,
            UsageRange::Days7 => &summary.models_7d,
            UsageRange::Days30 => &summary.models_30d,
        };
        let models = top_models_with_other(raw);
        if models.is_empty() {
            return div().into_any_element();
        }
        let max_tok = models.iter().map(|m| m.tokens).max().unwrap_or(1).max(1);

        let rows = v_flex()
            .w_full()
            .gap(px(8.))
            .children(models.into_iter().enumerate().map(|(idx, m)| {
                let fill_w = ((m.tokens as f64 / max_tok as f64) as f32 * 72.)
                    .round()
                    .clamp(3., 72.);
                let cost = fmt_display_cost(m.display_cost_micros());
                let mut val_row = h_flex().flex_shrink_0().items_baseline().gap(px(3.)).child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .child(fmt_tokens(m.tokens)),
                );
                if let Some(c) = cost {
                    val_row = val_row.child(
                        div()
                            .text_size(px(11.))
                            .text_color(ink2)
                            .child(format!("· {c}")),
                    );
                }

                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink)
                            .child(m.model),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(72.))
                            .h(px(5.))
                            .rounded_full()
                            .bg(pal.well)
                            .overflow_hidden()
                            .child(div().h_full().w(px(fill_w)).rounded_r(px(3.)).bg(
                                if idx == 0 {
                                    pal.s1
                                } else {
                                    pal.bar_muted_hover
                                },
                            )),
                    )
                    .child(val_row)
            }));

        v_flex()
            .w_full()
            .mt(px(12.))
            .pt(px(12.))
            .border_t_1()
            .border_color(pal.hair)
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink2)
                    .child(t(L10nKey::SidebarUsageModels)),
            )
            .child(rows)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_usage_table(
        &self,
        series: &[SeriesPoint],
        range: UsageRange,
        has_cost: bool,
        spend_focus: bool,
        pal: UsagePalette,
        ink: gpui::Hsla,
        ink2: gpui::Hsla,
        ink3: gpui::Hsla,
    ) -> AnyElement {
        let header = h_flex()
            .w_full()
            .py(px(5.))
            .px(px(2.))
            .border_b_1()
            .border_color(pal.hair)
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink3)
            .child(div().flex_1().child(t(L10nKey::SidebarUsageDate)))
            .child(div().w(px(72.)).text_right().child("Tokens"))
            .child(
                div()
                    .w(px(52.))
                    .text_right()
                    .child(t(L10nKey::SidebarUsageCacheShort)),
            )
            .child(div().w(px(64.)).text_right().child(if has_cost {
                t(L10nKey::SidebarSpend)
            } else {
                t(L10nKey::SidebarUsageTurnsShort)
            }));

        let body = v_flex()
            .id("usage-table-scroll")
            .track_scroll(&self.sidebar_usage.table_scroll)
            .w_full()
            .max_h(px(244.))
            .overflow_y_scroll()
            .children(series.iter().rev().enumerate().map(|(i, pt)| {
                let date_str = if range == UsageRange::Today {
                    pt.short_label.clone()
                } else {
                    pt.full_label.get(5..).unwrap_or(&pt.full_label).to_string()
                };
                let last_col = if has_cost {
                    fmt_display_cost(pt.bucket.display_cost_micros())
                        .unwrap_or_else(|| "—".to_string())
                } else {
                    pt.bucket.turns.to_string()
                };
                h_flex()
                    .w_full()
                    .py(px(5.))
                    .px(px(2.))
                    .when(i + 1 < series.len(), |r| {
                        r.border_b_1().border_color(pal.grid)
                    })
                    .text_size(px(11.5))
                    .text_color(ink2)
                    .child(div().flex_1().child(date_str))
                    .child(
                        div()
                            .w(px(72.))
                            .text_right()
                            .when(!spend_focus, |el| {
                                el.font_weight(FontWeight::MEDIUM).text_color(ink)
                            })
                            .child(fmt_tokens(pt.bucket.total_tokens)),
                    )
                    .child(
                        div()
                            .w(px(52.))
                            .text_right()
                            .child(format!("{}%", pt.bucket.cache_hit_pct())),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .text_right()
                            .when(spend_focus, |el| {
                                el.font_weight(FontWeight::MEDIUM).text_color(ink)
                            })
                            .child(last_col),
                    )
            }));

        v_flex()
            .w_full()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_walk_back_across_month_and_year_boundaries() {
        let today = days_from_civil(2026, 12, 5);
        assert_eq!(civil_from_days(today), (12, 5, 2026));
        assert_eq!(civil_from_days(today - 4), (12, 1, 2026));
        assert_eq!(civil_from_days(today - 5), (11, 30, 2026));
        assert_eq!(civil_from_days(today - 364), (12, 6, 2025));
    }

    #[test]
    fn token_and_cost_formatting_matches_design() {
        assert_eq!(fmt_tokens(0), "0");
        assert_eq!(fmt_tokens(850), "850");
        assert_eq!(fmt_tokens(1_200), "1.2K");
        assert_eq!(fmt_tokens(684_000), "684K");
        assert_eq!(fmt_tokens(1_500_000), "1.5M");
        assert_eq!(fmt_tokens(2_000_000), "2M");
        assert_eq!(fmt_cost(None), None);
        assert_eq!(fmt_cost(Some(1_000)), Some("<$0.01".into()));
        assert_eq!(fmt_cost(Some(4_820_000)), Some("$4.82".into()));
        assert_eq!(fmt_display_cost(None), None);
        assert_eq!(fmt_display_cost(Some((4_820_000, true))), Some("$4.82".into()));
        assert_eq!(
            fmt_display_cost(Some((4_820_000, false))),
            Some("$4.82+".into())
        );
        assert_eq!(fmt_axis_cost(0), "$0");
        assert_eq!(fmt_axis_cost(500_000), "$0.5");
        assert_eq!(fmt_axis_cost(2_500_000), "$2.5");
        assert_eq!(fmt_axis_cost(5_000_000), "$5");
        assert_eq!(fmt_axis_cost(20_000_000), "$20");
    }

    #[test]
    fn nice_y_max_produces_clean_two_step_ceilings() {
        assert_eq!(nice_y_max(0), 1_000);
        assert_eq!(nice_y_max(684_000), 1_000_000);
        assert_eq!(nice_y_max(410_000), 500_000);
        assert_eq!(nice_y_max(180_000), 200_000);
        assert_eq!(nice_y_max_cost(0), 100_000);
        assert_eq!(nice_y_max_cost(680_000), 1_000_000);
        assert_eq!(nice_y_max_cost(4_820_000), 5_000_000);
    }

    #[test]
    fn top_models_folds_tail_into_other() {
        let list: Vec<ModelUsage> = ["m1", "m2", "m3", "m4"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| ModelUsage {
                model: name.into(),
                tokens: (400 - i as u64 * 100) * 1000,
                cost_micros: Some(100_000),
                cost_complete: true,
            })
            .collect();
        let top = top_models_with_other(&list);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].model, "m1");
        assert_eq!(top[1].model, "m2");
        assert_eq!(top[2].tokens, 300_000);
        assert_eq!(top[2].cost_micros, Some(200_000));
        assert!(top[2].cost_complete);
    }

    #[gpui::test]
    fn usage_dock_and_popover_render_across_ranges_and_views(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();

        // Seed synthetic usage summary directly into the cache so the popover
        // exercises populated chart, composition, model rows, and table view.
        let today = local_today_days();
        let mut summary = UsageSummary::default();
        for offset in 0..14 {
            let mut bucket = UsageBucket::default();
            bucket.record(&tty7_core::core::usage_ledger::UsageRecord {
                id: format!("rec-{offset}"),
                timestamp_ms: 1_700_000_000_000,
                day: today - offset,
                provider_uuid: "p1".into(),
                provider: "anthropic".into(),
                model: "claude-opus-4".into(),
                input_tokens: 100_000,
                output_tokens: 40_000,
                cache_read_tokens: 360_000,
                cache_write_tokens: 0,
                cost_micros: Some(3_500_000),
            });
            summary.by_day.insert(today - offset, bucket);
        }
        summary.today_hours[7] = *summary.by_day.get(&today).unwrap();
        summary.models_7d = vec![
            ModelUsage {
                model: "claude-opus-4".into(),
                tokens: 2_000_000,
                cost_micros: Some(14_000_000),
                cost_complete: true,
            },
            ModelUsage {
                model: "claude-sonnet-4".into(),
                tokens: 900_000,
                cost_micros: Some(4_200_000),
                cost_complete: true,
            },
        ];
        summary.models_today = summary.models_7d.clone();
        summary.models_30d = summary.models_7d.clone();

        app.update(&mut vcx, |this, cx| {
            this.sidebar_usage.summary = summary;
            this.toggle_usage_popover(cx);
        });
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |this, _| this.sidebar_usage.open));

        // Switch through Spend focus, Today, 30d, and Table view and verify every frame renders cleanly.
        app.update(&mut vcx, |this, cx| {
            this.toggle_usage_popover_for(UsageFocus::Spend, cx);
        });
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |this, _| {
            this.sidebar_usage.open && this.sidebar_usage.focus == UsageFocus::Spend
        }));

        for (focus, range, view) in [
            (UsageFocus::Spend, UsageRange::Today, UsageViewMode::Chart),
            (UsageFocus::Spend, UsageRange::Days7, UsageViewMode::Table),
            (UsageFocus::Tokens, UsageRange::Today, UsageViewMode::Chart),
            (UsageFocus::Tokens, UsageRange::Days30, UsageViewMode::Chart),
            (UsageFocus::Tokens, UsageRange::Days7, UsageViewMode::Table),
        ] {
            app.update(&mut vcx, |this, cx| {
                this.sidebar_usage.focus = focus;
                this.sidebar_usage.range = range;
                this.sidebar_usage.view = view;
                cx.notify();
            });
            vcx.run_until_parked();
        }

        // Clicking the already-active tile closes the popover.
        app.update(&mut vcx, |this, cx| {
            this.toggle_usage_popover_for(UsageFocus::Tokens, cx);
        });
        vcx.run_until_parked();
        assert!(!app.read_with(&vcx, |this, _| this.sidebar_usage.open));
    }
}
