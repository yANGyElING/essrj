//! The subagent live panel docked to the right of one terminal pane.
//!
//! Every split pane has its own strip: it lists the runs that pane's main
//! agent spawned, streams the focused run, and takes its width from that
//! pane alone. Two panes never share a strip, so a split layout shows each
//! agent's work beside that agent's terminal.
//!
//! The behaviour follows `demo-subagent-live-sidebar.html`: auto-follow picks
//! the run that most recently did something (a run actively working first),
//! clicking a row pins it, panel titles fold, finished runs collapse into a
//! count once the list gets dense, and the strip folds away on the next turn
//! after every run has ended.
//!
//! The strip itself draws nothing: no background, no divider, no full-height
//! surface beside the terminal. Its width is reserved while there are runs,
//! but all the reader sees are the panels, each as tall as its content, on
//! the terminal's own background.
//!
//! Width is a share of the pane — [`WIDTH_RATIO`] — clamped between a
//! readable minimum and a maximum that keeps a huge pane from handing the
//! strip more room than its text can use. The terminal keeps its own floor;
//! below it the strip does not appear at all.

use std::collections::{BTreeSet, HashMap};

use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, EntityId, FontWeight, Hsla, SharedString,
    Styled, Window, div, ease_out_quint, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::core::cli_agent::AgentStatus;
use crate::core::subagents::{EventKind, Run, Snapshot, Status};
use crate::ui::app::Tty7App;

/// The strip takes this share of the pane, so a wide pane gets a wider
/// panel and a narrow one does not lose half its terminal to it.
const WIDTH_RATIO: f32 = 0.30;
/// Never narrower than this many interface-font columns: rows stop reading
/// below it.
const MIN_COLS: f32 = 26.;
/// Never wider than this many interface-font columns, however huge the pane:
/// event lines beyond it are already long enough.
const MAX_COLS: f32 = 44.;
/// Panel font size, in rem.
const FONT_EM: f32 = 0.6875;
/// Advance width of the interface font as a fraction of its size.
const CHAR_RATIO: f32 = 0.6;
/// Line height as a multiple of the font size.
const LINE_MUL: f32 = 1.45;
/// Horizontal padding inside the strip.
const PAD_X: f32 = 12.;
/// How many of a run's newest events may reach the layout at all.
const MAX_EVENTS: usize = 64;
/// At this many runs the list switches to one line each.
const DENSE_RUNS: usize = 5;
/// Terminal columns the pane keeps beside the strip. Under this the strip
/// is not drawn at all: the terminal is what the pane is for.
const MAIN_COLS_FLOOR: f32 = 44.;

/// What one pane's strip remembers between frames. Keyed by pane, so a split
/// layout keeps one focus, one fold set and one review state per terminal.
#[derive(Debug)]
pub(crate) struct SubagentSideUi {
    /// The run whose stream is shown; `None` until auto-follow picks one.
    focus: Option<String>,
    /// Keep following the busiest run until a row is clicked.
    follow: bool,
    folded: BTreeSet<&'static str>,
    done_open: bool,
    /// `(run count, newest run start)` at the moment the strip was folded
    /// away. A run that starts afterwards brings the strip back.
    dismissed: Option<(usize, u64)>,
    last_agent: Option<AgentStatus>,
    /// The snapshot this state belongs to. A new session or epoch starts a
    /// new batch: follow, focus and the review state all begin again.
    session: String,
    epoch: String,
    /// Run ids already seen, and whether the last frame had all of them
    /// finished — used to notice a new batch that shares the epoch.
    seen: BTreeSet<String>,
    last_all_ended: bool,
    /// When this pane's strip was last built, unix milliseconds. A pane that
    /// sat on a background tab or was too narrow does not act on an agent
    /// transition it never saw.
    built_at: u64,
    /// The user put the panel away. It stays away until toggled back, even
    /// across new batches — the pane header keeps a count so work is not lost.
    hidden: bool,
    /// The pointer is over the strip: shows the hide handle and arms Esc.
    hovered: bool,
    /// Whether this pane is wide enough right now to draw the strip at all.
    can_fit: bool,
    /// Whether the strip was drawn last frame, and the generation that makes
    /// the arrival animation replay after a hide/show.
    was_visible: bool,
    appear_gen: u64,
}

impl Default for SubagentSideUi {
    fn default() -> Self {
        Self {
            focus: None,
            follow: true,
            folded: BTreeSet::new(),
            done_open: false,
            dismissed: None,
            last_agent: None,
            session: String::new(),
            epoch: String::new(),
            seen: BTreeSet::new(),
            last_all_ended: false,
            built_at: 0,
            hidden: false,
            hovered: false,
            can_fit: false,
            was_visible: false,
            appear_gen: 0,
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn working() -> Hsla {
    gpui::rgb(crate::ui::presets::BADGE_WORKING).into()
}

fn done_color() -> Hsla {
    gpui::rgb(crate::ui::presets::BADGE_DONE).into()
}

fn warn() -> Hsla {
    gpui::rgb(0xE0B65F).into()
}

/// The strip's width for one pane: a share of the pane, clamped between a
/// readable minimum and a maximum that stops it eating a very wide pane.
/// `None` when the terminal beside it would drop under its own floor.
fn side_width(rem: f32, pane_w: f32, cell: f32) -> Option<f32> {
    if !rem.is_finite()
        || rem <= 0.
        || !pane_w.is_finite()
        || pane_w <= 0.
        || !cell.is_finite()
        || cell <= 0.
    {
        return None;
    }
    // The floor is about how many terminal columns the reader keeps, so the
    // measure is the terminal's own cell — not `pane_w / cols`, which would
    // count the strip itself as terminal and demote the wide strip to the
    // narrow one a frame after it opened.
    let width = |n: f32| n * FONT_EM * CHAR_RATIO * rem + PAD_X * 2.;
    let min = width(MIN_COLS);
    let max = width(MAX_COLS).max(min + 1.);
    // The widest strip that still leaves the terminal its floor.
    let room = pane_w - 2. * crate::ui::pane_header::CONTENT_INSET - 1. - MAIN_COLS_FLOOR * cell;
    if room < min {
        return None;
    }
    Some((pane_w * WIDTH_RATIO).clamp(min, max).min(room))
}

/// The one-line summary of a tool's arguments: the raw text is JSON and may be
/// kilobytes. First line only, clipped to something one row can hold.
fn clip(s: &str, max: usize) -> String {
    let first = s.lines().next().unwrap_or("").trim();
    let mut chars = first.chars();
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn cell_columns(ch: char) -> usize {
    let c = ch as u32;
    if (0x1100..=0x115f).contains(&c)
        || (0x2e80..=0xa4cf).contains(&c)
        || (0xac00..=0xd7a3).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0xfe30..=0xfe4f).contains(&c)
        || (0xff00..=0xff60).contains(&c)
        || (0xffe0..=0xffe6).contains(&c)
    {
        2
    } else {
        1
    }
}

/// Greedy character wrap at `cols` terminal columns, the way the demo lays
/// event text out (CJK counts as two).
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().skip(count - max).collect();
    out.insert(0, '…');
    out
}

fn wrap(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = cell_columns(ch);
        if used + w > cols && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(ch);
        used += w;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// What a run is doing right now, for the row under its title.
fn current_action(run: &Run) -> String {
    match run.status {
        Status::Running => {}
        Status::Completed => return "已完成".into(),
        Status::Error => return "失败".into(),
        Status::Cancelled => return "已取消".into(),
        Status::Steered => return "已转向".into(),
        Status::Interrupted => return "已中断".into(),
    }
    match run.events.last() {
        Some(ev) => match ev.kind {
            EventKind::Tool => {
                let name = ev.name.as_deref().unwrap_or("Tool");
                let args = clip(&ev.text, 30);
                if args.is_empty() || args == "{}" {
                    name.to_string()
                } else {
                    format!("{name} {args}")
                }
            }
            EventKind::Thinking => "思考中…".into(),
            EventKind::Text | EventKind::Result => clip(&ev.text, 34),
        },
        None => "思考中…".into(),
    }
}

/// The glyph that says a run's state, and its colour.
const SPIN: [&str; 4] = ["◐", "◓", "◑", "◒"];

fn glyph(run: &Run, stale: bool, spin: &'static str) -> (&'static str, Hsla) {
    match run.status {
        Status::Running if stale => ("◌", warn()),
        Status::Running => (spin, working()),
        Status::Completed => ("✓", done_color()),
        Status::Error => ("✗", warn()),
        Status::Cancelled => ("○", warn()),
        Status::Steered => ("↻", warn()),
        Status::Interrupted => ("◌", warn()),
    }
}

fn ended(run: &Run, stale: bool) -> bool {
    !run.status.running() || stale
}

/// Which run auto-follow lands on: something actively working first, then the
/// most recently started, then the most recently finished.
fn auto_focus(runs: &[Run], stale: bool) -> Option<&Run> {
    let rank = |run: &Run| -> (u8, u64, u64) {
        // A tool still in flight is the strongest sign of activity; anything
        // else that is running comes next. A finished run scores nothing,
        // even when its last event was a tool the bridge never closed.
        let active = if !run.status.running() || stale {
            0
        } else {
            match run.events.last() {
                Some(ev) if ev.kind == EventKind::Tool && ev.status.is_none_or(Status::running) => {
                    2
                }
                _ => 1,
            }
        };
        (active, run.started_at, run.completed_at.unwrap_or(0))
    };
    runs.iter()
        .filter(|run| !ended(run, stale))
        .max_by_key(|run| rank(run))
        .or_else(|| runs.iter().max_by_key(|run| rank(run)))
}

fn resolve_focus(state: &mut SubagentSideUi, runs: &[Run], stale: bool) -> Option<usize> {
    if state.follow {
        state.focus = auto_focus(runs, stale).map(|run| run.id.clone());
    } else if state
        .focus
        .as_ref()
        .is_none_or(|id| !runs.iter().any(|run| &run.id == id))
    {
        state.focus = auto_focus(runs, stale).map(|run| run.id.clone());
    }
    let focus = state.focus.as_ref()?;
    runs.iter().position(|run| &run.id == focus)
}

impl Tty7App {
    /// Build the strip for every pane on screen that has subagents. One entry
    /// per leaf; the pane's own leaf consumes it in `Pane::render`.
    pub(crate) fn build_subagent_sides(
        &self,
        leaves: &[crate::ui::pane::PaneSlot],
        rects: &HashMap<EntityId, crate::ui::pane::Rect>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> HashMap<EntityId, AnyElement> {
        let rem = window.rem_size().as_f32();
        // What sits above the strip inside this pane's rect: the pane header,
        // the strip's own top padding and the gap below it, and — when the
        // title bar is a sibling above the workspace — the title bar itself.
        let chrome_h = crate::ui::pane_header::HEIGHT
            + 16.
            + if self.local_window_chrome(cx) {
                0.
            } else {
                crate::ui::app::TITLE_BAR_HEIGHT
            };
        // Keep each pane's state across a maximize toggle: the leaves on
        // screen change, the panes do not.
        let known: Vec<EntityId> = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.leaves())
            .map(|leaf| leaf.entity_id())
            .collect();
        let mut sides = HashMap::new();
        let mut states = self.subagent_sides.borrow_mut();
        states.retain(|id, _| known.contains(id));
        for leaf in leaves {
            let Some(term) = leaf.terminal() else {
                continue;
            };
            let view = term.read(cx);
            // Geometry first: a pane too narrow for the strip should not pay
            // for the snapshot clone below. Runs are cloned last because both
            // checks above are cheaper.
            let id = leaf.entity_id();
            let Some(rect) = rects.get(&id) else {
                continue;
            };
            let cell = view.cell_width.as_f32();
            let cell = if cell > 0. { cell } else { 8. };
            let fit = side_width(rem, rect.w, cell);
            let mut state = states.remove(&id).unwrap_or_default();
            state.can_fit = fit.is_some();
            let Some(width) = fit else {
                state.was_visible = false;
                states.insert(id, state);
                continue;
            };
            if !view.has_subagents() {
                state.was_visible = false;
                states.insert(id, state);
                continue;
            }
            let Some(snapshot) = view.subagents() else {
                state.was_visible = false;
                states.insert(id, state);
                continue;
            };
            let stale_cut = view.subagents_stale_cutoff_for(&snapshot);
            let stale = stale_cut.is_some();
            let status = view.agent_session().map(|state| state.status);
            let now = now_ms();
            // A strip that was not drawn for a while (background tab, or too
            // narrow to show) missed whatever happened in between: it takes
            // the current agent status as its baseline instead of reading
            // the gap as "the next turn just started".
            let resumed = state.built_at != 0 && now.saturating_sub(state.built_at) > 2_000;
            state.built_at = now;
            // A new session or epoch, or new runs after every earlier run
            // finished, is a new batch: follow and review start over.
            let ended_before = state.last_all_ended;
            let new_runs = snapshot
                .runs
                .iter()
                .any(|run| !state.seen.contains(&run.id));
            let new_batch = state.session != snapshot.session_id
                || state.epoch != snapshot.epoch
                || (!state.seen.is_empty() && ended_before && new_runs);
            if new_batch {
                state.follow = true;
                state.focus = None;
                state.dismissed = None;
                state.done_open = false;
                state.last_agent = None;
            }
            state.session = snapshot.session_id.clone();
            state.epoch = snapshot.epoch.clone();
            state.seen = snapshot.runs.iter().map(|run| run.id.clone()).collect();
            let newest = snapshot
                .runs
                .iter()
                .map(|run| run.started_at)
                .max()
                .unwrap_or(0);
            // A folded-away review comes back for a run that started after
            // it, and the new batch is followed from the start (the demo
            // resets follow when a scene restarts).
            if let Some((count, at)) = state.dismissed
                && (snapshot.runs.len() != count || newest > at)
            {
                state.dismissed = None;
                state.follow = true;
                state.focus = None;
            }
            // Every run ended, and the main agent has started its next turn:
            // the review has served its purpose (the demo's "下一条消息后收起").
            let all_ended = snapshot.runs.iter().all(|run| ended(run, stale));
            state.last_all_ended = all_ended;
            if all_ended
                && !resumed
                && state
                    .last_agent
                    .is_some_and(|prev| !matches!(prev, AgentStatus::Working))
                && status == Some(AgentStatus::Working)
            {
                state.dismissed = Some((snapshot.runs.len(), newest));
            }
            state.last_agent = status;
            // Hidden by the user, or a review already folded away: no width,
            // no element — but the state keeps running so the header chip can
            // say how much work is happening behind it.
            let visible = !state.hidden && state.dismissed.is_none();
            if visible && !state.was_visible {
                state.appear_gen = state.appear_gen.wrapping_add(1);
            }
            state.was_visible = visible;
            if !visible {
                states.insert(id, state);
                continue;
            }
            let Some(focus) = resolve_focus(&mut state, &snapshot.runs, stale) else {
                states.insert(id, state);
                continue;
            };
            let element = self.render_subagent_side(
                id,
                &snapshot,
                focus,
                stale_cut,
                width,
                (rect.h - chrome_h).max(0.),
                &state,
                window,
                cx,
            );
            sides.insert(id, element);
            states.insert(id, state);
        }
        sides
    }

    /// A row was clicked: that run's stream is shown, and auto-follow stops
    /// until the next batch.
    pub(crate) fn subagent_side_focus(
        &mut self,
        pane: EntityId,
        run: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            state.focus = Some(run);
            state.follow = false;
        }
        cx.notify();
    }

    /// A panel title was clicked: fold it down to its title line.
    pub(crate) fn subagent_side_fold(
        &mut self,
        pane: EntityId,
        key: &'static str,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            if !state.folded.remove(key) {
                state.folded.insert(key);
            }
        }
        cx.notify();
    }

    /// 展开 / 收起已完成 was clicked.
    pub(crate) fn subagent_side_done_open(
        &mut self,
        pane: EntityId,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            state.done_open = open;
        }
        cx.notify();
    }

    /// The review row was clicked: fold the strip away until a new run starts.
    pub(crate) fn subagent_side_dismiss(
        &mut self,
        pane: EntityId,
        runs: usize,
        newest: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            state.dismissed = Some((runs, newest));
        }
        cx.notify();
    }

    /// Ctrl/Cmd+Shift+A: show or hide the strip of the pane in hand.
    pub(crate) fn toggle_focused_subagent_side(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(leaf) = self.tabs.get(self.active).and_then(|tab| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target())
        }) else {
            return;
        };
        self.toggle_subagent_side(leaf.entity_id(), cx);
    }

    /// Show or hide one pane's strip. Showing also clears a folded-away
    /// review, so the button is always a way back to the content.
    pub(crate) fn toggle_subagent_side(&mut self, pane: EntityId, cx: &mut Context<Self>) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            state.hidden = !state.hidden;
            if !state.hidden {
                state.dismissed = None;
                state.hovered = false;
                state.appear_gen = state.appear_gen.wrapping_add(1);
            }
        }
        cx.notify();
    }

    /// The pointer entered or left the strip. Drives the hide handle and the
    /// Esc shortcut; nothing is repainted unless the answer changed.
    pub(crate) fn subagent_side_hover(
        &mut self,
        pane: EntityId,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self
            .subagent_sides
            .borrow_mut()
            .get_mut(&pane)
            .is_some_and(|state| {
                let changed = state.hovered != hovered;
                state.hovered = hovered;
                changed
            });
        if changed {
            cx.notify();
        }
    }

    /// Esc while the pointer is over a strip puts it away. Returns whether a
    /// strip consumed the key, so the interceptor only swallows it then.
    pub(crate) fn hide_hovered_subagent_side(&mut self, cx: &mut Context<Self>) -> bool {
        let hovered = self
            .subagent_sides
            .borrow()
            .iter()
            .find(|(_, state)| state.hovered && !state.hidden)
            .map(|(pane, _)| *pane);
        let Some(pane) = hovered else {
            return false;
        };
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            state.hidden = true;
            state.hovered = false;
        }
        cx.notify();
        true
    }

    /// The pane header's way back in: a small count of the runs behind a
    /// strip the user put away. Only drawn when the pane is wide enough for
    /// the strip, so the click always has somewhere to go.
    pub(crate) fn subagent_side_chip(
        &self,
        slot: &crate::ui::pane::PaneSlot,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pane = slot.entity_id();
        let (hidden, can_fit) = {
            let states = self.subagent_sides.borrow();
            let state = states.get(&pane)?;
            (state.hidden, state.can_fit)
        };
        if !hidden || !can_fit {
            return None;
        }
        let view = slot.terminal()?.read(cx);
        if !view.has_subagents() {
            return None;
        }
        let snapshot = view.subagents()?;
        let running = snapshot
            .runs
            .iter()
            .filter(|run| run.status.running())
            .count();
        let total = snapshot.runs.len();
        let (label, ink) = if running > 0 {
            (format!("◐ {running}"), working())
        } else {
            (format!("✓ {total}"), done_color())
        };
        let tip = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SubagentShowPanel);
        Some(
            h_flex()
                .id(SharedString::from(format!(
                    "subagent-chip-{}",
                    pane.as_u64()
                )))
                .flex_none()
                .items_center()
                .justify_center()
                .h(px(20.))
                .px(px(7.))
                .rounded(px(10.))
                .bg(cx.theme().muted.opacity(0.10))
                .cursor_pointer()
                .text_size(px(11.))
                .font_family(self.font_family.clone())
                .text_color(ink)
                .hover(|chip| chip.bg(cx.theme().muted.opacity(0.18)))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_subagent_side(pane, cx)))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .child(SharedString::from(label))
                .into_any_element(),
        )
    }

    /// Esc is an interceptor rather than a focused handler: the pointer is
    /// over the strip but the terminal still owns the keyboard. It consumes
    /// the key only when a hovered strip actually hides.
    pub(crate) fn ensure_subagent_side_esc(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.subagent_side_window
            .set(Some(window.window_handle().window_id()));
        if self.subagent_side_esc.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        let owner = self.subagent_side_window.clone();
        self.subagent_side_esc = Some(cx.intercept_keystrokes(move |ev, window, cx| {
            // Interceptors are app-wide; only this window may consume the key.
            if owner.get() != Some(window.window_handle().window_id()) {
                return;
            }
            let plain_escape = ev.keystroke.key == "escape"
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.alt;
            if !plain_escape {
                return;
            }
            if let Some(app) = weak.upgrade() {
                let _ = app.update(cx, |this, cx| {
                    if this.hide_hovered_subagent_side(cx) {
                        cx.stop_propagation();
                    }
                });
            }
        }));
    }

    /// One pane's strip: the SUBAGENTS list, the focused run's LIVE stream and
    /// the footer, laid out the way the demo lays them out.
    #[allow(clippy::too_many_arguments)]
    fn render_subagent_side(
        &self,
        pane: EntityId,
        snapshot: &Snapshot,
        focus: usize,
        stale_cut: Option<u64>,
        width: f32,
        height: f32,
        state: &SubagentSideUi,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stale = stale_cut.is_some();
        let rem = window.rem_size().as_f32();
        let size = px(FONT_EM * rem);
        let small = px(FONT_EM * rem * 0.92);
        let tiny = px(FONT_EM * rem * 0.84);
        let line_h = FONT_EM * rem * LINE_MUL;
        let mono = self.font_family.clone();
        let fg = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.62);
        // The strip has no surface of its own: it sits on the terminal's
        // background so only the panels are visible, never a sidebar.
        let surface = cx.theme().background;
        let mauve: Hsla = gpui::rgb(0xbd93f7).into();
        let danger = cx.theme().danger;
        let spin = SPIN[(now_ms() / 160) as usize % SPIN.len()];
        let key = pane.as_u64();

        let runs = &snapshot.runs;
        let solo = runs.len() == 1;
        let all_ended = runs.iter().all(|run| ended(run, stale));
        let running = runs
            .iter()
            .filter(|run| run.status.running() && !stale)
            .count();
        let failed = runs
            .iter()
            .filter(|run| matches!(run.status, Status::Error | Status::Interrupted))
            .count();
        let done_count = runs
            .iter()
            .filter(|run| run.status == Status::Completed)
            .count();
        let newest = runs.iter().map(|run| run.started_at).max().unwrap_or(0);
        let tools: usize = runs
            .iter()
            .map(|run| {
                run.events
                    .iter()
                    .filter(|ev| ev.kind == EventKind::Tool)
                    .count()
            })
            .sum();
        let inner_cols =
            (((width - PAD_X * 2. - 24.) / (FONT_EM * rem * CHAR_RATIO)) as usize).max(8);

        let mut column: Vec<AnyElement> = Vec::new();
        let mut frame_lines = 0usize;

        // ── SUBAGENTS: one row per run; a single run skips the list ────────
        if !solo {
            let title = if all_ended {
                "SUBAGENTS · 回顾".to_string()
            } else {
                format!("SUBAGENTS · {}", runs.len())
            };
            let mut parts = Vec::new();
            if running > 0 {
                parts.push(format!("{running} 运行"));
            }
            if done_count > 0 {
                parts.push(format!("{done_count} 完成"));
            }
            if failed > 0 {
                parts.push(format!("{failed} 失败"));
            }
            let folded = state.folded.contains("subagents");
            let header_text = if folded {
                format!("▸ {title}")
            } else {
                title
            };
            let header = h_flex()
                .id(SharedString::from(format!("side-{key}-subagents")))
                .cursor_pointer()
                .items_center()
                .gap(px(8.))
                .h(px(line_h))
                .px(px(8.))
                .rounded(px(6.))
                .hover(|row| row.bg(muted.opacity(0.06)))
                .child(
                    div()
                        .text_size(small)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if folded { dim } else { mauve })
                        .child(SharedString::from(header_text)),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(tiny)
                        .text_color(dim)
                        .child(SharedString::from(parts.join(" · "))),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.subagent_side_fold(pane, "subagents", cx)
                }));
            let mut card = v_flex()
                .w_full()
                .rounded(px(8.))
                .border_1()
                .border_color(mauve.opacity(0.24))
                .child(header);
            if folded {
                frame_lines += 1;
            } else {
                // The demo's density rule: at five runs rows drop to one line,
                // and once two are done they fold into a count.
                let dense = runs.len() >= DENSE_RUNS;
                let collapse = dense && done_count >= 2 && !state.done_open;
                let mut rows = 0usize;
                let mut folded_done = 0usize;
                for (ix, run) in runs.iter().enumerate() {
                    let selected = ix == focus;
                    if collapse && run.status == Status::Completed && !selected {
                        folded_done += 1;
                        continue;
                    }
                    let (gl, color) = glyph(run, stale && run.status.running(), spin);
                    let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
                    let run_id = run.id.clone();
                    card = card.child(
                        h_flex()
                            .id(SharedString::from(format!("side-{key}-run-{ix}")))
                            .cursor_pointer()
                            .items_center()
                            .gap(px(5.))
                            .h(px(line_h))
                            .px(px(6.))
                            .rounded(px(4.))
                            .hover(|row| row.bg(muted.opacity(0.07)))
                            .when(selected, |row| row.bg(mauve.opacity(0.12)))
                            .child(div().w(px(10.)).text_size(size).text_color(color).child(gl))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(tiny)
                                    .text_color(dim)
                                    .child(SharedString::from(clip(&run.name, 10))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(small)
                                    .text_color(if selected { fg } else { muted })
                                    .when(selected, |row| row.font_weight(FontWeight::MEDIUM))
                                    .child(SharedString::from(run.title.clone())),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(tiny)
                                    .font_family(mono.clone())
                                    .text_color(dim)
                                    .child(elapsed),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.subagent_side_focus(pane, run_id.clone(), cx)
                            })),
                    );
                    rows += 1;
                    let detail = !dense
                        || selected
                        || matches!(run.status, Status::Error | Status::Interrupted);
                    if detail {
                        card = card.child(
                            div()
                                .pl(px(18.))
                                .h(px(line_h))
                                .truncate()
                                .text_size(tiny)
                                .text_color(dim)
                                .child(SharedString::from(current_action(run))),
                        );
                        rows += 1;
                    }
                }
                if folded_done > 0 {
                    card =
                        card.child(
                            h_flex()
                                .id(SharedString::from(format!("side-{key}-expand")))
                                .cursor_pointer()
                                .items_center()
                                .h(px(line_h))
                                .px(px(8.))
                                .child(div().text_size(tiny).text_color(dim).child(
                                    SharedString::from(format!("✓ 已完成 {folded_done} 个")),
                                ))
                                .child(div().flex_1())
                                .child(div().text_size(tiny).text_color(dim).child("▸ 展开"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.subagent_side_done_open(pane, true, cx)
                                })),
                        );
                    rows += 1;
                } else if dense && state.done_open && done_count >= 2 {
                    card = card.child(
                        h_flex()
                            .id(SharedString::from(format!("side-{key}-collapse")))
                            .cursor_pointer()
                            .items_center()
                            .h(px(line_h))
                            .px(px(8.))
                            .child(div().text_size(tiny).text_color(dim).child("▴ 收起已完成"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.subagent_side_done_open(pane, false, cx)
                            })),
                    );
                    rows += 1;
                }
                frame_lines += 1 + rows;
            }
            column.push(card.into_any_element());
        }
        // ── LIVE: the focused run, its header and its event tail ───────────
        let run = &runs[focus];
        let (run_glyph, run_color) = glyph(run, stale && run.status.running(), spin);
        let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
        let folded = state.folded.contains("live");
        let title = if solo {
            "SUBAGENT · LIVE".to_string()
        } else {
            format!("LIVE · {}", run.name)
        };
        let header_text = if folded {
            format!("▸ {title}")
        } else {
            title
        };
        let header = h_flex()
            .id(SharedString::from(format!("side-{key}-live")))
            .cursor_pointer()
            .items_center()
            .gap(px(8.))
            .h(px(line_h))
            .px(px(8.))
            .rounded(px(6.))
            .hover(|row| row.bg(muted.opacity(0.06)))
            .child(
                div()
                    .text_size(small)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if folded { dim } else { working() })
                    .child(SharedString::from(header_text)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(tiny)
                    .text_color(dim)
                    .child(SharedString::from(clip(&current_action(run), 26))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.subagent_side_fold(pane, "live", cx)));
        let mut card = v_flex()
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(working().opacity(0.26))
            .child(header);
        frame_lines += 1;
        if !folded {
            if solo {
                card = card.child(
                    h_flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(line_h))
                        .px(px(6.))
                        .child(
                            div()
                                .w(px(10.))
                                .text_size(size)
                                .text_color(run_color)
                                .child(run_glyph),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(tiny)
                                .text_color(dim)
                                .child(SharedString::from(clip(&run.name, 10))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(small)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(SharedString::from(run.title.clone())),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(tiny)
                                .font_family(mono.clone())
                                .text_color(dim)
                                .child(elapsed.clone()),
                        ),
                );
                frame_lines += 1;
            }
            let run_tools = run
                .events
                .iter()
                .filter(|ev| ev.kind == EventKind::Tool)
                .count();
            card = card.child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(line_h))
                    .px(px(8.))
                    .child(
                        div()
                            .text_size(tiny)
                            .text_color(dim)
                            .child(SharedString::from(format!("{run_tools} 次工具"))),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(tiny)
                            .font_family(mono.clone())
                            .text_color(dim)
                            .child(SharedString::from(if solo {
                                String::new()
                            } else {
                                format!("#{focus}")
                            })),
                    ),
            );
            frame_lines += 1;
            card = card.child(div().h(px(1.)).w_full().my(px(2.)).bg(muted.opacity(0.14)));

            let events: Vec<_> = run
                .events
                .iter()
                .rev()
                .take(MAX_EVENTS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let mut lines: Vec<(String, Hsla)> = Vec::new();
            for ev in events {
                match ev.kind {
                    EventKind::Thinking => {
                        let text = tail_chars(&ev.text, 600);
                        for (ix, line) in wrap(&text, inner_cols).into_iter().enumerate() {
                            let lead = if ix == 0 { "· " } else { "  " };
                            lines.push((format!("{lead}{line}"), muted.opacity(0.85)));
                        }
                    }
                    EventKind::Tool => {
                        let (gl, color) = match ev.status {
                            Some(Status::Running) | None => (spin, working()),
                            Some(Status::Error) => ("✗", danger),
                            Some(Status::Completed) => ("✓", done_color()),
                            Some(_) => ("○", warn()),
                        };
                        let name = ev.name.as_deref().unwrap_or("Tool");
                        let args = clip(&ev.text, 40);
                        let line = if args.is_empty() || args == "{}" {
                            name.to_string()
                        } else {
                            format!("{name} {args}")
                        };
                        let ink = if ev.status == Some(Status::Error) {
                            color
                        } else {
                            muted
                        };
                        lines.push((format!("{gl} {line}"), ink));
                    }
                    EventKind::Text => {
                        let text = tail_chars(&ev.text, 600);
                        for line in wrap(&text, inner_cols) {
                            lines.push((line, fg));
                        }
                    }
                    EventKind::Result => {
                        let text = tail_chars(&ev.text, 600);
                        for (ix, line) in wrap(&text, inner_cols).into_iter().enumerate() {
                            let lead = if ix == 0 { "└ " } else { "  " };
                            lines.push((format!("{lead}{line}"), muted));
                        }
                    }
                }
            }
            if lines.is_empty() {
                let text = if run.truncated {
                    "历史事件已裁剪"
                } else {
                    "没有事件"
                };
                lines.push((text.to_string(), dim));
            }
            // Keep the newest lines, and say how many fell off the top.
            let budget = ((height / line_h).floor() as usize).max(4);
            // Leave room for the footer and the gaps between panels.
            let room = budget.saturating_sub(frame_lines + 2).max(1);
            if lines.len() > room {
                let keep = room.saturating_sub(1);
                let hidden = lines.len() - keep;
                let tail = lines.split_off(lines.len() - keep);
                lines = vec![(format!("↑ 更早的 {hidden} 行"), dim)];
                lines.extend(tail);
            }
            for (line, color) in lines {
                card = card.child(
                    div()
                        .h(px(line_h))
                        .px(px(8.))
                        .truncate()
                        .text_size(tiny)
                        .text_color(color)
                        .child(SharedString::from(line)),
                );
            }
        }
        column.push(card.into_any_element());

        // ── footer: running totals, or the review's fold-away hint ─────────
        let runs_len = runs.len();
        let footer: AnyElement = if all_ended {
            h_flex()
                .id(SharedString::from(format!("side-{key}-dismiss")))
                .cursor_pointer()
                .items_center()
                .gap(px(4.))
                .h(px(line_h))
                .px(px(8.))
                .rounded(px(6.))
                .hover(|row| row.bg(muted.opacity(0.06)))
                .child(
                    div()
                        .text_size(tiny)
                        .text_color(done_color())
                        .child("✓ 全部结束"),
                )
                .child(
                    div()
                        .text_size(tiny)
                        .text_color(dim)
                        .child("· 下一条消息后收起"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.subagent_side_dismiss(pane, runs_len, newest, cx)
                }))
                .into_any_element()
        } else {
            h_flex()
                .h(px(line_h))
                .px(px(8.))
                .child(
                    div()
                        .text_size(tiny)
                        .text_color(dim)
                        .child(SharedString::from(format!("{tools} 次工具"))),
                )
                .into_any_element()
        };

        let inner = v_flex()
            .id(SharedString::from(format!("subagent-side-{key}")))
            .relative()
            .h_full()
            .w(px(width))
            .overflow_hidden()
            .gap(px(8.))
            .px(px(PAD_X))
            .pt(px(8.))
            .children(column)
            .child(footer);
        let mut strip = div()
            .id(SharedString::from(format!("subagent-side-surface-{key}")))
            .occlude()
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .bg(surface)
            .text_color(fg)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.subagent_side_hover(pane, *over, cx)
            }))
            .child(inner);
        if state.hovered {
            let tip = crate::ui::i18n::t(crate::ui::i18n::L10nKey::SubagentHidePanel);
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("subagent-side-hide-{key}")))
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(9.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(dim)
                    .hover(|handle| handle.bg(cx.theme().muted.opacity(0.16)).text_color(fg))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_subagent_side(pane, cx)),
                    )
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .child("›"),
            );
        }
        if !self.aside_motion_enabled() {
            return strip.into_any_element();
        }
        strip
            .with_animation(
                SharedString::from(format!("subagent-side-in-{key}-{}", state.appear_gen)),
                Animation::new(std::time::Duration::from_millis(140)).with_easing(ease_out_quint()),
                |strip, delta| strip.opacity(delta).left(px(4. * (1. - delta))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::subagents::{Event, EventKind, Mode};

    fn run(id: &str, status: Status, events: Vec<Event>, started_at: u64) -> Run {
        Run {
            id: id.into(),
            name: "Explore".into(),
            title: "task".into(),
            status,
            started_at,
            completed_at: None,
            mode: Mode::Live,
            truncated: false,
            events,
        }
    }

    fn tool(name: &str, status: Status) -> Event {
        Event {
            id: format!("{name}-{status:?}"),
            kind: EventKind::Tool,
            text: "{\"q\":\"x\"}".into(),
            name: Some(name.into()),
            status: Some(status),
        }
    }

    /// A share of the pane, clamped on both ends; the terminal keeps a floor.
    #[test]
    fn width_is_a_share_of_the_pane_with_a_cap() {
        let rem = 16.;
        let unit = FONT_EM * CHAR_RATIO * rem;
        let min = MIN_COLS * unit + PAD_X * 2.;
        let max = MAX_COLS * unit + PAD_X * 2.;

        // A roomy pane: 30% would exceed the cap, so the cap decides.
        assert_eq!(side_width(rem, 1600., 8.), Some(max));
        // A mid pane: the share decides.
        let mid = side_width(rem, 1000., 8.).unwrap();
        assert!((mid - 300.).abs() < 1., "30% of the pane, was {mid}");
        // A small pane still gets the readable minimum: 30% would be less.
        let small = side_width(rem, 620., 8.).unwrap();
        assert_eq!(small, min);
        // Too small to leave the terminal its floor: no strip.
        assert_eq!(side_width(rem, 500., 8.), None);
        // Garbage in, no strip out.
        assert_eq!(side_width(f32::NAN, 1000., 8.), None);
        assert_eq!(side_width(rem, 0., 8.), None);
        assert_eq!(side_width(rem, 1000., 0.), None);
    }

    /// Auto-follow lands on the run that is actually working: a tool left in
    /// flight beats a run between steps, which beats one already finished.
    #[test]
    fn auto_follow_prefers_the_run_doing_something() {
        let working = run(
            "a",
            Status::Running,
            vec![tool("Bash", Status::Running)],
            10,
        );
        let between = run(
            "b",
            Status::Running,
            vec![tool("Read", Status::Completed)],
            20,
        );
        let finished = run("c", Status::Completed, vec![], 30);
        let runs = vec![working, between, finished];
        assert_eq!(
            auto_focus(&runs, false).map(|run| run.id.as_str()),
            Some("a")
        );
        // Once every run is finished the most recent one wins.
        let runs = vec![
            run(
                "a",
                Status::Completed,
                vec![tool("Bash", Status::Completed)],
                10,
            ),
            run("b", Status::Completed, vec![], 20),
            run("c", Status::Completed, vec![], 30),
        ];
        assert_eq!(
            auto_focus(&runs, false).map(|run| run.id.as_str()),
            Some("c")
        );
        // A finished run whose last event never closed is still finished:
        // the later-completed run wins the fallback.
        let runs = vec![
            run(
                "a",
                Status::Interrupted,
                vec![tool("Bash", Status::Running)],
                10,
            ),
            run("b", Status::Completed, vec![], 20),
        ];
        assert_eq!(
            auto_focus(&runs, false).map(|run| run.id.as_str()),
            Some("b")
        );
        // A stale snapshot has no live run to follow.
        let runs = vec![
            run("a", Status::Running, vec![], 10),
            run("b", Status::Completed, vec![], 20),
        ];
        assert_eq!(
            auto_focus(&runs, true).map(|run| run.id.as_str()),
            Some("b")
        );
    }

    /// Clicking a row pins it until the batch changes; auto-follow restores a
    /// run that disappeared.
    #[test]
    fn a_pinned_run_keeps_focus_but_a_missing_one_is_replaced() {
        let runs = vec![
            run(
                "a",
                Status::Running,
                vec![tool("Bash", Status::Running)],
                10,
            ),
            run("b", Status::Completed, vec![], 20),
        ];
        let mut state = SubagentSideUi::default();
        assert_eq!(resolve_focus(&mut state, &runs, false), Some(0));
        state.focus = Some("b".into());
        state.follow = false;
        assert_eq!(resolve_focus(&mut state, &runs, false), Some(1));
        // "b" leaves the snapshot: the pinned id is dropped, follow is back.
        let runs = vec![runs[0].clone()];
        assert_eq!(resolve_focus(&mut state, &runs, false), Some(0));
        assert_eq!(state.focus.as_deref(), Some("a"));
    }

    #[test]
    fn wrapping_counts_cjk_as_two_columns() {
        assert_eq!(wrap("abcd", 4), vec!["abcd"]);
        assert_eq!(wrap("abcde", 4), vec!["abcd", "e"]);
        assert_eq!(wrap("中文", 3), vec!["中", "文"]);
        assert_eq!(wrap("a中", 3), vec!["a中"]);
        assert_eq!(wrap("", 8), vec![""]);
    }

    /// A tool's arguments are JSON and can be kilobytes; a row is one line.
    #[test]
    fn long_event_text_keeps_its_tail() {
        let text = "a".repeat(800);
        let tail = tail_chars(&text, 600);
        assert!(tail.starts_with('…'));
        assert_eq!(tail.chars().count(), 601);
        assert_eq!(tail_chars("short", 600), "short");
    }

    #[test]
    fn tool_summaries_are_one_clipped_line() {
        assert_eq!(clip("{\n  \"path\": \"a.rs\"\n}", 30), "{");
        assert_eq!(clip("{\"path\":\"a.rs\"}", 30), "{\"path\":\"a.rs\"}");
        let long = "x".repeat(80);
        let clipped = clip(&long, 20);
        assert_eq!(clipped.chars().count(), 21, "20 chars plus the ellipsis");
        assert!(clipped.ends_with('…'));
    }
}
