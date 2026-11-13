//! The subagent live panel docked to the right of the terminal grid.
//!
//! `subagent_view.rs` is the *detail reader* for one run: opened by hand,
//! floating over the workspace, and it takes the terminal's width. This is the
//! *ambient* surface: while the active tab's pane has subagent snapshots, a
//! fixed 36-column strip sits beside the grid, lists every run the main agent
//! spawned, and streams the focused run's events. It never takes focus, never
//! writes the session, and disappears with the snapshot — a pane with nothing
//! running gets its width back.
//!
//! The strip is 36 columns by request. The character cell is the interface
//! font's, not the terminal's, so the width is derived from the rem size rather
//! than from the pane's grid metrics.

use gpui::{
    AnyElement, App, Context, FontWeight, SharedString, Styled, Window, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::core::subagents::{EventKind, Mode, Run, Snapshot, Status};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::presets;

/// The requested width, in interface-font character columns.
pub(crate) const SIDE_COLS: f32 = 36.;
/// Panel font size, in rem — the detail viewer's body size, so the two read as
/// one surface.
const FONT_EM: f32 = 0.6875;
/// Advance width of the interface font as a fraction of its size. Only used to
/// turn [`SIDE_COLS`] into pixels; the text itself is laid out by the normal
/// text system, so being a little off costs padding, not correctness.
const CHAR_RATIO: f32 = 0.6;
/// Line height as a multiple of the font size, for budgeting visible rows.
const LINE_MUL: f32 = 1.45;
/// Horizontal padding inside the strip.
const PAD_X: f32 = 10.;
/// Never narrower than this, even at a small UI font.
const MIN_PX: f32 = 232.;
/// How many of a run's newest events may reach the layout at all.
const MAX_EVENTS: usize = 64;
/// Past this many runs the list switches to one line each, with finished runs
/// folded into a count, so the stream keeps its room.
const DENSE_RUNS: usize = 5;

fn working() -> gpui::Hsla {
    gpui::rgb(presets::BADGE_WORKING).into()
}

fn done_color() -> gpui::Hsla {
    gpui::rgb(presets::BADGE_DONE).into()
}

fn warn() -> gpui::Hsla {
    gpui::rgb(0xE0B65F).into()
}

/// [`SIDE_COLS`] columns at `rem`, or zero when `workspace` — the width the
/// terminal column actually has, after the sidebar, right panel and docked
/// document have taken theirs — cannot seat the strip beside a terminal that
/// is still worth reading. Never narrower than [`MIN_PX`]: 36 columns of a
/// small UI font is not a usable strip.
fn side_width_px(rem: f32, workspace: f32) -> f32 {
    if !rem.is_finite() || rem <= 0. || !workspace.is_finite() {
        return 0.;
    }
    let w = (SIDE_COLS * FONT_EM * CHAR_RATIO * rem + PAD_X * 2.).max(MIN_PX);
    // Compared as a sum, with a hair of slack: `workspace - w` at the exact
    // boundary lands a fraction under the floor and would hide the strip on a
    // window that seats it precisely.
    if workspace + 0.01 < w + crate::ui::app::TERMINAL_MIN_W {
        0.
    } else {
        w
    }
}

/// The one-line summary of a tool's arguments: the raw text is JSON and may be
/// kilobytes. First line only, clipped to something a 36-column row can hold.
/// Linear in `max`, not in the string: this runs for every visible event on
/// every frame.
fn clip(s: &str, max: usize) -> String {
    let first = s.lines().next().unwrap_or("").trim();
    let mut chars = first.chars();
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// What a run is doing right now, for the row under its title.
fn current_action(run: &Run) -> String {
    match run.status {
        Status::Running => {}
        Status::Completed => return t(L10nKey::SubagentDone).into(),
        Status::Error => return t(L10nKey::SubagentFailed).into(),
        Status::Cancelled => return t(L10nKey::SubagentCancelled).into(),
        Status::Steered => return t(L10nKey::SubagentSteered).into(),
        Status::Interrupted => return t(L10nKey::SubagentInterrupted).into(),
    }
    if run.mode == Mode::Waiting {
        return t(L10nKey::SubagentWaiting).into();
    }
    if run.mode == Mode::Unavailable {
        return t(L10nKey::SubagentUnavailable).into();
    }
    match run.events.last() {
        Some(ev) => match ev.kind {
            EventKind::Tool => {
                let name = ev.name.as_deref().unwrap_or("Tool");
                format!("{name} {}", clip(&ev.text, 28))
            }
            EventKind::Thinking => t(L10nKey::SubagentThinking).into(),
            EventKind::Text | EventKind::Result => clip(&ev.text, 34),
        },
        None => t(L10nKey::SubagentThinking).into(),
    }
}

/// The glyph that says a run's state, and its colour.
fn glyph(run: &Run) -> (&'static str, gpui::Hsla) {
    match run.status {
        Status::Running => ("●", working()),
        Status::Completed => ("✓", done_color()),
        Status::Error => ("✗", warn()),
        Status::Cancelled => ("○", warn()),
        Status::Steered => ("↻", warn()),
        Status::Interrupted => ("◌", warn()),
    }
}

impl Tty7App {
    /// The active tab's subagent snapshot, from the focused pane when it has
    /// one. In a split tab the strip is the companion of the pane in hand, so
    /// it must not keep replaying whichever pane happens to sit first in leaf
    /// order; panes without a snapshot fall through to the others.
    fn subagent_side_source(&self, window: &Window, cx: &App) -> Option<(Snapshot, Option<u64>)> {
        let tab = self.tabs.get(self.active)?;
        let focused = tab
            .pane
            .focused_leaf(window, cx)
            .map(|leaf| leaf.entity_id());
        let leaves = tab.pane.leaves();
        let ordered = leaves
            .iter()
            .filter(|leaf| Some(leaf.entity_id()) == focused)
            .chain(
                leaves
                    .iter()
                    .filter(|leaf| Some(leaf.entity_id()) != focused),
            );
        ordered.into_iter().find_map(|leaf| {
            let term = leaf.terminal()?;
            let view = term.read(cx);
            let snapshot = view.subagents()?;
            if snapshot.runs.is_empty() {
                return None;
            }
            // The cutoff from the snapshot already in hand: asking the view
            // would copy it a second time, every frame.
            let stale = view.subagents_stale_cutoff_for(&snapshot);
            Some((snapshot, stale))
        })
    }

    /// Whether this frame has anything to show.
    ///
    /// A snapshot with no runs is an empty store rather than a live turn, and
    /// must not reserve width: the terminal only pays for the strip while
    /// there is something to read in it.
    pub(crate) fn subagent_side_open(&self, cx: &App) -> bool {
        self.tabs.get(self.active).is_some_and(|tab| {
            tab.pane.leaves().into_iter().any(|leaf| {
                leaf.terminal()
                    .is_some_and(|term| term.read(cx).has_subagents())
            })
        })
    }

    /// The strip's width in pixels, or zero when it is not drawn.
    ///
    /// Falls back to zero when the window cannot seat both the strip and a
    /// readable terminal: the terminal is the thing the window is for.
    pub(crate) fn subagent_side_px(&self, window: &Window, cx: &App) -> f32 {
        if !self.subagent_side_open(cx) {
            // Keep the full width as the reference through the exit beat;
            // [`Self::subagent_side_drawn_px`] scales it down on the spring,
            // so the grid takes the columns back as the surface fades rather
            // than after it.
            return if self
                .subagent_side_motion
                .is_some_and(|motion| motion.closing)
            {
                self.subagent_side_last_px
            } else {
                0.
            };
        }
        // The strip competes with the terminal, not with the window: a sidebar
        // and a right panel at their defaults leave nowhere near a viewport's
        // width for the grid, and asking the viewport would draw the strip
        // over a terminal already below its floor.
        let workspace =
            (window.viewport_size().width.as_f32() - self.workspace_others_px(window, cx)).max(0.);
        side_width_px(window.rem_size().as_f32(), workspace)
    }

    /// The width the strip occupies in the layout this frame: the full strip
    /// while it is open or leaving, scaled by the spring. The content keeps
    /// [`Self::subagent_side_px`] and is clipped, so its rows do not re-elide
    /// on the way out.
    pub(crate) fn subagent_side_drawn_px(&self, window: &Window, cx: &App) -> f32 {
        let full = self.subagent_side_px(window, cx);
        let Some(motion) = self.subagent_side_motion else {
            return full;
        };
        // The motion record outlives a preference flip; once motion is off,
        // settle to the same open/closed width the rest of the layout uses.
        if !self.aside_motion_enabled() {
            return if self.subagent_side_open(cx) {
                full
            } else {
                0.
            };
        }
        full * motion.visible()
    }

    /// What the sidebar, the right panel, the docked document and the workspace
    /// frame have already taken before the terminal and the strip divide the
    /// rest.
    fn workspace_others_px(&self, window: &Window, cx: &App) -> f32 {
        let sidebar = self.sidebar_drawn_px(window, cx);
        let panel = self.right_panel_drawn_px(window, cx);
        let document = self.document_dock_px(window, cx).unwrap_or(0.);
        sidebar + panel + document + crate::ui::pane_header::INSET
    }

    /// Notice the strip appearing or leaving before the frame's widths are
    /// handed out, so the grid never takes back the width under a strip that
    /// is still fading.
    pub(crate) fn sync_subagent_side_motion(&mut self, window: &Window, cx: &mut Context<Self>) {
        let source = self.subagent_side_source(window, cx);
        let source_open = source.is_some();
        let width = if source_open {
            self.subagent_side_px(window, cx)
        } else {
            0.
        };
        let live = source_open && width > 0.;
        if live != self.subagent_side_open_last {
            self.subagent_side_open_last = live;
            self.start_subagent_side_motion(!live, cx);
        }
        if live {
            self.subagent_side_last_px = width;
        }
        if let Some(source) = source {
            self.subagent_side_last = Some(source);
        }
    }

    /// Draw the strip. `None` when there is nothing to draw, so the caller's
    /// `.when_some` leaves the terminal its full width. The snapshot comes
    /// from [`Self::sync_subagent_side_motion`], which also keeps the last one
    /// for the exit beat.
    pub(crate) fn render_subagent_side(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let closing = self
            .subagent_side_motion
            .filter(|_| self.aside_motion_enabled())
            .is_some_and(|motion| motion.closing);
        if !self.subagent_side_open_last && !closing {
            return None;
        }
        let (snapshot, stale_cut) = self.subagent_side_last.as_ref()?;
        let stale_cut = *stale_cut;
        let full_w = self.subagent_side_px(window, cx);
        if full_w <= 0. {
            return None;
        }
        let w = self.subagent_side_drawn_px(window, cx);

        let rem = window.rem_size().as_f32();
        let size = px(FONT_EM * rem);
        let line_h = FONT_EM * rem * LINE_MUL;
        let mono = self.font_family.clone();
        let fg = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.62);
        let surface = crate::ui::theme::workspace_surface_color(cx);
        let danger = cx.theme().danger;
        let local_chrome = self.local_window_chrome(cx);
        let top_pad = if local_chrome {
            crate::ui::app::TITLE_BAR_HEIGHT + crate::ui::pane_header::INSET
        } else {
            crate::ui::pane_header::INSET
        };
        // Everywhere but local chrome the title bar is a sibling above the
        // workspace, so the strip's real height is the viewport less both.
        // Budgeting off the viewport alone over-reserves by a couple of rows,
        // and the rows it over-reserves are laid out past the bottom and
        // clipped — which, since the stream keeps its newest row last, is
        // exactly the news the reader wanted.
        let chrome_h = if local_chrome {
            0.
        } else {
            crate::ui::app::TITLE_BAR_HEIGHT
        };

        let runs = &snapshot.runs;
        // Newest activity is what a reader wants when nothing is running;
        // while something runs, follow the running one.
        let focus = runs
            .iter()
            .position(|r| r.status.running())
            .unwrap_or(runs.len().saturating_sub(1));

        let mut rows: Vec<AnyElement> = Vec::new();

        // ── header ────────────────────────────────────────────────────────
        let running = runs.iter().filter(|r| r.status.running()).count();
        let failed = runs
            .iter()
            .filter(|r| matches!(r.status, Status::Error | Status::Interrupted))
            .count();
        let mut count = format!("{running}");
        if failed > 0 {
            count.push_str(&format!(" ✗{failed}"));
        }
        if runs.len() > running {
            count.push_str(&format!("/{}", runs.len()));
        }
        rows.push(
            h_flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(size)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("SUBAGENTS"),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(FONT_EM * rem * 0.88))
                        .font_family(mono.clone())
                        .text_color(if running > 0 { working() } else { dim })
                        .child(SharedString::from(count)),
                )
                .into_any_element(),
        );

        // ── one row per run, plus its current action ──────────────────────
        //
        // Above [`DENSE_RUNS`] the list stops being a list and starts being a
        // wall: sixteen rows of two lines each leave no room for the stream
        // the reader came for. Finished runs fold into a count — they are the
        // ones with nothing new to say — and the rest drop to one line each.
        let dense = runs.len() > DENSE_RUNS;
        let mut folded = 0usize;
        for (ix, run) in runs.iter().enumerate() {
            let selected = ix == focus;
            if dense && run.status == Status::Completed && !selected {
                folded += 1;
                continue;
            }
            let (gl, color) = glyph(run);
            let interrupted = run.status.running() && stale_cut.is_some();
            let color = if interrupted { warn() } else { color };
            let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
            rows.push(
                h_flex()
                    .items_center()
                    .gap(px(5.))
                    .when(selected, |d| d.bg(muted.opacity(0.08)).rounded(px(4.)))
                    .px(px(3.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(9.))
                            .text_size(size)
                            .text_color(color)
                            .child(gl),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(size)
                            .text_color(dim)
                            .child(SharedString::from(clip(&run.name, 10))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(size)
                            .text_color(if selected { fg } else { muted })
                            .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(SharedString::from(run.title.clone())),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(FONT_EM * rem * 0.88))
                            .font_family(mono.clone())
                            .text_color(dim)
                            .child(elapsed),
                    )
                    .into_any_element(),
            );
            // In a dense list only the run being watched — and any run still
            // doing something — spends a second line on what it is doing.
            if !dense || selected || !matches!(run.status, Status::Completed) {
                rows.push(
                    div()
                        .pl(px(17.))
                        .truncate()
                        .text_size(px(FONT_EM * rem * 0.9))
                        .text_color(if interrupted { warn() } else { dim })
                        .child(SharedString::from(current_action(run)))
                        .into_any_element(),
                );
            }
        }
        if folded > 0 {
            rows.push(
                div()
                    .pl(px(17.))
                    .text_size(px(FONT_EM * rem * 0.9))
                    .text_color(dim)
                    .child(SharedString::from(format!(
                        "✓ {}",
                        t_fmt(L10nKey::SubagentDoneCount, &[("n", &folded.to_string())])
                    )))
                    .into_any_element(),
            );
        }

        // ── divider ───────────────────────────────────────────────────────
        rows.push(
            div()
                .my(px(6.))
                .h(px(1.))
                .w_full()
                .bg(muted.opacity(0.18))
                .into_any_element(),
        );

        // ── the focused run's tail ────────────────────────────────────────
        let Some(run) = runs.get(focus) else {
            return None;
        };
        if run.truncated {
            rows.push(
                div()
                    .text_size(px(FONT_EM * rem * 0.88))
                    .text_color(dim)
                    .child(t(L10nKey::SubagentTruncated))
                    .into_any_element(),
            );
        }
        let events: Vec<_> = run
            .events
            .iter()
            .rev()
            .take(MAX_EVENTS)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if events.is_empty() {
            rows.push(
                div()
                    .text_size(size)
                    .text_color(dim)
                    .child(t(L10nKey::SubagentViewEmpty))
                    .into_any_element(),
            );
        }
        // Everything above belongs to the strip's frame — header, list,
        // divider, the truncation notice, the empty hint. Only what follows is
        // the stream, and only the stream may be thinned from the top; putting
        // the notice inside the budgeted tail would let the first trim delete
        // the one row that says the history was cut.
        let head_rows = rows.len();
        for ev in events {
            let (lead, lead_color, body, body_color) = match ev.kind {
                EventKind::Thinking => ("·", dim, clip(&ev.text, 200), muted.opacity(0.85)),
                EventKind::Tool => {
                    let (gl, color) = match ev.status {
                        Some(Status::Running) | None => ("⠿", working()),
                        Some(Status::Error) => ("✗", danger),
                        Some(Status::Completed) => ("✓", done_color()),
                        Some(_) => ("○", warn()),
                    };
                    // The tool's name is the useful part; its arguments are
                    // JSON and get clipped hard.
                    let name = ev.name.as_deref().unwrap_or("Tool");
                    let args = clip(&ev.text, 30);
                    let line = if args.is_empty() || args == "{}" {
                        name.to_string()
                    } else {
                        format!("{name} {args}")
                    };
                    (gl, color, line, muted)
                }
                EventKind::Text | EventKind::Result => ("", dim, clip(&ev.text, 200), fg),
            };
            rows.push(
                h_flex()
                    .items_start()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(9.))
                            .text_size(size)
                            .font_family(mono.clone())
                            .text_color(lead_color)
                            .child(lead),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(size)
                            .text_color(body_color)
                            .child(SharedString::from(body)),
                    )
                    .into_any_element(),
            );
        }

        // Budget the rows we can actually show: the tail is what matters, so
        // drop from the top rather than letting the bottom run off-screen.
        // `head_rows` counts the header, the run list and the divider; every
        // row after it belongs to the stream.
        let height = (window.viewport_size().height.as_f32() - top_pad - chrome_h).max(0.);
        let room = (((height / line_h) as usize).saturating_sub(head_rows + 1)).max(1);
        let mut shown: Vec<AnyElement> = rows.drain(..head_rows.min(rows.len())).collect();
        if rows.len() > room {
            rows.drain(..rows.len() - room);
        }
        shown.extend(rows);

        // Content keeps its settled width; the wrapper clips it from the left,
        // so the strip leaves toward the document beside it without every row
        // re-wrapping on the way.
        let inner = v_flex()
            .relative()
            .flex_none()
            .w(px(full_w))
            .h_full()
            .overflow_hidden()
            .pt(px(top_pad))
            .px(px(PAD_X))
            .children(shown);
        let strip = div()
            .id("subagent-side")
            .occlude()
            .relative()
            .flex()
            .flex_row()
            .justify_end()
            .flex_shrink_0()
            .w(px(w))
            .h_full()
            .when(w < full_w - 0.5, |d| d.overflow_hidden())
            .bg(surface)
            .border_l(px(1.))
            .border_color(muted.opacity(0.16))
            .text_color(fg)
            .child(inner);
        let Some(motion) = self
            .subagent_side_motion
            .filter(|_| self.aside_motion_enabled())
        else {
            return Some(strip.into_any_element());
        };
        // The render is already ticking every frame of the spring, so the
        // surface reads the same `visible` as its width instead of running a
        // second animation clock beside it. The mirror of the left rail's
        // move: the strip fades against its own edge instead of popping out.
        let visible = motion.visible();
        Some(
            strip
                .opacity(visible)
                .left(px(6. * (1. - visible)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 36 columns of the interface font, and the widths either side of the
    /// point where the terminal's floor stops the strip being drawn at all.
    /// `workspace` is what the terminal column has left once the sidebar, the
    /// right panel and a docked document have taken theirs — which is why a
    /// window that looks wide can still seat no strip.
    #[test]
    fn width_is_thirty_six_columns_or_nothing() {
        let rem = 16.;
        let w = side_width_px(rem, 1600.);
        // 36 × 0.6875 × 0.6 × 16 = 237.6, plus 20 of padding.
        assert!(
            (w - (SIDE_COLS * FONT_EM * CHAR_RATIO * rem + PAD_X * 2.)).abs() < 0.01,
            "36 columns at the default UI size: {w}"
        );
        assert!(w > MIN_PX);

        // At a small UI font the floor takes over, so the strip stays legible
        // rather than shrinking with it.
        assert_eq!(side_width_px(11., 1600.), MIN_PX);

        // A window that cannot seat the strip beside a readable terminal gets
        // no strip at all, rather than a squeezed one.
        let floor = w + crate::ui::app::TERMINAL_MIN_W;
        assert_eq!(side_width_px(rem, floor - 1.), 0.);
        assert!(side_width_px(rem, floor) > 0.);

        // Garbage in, no strip out — never NaN into the layout engine.
        assert_eq!(side_width_px(f32::NAN, 1600.), 0.);
        assert_eq!(side_width_px(0., 1600.), 0.);
        assert_eq!(side_width_px(rem, f32::NAN), 0.);

        // A 1000px window with the default sidebar and right panel leaves
        // about 480 for the workspace. That is a window wide enough to look
        // like it has room, and still not wide enough to seat the strip
        // without pushing the grid under its floor.
        assert_eq!(side_width_px(rem, 1000. - 260. - 260.), 0.);
        // With only the sidebar it seats both.
        assert!(side_width_px(rem, 1000. - 260.) > 0.);
    }

    /// A tool's arguments are JSON and can be kilobytes; a row is one line.
    #[test]
    fn tool_summaries_are_one_clipped_line() {
        assert_eq!(clip("{\n  \"path\": \"a.rs\"\n}", 30), "{");
        assert_eq!(clip("{\"path\":\"a.rs\"}", 30), "{\"path\":\"a.rs\"}");
        let long = "x".repeat(80);
        let clipped = clip(&long, 20);
        assert_eq!(clipped.chars().count(), 21, "20 chars plus the ellipsis");
        assert!(clipped.ends_with('…'));
    }

    /// The row under a run's title says what it is doing, not what it is.
    #[test]
    fn a_runs_second_row_names_its_current_tool() {
        use crate::core::subagents::{Event, EventKind, Mode, Run, Status};
        let run = |status: Status, events: Vec<Event>, mode: Mode| Run {
            id: "r".into(),
            name: "Explore".into(),
            title: "task".into(),
            status,
            started_at: 1,
            completed_at: None,
            mode,
            truncated: false,
            events,
        };
        let tool = |name: &str, text: &str| Event {
            id: "e".into(),
            kind: EventKind::Tool,
            text: text.into(),
            name: Some(name.into()),
            status: Some(Status::Running),
        };

        assert_eq!(
            current_action(&run(
                Status::Running,
                vec![tool("Grep", "{\"q\":\"x\"}")],
                Mode::Live
            )),
            "Grep {\"q\":\"x\"}"
        );
        assert_eq!(
            current_action(&run(Status::Running, vec![], Mode::Waiting)),
            t(L10nKey::SubagentWaiting)
        );
        assert_eq!(
            current_action(&run(Status::Completed, vec![], Mode::Live)),
            t(L10nKey::SubagentDone)
        );
        assert_eq!(
            current_action(&run(Status::Error, vec![], Mode::Live)),
            t(L10nKey::SubagentFailed)
        );
    }

    #[gpui::test]
    fn the_strip_holds_its_width_while_it_fades_out(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::test_window::harness_with_pane;
        use crate::ui::sidebar_motion::STATE_MS;
        use std::time::Duration;

        let (app, mut vcx, _stream) = harness_with_pane(cx);
        let held = app.update_in(&mut vcx, |app, window, cx| {
            app.aside_motion_for_test.set(true);
            app.subagent_side_last_px = 240.;
            app.start_subagent_side_motion(true, cx);
            app.subagent_side_px(window, cx)
        });
        assert_eq!(
            held, 240.,
            "the grid does not take the width back under the fading strip"
        );

        // Half-way through the exit the layout has already handed most of the
        // strip's columns back to the grid; only the surface is still fading.
        let mid = app.update_in(&mut vcx, |app, window, cx| {
            if let Some(motion) = app.subagent_side_motion.as_mut() {
                motion.backdate(Duration::from_millis(STATE_MS / 2));
            }
            app.subagent_side_drawn_px(window, cx)
        });
        assert!(
            (0.0..60.0).contains(&mid),
            "the strip should be nearly collapsed mid-exit, was {mid}"
        );

        vcx.executor()
            .advance_clock(Duration::from_millis(STATE_MS + 32));
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| {
            assert!(app.subagent_side_motion.is_none());
            assert_eq!(app.subagent_side_last_px, 0.);
        });
    }
}
