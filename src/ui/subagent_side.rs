//! The subagent live panel floating over one terminal pane.
//!
//! Every split pane has its own panel: it lists the runs that pane's main
//! agent spawned, streams the focused run, and floats over that pane's
//! terminal without taking a column from it. Two panes never share a panel,
//! so a split layout shows each agent's work over that agent's terminal.
//!
//! The behaviour follows `demo-subagent-live-sidebar.html`: auto-follow picks
//! the run that most recently did something (a run actively working first),
//! clicking a row pins it, each box folds on its own, and the panel folds away
//! on the next turn after every run has ended.
//!
//! The panel is an overlay, not a column: it hangs off the pane's top-right
//! corner over the terminal, so the terminal keeps its full width and its
//! grid never reflows when the panel opens. Its two boxes carry their own
//! opaque surfaces — a preset fill with a bordered edge — and the LIVE stream
//! scrolls inside a height cap instead of running to the bottom of the pane.
//!
//! Width is fixed at the demo's 316px; below [`PANEL_MIN_PANE`] the panel is
//! not drawn at all, because it would cover the terminal it annotates.

use std::collections::{BTreeSet, HashMap};

use super::activity_clock::{ActivityClock, Cadence};

use gpui::{
    AnimationExt as _, AnyElement, Context, Entity, EntityId, FontWeight, Hsla, Pixels,
    SharedString, Styled, Subscription, Window, div, ease_out_quint, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::core::cli_agent::AgentStatus;
use crate::core::subagents::{Event, EventKind, Run, Snapshot, Status};
use crate::ui::app::Tty7App;

/// The panel's width: the demo's 316px, fixed, so the stream's wrap column
/// does not change as the pane grows.
const PANEL_W: f32 = 316.;
/// Below this many pixels of pane width the panel is not drawn: it would
/// cover the terminal it annotates.
const PANEL_MIN_PANE: f32 = 360.;
/// The panel never grows past this share of the pane body before the stream
/// starts scrolling.
const PANEL_MAX_RATIO: f32 = 0.62;
/// …and never shrinks below this, so a short pane still shows a few lines.
const PANEL_MIN_H: f32 = 160.;
/// Inset from the pane's top-right corner, the way the demo hangs it.
const PANEL_INSET: f32 = 10.;
/// Corner radius of a box.
const PANEL_CORNER: f32 = 10.;
/// Panel font size, in rem.
const FONT_EM: f32 = 0.6875;
/// Advance width of the interface font as a fraction of its size.
const CHAR_RATIO: f32 = 0.6;
/// Line height as a multiple of the font size.
const LINE_MUL: f32 = 1.45;
/// Horizontal padding inside a box.
const PAD_X: f32 = 8.;
/// How many of a run's newest events may reach the layout at all.
const MAX_EVENTS: usize = 64;

/// What one pane's strip remembers between frames. Keyed by pane, so a split
/// layout keeps one focus, one fold set and one review state per terminal.
#[derive(Debug)]
pub(crate) struct SubagentSideUi {
    /// The run whose stream is shown; `None` until auto-follow picks one.
    focus: Option<String>,
    /// Keep following the busiest run until a row is clicked.
    follow: bool,
    folded: BTreeSet<&'static str>,
    /// The LIVE stream's scroll position, kept across frames so the tail
    /// stays where the reader left it.
    scroll: gpui::ScrollHandle,
    /// The focused run and its event count at the last pin: a change re-pins
    /// the stream to its newest line, a manual scroll is left alone.
    scroll_key: (Option<String>, usize),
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
    last_render_sequence: Option<u64>,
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

/// One run opened as a page over its pane's terminal: the conversation, and a
/// prompt box under it. A live run takes the prompt itself; a settled one is
/// reopened in its own Pi terminal.
pub(crate) struct SubagentPage {
    pub(crate) pane: EntityId,
    pub(crate) run: String,
    input: Entity<InputState>,
    _sub: Subscription,
}

impl SubagentSideUi {
    /// Every box is out of sight: put away with the chip, folded away one by
    /// one, or a finished review folded itself away. All three read the same
    /// to the user — the chip is the way back from any of them.
    fn away(&self) -> bool {
        self.hidden
            || self.dismissed.is_some()
            || (self.folded.contains("subagents") && self.folded.contains("live"))
    }
}

impl Default for SubagentSideUi {
    fn default() -> Self {
        Self {
            focus: None,
            follow: true,
            folded: BTreeSet::new(),
            scroll: gpui::ScrollHandle::new(),
            scroll_key: (None, 0),
            dismissed: None,
            last_agent: None,
            session: String::new(),
            epoch: String::new(),
            seen: BTreeSet::new(),
            last_all_ended: false,
            last_render_sequence: None,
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

/// Panel geometry for one pane: the overlay's width and the height it may
/// grow to before its stream scrolls. `None` when the pane is too narrow or
/// too short to carry a panel over its own terminal.
fn panel_geometry(pane_w: f32, body_h: f32) -> Option<(f32, f32)> {
    if !pane_w.is_finite()
        || !body_h.is_finite()
        || pane_w <= 0.
        || body_h <= 0.
        || pane_w < PANEL_MIN_PANE
        || body_h < PANEL_MIN_H
    {
        return None;
    }
    let width = PANEL_W.min(pane_w - 2. * PANEL_INSET);
    let cap = (body_h * PANEL_MAX_RATIO)
        .min(body_h - 2. * PANEL_INSET)
        .max(PANEL_MIN_H);
    Some((width, cap))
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

/// The tail of a run as the side panel shows it: its newest events, with the
/// first prompt of the run pinned in front as its task. The pin is matched by
/// identity — a later user message (a steer) is not the task, and the tail may
/// well begin with a prompt of its own. Returns the lines and how many the cap
/// hid.
/// The colours the stream's one-line grammar draws with.
struct FeedInk {
    fg: Hsla,
    muted: Hsla,
    dim: Hsla,
    mauve: Hsla,
    teal: Hsla,
    danger: Hsla,
    yellow: Hsla,
}

/// The tail of a run as rows: `(glyph, body, glyph colour, body colour)`.
/// The side box and the full page read the same run through this, so the two
/// never drift into different grammars.
fn feed_lines(
    run: &Run,
    inner_cols: usize,
    ink: &FeedInk,
) -> Vec<(String, String, Hsla, Option<Hsla>)> {
    let (events, hidden) = side_events(run);
    let mut lines: Vec<(String, String, Hsla, Option<Hsla>)> = Vec::new();
    for ev in events {
        match ev.kind {
            EventKind::Prompt => {
                let text = tail_chars(&ev.text, 600);
                for (ix, line) in wrap(&text, inner_cols).into_iter().enumerate() {
                    let lead = if ix == 0 { "❯ " } else { "  " };
                    lines.push((lead.to_string(), line, ink.yellow, Some(ink.fg)));
                }
            }
            EventKind::Thinking => {
                let text = tail_chars(&ev.text, 600);
                for (ix, line) in wrap(&text, inner_cols).into_iter().enumerate() {
                    let lead = if ix == 0 { "· " } else { "  " };
                    lines.push((lead.to_string(), line, ink.mauve.opacity(0.85), None));
                }
            }
            EventKind::Tool => {
                let status_ink = match ev.status {
                    Some(Status::Error) => ink.danger,
                    Some(Status::Running) | None => working(),
                    Some(Status::Completed) => done_color(),
                    Some(_) => warn(),
                };
                let name = ev.name.as_deref().unwrap_or("Tool");
                let args = clip(&ev.text, 40);
                let call = if args.is_empty() || args == "{}" {
                    name.to_string()
                } else {
                    format!("{name} {args}")
                };
                let body = if ev.status == Some(Status::Error) {
                    status_ink
                } else {
                    ink.muted
                };
                lines.push(("  └ ".to_string(), call, body, None));
            }
            EventKind::Result => {
                let text = tail_chars(&ev.text, 600);
                for (ix, line) in wrap(&text, inner_cols.saturating_sub(2))
                    .into_iter()
                    .enumerate()
                {
                    let lead = if ix == 0 { "    └ " } else { "      " };
                    lines.push((lead.to_string(), line, ink.teal, None));
                }
            }
            EventKind::Text => {
                let text = tail_chars(&ev.text, 600);
                for (ix, line) in wrap(&text, inner_cols).into_iter().enumerate() {
                    let lead = if ix == 0 { "● " } else { "  " };
                    lines.push((lead.to_string(), line, ink.fg, None));
                }
            }
        }
    }
    if run.truncated || hidden > 0 {
        let note = if hidden > 0 {
            format!("↑ 较早事件已裁剪 · {hidden} 条")
        } else {
            "↑ 内容已裁剪".to_string()
        };
        lines.insert(0, (String::new(), note, ink.dim, None));
    }
    if lines.is_empty() {
        let text = if run.truncated {
            "历史事件已裁剪"
        } else {
            "没有事件"
        };
        lines.push((String::new(), text.to_string(), ink.dim, None));
    }
    lines
}

fn side_events(run: &Run) -> (Vec<&Event>, usize) {
    let mut events: Vec<&Event> = run.events.iter().rev().take(MAX_EVENTS).rev().collect();
    if let Some(first) = run.events.iter().find(|ev| ev.kind == EventKind::Prompt)
        && !events.iter().any(|ev| ev.id == first.id)
    {
        events.insert(0, first);
    }
    let hidden = run.events.len().saturating_sub(events.len());
    (events, hidden)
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
    /// Build the panel for every pane on screen that has subagents. One entry
    /// per leaf; the pane's own leaf consumes it in `Pane::render`.
    pub(crate) fn build_subagent_sides(
        &self,
        leaves: &[crate::ui::pane::PaneSlot],
        rects: &HashMap<EntityId, crate::ui::pane::Rect>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> HashMap<EntityId, AnyElement> {
        // What sits above the body inside this pane's rect: the pane header —
        // and, when the title bar is a sibling above the workspace, the title
        // bar itself. The panel hangs inside the body, so its own inset is not
        // counted here.
        let chrome_h = crate::ui::pane_header::HEIGHT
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
            let id = leaf.entity_id();
            let Some(rect) = rects.get(&id) else {
                continue;
            };
            let fit = panel_geometry(rect.w, (rect.h - chrome_h).max(0.));
            let mut state = states.remove(&id).unwrap_or_default();
            state.can_fit = fit.is_some();
            // An opened run takes the pane's whole body, whatever the pane's
            // width: it is the page, not the floating panel.
            let opened = self
                .subagent_page
                .as_ref()
                .filter(|page| page.pane == id)
                .and_then(|page| {
                    let snapshot = view.subagents()?;
                    let index = snapshot.runs.iter().position(|run| run.id == page.run)?;
                    let stale_cut = view.subagents_stale_cutoff_for(&snapshot);
                    Some((snapshot, index, stale_cut))
                });
            if let Some((snapshot, index, stale_cut)) = opened {
                let width = (rect.w - 2. * PANEL_INSET).max(0.);
                let element = self.render_subagent_page(
                    id,
                    &snapshot.runs[index],
                    stale_cut,
                    width,
                    window,
                    cx,
                );
                sides.insert(id, element);
                states.insert(id, state);
                continue;
            }
            let Some((width, cap)) = fit else {
                state.was_visible = false;
                state.hovered = false;
                states.insert(id, state);
                continue;
            };
            if !view.has_subagents() {
                state.was_visible = false;
                state.hovered = false;
                states.insert(id, state);
                continue;
            }
            let Some(snapshot) = view.subagents() else {
                state.was_visible = false;
                state.hovered = false;
                states.insert(id, state);
                continue;
            };
            let stale_cut = view.subagents_stale_cutoff_for(&snapshot);
            let stale = stale_cut.is_some();
            let status = view.agent_session().map(|state| state.status);
            let resumed = state
                .last_render_sequence
                .replace(self.render_sequence)
                .is_some_and(|previous| previous.wrapping_add(1) != self.render_sequence);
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
            // Away: put away by the user, both boxes folded on their own, or
            // a review already folded away — but the state keeps running so
            // the header chip can say how much work is happening behind it.
            let visible = !state.away();
            if visible && !state.was_visible {
                state.appear_gen = state.appear_gen.wrapping_add(1);
            }
            state.was_visible = visible;
            if !visible {
                state.hovered = false;
                states.insert(id, state);
                continue;
            }
            let Some(focus) = resolve_focus(&mut state, &snapshot.runs, stale) else {
                state.hovered = false;
                states.insert(id, state);
                continue;
            };
            // A new run in focus or a longer stream re-pins the tail, but only
            // while the reader was already at the tail. Scrolling up to read an
            // older event must not be yanked back by fresh traffic.
            let pin = (state.focus.clone(), snapshot.runs[focus].events.len());
            if state.scroll_key != pin {
                let at_tail =
                    -state.scroll.offset().y.as_f32() >= state.scroll.max_offset().y.as_f32() - 1.;
                if at_tail {
                    state.scroll.scroll_to_bottom();
                }
                state.scroll_key = pin;
            }
            let element = self.render_subagent_side(
                id,
                &snapshot,
                focus,
                stale_cut,
                view.subagents_stale_deadline(),
                width,
                cap,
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

    /// A subagent's row in the rail was clicked: that run opens as a page over
    /// its pane's terminal, with the prompt box focused.
    pub(crate) fn show_subagent_run(
        &mut self,
        pane: EntityId,
        run: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            if state.away() {
                state.hidden = false;
                state.folded.clear();
                state.dismissed = None;
                state.hovered = false;
            }
            state.focus = Some(run.clone());
            state.follow = false;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .submit_on_enter(true)
                .placeholder("给这个子代理发消息…")
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, _input, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.send_subagent_message(window, cx);
            }
        });
        self.subagent_page = Some(SubagentPage {
            pane,
            run,
            input,
            _sub: sub,
        });
        cx.notify();
    }

    /// Close the open run page, back to the pane's terminal.
    pub(crate) fn close_subagent_page(&mut self, cx: &mut Context<Self>) {
        if self.subagent_page.take().is_some() {
            cx.notify();
        }
    }

    /// The prompt box's Enter: a live run receives the message itself, a
    /// settled one is reopened in its own Pi terminal.
    fn send_subagent_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.subagent_page.as_ref() else {
            return;
        };
        let text = page.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let pane = page.pane;
        let run_id = page.run.clone();
        let Some(terminal) = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.leaves())
            .find(|leaf| leaf.entity_id() == pane)
            .and_then(|leaf| leaf.terminal().cloned())
        else {
            return;
        };
        let Some((running, session, cwd, pane_id)) = ({
            let view = terminal.read(cx);
            view.subagents().and_then(|snapshot| {
                snapshot
                    .runs
                    .iter()
                    .find(|run| run.id == run_id)
                    .map(|run| {
                        (
                            run.status.running(),
                            run.session.clone(),
                            view.cwd(),
                            view.pane_id,
                        )
                    })
            })
        }) else {
            return;
        };
        if running {
            if let Err(error) = crate::core::managed_pi::write_subagent_message(
                &pane_id.to_string(),
                &run_id,
                &text,
            ) {
                log::warn!("could not hand the subagent a message: {error}");
                return;
            }
            page.input
                .update(cx, |state, cx| state.set_value("", window, cx));
            return;
        }
        let Some(session) = session else {
            log::info!("subagent {run_id} kept no Pi session; nothing to reopen");
            return;
        };
        self.close_subagent_page(cx);
        let cwd = cwd.unwrap_or_default();
        self.new_tab_running(cwd, format!("pi --session \"{session}\""), window, cx);
    }

    /// A box's fold button was clicked: that box goes away, the other stays.
    pub(crate) fn subagent_side_fold(
        &mut self,
        pane: EntityId,
        key: &'static str,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane)
            && !state.folded.remove(key)
        {
            state.folded.insert(key);
        }
        cx.notify();
    }

    /// Ctrl/Cmd+Shift+A: show or hide the panel of the pane in hand.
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

    /// Show or hide one pane's panel — the header chip is this button both
    /// ways. Showing brings every box back, so a panel folded box by box has
    /// one obvious way out.
    pub(crate) fn toggle_subagent_side(&mut self, pane: EntityId, cx: &mut Context<Self>) {
        if let Some(state) = self.subagent_sides.borrow_mut().get_mut(&pane) {
            let away = state.away();
            if away {
                state.hidden = false;
                state.folded.clear();
                state.dismissed = None;
                state.hovered = false;
            } else {
                state.hidden = true;
                state.hovered = false;
            }
        }
        cx.notify();
    }

    /// The pointer entered or left the panel: shows the hide handle and arms
    /// Esc. Nothing is repainted unless the answer changed.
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

    /// Esc while the pointer is over a panel puts it away. Returns whether a
    /// panel consumed the key, so the interceptor only swallows it then.
    pub(crate) fn hide_hovered_subagent_side(&mut self, cx: &mut Context<Self>) -> bool {
        let hovered = self
            .subagent_sides
            .borrow()
            .iter()
            .find(|(_, state)| state.hovered && state.can_fit && !state.away())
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

    /// The pane header's count of the runs this pane's main agent spawned.
    /// It stays there while there are runs, and it is the one way back in
    /// once every box has been folded away — click it to bring the panel
    /// back, click it again to put it away.
    pub(crate) fn subagent_side_chip(
        &self,
        slot: &crate::ui::pane::PaneSlot,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pane = slot.entity_id();
        let (away, can_fit) = {
            let states = self.subagent_sides.borrow();
            let state = states.get(&pane)?;
            (state.away(), state.can_fit)
        };
        if !can_fit {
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
        let (label, ink) = if away {
            (
                format!("◐ {total}"),
                cx.theme().muted_foreground.opacity(0.72),
            )
        } else if running > 0 {
            (format!("◐ {running}"), working())
        } else {
            (format!("✓ {total}"), done_color())
        };
        let tip = crate::ui::i18n::t(if away {
            crate::ui::i18n::L10nKey::SubagentShowPanel
        } else {
            crate::ui::i18n::L10nKey::SubagentHidePanel
        });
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
                app.update(cx, |this, cx| {
                    // An open run page is the first thing Esc puts away.
                    if this.subagent_page.is_some() {
                        this.close_subagent_page(cx);
                        cx.stop_propagation();
                        return;
                    }
                    if this.hide_hovered_subagent_side(cx) {
                        cx.stop_propagation();
                    }
                });
            }
        }));
    }

    /// One run as a page over its pane's terminal: the conversation, and the
    /// prompt box under it. Opaque, so the terminal underneath is not left
    /// half-visible behind the text.
    fn render_subagent_page(
        &self,
        pane: EntityId,
        run: &Run,
        stale_cut: Option<u64>,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(page) = self.subagent_page.as_ref() else {
            return div().into_any_element();
        };
        let rem = window.rem_size().as_f32();
        let small = px(FONT_EM * rem * 0.92);
        let tiny = px(FONT_EM * rem * 0.84);
        let line_h = FONT_EM * rem * LINE_MUL;
        let fg = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.62);
        let panel_fill = crate::ui::theme::workspace_background(cx);
        let ink = FeedInk {
            fg,
            muted,
            dim,
            mauve: gpui::rgb(0xbd93f7).into(),
            teal: cx.theme().cyan,
            danger: cx.theme().danger,
            yellow: cx.theme().yellow,
        };
        let stale = stale_cut.is_some();
        let motion = super::tab_strip::badge_motion_enabled();
        let spin = if motion {
            SPIN[self.activity_clock.read(cx).glyph_step()]
        } else {
            SPIN[0]
        };
        let (run_glyph, run_color) = glyph(run, stale && run.status.running(), spin);
        let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
        let status = crate::ui::subagent_runtime::status_label(run.status);
        let inner_cols = (((width - 48.) / (FONT_EM * rem * CHAR_RATIO)) as usize).max(20);
        let key = pane.as_u64();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (glyph_text, body, glyph_ink, body_ink) in feed_lines(run, inner_cols, &ink) {
            rows.push(
                h_flex()
                    .h(px(line_h))
                    .items_center()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(tiny)
                            .text_color(glyph_ink)
                            .child(SharedString::from(glyph_text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(tiny)
                            .text_color(body_ink.unwrap_or(glyph_ink))
                            .child(SharedString::from(body)),
                    )
                    .into_any_element(),
            );
        }
        let head = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .h(px(line_h + 14.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(small)
                    .text_color(run_color)
                    .child(run_glyph),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(small)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(SharedString::from(run.name.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(small)
                    .text_color(muted)
                    .child(SharedString::from(run.title.clone())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(tiny)
                    .text_color(dim)
                    .child(SharedString::from(format!("{status} · {elapsed}"))),
            )
            .child(
                div()
                    .id(SharedString::from(format!("subagent-page-close-{key}")))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_size(small)
                    .text_color(dim)
                    .hover(|d| d.text_color(fg))
                    .child("×")
                    .on_click(cx.listener(|this, _, _, cx| this.close_subagent_page(cx))),
            );
        div()
            .when(cfg!(test), |d| d.debug_selector(|| "subagent-page".into()))
            .when(run.status.running() && !stale, |page| {
                page.child(super::activity_clock::ActivityClock::marker(
                    &self.activity_clock,
                    super::activity_clock::Cadence::run(motion),
                ))
            })
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .occlude()
            .bg(panel_fill)
            .text_color(fg)
            .flex()
            .flex_col()
            .child(head)
            .child(
                v_flex()
                    .id(SharedString::from(format!("subagent-page-feed-{key}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(14.))
                    .pb(px(6.))
                    .children(rows),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(muted.opacity(0.18))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&page.input).appearance(false)),
                    ),
            )
            .into_any_element()
    }

    /// One pane's panel: the SUBAGENTS list, the focused run's LIVE stream,
    /// laid over the pane's terminal the way the demo lays them out.
    #[allow(clippy::too_many_arguments)]
    fn render_subagent_side(
        &self,
        pane: EntityId,
        snapshot: &Snapshot,
        focus: usize,
        stale_cut: Option<u64>,
        stale_deadline: Option<u64>,
        width: f32,
        cap: f32,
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
        let head_h = line_h + 12.;
        let mono = self.font_family.clone();
        let fg = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.62);
        // An overlay card must be opaque: a translucent theme fill would
        // stack over the terminal's own grid background and look like a
        // wrong terminal colour after a dark/light switch.
        let panel_fill = crate::ui::theme::workspace_background(cx);
        let panel_bg = panel_fill
            .as_solid()
            .unwrap_or_else(|| cx.theme().background.alpha(1.0));
        let mauve: Hsla = gpui::rgb(0xbd93f7).into();
        let teal = cx.theme().cyan;
        let danger = cx.theme().danger;
        let motion = super::tab_strip::badge_motion_enabled();
        let spin = if motion {
            SPIN[self.activity_clock.read(cx).glyph_step()]
        } else {
            SPIN[0]
        };
        let key = pane.as_u64();

        let runs = &snapshot.runs;
        let solo = runs.len() == 1;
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
        let inner_cols =
            (((width - PAD_X * 2. - 24.) / (FONT_EM * rem * CHAR_RATIO)) as usize).max(8);

        let mut column: Vec<AnyElement> = Vec::new();

        // ── SUBAGENTS: one row per run; a single run skips the list ────────
        if !solo && !state.folded.contains("subagents") {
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
            let count_tick = stale_deadline.filter(|_| running > 0).map(|deadline| {
                Cadence::At(
                    std::time::Instant::now()
                        + std::time::Duration::from_millis(deadline.saturating_sub(now_ms())),
                )
            });
            let head = self.panel_head(
                pane,
                "subagents",
                ("◆ SUBAGENTS".to_string(), None),
                (parts.join(" · "), count_tick),
                mauve,
                dim,
                muted,
                head_h,
                small,
                tiny,
                cx,
            );
            let mut rows: Vec<AnyElement> = Vec::new();
            for (ix, run) in runs.iter().enumerate() {
                let selected = ix == focus;
                let live = run.status.running() && !stale;
                let (gl, color) = glyph(run, stale && run.status.running(), spin);
                let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
                let run_id = run.id.clone();
                rows.push(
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
                        .child(self.timed_label(
                            div().w(px(10.)).text_size(size).text_color(color).child(gl),
                            (live && motion).then_some(Cadence::Glyph),
                        ))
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
                            self.timed_label(
                                div()
                                    .flex_shrink_0()
                                    .text_size(tiny)
                                    .font_family(mono.clone())
                                    .text_color(dim)
                                    .child(elapsed),
                                live.then_some(Cadence::Elapsed),
                            ),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.subagent_side_focus(pane, run_id.clone(), cx)
                        }))
                        .into_any_element(),
                );
            }
            column.push(
                v_flex()
                    .id(SharedString::from(format!("side-{key}-list")))
                    .when(cfg!(test), |d| {
                        d.debug_selector(|| "subagent-side-list".into())
                    })
                    .w_full()
                    .flex_none()
                    .rounded(px(PANEL_CORNER))
                    .border_1()
                    .border_color(mauve.opacity(0.26))
                    .bg(panel_fill)
                    .overflow_hidden()
                    .child(head)
                    .child(
                        v_flex()
                            .id(SharedString::from(format!("side-{key}-runs")))
                            .w_full()
                            .max_h(px((cap * 0.55).max(line_h * 3.)))
                            .overflow_y_scroll()
                            .pb(px(4.))
                            .children(rows),
                    )
                    .into_any_element(),
            );
        }
        // ── LIVE: the focused run, its header and its scrolling tail ───────
        let run = &runs[focus];
        let (run_glyph, run_color) = glyph(run, stale && run.status.running(), spin);
        let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
        if !state.folded.contains("live") {
            let (_, hidden) = side_events(run);
            let run_tools = run
                .events
                .iter()
                .filter(|ev| ev.kind == EventKind::Tool)
                .count();
            // Nothing is running any more: the box stops shouting and settles
            // on the run's own end state.
            let head_color = if stale || ended(run, stale) {
                run_color
            } else {
                working()
            };
            let title = format!("{run_glyph} LIVE · {}", clip(&run.name, 12));
            let mut right = if run_tools > 0 {
                format!("{run_tools} 次工具 · {elapsed}")
            } else {
                elapsed.to_string()
            };
            if run.truncated || hidden > 0 {
                right.push_str(" · 裁剪");
            }
            let live = run.status.running() && !stale;
            let head = self.panel_head(
                pane,
                "live",
                (title, (live && motion).then_some(Cadence::Glyph)),
                (right, live.then_some(Cadence::Elapsed)),
                head_color,
                dim,
                muted,
                head_h,
                small,
                tiny,
                cx,
            );
            let mut card = v_flex()
                .id(SharedString::from(format!("side-{key}-live")))
                .when(cfg!(test), |d| {
                    d.debug_selector(|| "subagent-side-live".into())
                })
                .w_full()
                .flex_initial()
                .min_h_0()
                .rounded(px(PANEL_CORNER))
                .border_1()
                .border_color(head_color.opacity(0.26))
                .bg(panel_fill)
                .overflow_hidden()
                .child(head);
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
            }
            // The same one-line grammar as the run viewer: the glyph carries
            // the role, so a screenshot reads the same in Chinese and English.
            let ink = FeedInk {
                fg,
                muted,
                dim,
                mauve,
                teal,
                danger,
                yellow: cx.theme().yellow,
            };
            let lines = feed_lines(run, inner_cols, &ink);
            // The stream scrolls inside its cap instead of running to the
            // bottom of the pane: every line the run has (up to MAX_EVENTS)
            // stays reachable, and the box pins itself to the newest.
            let mut rows: Vec<AnyElement> = Vec::new();
            for (glyph, body, ink, body_ink) in lines {
                rows.push(
                    h_flex()
                        .h(px(line_h))
                        .px(px(8.))
                        .items_center()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(tiny)
                                .text_color(ink)
                                .child(SharedString::from(glyph)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(tiny)
                                .text_color(body_ink.unwrap_or(ink))
                                .child(SharedString::from(body)),
                        )
                        .into_any_element(),
                );
            }
            // A wash over the last row so a cut-off line reads as "more
            // below" rather than as the end of the run; it goes away once the
            // tail is actually in view.
            let at_tail =
                -state.scroll.offset().y.as_f32() >= state.scroll.max_offset().y.as_f32() - 1.;
            let fade = div()
                .absolute()
                .bottom(px(0.))
                .left(px(0.))
                .w_full()
                .h(px(24.))
                .when(at_tail, |wash| wash.opacity(0.))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(panel_bg.alpha(0.), 0.),
                    linear_color_stop(panel_bg, 1.),
                ));
            card = card.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id(SharedString::from(format!("side-{key}-events")))
                            .size_full()
                            .track_scroll(&state.scroll)
                            .overflow_y_scroll()
                            .pb(px(6.))
                            .children(rows),
                    )
                    .child(fade),
            );
            column.push(card.into_any_element());
        }

        // The panel itself draws nothing: the two boxes are the only surfaces,
        // and they hang off the pane's top-right corner over the terminal.
        let panel = v_flex()
            .id(SharedString::from(format!("subagent-side-{key}")))
            .when(cfg!(test), |d| d.debug_selector(|| "subagent-side".into()))
            .absolute()
            .top(px(PANEL_INSET))
            .right(px(PANEL_INSET))
            .w(px(width))
            .max_h(px(cap))
            .gap(px(8.))
            .occlude()
            .text_color(fg)
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.subagent_side_hover(pane, *over, cx)
            }))
            .children(column);
        if !self.aside_motion_enabled() {
            return panel.into_any_element();
        }
        panel
            .with_animation(
                SharedString::from(format!("subagent-side-in-{key}-{}", state.appear_gen)),
                crate::ui::motion::animation(std::time::Duration::from_millis(140))
                    .with_easing(ease_out_quint()),
                |panel, delta| panel.opacity(delta),
            )
            .into_any_element()
    }

    fn timed_label(&self, label: gpui::Div, tick: Option<Cadence>) -> gpui::Div {
        label.when_some(tick, |label, cadence| {
            label
                .relative()
                .child(ActivityClock::marker(&self.activity_clock, cadence))
        })
    }

    /// A box's title line: glyph and label on the left, the counts on the
    /// right, and the fold button at the very edge.
    #[allow(clippy::too_many_arguments)]
    fn panel_head(
        &self,
        pane: EntityId,
        slot: &'static str,
        (title, title_tick): (String, Option<Cadence>),
        (right, right_tick): (String, Option<Cadence>),
        title_color: Hsla,
        dim: Hsla,
        muted: Hsla,
        head_h: f32,
        size: Pixels,
        tiny: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = pane.as_u64();
        h_flex()
            .h(px(head_h))
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .pl(px(10.))
            .pr(px(5.))
            .child(
                self.timed_label(
                    div()
                        .flex_shrink_0()
                        .text_size(size)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(title_color)
                        .child(SharedString::from(title)),
                    title_tick,
                ),
            )
            .child(div().flex_1())
            .child(
                self.timed_label(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(tiny)
                        .text_color(dim)
                        .child(SharedString::from(right)),
                    right_tick,
                ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("side-{key}-{slot}-fold")))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .size(px(16.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(tiny)
                    .text_color(dim)
                    .hover(|button| button.bg(muted.opacity(0.16)).text_color(muted))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.subagent_side_fold(pane, slot, cx)),
                    )
                    .child("▾"),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::subagents::Mode;

    fn run(id: &str, status: Status, events: Vec<Event>, started_at: u64) -> Run {
        Run {
            id: id.into(),
            name: "Explore".into(),
            title: "task".into(),
            status,
            started_at,
            completed_at: None,
            mode: Mode::Live,
            session: None,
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

    /// The panel hangs over the terminal: the pane keeps its width, the panel
    /// sits one inset inside the body's top-right corner, and its height stops
    /// at the cap instead of running the pane's full height.
    #[gpui::test]
    fn the_panel_floats_over_the_terminal_without_taking_a_column(cx: &mut gpui::TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let term_before = vcx.debug_bounds("terminal-body").expect("the terminal");
        assert!(
            vcx.debug_bounds("subagent-side").is_none(),
            "a pane with no subagents draws no panel"
        );

        let events = (0..60)
            .map(|i| Event {
                id: format!("e{i}"),
                kind: EventKind::Tool,
                text: "{\"path\":\"src/ui/pane.rs\"}".into(),
                name: Some("Read".into()),
                status: Some(Status::Completed),
            })
            .collect();
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![
                run("a", Status::Running, events, 10),
                run("b", Status::Completed, vec![], 20),
            ],
            partial: false,
        }))
        .encode(&mut stream)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                app.tabs[0].pane.terminals()[0].read(cx).has_subagents()
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the pane never took the snapshot"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        vcx.run_until_parked();

        let term_after = vcx.debug_bounds("terminal-body").expect("the terminal");
        assert_eq!(
            term_after.size, term_before.size,
            "the panel took a column from the terminal"
        );
        let body = vcx.debug_bounds("pane-body").expect("the body");
        let panel = vcx.debug_bounds("subagent-side").expect("the panel");
        assert_eq!(panel.size.width, px(PANEL_W));
        assert_eq!(panel.right(), body.right() - px(PANEL_INSET));
        assert_eq!(panel.top(), body.top() + px(PANEL_INSET));
        assert!(
            panel.size.height <= body.size.height * PANEL_MAX_RATIO + px(0.5),
            "the panel ran past its cap: {:?} of {:?}",
            panel.size.height,
            body.size.height
        );
        assert!(
            panel.size.height < body.size.height,
            "the panel filled the pane instead of floating in it"
        );
        let list = vcx
            .debug_bounds("subagent-side-list")
            .expect("the list box");
        let live = vcx
            .debug_bounds("subagent-side-live")
            .expect("the live box");
        assert!(list.bottom() < live.top(), "the boxes stack in order");
    }

    /// Folding both boxes takes the panel away, and the header's chip is what
    /// brings it back — the fold buttons are on the boxes themselves, so
    /// without that the panel could never be reopened.
    #[gpui::test]
    fn folding_both_boxes_hides_the_panel_and_the_chip_restores_it(cx: &mut gpui::TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![
                run(
                    "a",
                    Status::Running,
                    vec![tool("Bash", Status::Running)],
                    10,
                ),
                run("b", Status::Completed, vec![], 20),
            ],
            partial: false,
        }))
        .encode(&mut stream)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                app.tabs[0].pane.terminals()[0].read(cx).has_subagents()
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the pane never took the snapshot"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pane = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[0].pane.terminals()[0].entity_id()
        });

        // One box folded still leaves the other on screen.
        app.update_in(&mut vcx, |app, _, cx| {
            app.subagent_side_fold(pane, "live", cx)
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("subagent-side").is_some(),
            "folding one box took the whole panel away"
        );
        assert!(vcx.debug_bounds("subagent-side-live").is_none());
        assert!(vcx.debug_bounds("subagent-side-list").is_some());

        app.update_in(&mut vcx, |app, _, cx| {
            app.subagent_side_fold(pane, "subagents", cx)
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("subagent-side").is_none(),
            "both boxes folded but the panel is still there"
        );

        // The chip is the way back: it has to survive the panel being gone.
        let chip = app.update_in(&mut vcx, |app, _, cx| {
            app.subagent_sides
                .borrow()
                .get(&pane)
                .map(|state| (state.can_fit, state.hidden))
        });
        assert_eq!(chip, Some((true, false)), "the chip needs the pane to fit");

        app.update_in(&mut vcx, |app, _, cx| app.toggle_subagent_side(pane, cx));
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("subagent-side").is_some(),
            "the chip could not bring the panel back"
        );
        assert!(vcx.debug_bounds("subagent-side-live").is_some());
        assert!(vcx.debug_bounds("subagent-side-list").is_some());

        // A review the batch itself folded away is away too: the first click
        // on the chip has to bring it back, not spend itself setting a flag.
        app.update_in(&mut vcx, |app, _, cx| {
            if let Some(state) = app.subagent_sides.borrow_mut().get_mut(&pane) {
                state.dismissed = Some((2, 20));
            }
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("subagent-side").is_none());
        app.update_in(&mut vcx, |app, _, cx| app.toggle_subagent_side(pane, cx));
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("subagent-side").is_some(),
            "a dismissed review needs one click, not two"
        );
    }

    /// A run's row opens it as a page over the pane's whole body, and closing
    /// the page gives the terminal back at the same size it had before.
    #[gpui::test]
    fn a_run_row_opens_a_page_over_the_terminal(cx: &mut gpui::TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        let body_before = vcx.debug_bounds("pane-body").expect("the pane body");
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![run(
                "a",
                Status::Running,
                vec![tool("Bash", Status::Running)],
                10,
            )],
            partial: false,
        }))
        .encode(&mut stream)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                app.tabs[0].pane.terminals()[0].read(cx).has_subagents()
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pane = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[0].pane.terminals()[0].entity_id()
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.show_subagent_run(pane, "a".into(), window, cx)
        });
        vcx.run_until_parked();
        let page = vcx.debug_bounds("subagent-page").expect("the run page");
        assert_eq!(
            page.size, body_before.size,
            "the page left part of the terminal showing"
        );
        app.update_in(&mut vcx, |app, _, cx| app.close_subagent_page(cx));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("subagent-page").is_none());
        assert_eq!(
            vcx.debug_bounds("pane-body").expect("the pane body").size,
            body_before.size,
            "the terminal did not come back at its own size"
        );
    }

    /// Esc is armed only while a panel is actually on screen. Folding both
    /// boxes clears the hover flag on the next rebuild, so a panel that is
    /// gone can no longer swallow the terminal's Esc.
    #[gpui::test]
    fn a_gone_panel_does_not_swallow_escape(cx: &mut gpui::TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.run_until_parked();
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![run(
                "a",
                Status::Running,
                vec![tool("Bash", Status::Running)],
                10,
            )],
            partial: false,
        }))
        .encode(&mut stream)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                app.tabs[0].pane.terminals()[0].read(cx).has_subagents()
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pane = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[0].pane.terminals()[0].entity_id()
        });

        // Hovering a visible panel arms Esc.
        app.update_in(&mut vcx, |app, _, cx| {
            app.subagent_side_hover(pane, true, cx);
        });
        vcx.run_until_parked();
        assert!(
            app.update_in(&mut vcx, |app, _, cx| app.hide_hovered_subagent_side(cx)),
            "a hovered, visible panel must consume Esc"
        );

        // Bring it back, hover again, then fold both boxes. The rebuild clears
        // the hover flag because the panel is no longer visible — Esc must be
        // given back to the terminal.
        app.update_in(&mut vcx, |app, _, cx| app.toggle_subagent_side(pane, cx));
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            app.subagent_side_hover(pane, true, cx);
            app.subagent_side_fold(pane, "live", cx);
            app.subagent_side_fold(pane, "subagents", cx);
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("subagent-side").is_none());
        assert!(
            !app.update_in(&mut vcx, |app, _, cx| app.hide_hovered_subagent_side(cx)),
            "a folded-away panel must not keep swallowing Esc"
        );
    }

    /// A fixed width and a cap that follows the pane: the panel takes no
    /// column from the terminal, so only the pane's own size decides.
    #[test]
    fn panel_geometry_is_a_fixed_width_with_a_body_cap() {
        // A roomy pane: the demo's width, and 62% of the body as the cap.
        assert_eq!(panel_geometry(900., 600.), Some((PANEL_W, 372.)));
        // A narrow pane still gets the panel: it covers, it does not squeeze.
        assert_eq!(panel_geometry(400., 600.), Some((PANEL_W, 372.)));
        // A short pane bottoms out at the floor instead of vanishing.
        assert_eq!(panel_geometry(900., 200.), Some((PANEL_W, PANEL_MIN_H)));
        // Too narrow or too short to annotate anything: no panel.
        assert_eq!(panel_geometry(300., 600.), None);
        assert_eq!(panel_geometry(900., 100.), None);
        // Garbage in, no panel out.
        assert_eq!(panel_geometry(f32::NAN, 600.), None);
        assert_eq!(panel_geometry(900., 0.), None);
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

    fn prompt(id: &str, text: &str) -> Event {
        Event {
            id: id.into(),
            kind: EventKind::Prompt,
            text: text.into(),
            name: None,
            status: None,
        }
    }

    fn tool_event(id: &str) -> Event {
        Event {
            id: id.into(),
            kind: EventKind::Tool,
            text: "{}".into(),
            name: Some("Read".into()),
            status: Some(Status::Completed),
        }
    }

    /// The task line survives the 64-event cap, and it is the first prompt of
    /// the run — not whatever prompt happens to sit at the top of the tail.
    #[test]
    fn the_side_tail_pins_the_first_prompt_of_the_run() {
        let mut events = vec![prompt("p0", "the task")];
        events.extend((0..MAX_EVENTS).map(|i| tool_event(&format!("t{i}"))));
        let capped = run("a", Status::Running, events, 10);
        let (shown, hidden) = side_events(&capped);
        assert_eq!(shown.first().map(|ev| ev.id.as_str()), Some("p0"));
        assert_eq!(shown.len(), MAX_EVENTS + 1);
        // Nothing is hidden: the cap dropped the task, the pin put it back.
        assert_eq!(hidden, 0);

        // A run whose tail already begins with a steer prompt still leads with
        // the task: identity decides, not position.
        // 63 tools put the steer exactly at the head of the 64-line tail, so
        // the task is outside it and only identity can bring it back.
        let mut events = vec![prompt("p0", "the task"), prompt("p1", "a steer")];
        events.extend((0..MAX_EVENTS - 1).map(|i| tool_event(&format!("t{i}"))));
        let steered = run("a", Status::Running, events, 10);
        let (shown, _) = side_events(&steered);
        assert_eq!(shown.first().map(|ev| ev.id.as_str()), Some("p0"));
        assert_eq!(
            shown
                .iter()
                .filter(|ev| ev.kind == EventKind::Prompt)
                .count(),
            2
        );
    }

    /// A short run shows everything it has and hides nothing.
    #[test]
    fn a_short_run_hides_nothing() {
        let short = run(
            "a",
            Status::Running,
            vec![prompt("p0", "task"), tool_event("t0")],
            10,
        );
        let (shown, hidden) = side_events(&short);
        assert_eq!(shown.len(), 2);
        assert_eq!(hidden, 0);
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
