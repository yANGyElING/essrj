use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{Match, RegexSearch};
use gpui::{Context, Entity, Subscription, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, Size,
};

use super::view::TerminalView;
use crate::ui::i18n::{L10nKey, t};

const MAX_MATCHES: usize = 10_000;

/// How many readings of one token the candidate ladder may produce. Each one
/// costs a probe per root, so the cap is what keeps a separator-dense token
/// from turning a hover into a burst of filesystem calls.
const MAX_FILE_CANDIDATES: usize = 8;

/// How long a printing pane has to stay quiet before an open search bar
/// rescans it. Short enough that a command's output is re-counted by the time
/// the eye gets back to the bar, long enough that a flood costs one scan per
/// pause rather than one per frame.
pub(super) const SCAN_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(120);

/// How many debounce windows a pane that never stops printing may push the
/// rescan out before it gets one anyway.
///
/// A debounce alone waits for a pause, and a coding agent streaming a reply
/// does not give one for a minute at a time — the count would sit frozen for
/// the whole flood and the highlights would sit on text that has since been
/// rewritten under them. Rebasing keeps a highlight under text that *scrolled*;
/// only a scan catches up with text that changed in place.
pub(super) const SCAN_LAG_LIMIT: u32 = 4;

/// The search bar floats over the top of the grid rather than pushing it down,
/// so these two decide how many rows it hides. Keep them next to the `.top()`
/// and `.h()` that use them — a match parked under the bar is on screen and
/// still unreadable, which is the one thing "next match" must never do.
const BAR_TOP: f32 = 8.;
const BAR_HEIGHT: f32 = 34.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LinkTarget {
    Url(String),
    File {
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        /// Set when the path is a directory, which is a link to a *place* —
        /// the file tree shows it, the editor cannot.
        is_dir: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LinkMatch {
    pub start: usize,
    pub end: usize,
    pub target: LinkTarget,
}

type SearchContent = (u64, u64, u64, u64, u64);

fn snapshot_search_content(snapshot: &super::published::PublishedSnapshot) -> SearchContent {
    let mut rows = std::collections::hash_map::DefaultHasher::new();
    for line in 0..snapshot.screen_lines as i32 {
        if let Some(row) = snapshot.line(line) {
            (row.identity, row.revision).hash(&mut rows);
        }
    }
    (
        snapshot.screen_identity,
        snapshot.topology_revision,
        snapshot.scrolled,
        snapshot.history_revision,
        rows.finish(),
    )
}

pub(super) type SearchRevision = ((u64, u64), (u64, u64), Option<u64>);

pub(super) fn scan_match_valid(
    snapshot: &super::published::PublishedSnapshot,
    screen: u64,
    topology: u64,
    start: Point,
    end: Point,
    revision: SearchRevision,
) -> bool {
    snapshot.screen_identity == screen
        && snapshot.topology_revision == topology
        && revision
            .2
            .is_none_or(|stamp| snapshot.span_stamp(start.line.0, end.line.0) == Some(stamp))
        && snapshot
            .line(start.line.0)
            .is_some_and(|row| (row.identity, row.revision) == revision.0)
        && snapshot
            .line(end.line.0)
            .is_some_and(|row| (row.identity, row.revision) == revision.1)
}

fn validated_step(
    snapshot: &super::published::PublishedSnapshot,
    matches: &[Match],
    revisions: &[SearchRevision],
    scanned: (u64, u64, u64),
    current: Option<usize>,
    direction: Direction,
) -> (Option<(usize, Match)>, bool) {
    let len = matches.len();
    if len == 0 {
        return (None, false);
    }
    let drift = snapshot.scrolled.saturating_sub(scanned.2);
    let rebase = |point: Point| {
        let line = i64::from(point.line.0).checked_sub(i64::try_from(drift).ok()?)?;
        Some(Point::new(Line(i32::try_from(line).ok()?), point.column))
    };
    let cur = current.unwrap_or(0).min(len - 1);
    let mut invalid = false;
    for step in 1..=len {
        let next = match direction {
            Direction::Right => (cur + step) % len,
            Direction::Left => (cur + len - step) % len,
        };
        let m = &matches[next];
        if let (Some((start, end)), Some(&revision)) = (
            rebase(*m.start()).zip(rebase(*m.end())),
            revisions.get(next),
        ) {
            if scan_match_valid(snapshot, scanned.0, scanned.1, start, end, revision) {
                return (Some((next, start..=end)), invalid);
            }
        }
        invalid = true;
    }
    (None, invalid)
}

pub(super) struct SearchTask {
    _task: gpui::Task<()>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for SearchTask {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct SearchDataset {
    matches: Arc<Vec<Match>>,
    revisions: Arc<Vec<SearchRevision>>,
    scanned: (u64, u64, u64),
    source: Arc<super::published::PublishedSnapshot>,
}

struct SearchLocation {
    screen: u64,
    topology: u64,
    scrolled: u64,
    point: Point,
}

impl SearchLocation {
    fn point_at(&self, screen: u64, topology: u64, scrolled: u64) -> Option<Point> {
        if self.screen != screen || self.topology != topology {
            return None;
        }
        let line = i128::from(self.point.line.0) + i128::from(self.scrolled) - i128::from(scrolled);
        Some(Point::new(
            Line(i32::try_from(line).ok()?),
            self.point.column,
        ))
    }
}

pub(super) struct SearchNavigation {
    active: AtomicBool,
    data: arc_swap::ArcSwapOption<SearchDataset>,
    position: arc_swap::ArcSwapOption<SearchLocation>,
}

impl SearchNavigation {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(true),
            data: arc_swap::ArcSwapOption::empty(),
            position: arc_swap::ArcSwapOption::empty(),
        }
    }
}

pub struct SearchState {
    pub input: Entity<InputState>,
    pub matches: Arc<Vec<Match>>,
    pub(super) first_match: usize,
    pub current_index: Option<usize>,
    /// Scrollback depth the `matches` lines are counted against. Match points
    /// are grid-relative, so this is what turns one back into the absolute row
    /// it named — see [`TerminalView::refresh_matches_after_output`]. It is the
    /// depth at the last scan until output scrolls the grid, which moves the
    /// lines and this together (see
    /// [`TerminalView::rebase_matches_after_scroll`]) so the anchors hold.
    scanned_history: usize,
    pub(super) scanned_scrolled: u64,
    pub(super) scanned_screen: u64,
    pub(super) scanned_topology: u64,
    pub(super) row_revisions: Arc<Vec<SearchRevision>>,
    navigation: Arc<SearchNavigation>,
    last_content: Option<SearchContent>,
    _subs: Vec<Subscription>,
}

impl Drop for SearchState {
    fn drop(&mut self) {
        self.navigation.active.store(false, Ordering::Release);
    }
}

impl SearchState {
    pub fn current(&self) -> Option<&Match> {
        self.current_index
            .filter(|&i| i >= self.first_match)
            .and_then(|i| self.matches.get(i))
    }

    pub(super) fn current_in(
        &self,
        snapshot: &super::published::PublishedSnapshot,
    ) -> Option<Match> {
        let index = self.current_index.filter(|&i| i >= self.first_match)?;
        let m = self.matches.get(index)?;
        let drift = i32::try_from(snapshot.scrolled.checked_sub(self.scanned_scrolled)?).ok()?;
        let start = Point::new(Line(m.start().line.0.checked_sub(drift)?), m.start().column);
        let end = Point::new(Line(m.end().line.0.checked_sub(drift)?), m.end().column);
        scan_match_valid(
            snapshot,
            self.scanned_screen,
            self.scanned_topology,
            start,
            end,
            *self.row_revisions.get(index)?,
        )
        .then_some(start..=end)
    }
}

/// One read of the grid: every match in it, whether the pattern compiled, and
/// how deep the scrollback was at the time.
pub(super) struct Scan {
    matches: Vec<Match>,
    regex_error: bool,
    history: usize,
    scrolled: u64,
    screen: u64,
    topology: u64,
    revisions: Vec<SearchRevision>,
    navigate: bool,
    viewport_epoch: u64,
    content: Option<SearchContent>,
}

impl Scan {
    fn empty(regex_error: bool) -> Self {
        Self {
            matches: Vec::new(),
            regex_error,
            history: 0,
            scrolled: 0,
            screen: 0,
            topology: 0,
            revisions: Vec::new(),
            navigate: false,
            viewport_epoch: 0,
            content: None,
        }
    }
}

/// A match point's row counted from the top of scrollback, which survives the
/// grid scrolling under it — the same anchor a command mark or a placed image
/// uses, with the same caveat once the scrollback is full and the discard count
/// stops being observable.
fn anchor_row(history: usize, point: &Point) -> i64 {
    history as i64 + point.line.0 as i64
}

impl TerminalView {
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fresh = self.search.is_none();
        // When the query is seeded from the grid selection, that selection is
        // the thing being searched for — not a casualty of opening the bar.
        // `recompute_matches` clears it because its other callers are the user
        // *changing* the query (typing, toggles), where the old selection no
        // longer names anything; here the query IS the selection, so it is
        // put back after the scan (#584).
        if fresh {
            let seed = self.selected_search_seed();
            let seed = seed.unwrap_or_else(|| self.search_last_query.clone());
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t(L10nKey::SearchFind))
                    .default_value(seed)
            });
            let subs = vec![cx.subscribe_in(&input, window, Self::on_search_event)];
            self.search = Some(SearchState {
                input,
                matches: Arc::new(Vec::new()),
                current_index: None,
                scanned_history: 0,
                scanned_scrolled: 0,
                scanned_screen: 0,
                scanned_topology: 0,
                first_match: 0,
                row_revisions: Arc::new(Vec::new()),
                navigation: Arc::new(SearchNavigation::new()),
                last_content: None,
                _subs: subs,
            });
        }
        if let Some(input) = self.search.as_ref().map(|s| s.input.clone()) {
            input.update(cx, |state, cx| state.focus(window, cx));
            // The box keeps the last query on purpose — reopening on the word
            // you just looked for is most of what a find bar is for — so the
            // caret must not treat it as text to type around.
            crate::ui::prefill::select_all_when_drawn(&input, window, cx);
        }
        if fresh {
            self.queue_search_scan(false, cx);
            if self.pending_semantic_selection() {
                self.seed_search_after_selection(window, cx);
            }
        }
        cx.notify();
    }

    fn selected_search_seed(&self) -> Option<String> {
        if self.pending_semantic_selection() {
            return None;
        }
        let snapshot = self.terminal.published.snapshot();
        let selection = self.presentation_selection(&snapshot)?;
        if selection.start.line != selection.end.line {
            return None;
        }
        let text = super::view::snapshot_selection_text(&snapshot, selection)?;
        let trimmed = text.trim_matches(['\n', '\r']);
        if trimmed.is_empty() || trimmed.contains('\n') {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn seed_search_after_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let input = search.input.clone();
        let initial = input.read(cx).value().to_string();
        let query_epoch = self.search_query_epoch;
        let snapshot = self.terminal.published.snapshot();
        let generation = snapshot.generation;
        let Some(lease) = self.reserve_model_resource(initial.capacity()) else {
            cx.notify();
            return;
        };
        let reservation = lease.retain();
        let (tx, rx) = smol::channel::bounded(1);
        self.submit_model_reserved(
            super::view::ModelKind::Control,
            0,
            1,
            Box::new(move |term| {
                let seed = (|| {
                    let grid = term.grid();
                    if grid.identity() != snapshot.screen_identity
                        || grid.topology_epoch() != snapshot.topology_revision
                    {
                        return None;
                    }
                    let mut selection = term.selection.as_ref()?.to_range(term)?;
                    if selection.start.line != selection.end.line {
                        return None;
                    }
                    let drift =
                        i32::try_from(grid.history_scroll_count().checked_sub(snapshot.scrolled)?)
                            .ok()?;
                    for point in [&mut selection.start, &mut selection.end] {
                        let live = (grid[point.line].identity(), grid[point.line].revision());
                        point.line.0 = point.line.0.checked_add(drift)?;
                        let row = snapshot.line(point.line.0)?;
                        if (row.identity, row.revision) != live {
                            return None;
                        }
                    }
                    let text = super::view::snapshot_selection_text(&snapshot, selection)?;
                    let text = text.trim_matches(['\r', '\n']);
                    (!text.is_empty() && !text.contains('\n')).then(|| text.to_string())
                })();
                let _ = tx.try_send((seed, lease));
                super::view::ModelReply::None
            }),
            Some(reservation),
        );
        self.retry_frame(cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok((Some(seed), _lease)) = rx.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |view, window, cx| {
                if view.terminal.published.snapshot().generation != generation
                    || view.search_query_epoch != query_epoch
                    || view.search.as_ref().is_none_or(|search| {
                        search.input != input || search.input.read(cx).value().as_ref() != initial
                    })
                {
                    return;
                }
                // A fresh input preserves the opening discipline: seeding is
                // not a user Change event, so it cannot consume the selection.
                let seeded = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(t(L10nKey::SearchFind))
                        .default_value(seed)
                });
                let subscription = cx.subscribe_in(&seeded, window, Self::on_search_event);
                let search = view.search.as_mut().unwrap();
                search.input = seeded.clone();
                search._subs = vec![subscription];
                seeded.update(cx, |state, cx| state.focus(window, cx));
                crate::ui::prefill::select_all_when_drawn(&seeded, window, cx);
                view.queue_search_scan(false, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_search_scan();
        self.search_query_epoch = self.search_query_epoch.wrapping_add(1);
        if let Some(s) = self.search.as_ref() {
            self.search_last_query = s.input.read(cx).value().to_string();
        }
        self.search = None;
        self.search_focused = false;
        self.search_regex_error = false;
        // The grid selection stays: it is the user's, not the bar's. The same
        // discipline `refresh_matches_after_output` states — the search bar
        // opening and closing around a selection must not erase it (#584).
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_search_event(
        &mut self,
        _input: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.recompute_matches(cx),
            InputEvent::PressEnter { shift, .. } => {
                let dir = if *shift {
                    Direction::Left
                } else {
                    Direction::Right
                };
                self.step_match(dir, cx);
            }
            InputEvent::Focus => {
                self.search_focused = true;
                cx.notify();
            }
            InputEvent::Blur => {
                self.search_focused = false;
                cx.notify();
            }
        }
    }

    /// Every match of the current query in the whole grid, and whether the
    /// pattern failed to compile.
    ///
    /// A match point is a line *of the grid it was read from*, and output
    /// scrolling the grid makes every one of them name a different line —
    /// which is what [`TerminalView::rebase_matches_after_scroll`] undoes
    /// between scans. Nothing here caches, and both callers re-read the grid.
    #[cfg(test)]
    fn scan_matches<T>(term: &Term<T>, pattern: &str, query_empty: bool, navigate: bool) -> Scan {
        Self::scan_matches_cancellable(
            term,
            pattern,
            query_empty,
            navigate,
            &AtomicBool::new(false),
        )
    }

    #[cfg(test)]
    fn scan_matches_cancellable<T>(
        term: &Term<T>,
        pattern: &str,
        query_empty: bool,
        navigate: bool,
        cancelled: &AtomicBool,
    ) -> Scan {
        Self::scan_matches_observed(term, pattern, query_empty, navigate, cancelled, &mut || {})
    }

    fn scan_matches_observed<T>(
        term: &Term<T>,
        pattern: &str,
        query_empty: bool,
        navigate: bool,
        cancelled: &AtomicBool,
        on_match: &mut impl FnMut(),
    ) -> Scan {
        let mut matches: Vec<Match> = Vec::new();
        if query_empty {
            let mut scan = Scan::empty(false);
            scan.navigate = navigate;
            return scan;
        }
        let Ok(mut regex) = RegexSearch::new(pattern) else {
            let mut scan = Scan::empty(true);
            scan.navigate = navigate;
            return scan;
        };
        let grid = term.grid();
        let history = grid.history_size();
        let mut origin = Point::new(grid.topmost_line(), Column(0));

        while matches.len() < MAX_MATCHES && !cancelled.load(Ordering::Relaxed) {
            let Some(m) = term.search_next(&mut regex, origin, Direction::Right, Side::Left, None)
            else {
                break;
            };
            if matches.last().is_some_and(|last| m.start() <= last.start()) {
                break;
            }
            origin = m.end().add(grid, Boundary::None, 1);
            let wrapped = origin <= *m.end();
            matches.push(m);
            on_match();
            if wrapped {
                break;
            }
        }
        let mut rows = std::collections::hash_map::DefaultHasher::new();
        for line in 0..grid.screen_lines() as i32 {
            let row = &grid[Line(line)];
            (row.identity(), row.revision()).hash(&mut rows);
        }
        let content = (
            grid.identity(),
            grid.topology_epoch(),
            grid.history_scroll_count(),
            grid.dirty_history_revision(),
            rows.finish(),
        );
        let revisions = matches
            .iter()
            .map(|m| {
                let start = &grid[m.start().line];
                let end = &grid[m.end().line];
                (
                    (start.identity(), start.revision()),
                    (end.identity(), end.revision()),
                    None,
                )
            })
            .collect();
        Scan {
            matches,
            regex_error: false,
            history,
            scrolled: grid.history_scroll_count(),
            screen: grid.identity(),
            topology: grid.topology_epoch(),
            revisions,
            navigate,
            viewport_epoch: 0,
            content: Some(content),
        }
    }

    /// The match a fresh query starts on: the last one at or above the bottom
    /// of what is on screen, so Enter walks forward from where the eye is.
    fn match_nearest_the_viewport(
        &self,
        matches: &[Match],
        scanned_scrolled: u64,
    ) -> Option<usize> {
        if matches.is_empty() {
            return None;
        }
        let snapshot = self.terminal.published.snapshot();
        let display_offset = self.projected_offset(&snapshot) as i32;
        let drift = i32::try_from(snapshot.scrolled.checked_sub(scanned_scrolled)?).ok()?;
        let bottom = Point::new(
            Line((snapshot.screen_lines as i32 - 1 - display_offset).checked_add(drift)?),
            Column(snapshot.columns.saturating_sub(1)),
        );
        Some(
            matches
                .partition_point(|m| *m.start() <= bottom)
                .saturating_sub(1),
        )
    }

    /// Note that output changed the grid an open search bar is describing.
    ///
    /// Two things happen here, because output breaks a scan in two ways.
    ///
    /// The cheap one runs every wakeup: text that scrolled took the highlights
    /// off their rows, and [`Self::rebase_matches_after_scroll`] puts them back
    /// without reading the grid.
    ///
    /// The rescan behind it is debounced rather than run per wakeup: it reads
    /// the whole grid, which is up to `MAX_SCROLLBACK` lines, and a pane
    /// mid-flood is repainting far faster than anyone can read a match count
    /// off it. One task waits for the printing to pause and then rescans once;
    /// further output while it waits pushes the deadline out, up to
    /// [`SCAN_LAG_LIMIT`] windows — a pane that never pauses still gets scanned.
    pub(super) fn note_output_under_search(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.terminal.published.snapshot();
        let content = snapshot_search_content(&snapshot);
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.last_content == Some(content) {
            return;
        }
        search.last_content = Some(content);
        self.rebase_matches_after_scroll(cx);
        self.search_scan_epoch = self.search_scan_epoch.wrapping_add(1);
        if self.search_scan_armed {
            return;
        }
        self.search_scan_armed = true;
        cx.spawn(async move |this, cx| {
            let mut waited = 0;
            loop {
                let Ok(epoch) = this.update(cx, |view, _| view.search_scan_epoch) else {
                    break;
                };
                cx.background_executor().timer(SCAN_DEBOUNCE).await;
                waited += 1;
                let settled = this.update(cx, |view, cx| {
                    if view.search_scan_epoch != epoch && waited < SCAN_LAG_LIMIT {
                        return false;
                    }
                    view.search_scan_armed = false;
                    view.refresh_matches_after_output(cx);
                    true
                });
                match settled {
                    Ok(true) | Err(_) => break,
                    Ok(false) => continue,
                }
            }
        })
        .detach();
    }

    /// Keep coordinates in their scan epoch. Output only advances an excluded
    /// prefix using binary search; no match vector is shifted or rewritten.
    fn rebase_matches_after_scroll(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.terminal.published.snapshot();
        let Some(s) = self.search.as_mut() else {
            return;
        };
        if s.scanned_screen != snapshot.screen_identity
            || s.scanned_topology != snapshot.topology_revision
            || snapshot.scrolled < s.scanned_scrolled
        {
            s.first_match = s.matches.len();
            s.current_index = None;
            self.refresh_matches_after_output(cx);
            return;
        }
        let drift = snapshot.scrolled - s.scanned_scrolled;
        let topmost = -(snapshot.history_size as i64);
        s.first_match = s.matches.partition_point(|m| {
            i128::from(m.start().line.0) - i128::from(drift) < i128::from(topmost)
        });
        s.current_index = s.current_index.filter(|&i| i >= s.first_match);
        s.scanned_history = snapshot.history_size;
    }

    /// Re-run the query against the grid as it now stands, keeping the count
    /// and the highlights honest while the pane is still printing.
    ///
    /// This is the same scan as `recompute_matches`, minus the two things that
    /// only a *user* action has the right to do: it does not drop the
    /// selection, and it does not scroll. Output arriving under an open search
    /// bar must not yank the viewport or erase what the user was selecting.
    pub(super) fn refresh_matches_after_output(&mut self, cx: &mut Context<Self>) {
        self.queue_search_scan(false, cx);
    }

    pub(super) fn recompute_matches(&mut self, cx: &mut Context<Self>) {
        if self.search.is_none() {
            return;
        }
        self.search_query_epoch = self.search_query_epoch.wrapping_add(1);
        if let Some(search) = self.search.as_ref() {
            search.navigation.active.store(false, Ordering::Release);
        }
        self.clear_grid_selection();
        self.queue_search_scan(true, cx);
    }

    pub(super) fn cancel_search_scan(&mut self) {
        if let Some(cancelled) = self.search_cancel.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        self.search_active.take();
    }

    fn scan_snapshot(
        snapshot: &super::published::PublishedSnapshot,
        pattern: &str,
        query_empty: bool,
        navigate: bool,
        cancelled: &AtomicBool,
    ) -> Option<Scan> {
        Self::scan_snapshot_observed(
            snapshot,
            pattern,
            query_empty,
            navigate,
            cancelled,
            &mut || {},
        )
    }

    fn scan_snapshot_observed(
        snapshot: &super::published::PublishedSnapshot,
        pattern: &str,
        query_empty: bool,
        navigate: bool,
        cancelled: &AtomicBool,
        on_match: &mut impl FnMut(),
    ) -> Option<Scan> {
        let mut rows = Vec::with_capacity(snapshot.history_size + snapshot.screen_lines);
        for line in -(snapshot.history_size as i32)..snapshot.screen_lines as i32 {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let cells = snapshot.line(line)?.cells.clone();
            // A snapshot can mix converged and not-yet-converged widths
            // (the two-phase reflow's convergence window). The shadow grid
            // requires uniform width; short rows pad with default blanks,
            // which is exactly what their unconverged tail is.
            if cells.len() == snapshot.columns {
                rows.push(cells);
            } else {
                let mut padded = (*cells).clone();
                padded.resize(snapshot.columns, alacritty_terminal::term::cell::Cell::default());
                rows.push(std::sync::Arc::new(padded));
            }
        }
        let term = Term::from_search_rows(
            snapshot.columns,
            snapshot.screen_lines,
            rows,
            snapshot.mode,
            alacritty_terminal::event::VoidListener,
        );
        let mut scan =
            Self::scan_matches_observed(&term, pattern, query_empty, navigate, cancelled, on_match);
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        // Adapter identities are fresh. Only source publication stamps can validate results.
        scan.revisions = scan
            .matches
            .iter()
            .map(|m| {
                let start = snapshot.line(m.start().line.0).unwrap();
                let end = snapshot.line(m.end().line.0).unwrap();
                (
                    (start.identity, start.revision),
                    (end.identity, end.revision),
                    snapshot.span_stamp(m.start().line.0, m.end().line.0),
                )
            })
            .collect();
        scan.history = snapshot.history_size;
        scan.scrolled = snapshot.scrolled;
        scan.screen = snapshot.screen_identity;
        scan.topology = snapshot.topology_revision;
        scan.content = Some(snapshot_search_content(snapshot));
        Some(scan)
    }

    fn queue_search_scan(&mut self, navigate: bool, cx: &mut Context<Self>) {
        let Some(query) = self
            .search
            .as_ref()
            .map(|s| s.input.read(cx).value().to_string())
        else {
            return;
        };
        self.search_job_epoch = self.search_job_epoch.wrapping_add(1);
        let epoch = self.search_job_epoch;
        let pattern = self.effective_search_pattern(&query);
        let viewport_epoch = self.viewport_epoch();
        self.cancel_search_scan();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.search_cancel = Some(cancelled.clone());
        let published = self.terminal.published.clone();
        let snapshot = published.snapshot();
        let generation = snapshot.generation;
        if !snapshot.ready {
            published.request_refresh();
        }
        let task_cancelled = cancelled.clone();
        let worker = self.search_worker.clone();
        let task = cx.spawn(async move |this, cx| {
            let mut snapshot = snapshot;
            while !snapshot.ready {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1))
                    .await;
                if cancelled.load(Ordering::Relaxed) || published.is_retired() {
                    return;
                }
                snapshot = published.snapshot();
                if snapshot.generation != generation {
                    return;
                }
            }
            let scan = cx
                .background_executor()
                .spawn(async move {
                    // Only one synchronous regex traversal per pane may run. Replaced
                    // waiters observe cancellation before acquiring their row handles.
                    loop {
                        if cancelled.load(Ordering::Relaxed) {
                            return None;
                        }
                        let completed = {
                            match worker.try_lock() {
                                Ok(_guard) => Some(Self::scan_snapshot(
                                    &snapshot,
                                    &pattern,
                                    query.is_empty(),
                                    navigate,
                                    &cancelled,
                                )),
                                Err(std::sync::TryLockError::WouldBlock) => None,
                                Err(std::sync::TryLockError::Poisoned(_)) => return None,
                            }
                        };
                        if let Some(scan) = completed {
                            let mut scan = scan?;
                            scan.viewport_epoch = viewport_epoch;
                            return Some(scan);
                        }
                        smol::Timer::after(std::time::Duration::from_millis(1)).await;
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if epoch != view.search_job_epoch {
                    return;
                }
                view.search_active.take();
                view.search_cancel.take();
                if let Some(scan) = scan {
                    view.land_search_scan(epoch, scan, cx);
                }
            });
        });
        self.search_active = Some(SearchTask {
            _task: task,
            cancelled: task_cancelled,
        });
    }

    pub(super) fn land_search_scan(&mut self, epoch: u64, scan: Scan, cx: &mut Context<Self>) {
        if epoch != self.search_job_epoch || self.search.is_none() {
            return;
        }
        self.cancel_search_scan();
        let cancelled = Arc::new(AtomicBool::new(false));
        let task_cancelled = cancelled.clone();
        self.search_cancel = Some(cancelled.clone());
        let snapshot = self.terminal.published.snapshot();
        let task = cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { Self::prepare_search_scan(scan, &snapshot, &cancelled) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if epoch != view.search_job_epoch {
                    return;
                }
                view.search_active.take();
                view.search_cancel.take();
                if let Some(scan) = prepared {
                    view.commit_search_scan(epoch, scan, cx);
                }
            });
        });
        self.search_active = Some(SearchTask {
            _task: task,
            cancelled: task_cancelled,
        });
    }

    fn prepare_search_scan(
        mut scan: Scan,
        snapshot: &super::published::PublishedSnapshot,
        cancelled: &AtomicBool,
    ) -> Option<Scan> {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        if scan.screen != snapshot.screen_identity || scan.topology != snapshot.topology_revision {
            return Some(scan);
        }
        let drift = i32::try_from(snapshot.scrolled.checked_sub(scan.scrolled)?).ok()?;
        let mut matches = Vec::with_capacity(scan.matches.len());
        let mut revisions = Vec::with_capacity(scan.revisions.len());
        for (m, revision) in scan.matches.into_iter().zip(scan.revisions) {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let (Some(start), Some(end)) = (
                m.start().line.0.checked_sub(drift),
                m.end().line.0.checked_sub(drift),
            ) else {
                continue;
            };
            let start = Point::new(Line(start), m.start().column);
            let end = Point::new(Line(end), m.end().column);
            if scan_match_valid(snapshot, scan.screen, scan.topology, start, end, revision) {
                matches.push(start..=end);
                revisions.push(revision);
            }
        }
        scan.matches = matches;
        scan.revisions = revisions;
        scan.scrolled = snapshot.scrolled;
        scan.history = snapshot.history_size;
        Some(scan)
    }

    fn commit_search_scan(&mut self, epoch: u64, scan: Scan, cx: &mut Context<Self>) {
        if epoch != self.search_job_epoch || self.search.is_none() {
            return;
        }
        let snapshot = self.terminal.published.snapshot();
        if scan.content.is_some()
            && (scan.screen != snapshot.screen_identity
                || scan.topology != snapshot.topology_revision)
        {
            self.queue_search_scan(
                scan.navigate && scan.viewport_epoch == self.viewport_epoch(),
                cx,
            );
            return;
        }
        let changed_since_scan = scan
            .content
            .is_some_and(|content| content != snapshot_search_content(&snapshot));
        let previous_position = self.search.as_ref().and_then(|s| {
            s.navigation
                .active
                .load(Ordering::Acquire)
                .then(|| s.navigation.position.load_full())
                .flatten()
        });
        let previous = previous_position
            .as_ref()
            .and_then(|position| position.point_at(scan.screen, scan.topology, scan.scrolled));
        let previous_index =
            previous.and_then(|p| scan.matches.binary_search_by_key(&p, |m| *m.start()).ok());
        let current_index = (!scan.navigate)
            .then_some(previous_index)
            .flatten()
            .or_else(|| self.match_nearest_the_viewport(&scan.matches, scan.scrolled));
        if let Some(s) = self.search.as_mut() {
            s.matches = Arc::new(scan.matches);
            s.first_match = 0;
            s.current_index = current_index;
            if !s.navigation.active.load(Ordering::Acquire) {
                s.navigation = Arc::new(SearchNavigation::new());
            }
            s.scanned_history = scan.history;
            s.scanned_scrolled = scan.scrolled;
            s.scanned_screen = snapshot.screen_identity;
            s.scanned_topology = snapshot.topology_revision;
            s.row_revisions = Arc::new(scan.revisions);
            s.navigation.data.store(Some(Arc::new(SearchDataset {
                matches: s.matches.clone(),
                revisions: s.row_revisions.clone(),
                scanned: (s.scanned_screen, s.scanned_topology, s.scanned_scrolled),
                source: snapshot.clone(),
            })));
            if previous_index.is_none() {
                if let Some(point) = s.current_in(&snapshot).map(|m| *m.start()) {
                    let _ = s.navigation.position.compare_and_swap(
                        &previous_position,
                        Some(Arc::new(SearchLocation {
                            screen: snapshot.screen_identity,
                            topology: snapshot.topology_revision,
                            scrolled: snapshot.scrolled,
                            point,
                        })),
                    );
                }
            }
        }
        self.search_regex_error = scan.regex_error;
        if scan.navigate && scan.viewport_epoch == self.viewport_epoch() {
            let target = self.search.as_ref().and_then(|s| s.current_in(&snapshot));
            let hidden = self.rows_behind_the_search_bar();
            let lifetime = self.search.as_ref().unwrap().navigation.clone();
            self.submit_model_owned(
                super::view::ModelKind::Control,
                0,
                2,
                Box::new(move |term| {
                    if lifetime.active.load(Ordering::Acquire) {
                        if let Some(target) = target {
                            navigate_match_while_current(term, &snapshot, &target, hidden, || {
                                lifetime.active.load(Ordering::Acquire)
                            });
                        }
                    }
                    super::view::ModelReply::None
                }),
            );
            self.retry_frame(cx);
        }
        if changed_since_scan {
            if let Some(search) = self.search.as_mut() {
                search.last_content = None;
            }
            self.note_output_under_search(cx);
        }
        cx.notify();
    }

    pub(super) fn step_match(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        if search.first_match == search.matches.len() {
            return;
        }
        let cursor = search.navigation.clone();
        let hidden = self.rows_behind_the_search_bar();
        self.submit_model_owned(
            super::view::ModelKind::Control,
            0,
            1,
            Box::new(move |term| {
                let (next, invalid) = navigate_ordered(term, &cursor, direction, hidden);
                super::view::ModelReply::SearchNavigation(cursor, next, invalid)
            }),
        );
        self.retry_frame(cx);
    }

    pub(super) fn land_search_navigation(
        &mut self,
        cursor: Arc<SearchNavigation>,
        _index: Option<usize>,
        invalid: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if !Arc::ptr_eq(&search.navigation, &cursor) || !cursor.active.load(Ordering::Acquire) {
            return;
        }
        search.current_index = cursor.position.load_full().and_then(|location| {
            let point = location.point_at(
                search.scanned_screen,
                search.scanned_topology,
                search.scanned_scrolled,
            )?;
            search
                .matches
                .binary_search_by_key(&point, |m| *m.start())
                .ok()
                .filter(|&i| i >= search.first_match)
        });
        if invalid {
            self.refresh_matches_after_output(cx);
        }
        cx.notify();
    }

    fn rows_behind_the_search_bar(&self) -> i32 {
        rows_under_the_bar(self.line_height.as_f32())
    }

    fn toggle_search_case(&mut self, cx: &mut Context<Self>) {
        if self.search.is_none() {
            return;
        }
        self.search_case_sensitive = !self.search_case_sensitive;
        self.recompute_matches(cx);
    }

    fn toggle_search_regex(&mut self, cx: &mut Context<Self>) {
        if self.search.is_none() {
            return;
        }
        self.search_regex = !self.search_regex;
        self.recompute_matches(cx);
    }

    fn effective_search_pattern(&self, query: &str) -> String {
        let base = if self.search_regex {
            query.to_string()
        } else {
            regex_escape(query)
        };
        if self.search_case_sensitive {
            format!("(?-i){base}")
        } else {
            base
        }
    }

    pub(super) fn render_search_bar(
        &self,
        state: &SearchState,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let popover = theme.popover;
        let danger = theme.red;

        let total = state.matches.len() - state.first_match;
        let has_query = !state.input.read(cx).value().is_empty();
        let has_matches = total != 0;
        let regex_error = self.search_regex_error;
        let case_on = self.search_case_sensitive;
        let regex_on = self.search_regex;

        let field = Input::new(&state.input)
            .appearance(false)
            .with_size(Size::Small);

        let count = has_query.then(|| {
            let current = if has_matches {
                state
                    .current_index
                    .and_then(|i| i.checked_sub(state.first_match))
                    .map(|i| i + 1)
                    .unwrap_or(0)
            } else {
                0
            };
            // The scan stops at MAX_MATCHES. Without the mark, a query that hit
            // the ceiling reads as if the scrollback held exactly that many.
            let more = match total >= MAX_MATCHES {
                true => "+",
                false => "",
            };
            div()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(format!("{current}/{total}{more}"))
        });

        let case_toggle = Button::new("search-case")
            .label("Aa")
            .ghost()
            .small()
            .selected(case_on)
            .tooltip(t(L10nKey::SearchMatchCase))
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_search_case(cx);
            }));
        let regex_toggle = Button::new("search-regex")
            .label(".*")
            .ghost()
            .small()
            .selected(regex_on)
            .tooltip(t(L10nKey::SearchUseRegex))
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_search_regex(cx);
            }));

        let divider = div().flex_none().w(px(1.)).h(px(16.)).bg(border);

        let prev = Button::new("search-prev")
            .icon(IconName::ChevronUp)
            .ghost()
            .small()
            .tooltip(t(L10nKey::AppMenuFindPrevious))
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.step_match(Direction::Left, cx);
            }));
        let next = Button::new("search-next")
            .icon(IconName::ChevronDown)
            .ghost()
            .small()
            .tooltip(t(L10nKey::AppMenuFindNext))
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.step_match(Direction::Right, cx);
            }));
        let close = Button::new("search-close")
            .icon(IconName::Close)
            .ghost()
            .small()
            .tooltip(t(L10nKey::Close))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_search(window, cx);
            }));

        div()
            .absolute()
            .top(px(BAR_TOP))
            .right_4()
            .occlude()
            .flex()
            .items_center()
            .gap_1p5()
            .w(px(400.))
            .h(px(BAR_HEIGHT))
            .pl_3()
            .pr_1()
            .rounded_lg()
            .border_1()
            // Focus is shown by the caret, not by the frame: an accent border
            // over the bar's drop shadow read as a glow.
            .border_color(if regex_error { danger } else { border })
            .bg(popover)
            .shadow_md()
            .child(div().flex_1().min_w_0().child(field))
            .children(count)
            .child(case_toggle)
            .child(regex_toggle)
            .child(divider)
            .child(prev)
            .child(next)
            .child(close)
    }
}

/// How many grid rows the floating bar covers, at this line height.
fn rows_under_the_bar(line_height: f32) -> i32 {
    if line_height <= 0. {
        return 0;
    }
    ((BAR_TOP + BAR_HEIGHT) / line_height).ceil() as i32
}

#[derive(Debug, PartialEq, Eq)]
enum Reveal {
    /// Already clear of the bar and inside the viewport.
    Stay,
    /// Below the viewport — alacritty's own minimal scroll lands it on the
    /// last row, which nothing covers.
    ToPoint,
    /// Above the readable area. `scroll_to_point` would park it on row 0, the
    /// row most likely to be behind the bar, so walk back this many lines and
    /// land it just clear instead.
    Back(i32),
}

fn reveal(line: i32, display_offset: i32, screen_lines: i32, hidden: i32) -> Reveal {
    let top = -display_offset + hidden;
    let bottom = screen_lines - 1 - display_offset;
    if line > bottom {
        Reveal::ToPoint
    } else if line < top {
        Reveal::Back(top - line)
    } else {
        Reveal::Stay
    }
}

fn navigate_ordered<T: EventListener>(
    term: &mut Term<T>,
    cursor: &SearchNavigation,
    direction: Direction,
    hidden: i32,
) -> (Option<usize>, bool) {
    if !cursor.active.load(Ordering::Acquire) {
        return (None, false);
    }
    let Some(data) = cursor.data.load_full() else {
        return (None, false);
    };
    let source = &*data.source;
    let matches = &*data.matches;
    let revisions = &*data.revisions;
    let scanned = data.scanned;
    let len = matches.len();
    if len == 0 {
        return (None, false);
    }
    let current = cursor
        .position
        .load_full()
        .and_then(|position| position.point_at(scanned.0, scanned.1, scanned.2))
        .map(|point| {
            matches
                .partition_point(|m| *m.start() <= point)
                .saturating_sub(1)
        })
        .unwrap_or(0)
        .min(len - 1);
    let Some(drift) = source
        .scrolled
        .checked_sub(scanned.2)
        .and_then(|n| i32::try_from(n).ok())
    else {
        return (None, true);
    };
    let mut invalid = false;
    for step in 1..=len {
        if !cursor.active.load(Ordering::Acquire) {
            return (None, false);
        }
        let next = match direction {
            Direction::Right => (current + step) % len,
            Direction::Left => (current + len - step) % len,
        };
        let m = &matches[next];
        if let (Some(start), Some(end), Some(&revision)) = (
            m.start().line.0.checked_sub(drift),
            m.end().line.0.checked_sub(drift),
            revisions.get(next),
        ) {
            let start = Point::new(Line(start), m.start().column);
            let end = Point::new(Line(end), m.end().column);
            if scan_match_valid(source, scanned.0, scanned.1, start, end, revision)
                && navigate_match_while_current(term, source, &(start..=end), hidden, || {
                    cursor.active.load(Ordering::Acquire)
                })
            {
                cursor.position.store(Some(Arc::new(SearchLocation {
                    screen: source.screen_identity,
                    topology: source.topology_revision,
                    scrolled: source.scrolled,
                    point: start,
                })));
                return (Some(next), invalid);
            }
        }
        invalid = true;
    }
    cursor.position.store(None);
    (None, invalid)
}

fn navigate_match_if_current<T: EventListener>(
    term: &mut Term<T>,
    source: &super::published::PublishedSnapshot,
    target: &Match,
    hidden: i32,
) -> bool {
    navigate_match_while_current(term, source, target, hidden, || true)
}

fn navigate_match_while_current<T: EventListener>(
    term: &mut Term<T>,
    source: &super::published::PublishedSnapshot,
    target: &Match,
    hidden: i32,
    active: impl Fn() -> bool,
) -> bool {
    let grid = term.grid();
    if grid.identity() != source.screen_identity
        || grid.topology_epoch() != source.topology_revision
    {
        return false;
    }
    let Some(drift) = grid
        .history_scroll_count()
        .checked_sub(source.scrolled)
        .and_then(|n| i32::try_from(n).ok())
    else {
        return false;
    };
    let (Some(start_line), Some(end_line)) = (
        target.start().line.0.checked_sub(drift),
        target.end().line.0.checked_sub(drift),
    ) else {
        return false;
    };
    if start_line < grid.topmost_line().0 || end_line > grid.bottommost_line().0 {
        return false;
    }
    // State worker only: validate the complete dependency at mutation time.
    for old_line in target.start().line.0..=target.end().line.0 {
        let Some(old) = source.line(old_line) else {
            return false;
        };
        let live = &grid[Line(old_line - drift)];
        if (old.identity, old.revision) != (live.identity(), live.revision()) {
            return false;
        }
    }
    let target = Point::new(Line(start_line), target.start().column)
        ..=Point::new(Line(end_line), target.end().column);
    if !active() {
        return false;
    }
    scroll_match_into_view(term, &target, hidden);
    true
}

fn scroll_match_into_view<T: EventListener>(term: &mut Term<T>, m: &Match, hidden: i32) {
    let grid = term.grid();
    let display_offset = grid.display_offset() as i32;
    let screen_lines = grid.screen_lines() as i32;
    match reveal(m.start().line.0, display_offset, screen_lines, hidden) {
        Reveal::Stay => {}
        Reveal::ToPoint => term.scroll_to_point(*m.start()),
        Reveal::Back(lines) => term.scroll_display(Scroll::Delta(lines)),
    }
}

fn regex_escape(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for c in query.chars() {
        if matches!(
            c,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '#'
                | '&'
                | '-'
                | '~'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
pub(super) fn url_at(text: &str, col: usize) -> Option<String> {
    url_span_at(text, col).map(|(_, _, url)| url)
}

/// What checking one candidate path came back with.
///
/// The third arm is what makes remote panes work at all. A local pane answers
/// out of the filesystem in microseconds, but a pane whose paths live on
/// another machine has to ask that machine, and the answer arrives frames
/// later — long after the mouse event that wanted it. [`Probe::Unknown`] is
/// that gap: it means "nobody has asked yet", and the prober is expected to go
/// ask so the *next* look finds a real answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Probe {
    /// Something is there. Whether it is a directory travels with the answer:
    /// a directory link belongs in the file tree, not in the editor.
    Hit {
        is_dir: bool,
    },
    Miss,
    Unknown,
}

/// Answers for paths on the machine tty7 itself is running on.
#[cfg(test)]
pub(super) fn local_probe(path: &Path, require_file: bool) -> Probe {
    if path.is_file() {
        return Probe::Hit { is_dir: false };
    }
    match !require_file && path.is_dir() {
        true => Probe::Hit { is_dir: true },
        false => Probe::Miss,
    }
}

/// Which language a pane's paths are written in.
///
/// The machine tty7 runs on and the machine a pane's paths live on need not
/// agree, and `std::path` only ever speaks the first one's dialect. On a
/// Windows client that is the whole difference between a link and nothing: a
/// leading `/` is not absolute to `Path` there, so `/etc/hosts` printed by a
/// Linux pane used to be measured from that pane's directory instead of
/// standing alone, and a relative `src/lib.rs` was joined onto it with a
/// backslash the far side has never heard of.
///
/// The two arms are the two dialects, not the two operating systems: a WSL
/// distro and an SSH host both speak [`PathStyle::Posix`] whatever the client
/// is, and a pane on this machine speaks [`PathStyle::NATIVE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathStyle {
    /// `/`-rooted and `/`-joined. Everything a Unix host, a WSL distro or a
    /// Git-Bash-style shell prints.
    Posix,
    /// Rooted by a drive letter or a UNC share, joined with `\`.
    Windows,
}

impl Default for PathStyle {
    fn default() -> Self {
        Self::NATIVE
    }
}

impl PathStyle {
    /// The dialect the machine tty7 is running on speaks.
    pub const NATIVE: PathStyle = match cfg!(windows) {
        true => PathStyle::Windows,
        false => PathStyle::Posix,
    };

    /// The dialect a host that called `sample` one of its own directories
    /// speaks: a drive letter or a UNC share is a Windows host's, and anything
    /// else is read as POSIX.
    ///
    /// Only a directory that names a *Windows* root counts as one, rather than
    /// every directory that does not name a POSIX one. A cwd that is neither —
    /// a relative one, or an empty one from a host that has not settled yet —
    /// is the same "nothing to go on" as no cwd at all, and has to fall the
    /// same way; reading it as Windows would spell a Linux host's paths with
    /// backslashes on the strength of a directory it never really reported.
    ///
    /// This is inference from what a host says about itself in passing. It is
    /// sound in the direction that matters: nothing but a POSIX host reports a
    /// `/`-rooted cwd.
    pub fn of_dir(sample: &Path) -> Self {
        match PathStyle::Windows.is_absolute(&sample.to_string_lossy()) {
            true => PathStyle::Windows,
            false => PathStyle::Posix,
        }
    }

    /// Whether a token says for itself which filesystem root it hangs off.
    ///
    /// Deliberately textual rather than [`Path::is_absolute`], which answers
    /// for *this* machine: the same string has to be read the pane's way on
    /// every client, or a link works on a Mac and not on the Windows box next
    /// to it.
    pub fn is_absolute(self, path: &str) -> bool {
        match self {
            PathStyle::Posix => path.starts_with('/'),
            // A UNC share, or a drive letter with a separator behind it.
            // `C:foo` is drive-*relative* and deliberately not included, which
            // is what `Path::is_absolute` says on Windows too.
            PathStyle::Windows => {
                if path.starts_with("\\\\") {
                    return true;
                }
                let mut chars = path.chars();
                chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                    && chars.next() == Some(':')
                    && matches!(chars.next(), Some('\\' | '/'))
            }
        }
    }

    /// `rel` measured from `root`, spelled the way the pane's host spells it.
    ///
    /// The POSIX arm joins textually because `Path::join` would reach for this
    /// machine's separator: on Windows it turns `/home/u` and `src/lib.rs`
    /// into `/home/u\src/lib.rs`, which the Linux box on the other end of the
    /// probe cannot stat.
    pub fn join(self, root: &Path, rel: &str) -> PathBuf {
        match self {
            PathStyle::Posix => PathBuf::from(format!(
                "{}/{rel}",
                root.to_string_lossy().trim_end_matches('/')
            )),
            PathStyle::Windows => root.join(rel),
        }
    }
}

/// Where a relative path printed by a pane is measured from.
///
/// `local_home` is the part that is easy to miss. `~` has to become a real
/// directory before anything can be looked up, and the only clue a pane
/// usually offers is its own cwd; when that does not reveal a home, this
/// machine's `$HOME` is the last resort. Sound for a pane on this machine, and
/// a fabrication for one whose paths live elsewhere — `/Users/me/.zshrc` is
/// not what `~/.zshrc` means on a Linux box, and asking that box about it is
/// at best a miss and at worst somebody else's file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LinkRoots {
    /// Directories a relative path is tried against, nearest first.
    pub dirs: Vec<PathBuf>,
    /// Whether this machine's `$HOME` may stand in for a `~` the roots cannot
    /// explain.
    pub local_home: bool,
    /// How the pane's host spells the paths it prints.
    pub style: PathStyle,
}

impl LinkRoots {
    /// Roots on the machine tty7 is running on, where `$HOME` means what it
    /// says and paths are spelled this OS's way.
    pub fn local(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            local_home: true,
            style: PathStyle::NATIVE,
        }
    }

    /// The directory the pane is in — the first root, and the one a `~` is
    /// read out of.
    pub fn cwd(&self) -> Option<&Path> {
        self.dirs.first().map(PathBuf::as_path)
    }
}

pub(super) fn link_at(
    text: &str,
    col: usize,
    roots: &LinkRoots,
    include_files: bool,
    probe: &mut dyn FnMut(&Path, bool) -> Probe,
) -> Option<LinkMatch> {
    if let Some((start, end, url)) = url_span_at(text, col) {
        return Some(LinkMatch {
            start,
            end,
            target: LinkTarget::Url(url),
        });
    }
    if !include_files {
        return None;
    }
    for candidate in file_candidates_at(text, col) {
        let Some((path, is_dir)) = resolve_candidate(&candidate, roots, probe) else {
            continue;
        };
        // A path can carry its line number instead of wearing it: only once
        // something has answered for the file is it worth reading the prose
        // beside it, and a directory has no line to land on.
        let line = match (candidate.line, is_dir) {
            (Some(line), _) => Some(line),
            (None, true) => None,
            (None, false) => location_after(text, candidate.end + 1),
        };
        return Some(LinkMatch {
            start: candidate.start,
            end: candidate.end,
            target: LinkTarget::File {
                path,
                line,
                column: candidate.column,
                is_dir,
            },
        });
    }
    None
}

/// The first of `candidate`'s possible paths that something answers for.
///
/// Roots are tried in order and the first [`Probe::Hit`] wins, which is what
/// makes the pane's own directory beat the repository root when both hold a
/// file by that name. A [`Probe::Unknown`] does not stop the walk — a later
/// root may already be cached — it just leaves the token unresolved for now.
pub(super) fn resolve_candidate(
    candidate: &FileCandidate,
    roots: &LinkRoots,
    probe: &mut dyn FnMut(&Path, bool) -> Probe,
) -> Option<(PathBuf, bool)> {
    let require_file = candidate.require_file();
    candidate
        .paths(roots)
        .into_iter()
        .find_map(|path| match probe(&path, require_file) {
            Probe::Hit { is_dir } => Some((path, is_dir)),
            Probe::Miss | Probe::Unknown => None,
        })
}

/// A path-shaped token lifted out of the grid, before anything has checked
/// whether it points at something that exists. Splitting this out from the
/// lookup is what lets one pane answer from the filesystem and another answer
/// from a cache filled by a remote host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileCandidate {
    /// Column of the token's first character in the logical line.
    pub start: usize,
    /// Column of its last, inclusive.
    pub end: usize,
    /// The path exactly as it was written — relative, `~`-prefixed, absolute.
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl FileCandidate {
    /// A line number is a claim about a file's *contents*, so a directory that
    /// happens to carry the name cannot answer for it. Without this,
    /// `localhost:8080` resolves the moment a `localhost/` directory exists.
    pub fn require_file(&self) -> bool {
        self.line.is_some()
    }

    /// Every path this token could mean, best guess first: absolute paths
    /// stand alone, relative ones are joined onto each root in turn.
    pub fn paths(&self, roots: &LinkRoots) -> Vec<PathBuf> {
        let Some(expanded) = expand_home(&self.path, roots) else {
            return Vec::new();
        };
        if expanded.is_empty() {
            return Vec::new();
        }
        if roots.style.is_absolute(&expanded) {
            return vec![PathBuf::from(expanded)];
        }
        let mut out: Vec<PathBuf> = Vec::new();
        for root in &roots.dirs {
            let joined = roots.style.join(root, &expanded);
            if !out.contains(&joined) {
                out.push(joined);
            }
        }
        out
    }

    /// Whether the token says for itself where it starts, rather than being
    /// measured from anywhere. [`Self::paths`] ignores the roots entirely for
    /// these, so a report about one must not name a directory as the place it
    /// was looked for.
    ///
    /// Takes the pane's own dialect for the same reason `paths` does: on a
    /// Windows client `/etc/hosts` printed by a Linux pane is rooted and
    /// `/etc/hosts` printed by a `cmd.exe` pane is not, and `Path` alone
    /// cannot tell those apart.
    pub fn is_rooted(&self, style: PathStyle) -> bool {
        self.path.starts_with('~') || style.is_absolute(&self.path)
    }

    /// Whether the token is written enough like a path to be worth telling the
    /// user about when nothing answers for it. A bare word is not — every
    /// modifier-click on ordinary output would raise a notification saying so.
    ///
    /// A backslash counts only where it separates directories. In a POSIX
    /// pane it is an escape or an ordinary filename character, so `foo\ bar`
    /// there is a word, not a path.
    pub fn looks_like_a_path(&self, style: PathStyle) -> bool {
        self.path.starts_with('~')
            || self.path.contains('/')
            || (style == PathStyle::Windows && self.path.contains('\\'))
    }
}

/// Every path-shaped reading of the token under `col`, best first.
///
/// The syntactic half of file detection: everything that can be decided from
/// the text alone, with no filesystem behind it. One token can be read more
/// than one way because terminal output wraps paths in a small set of known
/// prefixes and suffixes — `--file=src/main.rs`, `+++ b/src/main.rs`,
/// `src@` from `ls -F` — and which reading is the real one is a question only
/// the filesystem can settle. So the ladder hands them all to the caller in
/// the order they are worth asking about, longest path first.
///
/// Deliberately a short ladder rather than every substring between every
/// separator: naming the prefixes costs a handful of readings where
/// enumerating pairs costs a probe per pair, on every hover.
pub(super) fn file_candidates_at(text: &str, col: usize) -> Vec<FileCandidate> {
    let Some((base, _, token)) = non_ws_token_at(text, col) else {
        return Vec::new();
    };
    let chars: Vec<char> = token.chars().collect();
    let mut out: Vec<FileCandidate> = Vec::new();
    for cut in left_cuts(&chars) {
        push_candidates(base, &chars, cut, col, &mut out);
    }
    // Longest path first: `/srv/app/log` beats the `/srv/app` inside it when
    // both exist, and a peeled reading only gets its turn once the one that
    // was actually written has missed.
    out.sort_by(|a, b| {
        b.path
            .chars()
            .count()
            .cmp(&a.path.chars().count())
            .then(a.start.cmp(&b.start))
    });
    out.truncate(MAX_FILE_CANDIDATES);
    out
}

/// The best reading of the token under `col`, which is what most of the
/// carving tests are about.
#[cfg(test)]
fn file_candidate_at(text: &str, col: usize) -> Option<FileCandidate> {
    file_candidates_at(text, col).into_iter().next()
}

/// The reading a click that resolved nothing should name.
///
/// The shortest one still written like a path, which is the part the user was
/// pointing at rather than the `--flag=` or `label:` wrapped around it. A
/// token that is not written like a path at all still comes back, so the
/// caller can decide to say nothing at all about it.
pub(super) fn unresolved_candidate(
    text: &str,
    col: usize,
    style: PathStyle,
) -> Option<FileCandidate> {
    let candidates = file_candidates_at(text, col);
    candidates
        .iter()
        .rev()
        .find(|c| c.looks_like_a_path(style))
        .or_else(|| candidates.first())
        .cloned()
}

/// Where inside a token a path could start, besides the token's own start.
///
/// Each rule is applied to every cut it produces, so the prefixes stack the
/// way they do in real output: `git diff`'s `a/` behind a `--file=`, a label
/// behind that. The cap is what stops a separator-dense token from walking.
fn left_cuts(chars: &[char]) -> Vec<usize> {
    let mut cuts = vec![0usize];
    let mut next = 0;
    while next < cuts.len() && cuts.len() < MAX_FILE_CANDIDATES {
        let base = cuts[next];
        next += 1;
        let rest = &chars[base..];
        let mut offsets: Vec<usize> = Vec::new();
        // `--file=src/main.rs`, `PATH=/usr/bin`. The last `=` wins, so a value
        // that is itself an assignment keeps only its tail.
        if let Some(i) = rest.iter().rposition(|&c| c == '=') {
            offsets.push(i + 1);
        }
        // `note:src/main.rs`. Only a plain word may sit in front: one letter
        // is a Windows drive (`C:\src`), and a prefix carrying a `/` or a `.`
        // is more likely a path with a line number written onto it. What
        // follows has to be spelled like a path too, or `branch:main` and
        // `remote:origin` become links the moment the pane's directory holds
        // a `main/` or an `origin/`.
        //
        // CJK prose writes the label with no space and either colon:
        // `原型:/tmp/a.html`, `原型：/tmp/a.html`. A one-character label is
        // only a drive when it is an ASCII letter, so `图:/tmp/a.png` still
        // counts as a label.
        if let Some(i) = rest.iter().position(|&c| matches!(c, ':' | '：'))
            && (i >= 2 || (i == 1 && !rest[0].is_ascii()))
            && rest[0].is_alphabetic()
            && rest[..i]
                .iter()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '+'))
            && rest[i + 1..]
                .iter()
                .any(|c| matches!(c, '/' | '\\' | '.' | '~'))
        {
            offsets.push(i + 1);
        }
        // What `git diff` calls the two sides of a change.
        if matches!(rest.first(), Some('a' | 'b')) && rest.get(1) == Some(&'/') {
            offsets.push(2);
        }
        for offset in offsets {
            let cut = base + offset;
            if cut < chars.len() && !cuts.contains(&cut) {
                cuts.push(cut);
            }
        }
    }
    cuts
}

/// Turns one left cut into the readings it supports and files them in `out`.
fn push_candidates(
    base: usize,
    chars: &[char],
    cut: usize,
    col: usize,
    out: &mut Vec<FileCandidate>,
) {
    let mut start = cut;
    while chars.get(start).is_some_and(|&c| is_left_wrapper(c)) {
        start += 1;
    }
    let end = start + trim_token_end(&chars[start..]);
    if end <= start {
        return;
    }

    let mut ends = vec![end];
    // `ls -F` marks what it lists: `src@` is a symlink, `run*` an executable,
    // `sock=` a socket, `fifo|` a FIFO. The mark is not part of the name.
    if end - 1 > start && matches!(chars[end - 1], '@' | '*' | '=' | '|') {
        ends.push(end - 1);
    }

    for end in ends {
        let mut token: String = chars[start..end].iter().collect();
        let mut end = end - 1;
        let mut location = split_file_location(&token);
        // `foo.sh:` before `line 12`, and ripgrep's `path:` before a match.
        if location.line.is_none() && token.ends_with(':') {
            token.pop();
            end = end.saturating_sub(1);
            location = split_file_location(&token);
        }
        if location.path.is_empty() {
            continue;
        }
        if !(base + start..=base + end).contains(&col) {
            continue;
        }
        let mut readings = Vec::with_capacity(2);
        if location.literal_too {
            readings.push((token, None, None));
        }
        readings.push((location.path, location.line, location.column));
        for (path, line, column) in readings {
            let candidate = FileCandidate {
                start: base + start,
                end: base + end,
                path,
                line,
                column,
            };
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
}

pub(super) fn url_span_at(text: &str, col: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    if col >= chars.len() {
        return None;
    }
    if chars[col].is_whitespace() {
        return None;
    }
    let mut start = col;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < chars.len() && !chars[end + 1].is_whitespace() {
        end += 1;
    }
    let mut token: String = chars[start..=end].iter().collect();
    trim_trailing_punct(&mut token);

    const SCHEMES: [&str; 4] = ["https://", "http://", "file://", "ftp://"];
    if let Some(off) = SCHEMES.iter().filter_map(|s| token.find(s)).min() {
        start += token[..off].chars().count();
        token.drain(..off);
        if let Some(bad) = token.find(|c| !is_url_char(c)) {
            token.truncate(bad);
        }
        truncate_at_unbalanced_close(&mut token);
        trim_trailing_punct(&mut token);
        let end = start + token.chars().count() - 1;
        return (start..=end).contains(&col).then_some((start, end, token));
    }

    while token
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '(' | '[' | '<' | '\'' | '"' | '{'))
    {
        token.remove(0);
        start += 1;
    }
    trim_trailing_punct(&mut token);
    if token.starts_with("www.") && token.contains('.') {
        let end = start + token.chars().count() - 1;
        (start..=end)
            .contains(&col)
            .then(|| (start, end, format!("https://{token}")))
    } else {
        None
    }
}

fn non_ws_token_at(text: &str, col: usize) -> Option<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    if col >= chars.len() || chars[col].is_whitespace() {
        return None;
    }

    let mut start = col;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < chars.len() && !chars[end + 1].is_whitespace() {
        end += 1;
    }
    Some((start, end, chars[start..=end].iter().collect()))
}

/// What can open a path without being part of it: the brackets and quotes
/// prose puts around one, and the box-drawing glyphs `tree` and friends draw
/// in front of one.
fn is_left_wrapper(c: char) -> bool {
    matches!(
        c,
        '(' | '[' | '<' | '{' | '\'' | '"' | '`' | '（' | '［' | '｛' | '《' | '「' | '『' | '【'
    ) || ('\u{2500}'..='\u{257F}').contains(&c)
}

/// Where the path stops and the sentence around it starts again, as an
/// exclusive char index.
fn trim_token_end(chars: &[char]) -> usize {
    let mut end = chars.len();
    while end > 0 {
        let strip = match chars[end - 1] {
            // A close that has an open of its own inside the token belongs to
            // the path: `report(1).pdf` is a filename, `(src/lib.rs)` is not.
            ')' => count_chars(&chars[..end], ')') > count_chars(&chars[..end], '('),
            ']' => count_chars(&chars[..end], ']') > count_chars(&chars[..end], '['),
            '}' => count_chars(&chars[..end], '}') > count_chars(&chars[..end], '{'),
            // `.`, `..` and `foo/.` are directories, not a sentence that ran
            // into the path.
            '.' => !matches!(
                end.checked_sub(2).and_then(|i| chars.get(i)),
                None | Some('.' | '/' | '\\')
            ),
            ',' | ';' | '\'' | '"' | '>' | '`' | '）' | '］' | '】' | '》' | '」' | '』' | '。'
            | '，' | '、' | '；' | '：' => true,
            _ => false,
        };
        if !strip {
            break;
        }
        end -= 1;
    }
    end
}

fn count_chars(chars: &[char], needle: char) -> usize {
    chars.iter().filter(|&&c| c == needle).count()
}

struct FileLocation {
    path: String,
    line: Option<u32>,
    column: Option<u32>,
    /// Whether the whole token is also worth reading as a filename.
    ///
    /// `backup(1)` and `main.ts(10)` are spelled identically, and only the
    /// filesystem knows which is which, so both readings go on the ladder.
    /// A `:10:2` suffix gets no such courtesy: a colon is illegal in a
    /// Windows filename and vanishingly rare in a POSIX one, and doubling
    /// the probes for the spelling every compiler uses is not worth it.
    literal_too: bool,
}

/// The path, and the `line:column` written onto the end of it.
///
/// Three spellings cover what build tools actually print: `main.rs:10:2`
/// (rustc, clang, ripgrep, eslint), `main.ts(10,2)` (tsc, MSVC, and every
/// compiler that grew up on Windows) and `main.rs#L10` (a permalink pasted
/// into a shell).
fn split_file_location(token: &str) -> FileLocation {
    if let Some(location) = paren_location(token) {
        return location;
    }
    if let Some(location) = anchor_location(token) {
        return location;
    }
    colon_location(token)
}

/// `main.ts(10,2)` and `main.ts(10)`.
fn paren_location(token: &str) -> Option<FileLocation> {
    let inner = token.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    let (path, digits) = inner.split_at(open);
    let digits = &digits['('.len_utf8()..];
    if path.is_empty() || digits.is_empty() {
        return None;
    }
    let mut parts = digits.split(',').map(str::trim);
    let line = parts.next()?.parse().ok()?;
    let column = match parts.next() {
        Some(column) => Some(column.parse().ok()?),
        None => None,
    };
    parts.next().is_none().then_some(FileLocation {
        path: path.to_string(),
        line: Some(line),
        column,
        literal_too: true,
    })
}

/// `main.rs#L10`, and the `#L10-L20` a GitHub range permalink carries.
fn anchor_location(token: &str) -> Option<FileLocation> {
    let (path, anchor) = token.rsplit_once("#L")?;
    if path.is_empty() {
        return None;
    }
    let line = anchor.split('-').next()?.parse().ok()?;
    Some(FileLocation {
        path: path.to_string(),
        line: Some(line),
        column: None,
        literal_too: true,
    })
}

/// `main.rs:10:2` and `main.rs:10`.
fn colon_location(token: &str) -> FileLocation {
    let Some((prefix, last)) = strip_numeric_suffix(token) else {
        return FileLocation {
            path: token.to_string(),
            line: None,
            column: None,
            literal_too: false,
        };
    };
    if let Some((path, line)) = strip_numeric_suffix(prefix) {
        FileLocation {
            path: path.to_string(),
            line: Some(line),
            column: Some(last),
            literal_too: false,
        }
    } else {
        FileLocation {
            path: prefix.to_string(),
            line: Some(last),
            column: None,
            literal_too: false,
        }
    }
}

fn strip_numeric_suffix(token: &str) -> Option<(&str, u32)> {
    let (prefix, suffix) = token.rsplit_once(':')?;
    if prefix.is_empty() || suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let value = suffix.parse().ok()?;
    Some((prefix, value))
}

/// The line number written *next to* a path rather than onto it.
///
/// Python's traceback is why this exists: `File "handlers.py", line 214` puts
/// the number two tokens away, and landing on the file but not the line is
/// most of the way to useless in the one place where clicking a path is worth
/// the most. `bash`, `make` and `pytest` spell it the same way.
fn location_after(text: &str, from: usize) -> Option<u32> {
    /// Far enough to clear `", line ` and the number, and short enough that a
    /// `line` belonging to the next sentence is out of reach.
    const WINDOW: usize = 24;

    let chars: Vec<char> = text.chars().skip(from).take(WINDOW).collect();
    let at = |i: usize| chars.get(i).copied();
    let mut i = 0;
    // Whatever closed the path: the quote around it, the comma after it, the
    // colon `bash` puts there.
    while at(i)
        .is_some_and(|c| matches!(c, '"' | '\'' | ',' | ':' | ')' | ']') || c.is_whitespace())
    {
        i += 1;
    }
    let word: String = chars.iter().skip(i).take(4).collect();
    if !word.eq_ignore_ascii_case("line") {
        return None;
    }
    i += 4;
    // `lineage 5` is not a location.
    if !at(i).is_some_and(char::is_whitespace) {
        return None;
    }
    while at(i).is_some_and(char::is_whitespace) {
        i += 1;
    }
    let digits: String = chars
        .iter()
        .skip(i)
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// The token with a leading `~` turned into a real directory, still spelled
/// the pane's way — a string rather than a `PathBuf`, because deciding what is
/// absolute and how to join is the [`PathStyle`]'s job from here on and
/// `Path` would answer for the wrong machine.
fn expand_home(path: &str, roots: &LinkRoots) -> Option<String> {
    let home = || {
        home_dir(roots.cwd(), roots.local_home, roots.style)
            .map(|home| home.to_string_lossy().into_owned())
    };
    if path == "~" {
        return home();
    }
    let rest = match roots.style {
        PathStyle::Posix => path.strip_prefix("~/"),
        PathStyle::Windows => path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")),
    };
    if let Some(rest) = rest {
        return home().map(|home| match roots.style {
            PathStyle::Posix => format!("{}/{rest}", home.trim_end_matches('/')),
            PathStyle::Windows => Path::new(&home).join(rest).to_string_lossy().into_owned(),
        });
    }
    Some(path.to_string())
}

/// The home `~` stands for, read out of the cwd where it can be and out of the
/// environment where it cannot.
///
/// The environment half only applies to a pane on this machine. Anywhere else
/// it would be guessing with our own answer: a cwd of `/srv/app` on a Linux
/// box says nothing about that box's home, and turning `~/.zshrc` into
/// `/Users/me/.zshrc` and asking the far side about it is how a link ends up
/// pointing at a file nobody meant.
fn home_dir(cwd: Option<&Path>, local_home: bool, style: PathStyle) -> Option<PathBuf> {
    if let Some(home) = cwd.and_then(|cwd| home_from_cwd(cwd, style)) {
        return Some(home);
    }
    if !local_home {
        return None;
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The `/home/<user>` or `/Users/<user>` a POSIX cwd sits under.
///
/// Read off the string rather than `Path::components`, and keyed off the
/// pane's dialect rather than `cfg!(unix)`. The old spelling was gated to Unix
/// clients, which meant a Windows tty7 could not say what `~` meant in *any*
/// pane it was looking at — `~/.zshrc` printed by a Linux host resolved on a
/// Mac and silently did not on a Windows box beside it.
///
/// A Windows-dialect cwd still gets no answer: nothing about `D:\Users\team`
/// says whose home it is, and the environment fallback in [`home_dir`] is both
/// available and right for the panes that spell paths that way.
fn home_from_cwd(cwd: &Path, style: PathStyle) -> Option<PathBuf> {
    if style != PathStyle::Posix {
        return None;
    }
    let cwd = cwd.to_str()?;
    let mut parts = cwd.strip_prefix('/')?.split('/').filter(|p| !p.is_empty());
    let base = parts.next()?;
    let user = parts.next()?;
    matches!(base, "Users" | "home").then(|| PathBuf::from(format!("/{base}/{user}")))
}

fn trim_trailing_punct(token: &mut String) {
    loop {
        let strip = match token.chars().next_back() {
            Some(')') => count_char(token, ')') > count_char(token, '('),
            Some(']') => count_char(token, ']') > count_char(token, '['),
            Some(
                '.' | ',' | ';' | ':' | '\'' | '"' | '>' | '）' | '］' | '】' | '》' | '」' | '。'
                | '，' | '；' | '：',
            ) => true,
            _ => false,
        };
        if !strip {
            return;
        }
        token.pop();
    }
}

fn count_char(s: &str, needle: char) -> usize {
    s.chars().filter(|&c| c == needle).count()
}

fn truncate_at_unbalanced_close(token: &mut String) {
    let mut parens = 0usize;
    let mut brackets = 0usize;
    for (i, c) in token.char_indices() {
        match c {
            '(' => parens += 1,
            '[' => brackets += 1,
            ')' if parens == 0 => {
                token.truncate(i);
                return;
            }
            ']' if brackets == 0 => {
                token.truncate(i);
                return;
            }
            ')' => parens -= 1,
            ']' => brackets -= 1,
            _ => {}
        }
    }
}

pub(super) fn is_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '.'
                | '_'
                | '~'
                | ':'
                | '/'
                | '?'
                | '#'
                | '['
                | ']'
                | '@'
                | '!'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '='
                | '%'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_history_search_completes_while_authoritative_term_is_locked() {
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::Processor;
        use alacritty_terminal::{event::VoidListener, sync::FairMutex, term::test::TermSize};
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &TermSize::new(12, 3),
            VoidListener,
        )));
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut *term.lock(),
            "needle你🙂\tX\r\nlong wrapped needle你🙂\r\nend\r\n".as_bytes(),
        );
        let expected: Vec<_> = [
            "needle",
            "你",
            "🙂",
            "needle你🙂",
            "wrapped",
            "^",
            "X",
            "no-match",
            "(",
        ]
        .into_iter()
        .map(|pattern| {
            (
                pattern,
                TerminalView::scan_matches(&*term.lock(), pattern, false, false),
            )
        })
        .collect();
        let published = super::super::published::PublishedTerminal::new(term.clone(), 7, || {});
        published.request_refresh();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !published.snapshot().ready {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let snapshot = published.snapshot();
        assert!(snapshot.history_size > 0);
        let retained = snapshot.clone();
        let held = term.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            for (pattern, expected) in expected {
                let actual = TerminalView::scan_snapshot(
                    &snapshot,
                    pattern,
                    false,
                    false,
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert_eq!(actual.matches, expected.matches, "{pattern}");
                assert_eq!(actual.regex_error, expected.regex_error);
                assert_eq!(actual.content, Some(snapshot_search_content(&snapshot)));
                for (m, revisions) in actual.matches.iter().zip(actual.revisions) {
                    let row = snapshot.line(m.start().line.0).unwrap();
                    assert_eq!(revisions.0, (row.identity, row.revision));
                }
            }
            assert!(
                TerminalView::scan_snapshot(
                    &snapshot,
                    "needle",
                    false,
                    false,
                    &AtomicBool::new(true)
                )
                .is_none()
            );
            let cancelled = AtomicBool::new(false);
            let mut observed = 0;
            assert!(
                TerminalView::scan_snapshot_observed(
                    &snapshot,
                    "needle",
                    false,
                    false,
                    &cancelled,
                    &mut || {
                        observed += 1;
                        cancelled.store(true, Ordering::Relaxed);
                    },
                )
                .is_none()
            );
            assert_eq!(observed, 1, "a superseded query stops between matches");
            tx.send(()).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("search must finish before the live lock is released");
        drop(held);
        thread.join().unwrap();
        published.retire();
        drop(published);
        drop(term);
        assert!(
            !TerminalView::scan_snapshot(
                &retained,
                "needle",
                false,
                false,
                &AtomicBool::new(false),
            )
            .unwrap()
            .matches
            .is_empty(),
            "pinned search input survives owner retirement and live Term drop"
        );
    }

    #[test]
    fn search_adapter_shares_every_cell_row_and_preserves_line_order() {
        use alacritty_terminal::{event::VoidListener, term::cell::Cell};
        let rows: Vec<_> = ['a', '你', '🙂', 'z']
            .into_iter()
            .map(|c| {
                let mut cells = vec![Cell::default(); 2];
                cells[0].c = c;
                Arc::new(cells)
            })
            .collect();
        let term =
            Term::from_search_rows(2, 2, rows.iter().cloned(), Default::default(), VoidListener);
        assert_eq!(term.grid().history_size(), 2);
        for (index, original) in rows.iter().enumerate() {
            let row = &term.grid()[Line(index as i32 - 2)];
            assert!(
                Arc::ptr_eq(&row.shared_cells(), original),
                "no Cell clone during construction"
            );
            assert_eq!(row[Column(0)].c, original[0].c);
        }
    }

    #[test]
    fn paused_snapshot_scan_does_not_hold_the_publication_owner() {
        use alacritty_terminal::selection::{Selection, SelectionType};
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::Processor;
        use alacritty_terminal::{event::VoidListener, sync::FairMutex, term::test::TermSize};
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &TermSize::new(20, 3),
            VoidListener,
        )));
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *term.lock(), &b"needle\r\n".repeat(100));
        let published = super::super::published::PublishedTerminal::new(term.clone(), 8, || {});
        published.request_refresh();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !published.snapshot().ready {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let snapshot = published.snapshot();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let scan = std::thread::spawn(move || {
            let mut first = true;
            TerminalView::scan_snapshot_observed(
                &snapshot,
                "needle",
                false,
                false,
                &AtomicBool::new(false),
                &mut || {
                    if first {
                        first = false;
                        started_tx.send(()).unwrap();
                        resume_rx.recv().unwrap();
                    }
                },
            )
            .unwrap()
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let control = published
            .enqueue_with_result(|term| {
                term.scroll_display(Scroll::Delta(5));
                let mut selection = Selection::new(
                    SelectionType::Simple,
                    Point::new(Line(0), Column(0)),
                    Side::Left,
                );
                selection.update(Point::new(Line(0), Column(3)), Side::Right);
                term.selection = Some(selection);
                (term.grid().display_offset(), term.selection.is_some())
            })
            .unwrap();
        let result = smol::block_on(async {
            smol::future::race(async { control.recv().await.unwrap().value }, async {
                smol::Timer::after(std::time::Duration::from_secs(5)).await;
                panic!("ordered controls blocked behind paused search")
            })
            .await
        });
        assert_eq!(result, (5, true));
        resume_tx.send(()).unwrap();
        assert_eq!(scan.join().unwrap().matches.len(), 100);
    }

    #[test]
    fn snapshot_search_rejects_rewritten_middle_of_a_wrapped_match() {
        use alacritty_terminal::{
            event::VoidListener,
            sync::FairMutex,
            term::{Config, test::TermSize},
            vte::ansi::Processor,
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &TermSize::new(4, 4),
            VoidListener,
        )));
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *term.lock(), b"abcdefghi");
        let published = super::super::published::PublishedTerminal::new(term.clone(), 9, || {});
        let await_version = |version| {
            published.request_refresh();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let snapshot = published.snapshot();
                if snapshot.ready && snapshot.version > version {
                    break snapshot;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
        };
        let original = await_version(0);
        let scan = TerminalView::scan_snapshot(
            &original,
            "abcdefghi",
            false,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(scan.matches.len(), 1);
        let m = &scan.matches[0];
        assert_eq!((m.start().line.0, m.end().line.0), (0, 2));
        term.lock().grid_mut()[Line(1)][Column(1)].c = 'X';
        let current = await_version(original.version);
        assert!(Arc::ptr_eq(
            original.line(0).unwrap(),
            current.line(0).unwrap()
        ));
        assert!(Arc::ptr_eq(
            original.line(2).unwrap(),
            current.line(2).unwrap()
        ));
        assert!(!scan_match_valid(
            &current,
            scan.screen,
            scan.topology,
            *m.start(),
            *m.end(),
            scan.revisions[0]
        ));
        for direction in [Direction::Left, Direction::Right] {
            let (target, stale) = validated_step(
                &current,
                &scan.matches,
                &scan.revisions,
                (scan.screen, scan.topology, scan.scrolled),
                None,
                direction,
            );
            assert!(target.is_none());
            assert!(stale);
        }
        let mut live = term.lock();
        let before = live.grid().display_offset();
        assert!(
            !navigate_match_if_current(&mut live, &original, m, 2),
            "owner must revalidate a previously UI-approved match"
        );
        assert_eq!(live.grid().display_offset(), before);
        drop(live);
        assert!(
            TerminalView::scan_snapshot(
                &current,
                "abcdefghi",
                false,
                false,
                &AtomicBool::new(false)
            )
            .unwrap()
            .matches
            .is_empty()
        );
        published.retire();
    }

    #[test]
    fn snapshot_search_endpoint_versions_reject_edits_eviction_and_geometry() {
        use alacritty_terminal::term::Config;
        use alacritty_terminal::vte::ansi::Processor;
        use alacritty_terminal::{event::VoidListener, sync::FairMutex, term::test::TermSize};
        for mutation in [0, 1, 2] {
            let term = Arc::new(FairMutex::new(Term::new(
                Config {
                    scrolling_history: 2,
                    ..Config::default()
                },
                &TermSize::new(12, 3),
                VoidListener,
            )));
            let mut parser: Processor = Processor::new();
            parser.advance(&mut *term.lock(), b"needle\r\nnext\r\nlast\r\n");
            let published = super::super::published::PublishedTerminal::new(term.clone(), 9, || {});
            let await_version = |version| {
                published.request_refresh();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    let snapshot = published.snapshot();
                    if snapshot.ready && snapshot.version > version {
                        break snapshot;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
            };
            let original = await_version(0);
            let scan = TerminalView::scan_snapshot(
                &original,
                "needle",
                false,
                false,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(scan.matches.len(), 1);
            let m = &scan.matches[0];
            assert!(scan_match_valid(
                &original,
                scan.screen,
                scan.topology,
                *m.start(),
                *m.end(),
                scan.revisions[0]
            ));
            match mutation {
                0 => {
                    term.lock().grid_mut()[m.start().line][Column(0)].c = 'x';
                }
                1 => {
                    parser.advance(&mut *term.lock(), &b"new\r\n".repeat(8));
                }
                _ => {
                    term.lock().resize(TermSize::new(8, 3));
                }
            }
            let current = await_version(original.version);
            let drift = current.scrolled.saturating_sub(scan.scrolled) as i32;
            let shifted = |p: &Point| Point::new(Line(p.line.0 - drift), p.column);
            assert!(!scan_match_valid(
                &current,
                scan.screen,
                scan.topology,
                shifted(m.start()),
                shifted(m.end()),
                scan.revisions[0]
            ));
            for direction in [Direction::Left, Direction::Right] {
                let (target, stale) = validated_step(
                    &current,
                    &scan.matches,
                    &scan.revisions,
                    (scan.screen, scan.topology, scan.scrolled),
                    Some(0),
                    direction,
                );
                assert!(
                    target.is_none(),
                    "stale navigation must not enqueue a viewport jump"
                );
                assert!(stale, "navigation requests a preserving refresh");
            }
            parser.advance(&mut *term.lock(), b"\r\nneedle");
            let refreshed = await_version(current.version);
            let fresh = TerminalView::scan_snapshot(
                &refreshed,
                "needle",
                false,
                false,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(!fresh.matches.is_empty());
            for direction in [Direction::Left, Direction::Right] {
                let (target, stale) = validated_step(
                    &refreshed,
                    &fresh.matches,
                    &fresh.revisions,
                    (fresh.screen, fresh.topology, fresh.scrolled),
                    None,
                    direction,
                );
                assert!(
                    target.is_some(),
                    "fresh results are navigable after refresh"
                );
                assert!(!stale);
            }
            // The pinned input remains searchable after live history eviction or reflow.
            assert_eq!(
                TerminalView::scan_snapshot(
                    &original,
                    "needle",
                    false,
                    false,
                    &AtomicBool::new(false)
                )
                .unwrap()
                .matches,
                scan.matches
            );
        }
    }

    #[test]
    fn a_capped_match_count_says_it_is_capped() {
        // Same rule the count uses. Below the ceiling the number is the truth;
        // at the ceiling it is a floor, and has to read like one.
        let mark = |total: usize| match total >= MAX_MATCHES {
            true => "+",
            false => "",
        };
        assert_eq!(mark(0), "");
        assert_eq!(mark(MAX_MATCHES - 1), "");
        assert_eq!(mark(MAX_MATCHES), "+");
    }

    #[test]
    fn the_bar_hides_whole_rows_however_tall_they_are() {
        // 8px inset + 34px tall, so at the default 17px line height the bar
        // sits over rows 0, 1 and part of 2 — all three count as hidden.
        assert_eq!(rows_under_the_bar(17.), 3);
        assert_eq!(rows_under_the_bar(42.), 1);
        assert_eq!(rows_under_the_bar(43.), 1);
        assert_eq!(rows_under_the_bar(10.), 5);
        assert_eq!(rows_under_the_bar(0.), 0, "a zero height must not divide");
    }

    #[test]
    fn a_match_under_the_bar_counts_as_off_screen() {
        // 24 rows on screen, sitting at the live end, bar over the first 3.
        let at = |line| reveal(line, 0, 24, 3);
        assert_eq!(at(0), Reveal::Back(3), "row 0 is fully covered");
        assert_eq!(at(2), Reveal::Back(1), "row 2 is partly covered");
        assert_eq!(at(3), Reveal::Stay, "row 3 is the first readable one");
        assert_eq!(at(23), Reveal::Stay, "the last row is still on screen");
        assert_eq!(at(24), Reveal::ToPoint, "one past the end is not");
    }

    #[test]
    fn scrolled_back_into_history_the_readable_band_moves_with_it() {
        // 10 lines of history above the viewport: rows now run -10..=13.
        let at = |line| reveal(line, 10, 24, 3);
        assert_eq!(at(-10), Reveal::Back(3), "the top row is behind the bar");
        assert_eq!(at(-7), Reveal::Stay);
        assert_eq!(at(13), Reveal::Stay);
        assert_eq!(at(14), Reveal::ToPoint);
    }

    #[test]
    fn without_a_bar_nothing_on_screen_is_moved() {
        assert_eq!(reveal(0, 0, 24, 0), Reveal::Stay);
        assert_eq!(reveal(-1, 0, 24, 0), Reveal::Back(1))
    }

    #[test]
    fn regex_escape_neutralizes_metacharacters() {
        assert_eq!(regex_escape("a.b*c"), r"a\.b\*c");
        assert_eq!(regex_escape("foo(bar)"), r"foo\(bar\)");
        assert_eq!(regex_escape("1+1=2"), r"1\+1=2");
        assert_eq!(regex_escape("hello"), "hello");
    }

    #[test]
    fn url_at_detects_http_and_strips_trailing_punct() {
        let line = "go https://example.com, now";
        assert_eq!(url_at(line, 6).as_deref(), Some("https://example.com"));
    }

    #[test]
    fn url_at_promotes_bare_www_and_ignores_plain_words() {
        assert_eq!(
            url_at("visit www.rust-lang.org now", 8).as_deref(),
            Some("https://www.rust-lang.org")
        );
        assert_eq!(url_at("just a word", 6), None);
        assert_eq!(url_at("word ", 4), None);
        assert_eq!(url_at("word", 99), None);
    }

    #[test]
    fn url_span_at_reports_inclusive_columns_without_trailing_punct() {
        let line = "go https://example.com, now";
        assert_eq!(
            url_span_at(line, 10),
            Some((3, 21, "https://example.com".to_string()))
        );
        assert_eq!(&line[3..=21], "https://example.com");
    }

    #[test]
    fn url_span_at_accepts_file_and_ftp_schemes() {
        assert_eq!(
            url_at("open file:///etc/hosts here", 5).as_deref(),
            Some("file:///etc/hosts")
        );
        assert_eq!(
            url_at("get ftp://host/pub done", 4).as_deref(),
            Some("ftp://host/pub")
        );
    }

    #[test]
    fn url_span_at_strips_various_trailing_punctuation() {
        assert_eq!(
            url_at("open https://a.com] done", 7).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("open https://a.com> done", 7).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("open https://a.com';: done", 7).as_deref(),
            Some("https://a.com")
        );
    }

    #[test]
    fn url_span_at_strips_leading_wrappers() {
        assert_eq!(
            url_at("see (https://a.com) ok", 8).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("see [https://a.com] ok", 8).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("see <https://a.com> ok", 8).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("say \"https://a.com\" ok", 8).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("(www.rust-lang.org)", 5).as_deref(),
            Some("https://www.rust-lang.org")
        );
    }

    #[test]
    fn url_span_at_reports_trimmed_span_after_stripping_both_ends() {
        let line = "log [https://a.com] end";
        let (start, end, url) = url_span_at(line, 8).expect("URL inside the brackets");
        assert_eq!(url, "https://a.com");
        assert_eq!(&line[start..=end], "https://a.com");
        assert_eq!(&line[start - 1..start], "[");
        assert_eq!(&line[end + 1..end + 2], "]");
    }

    #[test]
    fn url_at_detects_url_glued_to_cjk_prefix() {
        let url = "https://github.com/acme/app/pull/42";
        let line = format!("已创建：{url}");
        let scheme_col = 4;
        assert_eq!(url_at(&line, scheme_col).as_deref(), Some(url));
        assert_eq!(url_at(&line, 12).as_deref(), Some(url));
        let (start, end, got) = url_span_at(&line, scheme_col).expect("URL after prefix");
        assert_eq!(start, scheme_col);
        assert_eq!(got, url);
        assert_eq!(end, line.chars().count() - 1);

        let row = format!("PR 已创建:{url} 🎉收尾:删除临时");
        let h = row.chars().position(|c| c == 'h').expect("scheme start");
        assert_eq!(url_at(&row, h).as_deref(), Some(url));
        assert_eq!(url_at(&row, 0), None);
    }

    #[test]
    fn url_at_ignores_hover_on_cjk_prefix_before_url() {
        let line = "已创建：https://a.com";
        assert_eq!(url_at(line, 0), None);
        assert_eq!(url_at(line, 3), None);
        assert_eq!(url_at(line, 4).as_deref(), Some("https://a.com"));
    }

    #[test]
    fn url_at_strips_full_width_trailing_punctuation() {
        assert_eq!(
            url_at("见（https://a.com）", 3).as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            url_at("详见 https://a.com。", 5).as_deref(),
            Some("https://a.com")
        );
    }

    #[test]
    fn url_at_stops_at_full_width_open_bracket_glued_after_url() {
        let url = "https://github.com/acme/app/pull/343";
        let line = format!("PR 已创建：{url}（fix/cache-write-tokens → dev）");
        let h = line.chars().position(|c| c == 'h').expect("scheme start");
        assert_eq!(url_at(&line, h).as_deref(), Some(url));
        let (start, end, got) = url_span_at(&line, h + 10).expect("URL before bracket");
        assert_eq!(got, url);
        assert_eq!(start, h);
        assert_eq!(line.chars().nth(end + 1), Some('（'));
        let f = line.chars().position(|c| c == 'f').expect("`fix` start");
        assert_eq!(url_at(&line, f), None);
    }

    #[test]
    fn url_at_keeps_ascii_parens_inside_a_url() {
        let url = "https://en.wikipedia.org/wiki/Rust_(programming_language)/history";
        assert_eq!(url_at(url, 40).as_deref(), Some(url));
        let url = "https://en.wikipedia.org/wiki/Rust_(programming_language)";
        assert_eq!(url_at(url, 40).as_deref(), Some(url));
        let line = format!("see ({url}) ok");
        assert_eq!(url_at(&line, 8).as_deref(), Some(url));
        let url = "http://[::1]:8080/status";
        let line = format!("probe [{url}] done");
        assert_eq!(url_at(&line, 10).as_deref(), Some(url));
    }

    #[test]
    fn url_at_stops_at_unbalanced_close_paren_glued_after_url() {
        let url = "https://github.com/l0ng-ai/tty7/pull/43";
        let line = format!("PR 已开:#43 ({url})(Fixes #42),分支 fix-x。");
        let h = line.chars().position(|c| c == 'h').expect("scheme start");
        assert_eq!(url_at(&line, h).as_deref(), Some(url));
        let (start, end, got) = url_span_at(&line, h + 10).expect("URL inside parens");
        assert_eq!(got, url);
        assert_eq!(line.chars().nth(start - 1), Some('('));
        assert_eq!(line.chars().nth(end + 1), Some(')'));
        let f = line.chars().position(|c| c == 'F').expect("`Fixes` start");
        assert_eq!(url_at(&line, f), None);
        assert_eq!(
            url_at("read https://a.com/x]next now", 8).as_deref(),
            Some("https://a.com/x")
        );
    }

    #[test]
    fn url_span_at_rejects_www_without_a_dot_and_empty_tokens() {
        assert_eq!(url_at("www near text", 1), None);
        assert_eq!(url_at("...", 1), None);
        assert_eq!(url_at("httpsomething", 3), None);
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tty7-link-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temporary link-test dir");
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create temporary parent dir");
        }
        std::fs::write(&path, b"").expect("create temporary file");
        path
    }

    /// `link_at` against the real filesystem, the way a local pane resolves.
    fn local_link_at(line: &str, col: usize, roots: &LinkRoots, files: bool) -> Option<LinkMatch> {
        link_at(line, col, roots, files, &mut local_probe)
    }

    fn one_root(cwd: &Path) -> LinkRoots {
        LinkRoots::local(vec![cwd.to_path_buf()])
    }

    fn assert_file_link(
        line: &str,
        col: usize,
        cwd: &Path,
        expected_path: &Path,
        expected_line: Option<u32>,
        expected_column: Option<u32>,
    ) {
        let link = local_link_at(line, col, &one_root(cwd), true).expect("file link under cursor");
        match link.target {
            LinkTarget::File {
                path, line, column, ..
            } => {
                assert_eq!(path, expected_path);
                assert_eq!(line, expected_line);
                assert_eq!(column, expected_column);
            }
            LinkTarget::Url(url) => panic!("expected file link, got URL {url}"),
        }
    }

    #[test]
    fn link_at_detects_relative_file_paths_from_cwd() {
        let path = temp_file("src/main.rs");
        let cwd = path.parent().and_then(Path::parent).unwrap();

        assert_file_link(
            "error src/main.rs:10:2 failed",
            8,
            cwd,
            &path,
            Some(10),
            Some(2),
        );

        let link = local_link_at("error src/main.rs:10:2 failed", 8, &one_root(cwd), true)
            .expect("file link under cursor");
        assert_eq!((link.start, link.end), (6, 21));
    }

    /// Ungated with the rest: what a `~` in a POSIX pane stands for is that
    /// pane's business and not its client's, and the `#[cfg(unix)]` this used
    /// to carry described the wrong machine.
    #[test]
    fn tilde_expansion_prefers_home_inferred_from_the_pane_cwd() {
        let roots = LinkRoots {
            dirs: vec![PathBuf::from("/Users/alice/clone/tty7")],
            local_home: true,
            style: PathStyle::Posix,
        };
        assert_eq!(
            expand_home("~/clone/tty7/src/main.rs", &roots),
            Some("/Users/alice/clone/tty7/src/main.rs".to_string())
        );
    }

    /// A cwd that reveals no home is the end of the road for a pane on another
    /// machine: this machine's `$HOME` describes nobody there, and a path built
    /// out of it would be asked about — and possibly answered — on the far side.
    #[test]
    fn tilde_expansion_does_not_borrow_this_machines_home_for_another_one() {
        let elsewhere = |cwd: &str| LinkRoots {
            dirs: vec![PathBuf::from(cwd)],
            local_home: false,
            style: PathStyle::Posix,
        };
        assert_eq!(expand_home("~/.zshrc", &elsewhere("/srv/app")), None);
        assert_eq!(
            expand_home("~/.zshrc", &elsewhere("/home/deploy/app")),
            Some("/home/deploy/.zshrc".to_string()),
            "a cwd that does reveal the home needs nothing from us"
        );
        assert!(
            expand_home(
                "~/.zshrc",
                &LinkRoots::local(vec![PathBuf::from("/srv/app")])
            )
            .is_some(),
            "a local pane still falls back to the environment"
        );
    }

    #[test]
    fn link_at_detects_absolute_file_paths_and_single_line_suffix() {
        let path = temp_file("absolute.log");
        let line = format!("open {}:42 now", path.display());
        let col = line.chars().position(|c| c == '/').unwrap_or(5);

        assert_file_link(&line, col, Path::new("/"), &path, Some(42), None);
    }

    /// An agent reporting the file it wrote puts a CJK label and a colon
    /// straight in front of the path, full-width or not.
    #[test]
    fn link_at_peels_a_cjk_label_off_an_absolute_path() {
        let path = temp_file("cjk-label/mock.html");
        for label in ["原型:", "原型：", "图:", "图："] {
            let line = format!("交互 HTML {label}{}", path.display());
            let col = line.chars().position(|c| c == '/').unwrap() + 3;
            assert_file_link(&line, col, Path::new("/"), &path, None, None);
        }
    }

    #[test]
    fn link_at_trims_wrappers_and_trailing_punctuation_around_file_paths() {
        let path = temp_file("wrapped/src/lib.rs");
        let cwd = path.parent().and_then(Path::parent).unwrap();
        let line = "see (src/lib.rs:7), now";

        let link = local_link_at(line, 7, &one_root(cwd), true).expect("wrapped file link");
        assert_eq!((link.start, link.end), (5, 16));
        match link.target {
            LinkTarget::File {
                path: got,
                line,
                column,
                is_dir,
            } => {
                assert_eq!(got, path);
                assert_eq!(line, Some(7));
                assert_eq!(column, None);
                assert!(!is_dir);
            }
            LinkTarget::Url(url) => panic!("expected file link, got URL {url}"),
        }
    }

    #[test]
    fn link_at_rejects_missing_files_and_file_detection_can_be_disabled() {
        let cwd = std::env::temp_dir();

        assert_eq!(
            local_link_at("missing src/nope.rs:1", 9, &one_root(&cwd), true),
            None
        );
        assert_eq!(
            local_link_at("missing src/nope.rs:1", 9, &one_root(&cwd), false),
            None
        );

        let path = temp_file("disabled.rs");
        let line = format!("open {}", path.display());
        assert!(local_link_at(&line, 6, &one_root(&cwd), false).is_none());
    }

    #[test]
    fn link_at_keeps_url_detection_ahead_of_file_detection() {
        let url = "https://example.com/src/main.rs";
        let link = local_link_at(url, 10, &one_root(Path::new("/")), true).expect("URL link");
        assert_eq!(
            link,
            LinkMatch {
                start: 0,
                end: url.len() - 1,
                target: LinkTarget::Url(url.to_string()),
            }
        );
    }

    #[test]
    fn link_at_detects_directory_paths() {
        let file = temp_file("dircase/nested/inner.txt");
        let dir = file.parent().unwrap();
        let cwd = dir.parent().and_then(Path::parent).unwrap();

        let link = local_link_at("artifacts in dircase/nested here", 14, &one_root(cwd), true)
            .expect("directory link");
        assert_eq!((link.start, link.end), (13, 26));
        match link.target {
            LinkTarget::File {
                path,
                line,
                column,
                is_dir,
            } => {
                assert_eq!(path, dir);
                assert_eq!(line, None);
                assert_eq!(column, None);
                assert!(is_dir, "a directory link says so, so the tree can take it");
            }
            LinkTarget::Url(url) => panic!("expected directory link, got URL {url}"),
        }

        assert!(local_link_at("ls dircase/nested/ done", 5, &one_root(cwd), true).is_some());
        assert!(
            local_link_at(
                "artifacts in dircase/nested here",
                14,
                &one_root(cwd),
                false
            )
            .is_none()
        );
    }

    #[test]
    fn a_relative_path_falls_back_to_the_repository_root() {
        // What `cargo` prints from a member directory: the path is measured
        // from the workspace root, not from where the shell happens to be.
        let path = temp_file("multiroot/crates/inner/src/lib.rs");
        let root = path
            .ancestors()
            .nth(4)
            .expect("multiroot/ above crates/inner/src")
            .to_path_buf();
        let cwd = root.join("crates/inner");
        std::fs::create_dir_all(cwd.join("empty")).expect("create a cwd with no src/");

        let line = "warning: unused import crates/inner/src/lib.rs:3";
        let col = line.find("crates").expect("path start");
        assert_eq!(local_link_at(line, col, &one_root(&cwd), true), None);

        let roots = LinkRoots::local(vec![cwd.clone(), root.clone()]);
        let link = local_link_at(line, col, &roots, true).expect("resolved from the repo root");
        match link.target {
            LinkTarget::File { path: got, .. } => assert_eq!(got, path),
            LinkTarget::Url(url) => panic!("expected file link, got URL {url}"),
        }
    }

    #[test]
    fn the_nearer_root_wins_when_both_hold_the_name() {
        let near = temp_file("ambiguous/crate/src/main.rs");
        let far = temp_file("ambiguous/src/main.rs");
        let cwd = near
            .ancestors()
            .nth(2)
            .expect("ambiguous/crate above src/")
            .to_path_buf();
        let root = far.ancestors().nth(2).expect("ambiguous/").to_path_buf();

        let roots = LinkRoots::local(vec![cwd, root]);
        let link = local_link_at("at src/main.rs:1", 3, &roots, true).expect("file link");
        match link.target {
            LinkTarget::File { path, .. } => assert_eq!(
                path, near,
                "the pane's own directory is tried before the repository around it"
            ),
            LinkTarget::Url(url) => panic!("expected file link, got URL {url}"),
        }
    }

    #[test]
    fn an_unanswered_probe_resolves_to_nothing_and_asks_about_every_root() {
        let mut asked: Vec<PathBuf> = Vec::new();
        let roots = LinkRoots::local(vec![PathBuf::from("/work/crate"), PathBuf::from("/work")]);
        let link = link_at("see src/lib.rs:9 there", 5, &roots, true, &mut |path, _| {
            asked.push(path.to_path_buf());
            Probe::Unknown
        });

        assert_eq!(link, None, "nothing underlines until the host has answered");
        assert_eq!(
            asked,
            vec![
                PathBuf::from("/work/crate/src/lib.rs"),
                PathBuf::from("/work/src/lib.rs"),
            ],
            "every root is asked about, so one round trip covers them all"
        );
    }

    #[test]
    fn a_path_shaped_token_is_kept_apart_from_a_bare_word() {
        let path_shaped = file_candidate_at("wrote scratchpad/notes.md now", 8).expect("candidate");
        assert_eq!(path_shaped.path, "scratchpad/notes.md");
        assert!(path_shaped.looks_like_a_path(PathStyle::NATIVE));

        let word = file_candidate_at("wrote notes now", 8).expect("candidate");
        assert_eq!(word.path, "notes");
        assert!(
            !word.looks_like_a_path(PathStyle::NATIVE),
            "a bare word must not raise a notification on every modifier-click"
        );

        let escaped = file_candidate_at(r"wrote a\b now", 6).expect("candidate");
        assert_eq!(escaped.path, r"a\b");
        assert!(
            escaped.looks_like_a_path(PathStyle::Windows),
            "a backslash separates directories in a Windows pane"
        );
        assert!(
            !escaped.looks_like_a_path(PathStyle::Posix),
            "and escapes a space in a POSIX one, whatever this client runs"
        );
    }

    #[test]
    fn a_relative_candidate_has_no_paths_without_a_root() {
        let candidate = file_candidate_at("see src/lib.rs here", 5).expect("candidate");
        assert!(
            candidate.paths(&LinkRoots::default()).is_empty(),
            "a pane that never said where it is cannot measure a relative path"
        );
        assert_eq!(
            candidate.paths(&LinkRoots::local(vec![
                PathBuf::from("/w"),
                PathBuf::from("/w")
            ])),
            vec![PathBuf::from("/w/src/lib.rs")],
            "a repo root equal to the cwd is one root, not two probes"
        );
    }

    #[test]
    fn an_absolute_candidate_ignores_the_roots_entirely() {
        let candidate = file_candidate_at("open /etc/hosts now", 6).expect("candidate");
        assert_eq!(
            candidate.paths(&LinkRoots::local(vec![PathBuf::from("/w")])),
            vec![PathBuf::from("/etc/hosts")]
        );
    }

    /// `is_rooted` decides whether a report about an unresolved token may name
    /// a directory it was "looked for under", so it has to agree with
    /// [`FileCandidate::paths`] about when the roots are consulted at all.
    ///
    /// Both used to ask `Path::is_absolute`, which answers for the machine
    /// tty7 runs on rather than the one the pane's paths are on — so this only
    /// held on Unix and was gated to it. Both now ask the pane's own dialect,
    /// and the agreement holds on every client.
    #[test]
    fn a_rooted_candidate_is_told_apart_from_one_measured_from_a_root() {
        let posix_roots = LinkRoots {
            dirs: vec![PathBuf::from("/home/u/proj")],
            local_home: false,
            style: PathStyle::Posix,
        };
        for line in ["open /etc/hosts now", "open ~/.zshrc now"] {
            let candidate = file_candidate_at(line, 6).expect("candidate");
            assert!(
                candidate.is_rooted(PathStyle::Posix),
                "{line} says for itself where it starts"
            );
            let paths = candidate.paths(&posix_roots);
            assert!(
                !paths.iter().any(|p| p.starts_with("/home/u/proj")),
                "{line} was not measured from the pane's directory: {paths:?}"
            );
        }
        for line in [r"open C:\Windows\win.ini now", "open ~/.gitconfig now"] {
            assert!(
                file_candidate_at(line, 6)
                    .expect("candidate")
                    .is_rooted(PathStyle::Windows),
                "{line} says for itself where it starts"
            );
        }
        for style in [PathStyle::Posix, PathStyle::Windows] {
            assert!(
                !file_candidate_at("see src/lib.rs here", 5)
                    .expect("candidate")
                    .is_rooted(style),
                "a relative path is only ever found by measuring from somewhere"
            );
        }
    }

    /// The bug this whole [`PathStyle`] exists for: a Windows tty7 looking at
    /// a Linux pane — a remote workspace, a native-SSH pane, or a WSL distro
    /// reached as a host — used to read `/etc/hosts` as a *relative* path,
    /// because `Path::is_absolute` speaks for the client and a leading `/` is
    /// not absolute on Windows. The pane's paths were then measured from its
    /// own directory and the far side was asked about something it never
    /// printed, so nothing ever underlined.
    #[test]
    fn a_posix_pane_roots_its_own_paths_on_every_client() {
        let roots = LinkRoots {
            dirs: vec![PathBuf::from("/home/u/proj")],
            local_home: false,
            style: PathStyle::Posix,
        };
        let candidate = file_candidate_at("open /etc/hosts now", 6).expect("candidate");
        assert_eq!(
            candidate.paths(&roots),
            vec![PathBuf::from("/etc/hosts")],
            "the pane said where the path starts; the roots have nothing to add"
        );

        // And with no cwd reported at all there is still exactly one thing it
        // can mean. This is the case that failed outright: no roots meant no
        // paths, so the host was never even asked.
        let roots = LinkRoots {
            dirs: Vec::new(),
            local_home: false,
            style: PathStyle::Posix,
        };
        assert_eq!(candidate.paths(&roots), vec![PathBuf::from("/etc/hosts")]);
    }

    /// A relative path is the other half, and it fails more quietly: the join
    /// used to reach for the *client's* separator, so a Windows tty7 asked a
    /// Linux host about `/home/u/proj\src/lib.rs`.
    #[test]
    fn a_posix_pane_joins_a_relative_path_with_its_own_separator() {
        let roots = LinkRoots {
            dirs: vec![PathBuf::from("/home/u/proj"), PathBuf::from("/home/u")],
            local_home: false,
            style: PathStyle::Posix,
        };
        let paths = file_candidate_at("see src/lib.rs here", 5)
            .expect("candidate")
            .paths(&roots);
        assert_eq!(
            paths
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>(),
            vec!["/home/u/proj/src/lib.rs", "/home/u/src/lib.rs"],
            "the string the far side is asked about has to be one it can stat"
        );
    }

    /// `~` in a POSIX pane is read out of the pane's own cwd — on every
    /// client. The rule was gated to Unix ones, so a Windows tty7 could not
    /// resolve `~/.zshrc` in any pane it was looking at.
    #[test]
    fn a_posix_pane_reads_a_tilde_out_of_its_own_cwd() {
        let roots = LinkRoots {
            dirs: vec![PathBuf::from("/home/u/proj")],
            local_home: false,
            style: PathStyle::Posix,
        };
        let paths = file_candidate_at("open ~/.zshrc now", 6)
            .expect("candidate")
            .paths(&roots);
        assert_eq!(
            paths
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>(),
            vec!["/home/u/.zshrc"]
        );

        let no_home = LinkRoots {
            dirs: vec![PathBuf::from("/srv/app")],
            local_home: false,
            style: PathStyle::Posix,
        };
        assert!(
            file_candidate_at("open ~/.zshrc now", 6)
                .expect("candidate")
                .paths(&no_home)
                .is_empty(),
            "a cwd that reveals no home may not borrow this machine's (#568)"
        );
    }

    /// The deliberate other half: a pane *on this machine* keeps this OS's
    /// reading of its own output. `/etc` in a `cmd.exe` pane sitting on `C:`
    /// means `C:\etc`, the way `cd /etc` does there — so it is measured from
    /// the pane's root and not turned into a link to a file Windows has not
    /// got. Pinned because the temptation is to make every `/`-rooted token
    /// stand alone, and that would underline `/etc/hosts` in a PowerShell pane
    /// with nothing behind it.
    #[test]
    fn a_local_pane_reads_its_own_output_the_way_its_own_os_does() {
        let candidate = file_candidate_at("open /etc/hosts now", 6).expect("candidate");
        assert_eq!(
            candidate.is_rooted(PathStyle::NATIVE),
            cfg!(unix),
            "a leading slash roots a path on Unix and names a drive-relative \
             directory on Windows"
        );

        let roots = LinkRoots::local(vec![PathBuf::from("/w")]);
        assert_eq!(
            roots.style,
            PathStyle::NATIVE,
            "a pane on this machine spells paths this machine's way"
        );
        assert_eq!(
            candidate.paths(&roots),
            vec![PathBuf::from("/etc/hosts")],
            "which comes to the same thing under a root with no drive letter"
        );
    }

    /// The Windows half of the rule above, spelled out where it can be: the
    /// drive the pane is on is what a leading `/` there is measured from.
    /// Cannot be asserted on a Unix client, where `PathBuf` has no notion of a
    /// drive at all — the *rule* is pinned ungated above, this is the reading.
    #[test]
    #[cfg(windows)]
    fn a_local_windows_pane_measures_a_leading_slash_from_its_own_drive() {
        let roots = LinkRoots::local(vec![PathBuf::from(r"C:\proj")]);
        assert_eq!(
            file_candidate_at("open /etc/hosts now", 6)
                .expect("candidate")
                .paths(&roots),
            vec![PathBuf::from(r"C:\etc\hosts")],
            "`/etc` in a cmd.exe pane on C: is C:\\etc, the way `cd /etc` is"
        );
    }

    #[test]
    fn a_windows_pane_roots_a_drive_letter_and_a_share() {
        let style = PathStyle::Windows;
        for rooted in [r"C:\Windows", "C:/Windows", r"\\server\share\x"] {
            assert!(style.is_absolute(rooted), "{rooted} names its own root");
        }
        for measured in ["/etc/hosts", "C:notes.txt", r"src\lib.rs", "", "C:"] {
            assert!(
                !style.is_absolute(measured),
                "{measured} has to be measured from somewhere"
            );
        }
        for measured in [r"C:\Windows", r"src\lib.rs", ""] {
            assert!(
                !PathStyle::Posix.is_absolute(measured),
                "{measured} is not a POSIX root"
            );
        }
    }

    #[test]
    fn a_hosts_dialect_is_read_off_the_directory_it_reports() {
        assert_eq!(
            PathStyle::of_dir(Path::new("/home/u/proj")),
            PathStyle::Posix
        );
        assert_eq!(
            PathStyle::of_dir(Path::new(r"C:\Users\u\proj")),
            PathStyle::Windows
        );
        assert_eq!(
            PathStyle::of_dir(Path::new(r"\\wsl$\Ubuntu\home\u")),
            PathStyle::Windows
        );
        // A directory that names no root at all says nothing about the host,
        // so it has to fall the way no directory does — POSIX. Reading it as
        // Windows would hand a Linux host `\`-joined paths on the strength of
        // a cwd it never really reported.
        for nothing_to_go_on in ["", "proj", "~/proj", "C:notes"] {
            assert_eq!(
                PathStyle::of_dir(Path::new(nothing_to_go_on)),
                PathStyle::Posix,
                "{nothing_to_go_on:?} names no Windows root"
            );
        }
    }

    #[test]
    fn link_at_requires_a_file_when_a_line_suffix_is_present() {
        let file = temp_file("localhost/keep.txt");
        let cwd = file.parent().and_then(Path::parent).unwrap();

        assert_eq!(
            local_link_at("listening on localhost:8080", 15, &one_root(cwd), true),
            None
        );
        assert!(local_link_at("listening on localhost", 15, &one_root(cwd), true).is_some());
    }

    /// The span a link underlines, as `(start, end)` inclusive columns.
    fn link_span(line: &str, col: usize, cwd: &Path) -> (usize, usize) {
        let link = local_link_at(line, col, &one_root(cwd), true).expect("file link under cursor");
        (link.start, link.end)
    }

    /// A path is rarely written on its own: build tools glue a flag, a label
    /// or a diff side onto the front of it, and none of that is the path.
    #[test]
    fn a_path_is_found_inside_the_prefix_glued_onto_it() {
        let path = temp_file("prefixed/src/main.rs");
        let cwd = path.parent().and_then(Path::parent).unwrap();
        let at = |line: &str| {
            let byte = line.find("src/main.rs").expect("path start");
            let col = line[..byte].chars().count();
            (link_span(line, col, cwd), col)
        };

        for line in [
            "rustc --emit=metadata --file=src/main.rs",
            "note:src/main.rs",
            "--- a/src/main.rs",
            "+++ b/src/main.rs",
            "├──src/main.rs",
        ] {
            let ((start, end), col) = at(line);
            assert_eq!(
                (start, end),
                (col, col + "src/main.rs".chars().count() - 1),
                "{line:?} must underline the path and nothing around it"
            );
            assert_file_link(line, col, cwd, &path, None, None);
        }
    }

    /// `ls -F` says what it is listing by writing the type onto the name.
    #[test]
    fn an_ls_type_marker_is_not_part_of_the_name() {
        let path = temp_file("marked/run.sh");
        let cwd = path.parent().unwrap();

        for marker in ['@', '*', '=', '|'] {
            let line = format!("run.sh{marker}  other");
            assert_file_link(&line, 2, cwd, &path, None, None);
            assert_eq!(link_span(&line, 2, cwd), (0, 5), "{marker} is not a name");
        }
    }

    /// What every compiler that grew up on Windows prints, `tsc` included.
    #[test]
    fn a_parenthesised_line_and_column_is_read_as_a_location() {
        let path = temp_file("msvc/app.ts");
        let cwd = path.parent().and_then(Path::parent).unwrap();

        assert_file_link(
            "msvc/app.ts(10,2): error TS2304",
            2,
            cwd,
            &path,
            Some(10),
            Some(2),
        );
        assert_file_link("msvc/app.ts(10): warning", 2, cwd, &path, Some(10), None);
        assert_file_link("msvc/app.ts#L7 pasted", 2, cwd, &path, Some(7), None);
    }

    /// The same spelling names a file on a machine that has downloaded
    /// something twice, so the written-out reading is tried first.
    #[test]
    fn a_filename_that_looks_like_a_location_wins_over_the_location() {
        let path = temp_file("dupes/backup(1)");
        let cwd = path.parent().and_then(Path::parent).unwrap();

        assert_file_link("kept dupes/backup(1) here", 5, cwd, &path, None, None);
    }

    /// Python puts the line number two tokens away from the file, and that is
    /// the single place where clicking a path is worth the most.
    #[test]
    fn a_line_number_written_beside_a_path_is_still_a_location() {
        let path = temp_file("beside/handlers.py");
        let cwd = path.parent().and_then(Path::parent).unwrap();
        // Found by the whole path rather than by its first separator: a
        // Windows temp path keeps the `/` this one was built with, and looking
        // for a separator lands three quarters of the way along it.
        let shown = path.display().to_string();
        let quoted = format!("  File \"{shown}\", line 214, in dispatch");
        let byte = quoted.find(&shown).expect("the path in the line");
        let col = quoted[..byte].chars().count();

        assert_file_link(&quoted, col, Path::new("/"), &path, Some(214), None);
        assert_eq!(
            link_span(&quoted, col, Path::new("/")),
            (col, col + path.to_string_lossy().chars().count() - 1),
            "the underline stays on the path, not on the prose after it"
        );

        assert_file_link(
            "beside/handlers.py: line 12: bad substitution",
            2,
            cwd,
            &path,
            Some(12),
            None,
        );
        assert_file_link("beside/handlers.py lineage 12", 2, cwd, &path, None, None);
    }

    /// A directory has no line to land on, so nothing beside it is read as
    /// one.
    #[test]
    fn nothing_beside_a_directory_is_read_as_a_line_number() {
        let file = temp_file("nolines/inner/keep.txt");
        let dir = file.parent().unwrap();
        let cwd = dir.parent().and_then(Path::parent).unwrap();

        assert_file_link("nolines/inner, line 12", 2, cwd, dir, None, None);
    }

    /// A trailing period ends a sentence, except where it is the directory.
    #[test]
    fn a_dot_that_names_a_directory_survives_the_trailing_trim() {
        let file = temp_file("dotdir/inner/keep.txt");
        let inner = file.parent().unwrap();
        let cwd = inner.parent().unwrap();

        let link = local_link_at("copied to inner/. now", 10, &one_root(cwd), true)
            .expect("a dot directory is a directory");
        match link.target {
            LinkTarget::File { path, is_dir, .. } => {
                assert_eq!(path, cwd.join("inner/."));
                assert!(is_dir);
            }
            LinkTarget::Url(url) => panic!("expected directory link, got URL {url}"),
        }
    }

    /// A label in front of a colon only peels off when what follows is
    /// written like a path. Otherwise a prompt segment turns into a link the
    /// moment the directory happens to hold a folder by that name.
    #[test]
    fn a_label_in_front_of_a_bare_word_is_not_a_path() {
        let file = temp_file("labelled/main/keep.txt");
        // `<tmp>/labelled`, the one directory that holds a `main/`.
        let labelled = file.parent().and_then(Path::parent).unwrap();

        assert!(
            local_link_at("on main/keep.txt", 4, &one_root(labelled), true).is_some(),
            "the directory itself is still reachable"
        );
        assert!(
            local_link_at("branch:main", 8, &one_root(labelled), true).is_none(),
            "but the branch a prompt is reporting is not a link"
        );
        assert!(
            local_link_at("note:main/keep.txt", 6, &one_root(labelled), true).is_some(),
            "a label in front of something written like a path still peels"
        );
    }

    /// Every reading of one token is worth at most a handful of questions.
    #[test]
    fn the_candidate_ladder_stays_short() {
        let dense = "a/b=note:d/e/f.rs:10:2";
        let candidates = file_candidates_at(dense, 12);
        assert!(
            candidates.len() <= MAX_FILE_CANDIDATES,
            "{} readings of {dense:?}",
            candidates.len()
        );
        assert!(
            candidates.iter().any(|c| c.path == "d/e/f.rs"),
            "the reading behind the `note:` label is still on the ladder"
        );
    }
}
